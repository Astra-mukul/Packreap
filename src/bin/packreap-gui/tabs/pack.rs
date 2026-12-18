use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, Label, Layout, Margin, Pos2, RichText, ScrollArea, Stroke, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};
use packreap::compressor::formatter::{OutputFormat, PackResult};
use packreap::compressor::render;
use packreap::paths::display_path;

use crate::jobs::{PackJob, PackOutcome, PackRequest};
use crate::theme;
use crate::widgets::{self, StatCard, Tone};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailView {
    Files,
    Stats,
    Preview,
}

#[derive(Clone)]
struct Notice {
    tone: Tone,
    text: String,
}

enum ConfigAction {
    None,
    Browse,
    Run,
}

pub struct PackTab {
    root_input: String,
    budget_input: String,
    format: OutputFormat,
    skeleton: bool,
    redact: bool,
    max_file_size_input: String,
    include_input: String,
    exclude_input: String,
    detail: DetailView,
    job: Option<PackJob>,
    run_started: Option<Instant>,
    outcome: Option<PackOutcome>,
    error: Option<String>,
    notice: Option<Notice>,
}

impl PackTab {
    pub fn new() -> Self {
        let root_input = std::env::current_dir()
            .map(|dir| display_path(&dir.canonicalize().unwrap_or(dir)))
            .unwrap_or_default();
        Self {
            root_input,
            budget_input: "100000".to_string(),
            format: OutputFormat::Xml,
            skeleton: false,
            redact: true,
            max_file_size_input: "1MB".to_string(),
            include_input: String::new(),
            exclude_input: String::new(),
            detail: DetailView::Files,
            job: None,
            run_started: None,
            outcome: None,
            error: None,
            notice: None,
        }
    }

    /// Accept folders dropped anywhere on the window (files fall back to their parent).
    pub fn handle_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| {
                    let path = file.path();
                    (!path.as_os_str().is_empty()).then(|| path.to_path_buf())
                })
                .collect()
        });
        for path in dropped {
            let dir = if path.is_dir() {
                Some(path)
            } else if path.is_file() {
                path.parent().map(Path::to_path_buf)
            } else {
                None
            };
            if let Some(dir) = dir {
                self.root_input = display_path(&dir);
                self.error = None;
                self.notice = None;
                break;
            }
        }
    }

    /// Check the background worker and move a finished outcome into the view.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        let polled = job.poll();
        match polled {
            Some(Ok(outcome)) => {
                self.job = None;
                self.run_started = None;
                self.outcome = Some(outcome);
                self.error = None;
                self.notice = None;
                self.detail = DetailView::Files;
                self.sync_format();
            }
            Some(Err(message)) => {
                self.job = None;
                self.run_started = None;
                self.error = Some(message);
            }
            None => ctx.request_repaint_after(PackJob::poll_interval()),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let available = ui.available_size();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.allocate_ui_with_layout(
                Vec2::new(316.0, available.y),
                Layout::top_down(Align::Min),
                |ui| {
                    self.show_config(ui, ctx);
                },
            );
            let right_width = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(right_width, available.y),
                Layout::top_down(Align::Min),
                |ui| {
                    self.show_results(ui, ctx);
                },
            );
        });
    }

    fn show_config(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let running = self.job.is_some();
        let dragging = !ctx.input(|input| input.raw.hovered_files.is_empty());
        let root_trimmed = self.root_input.trim().to_string();
        let root_check = validate_root(&root_trimmed);
        let root_name = Path::new(&root_trimmed)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty());
        let budget_check = parse_budget(&self.budget_input);
        let max_size_check = packreap::cli::parse_size_arg(&self.max_file_size_input);
        let mut action = ConfigAction::None;

        widgets::card_fill(ui, |ui| {
            // Keep the primary action pinned to the bottom of the card; only
            // the option fields scroll when the window is short.
            let footer_h = if running { 88.0 } else { 54.0 };
            let scroll_h = (ui.available_height() - footer_h).max(140.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), scroll_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ScrollArea::vertical()
                        .id_salt("pack-config-scroll")
                        .max_height(scroll_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;

                            widgets::section_label(ui, "SOURCE FOLDER");
                            let zone = widgets::drop_zone(ui, root_name.as_deref(), dragging);
                            let zone = if root_trimmed.is_empty() {
                                zone
                            } else {
                                zone.on_hover_text(&self.root_input)
                            };
                            if zone.clicked() {
                                action = ConfigAction::Browse;
                            }
                            if !root_trimmed.is_empty() {
                                if let Err(message) = &root_check {
                                    widgets::caption(ui, message, theme::ERROR);
                                }
                            }
                            widgets::text_field(
                                ui,
                                &mut self.root_input,
                                "Paste or drop a folder path",
                                false,
                            );

                            ui.add_space(8.0);
                            widgets::section_label(ui, "TOKEN BUDGET");
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.budget_input)
                                        .desired_width(84.0)
                                        .margin(Margin::symmetric(10, 7))
                                        .font(theme::font_regular(13.0))
                                        .text_color(theme::TEXT)
                                        .background_color(theme::SURFACE),
                                );
                                for (label, value) in [
                                    ("50k", "50000"),
                                    ("100k", "100000"),
                                    ("200k", "200000"),
                                    ("500k", "500000"),
                                ] {
                                    if widgets::mini_chip(ui, label, self.budget_input == value) {
                                        self.budget_input = value.to_string();
                                    }
                                }
                            });
                            if let Err(message) = &budget_check {
                                widgets::caption(ui, message, theme::ERROR);
                            }

                            ui.add_space(8.0);
                            widgets::section_label(ui, "OUTPUT FORMAT");
                            if widgets::segmented(
                                ui,
                                "pack-format",
                                &mut self.format,
                                &[
                                    (OutputFormat::Xml, "XML"),
                                    (OutputFormat::Markdown, "Markdown"),
                                ],
                            ) {
                                self.notice = None;
                            }

                            ui.add_space(8.0);
                            widgets::section_label(ui, "PACKING");
                            widgets::toggle(
                                ui,
                                "Skeletonize files",
                                "Prefer compact code outlines for every file",
                                &mut self.skeleton,
                            );
                            widgets::toggle(
                                ui,
                                "Redact secrets & PII",
                                "Scrub keys, tokens, and personal data before packing",
                                &mut self.redact,
                            );

                            ui.add_space(8.0);
                            widgets::section_label(ui, "MAX FILE SIZE");
                            widgets::text_field(ui, &mut self.max_file_size_input, "1MB", false);
                            if let Err(message) = &max_size_check {
                                widgets::caption(ui, message, theme::ERROR);
                            } else {
                                widgets::caption(
                                    ui,
                                    "Bytes or suffixes like KB, MB, or GB.",
                                    theme::MUTED,
                                );
                            }

                            ui.add_space(8.0);
                            widgets::section_label(ui, "INCLUDE GLOBS");
                            widgets::text_field(
                                ui,
                                &mut self.include_input,
                                "e.g. src/**, *.rs",
                                true,
                            );
                            ui.add_space(2.0);
                            widgets::section_label(ui, "EXCLUDE GLOBS");
                            widgets::text_field(
                                ui,
                                &mut self.exclude_input,
                                "e.g. tests/**, assets/**",
                                true,
                            );
                            widgets::caption(
                                ui,
                                "Separate globs with commas or new lines.",
                                theme::MUTED,
                            );
                            ui.add_space(4.0);
                        });
                },
            );

            ui.add_space(8.0);
            let label = if running {
                "Packing…"
            } else {
                "Pack repository"
            };
            if widgets::primary_button(ui, label, !running) {
                action = ConfigAction::Run;
            }
            if running {
                widgets::caption(
                    ui,
                    "Running in the background — this window stays responsive.",
                    theme::MUTED,
                );
            }
        });

        match action {
            ConfigAction::Browse => {
                let mut dialog = rfd::FileDialog::new().set_title("Choose a source folder");
                if let Ok(root) = &root_check {
                    dialog = dialog.set_directory(root);
                } else if let Ok(current) = std::env::current_dir() {
                    dialog = dialog.set_directory(current);
                }
                if let Some(dir) = dialog.pick_folder() {
                    self.root_input = display_path(&dir);
                    self.error = None;
                    self.notice = None;
                }
            }
            ConfigAction::Run => self.start_run(ctx),
            ConfigAction::None => {}
        }
    }

    fn start_run(&mut self, ctx: &egui::Context) {
        self.notice = None;
        self.error = None;

        let root = match validate_root(self.root_input.trim()) {
            Ok(root) => root,
            Err(message) => {
                self.error = Some(message);
                return;
            }
        };
        let budget = match parse_budget(&self.budget_input) {
            Ok(budget) => budget,
            Err(message) => {
                self.error = Some(message);
                return;
            }
        };
        let max_file_bytes = match packreap::cli::parse_size_arg(&self.max_file_size_input) {
            Ok(bytes) => bytes,
            Err(message) => {
                self.error = Some(format!("Max file size: {message}"));
                return;
            }
        };

        let request = PackRequest {
            root,
            budget,
            format: self.format,
            skeleton: self.skeleton,
            redact: self.redact,
            max_file_bytes,
            include: parse_globs(&self.include_input),
            exclude: parse_globs(&self.exclude_input),
        };

        match PackJob::spawn(ctx, request) {
            Ok(job) => {
                self.job = Some(job);
                self.run_started = Some(Instant::now());
                self.outcome = None;
                self.detail = DetailView::Files;
            }
            Err(message) => self.error = Some(message),
        }
    }

    fn sync_format(&mut self) {
        let format = self.format;
        if let Some(outcome) = self.outcome.as_mut() {
            if outcome.rendered_format != format {
                outcome.rendered = render(&outcome.result, format);
                outcome.rendered_format = format;
            }
        }
    }

    fn show_results(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        self.sync_format();
        ui.spacing_mut().item_spacing.y = 10.0;

        if self.job.is_some() {
            self.show_running(ui, ctx);
            return;
        }

        if self.outcome.is_none() {
            if let Some(message) = &self.error {
                widgets::banner(ui, Tone::Error, "Pack failed", message);
            }
            self.show_empty(ui);
            return;
        }

        let mut next_detail = self.detail;
        let mut copy_clicked = false;
        let mut save_clicked = false;

        {
            let outcome = self.outcome.as_ref().expect("outcome checked above");
            if let Some(message) = &self.error {
                widgets::banner(ui, Tone::Error, "Pack failed", message);
            }

            ui.horizontal(|ui| {
                let folder = outcome
                    .root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| display_path(&outcome.root));
                let meta = format!(
                    "{} · {} · {} files/s",
                    widgets::elide(&folder, 22),
                    widgets::elapsed_label(outcome.elapsed.as_secs_f64()),
                    widgets::group_digits(files_per_second(outcome))
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(Label::new(widgets::bold(
                        "Packed result",
                        17.0,
                        theme::TEXT,
                    )));
                    ui.add(Label::new(widgets::regular(
                        widgets::elide(&meta, 44),
                        11.5,
                        theme::MUTED,
                    )));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::secondary_button(ui, "Save as…", true) {
                        save_clicked = true;
                    }
                    if widgets::secondary_button(ui, "Copy output", true) {
                        copy_clicked = true;
                    }
                });
            });

            if let Some(notice) = &self.notice {
                widgets::status_line(ui, notice.tone, &notice.text);
            }

            summary_cards(ui, outcome);

            widgets::card_fill(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(248.0, 36.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            widgets::segmented(
                                ui,
                                "result-detail",
                                &mut next_detail,
                                &[
                                    (DetailView::Files, "Files"),
                                    (DetailView::Stats, "Stats"),
                                    (DetailView::Preview, "Preview"),
                                ],
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let rendered_size = format!(
                            "{} rendered",
                            humansize::format_size(
                                outcome.rendered.len() as u64,
                                humansize::BINARY
                            )
                        );
                        ui.add(Label::new(widgets::regular(
                            rendered_size,
                            11.0,
                            theme::MUTED,
                        )));
                    });
                });

                match next_detail {
                    DetailView::Files => files_view(ui, &outcome.result),
                    DetailView::Stats => stats_view(ui, outcome),
                    DetailView::Preview => preview_view(ui, &outcome.rendered),
                }
            });
        }

        self.detail = next_detail;
        if copy_clicked {
            if let Some(outcome) = &self.outcome {
                ctx.copy_text(outcome.rendered.clone());
            }
            self.notice = Some(Notice {
                tone: Tone::Success,
                text: format!(
                    "Copied {} output to the clipboard.",
                    format_name(self.format)
                ),
            });
        }
        if save_clicked {
            self.save_output();
        }
        if copy_clicked || save_clicked {
            // Notices are set after the results column was drawn; repaint once
            // so they appear without waiting for the next pointer event.
            ctx.request_repaint();
        }
    }

    fn save_output(&mut self) {
        let (filter_name, extension, default_name) = format_meta(self.format);
        let Some(outcome) = self.outcome.as_ref() else {
            return;
        };
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save packed context")
            .add_filter(filter_name, &[extension])
            .set_file_name(default_name);
        if outcome.root.is_dir() {
            dialog = dialog.set_directory(&outcome.root);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        self.notice = Some(match std::fs::write(&path, &outcome.rendered) {
            Ok(()) => Notice {
                tone: Tone::Success,
                text: format!("Saved {default_name} to {}.", display_path(&path)),
            },
            Err(error) => Notice {
                tone: Tone::Error,
                text: format!("Could not save {}: {error}", display_path(&path)),
            },
        });
    }

    fn show_running(&self, ui: &mut Ui, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_millis(50));
        let elapsed = self
            .run_started
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let folder = Path::new(self.root_input.trim())
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "repository".to_string());
        widgets::card_fill(ui, |ui| {
            let height = ui.available_height();
            ui.vertical_centered(|ui| {
                ui.add_space((height * 0.2).clamp(30.0, 120.0));
                ui.add(egui::Spinner::new().size(30.0).color(theme::ACCENT));
                ui.add_space(10.0);
                ui.add(Label::new(widgets::bold(
                    "Packing repository…",
                    19.0,
                    theme::TEXT,
                )));
                ui.add(Label::new(widgets::regular(
                    format!(
                        "Scanning, redacting, and budgeting {}",
                        widgets::elide(&folder, 34)
                    ),
                    12.5,
                    theme::MUTED,
                )));
                ui.add_space(26.0);
                widgets::indeterminate_bar(ui, 240.0);
                ui.add_space(8.0);
                ui.add(Label::new(widgets::regular(
                    format!(
                        "{} elapsed · running in the background",
                        widgets::elapsed_label(elapsed)
                    ),
                    11.0,
                    theme::FAINT,
                )));
            });
        });
    }

    fn show_empty(&self, ui: &mut Ui) {
        widgets::card_fill(ui, |ui| {
            let height = ui.available_height();
            ui.vertical_centered(|ui| {
                ui.add_space((height * 0.16).clamp(24.0, 100.0));
                widgets::icon_badge(ui, 76.0, widgets::NavIcon::Pack);
                ui.add_space(14.0);
                ui.add(Label::new(widgets::bold(
                    "Ready when you are",
                    20.0,
                    theme::TEXT,
                )));
                ui.add_space(2.0);
                ui.add(Label::new(widgets::regular(
                    "Choose a source folder on the left and run Pack.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add(Label::new(widgets::regular(
                    "Packreap builds a token-budgeted bundle with secrets redacted,",
                    13.0,
                    theme::MUTED,
                )));
                ui.add(Label::new(widgets::regular(
                    "then lets you inspect, copy, or save the result.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::chip(ui, "XML & Markdown", theme::ACCENT, theme::ACCENT_SOFT);
                    widgets::chip(ui, "Secret redaction", theme::SUCCESS, theme::SUCCESS_SOFT);
                    widgets::chip(ui, "Token budget", theme::ACCENT, theme::ACCENT_SOFT);
                });
            });
        });
    }
}

fn summary_cards(ui: &mut Ui, outcome: &PackOutcome) {
    let result = &outcome.result;
    let gap = 10.0;
    let total_width = ui.available_width();
    let per_row = if total_width >= 500.0 { 4 } else { 2 };
    let card_width = ((total_width - gap * (per_row as f32 - 1.0)) / per_row as f32).max(90.0);
    let ratio = result.total_tokens as f32 / outcome.budget.max(1) as f32;

    let secrets = if !outcome.redact {
        StatCard {
            label: "Secrets redacted",
            value: "Off".to_string(),
            sub: "redaction disabled".to_string(),
            value_color: theme::WARN,
            progress: None,
        }
    } else if result.secrets_redacted == 0 {
        StatCard {
            label: "Secrets redacted",
            value: "0".to_string(),
            sub: "none detected".to_string(),
            value_color: theme::TEXT,
            progress: None,
        }
    } else {
        let sub = if result.secrets_types.is_empty() {
            "scrubbed before packing".to_string()
        } else {
            secret_summary(&result.secrets_types)
        };
        StatCard {
            label: "Secrets redacted",
            value: widgets::group_digits(result.secrets_redacted),
            sub,
            value_color: theme::SUCCESS,
            progress: None,
        }
    };

    let cards = [
        StatCard {
            label: "Files packed",
            value: widgets::group_digits(result.files.len()),
            sub: format!("of {} inputs", widgets::group_digits(result.input_files)),
            value_color: theme::TEXT,
            progress: None,
        },
        StatCard {
            label: "Tokens used",
            value: widgets::group_digits(result.total_tokens),
            sub: format!("of {} budget", widgets::group_digits(outcome.budget)),
            value_color: theme::TEXT,
            progress: Some(ratio),
        },
        secrets,
        StatCard {
            label: "Skeletonized",
            value: widgets::group_digits(result.skeleton_count),
            sub: if result.dropped_count > 0 {
                format!(
                    "{} dropped by budget",
                    widgets::group_digits(result.dropped_count)
                )
            } else {
                "nothing dropped".to_string()
            },
            value_color: if result.dropped_count > 0 {
                theme::WARN
            } else {
                theme::TEXT
            },
            progress: None,
        },
    ];

    for chunk in cards.chunks(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for card in chunk {
                widgets::stat_card(ui, card_width, 104.0, card);
            }
        });
    }
}

fn files_view(ui: &mut Ui, result: &PackResult) {
    if result.files.is_empty() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            ui.add(Label::new(widgets::bold(
                "No files packed",
                15.0,
                theme::TEXT,
            )));
            ui.add(Label::new(widgets::regular(
                "Nothing fit within the token budget or filters.",
                12.5,
                theme::MUTED,
            )));
            ui.add(Label::new(widgets::regular(
                "Try a larger budget or relax the include / exclude globs.",
                12.5,
                theme::MUTED,
            )));
        });
        return;
    }

    let table_height = (ui.available_height() - 4.0).max(120.0);
    TableBuilder::new(ui)
        .id_salt("pack-files-table")
        .striped(true)
        .resizable(false)
        .cell_layout(Layout::left_to_right(Align::Center))
        .cell_margin(Margin::symmetric(8, 3))
        .column(Column::remainder().clip(true))
        .column(Column::exact(72.0))
        .column(Column::exact(86.0))
        .min_scrolled_height(table_height)
        .max_scroll_height(table_height)
        .auto_shrink([false, false])
        .header(26.0, |mut header| {
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("PATH", 10.0, theme::MUTED)));
            });
            header.col(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(Label::new(widgets::regular("TOKENS", 10.0, theme::MUTED)));
                });
            });
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("MODE", 10.0, theme::MUTED)));
            });
        })
        .body(|body| {
            body.rows(24.0, result.files.len(), |mut row| {
                let file = &result.files[row.index()];
                row.col(|ui| {
                    ui.add(
                        Label::new(widgets::regular(file.path.clone(), 12.5, theme::TEXT))
                            .truncate()
                            .show_tooltip_when_elided(true),
                    );
                });
                row.col(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(Label::new(widgets::bold(
                            widgets::group_digits(file.tokens),
                            12.0,
                            theme::TEXT,
                        )));
                    });
                });
                row.col(|ui| {
                    if file.is_skeleton {
                        widgets::chip(ui, "skeleton", theme::WARN, theme::WARN_SOFT);
                    } else {
                        widgets::chip(ui, "full", theme::SUCCESS, theme::SUCCESS_SOFT);
                    }
                });
            });
        });
}

fn stats_view(ui: &mut Ui, outcome: &PackOutcome) {
    let result = &outcome.result;
    let stats = &result.scan_stats;
    let scroll_height = (ui.available_height() - 4.0).max(120.0);

    ScrollArea::vertical()
        .id_salt("pack-stats-scroll")
        .auto_shrink([false, false])
        .max_height(scroll_height)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;

            stat_section(ui, "RUN");
            stat_row(
                ui,
                "Source folder",
                &display_path(&outcome.root),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Output format",
                format_name(outcome.rendered_format),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Rendered size",
                &humansize::format_size(outcome.rendered.len() as u64, humansize::BINARY),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Elapsed",
                &format!(
                    "{} · {} files/s",
                    widgets::elapsed_label(outcome.elapsed.as_secs_f64()),
                    widgets::group_digits(files_per_second(outcome))
                ),
                theme::TEXT,
            );

            stat_section(ui, "PACK");
            stat_row(
                ui,
                "Input files",
                &widgets::group_digits(result.input_files),
                count_color(result.input_files),
            );
            stat_row(
                ui,
                "Files packed",
                &widgets::group_digits(result.files.len()),
                count_color(result.files.len()),
            );
            stat_row(
                ui,
                "Skeletonized",
                &widgets::group_digits(result.skeleton_count),
                count_color(result.skeleton_count),
            );
            stat_row(
                ui,
                "Dropped",
                &widgets::group_digits(result.dropped_count),
                if result.dropped_count > 0 {
                    theme::WARN
                } else {
                    theme::MUTED
                },
            );
            stat_row(
                ui,
                "Tokens used",
                &format!(
                    "{} / {}",
                    widgets::group_digits(result.total_tokens),
                    widgets::group_digits(outcome.budget)
                ),
                theme::TEXT,
            );
            let secrets = if !outcome.redact {
                ("Disabled".to_string(), theme::WARN)
            } else if result.secrets_redacted == 0 {
                ("0".to_string(), theme::MUTED)
            } else if result.secrets_types.is_empty() {
                (
                    widgets::group_digits(result.secrets_redacted),
                    theme::SUCCESS,
                )
            } else {
                (
                    format!(
                        "{} ({})",
                        widgets::group_digits(result.secrets_redacted),
                        result.secrets_types.join(", ")
                    ),
                    theme::SUCCESS,
                )
            };
            stat_row(ui, "Secrets redacted", &secrets.0, secrets.1);

            stat_section(ui, "SCAN FILTERS");
            stat_row(
                ui,
                "Skipped binary",
                &widgets::group_digits(stats.skipped_binary),
                count_color(stats.skipped_binary),
            );
            stat_row(
                ui,
                "Skipped lockfiles",
                &widgets::group_digits(stats.skipped_lockfile),
                count_color(stats.skipped_lockfile),
            );
            stat_row(
                ui,
                "Skipped minified",
                &widgets::group_digits(stats.skipped_minified),
                count_color(stats.skipped_minified),
            );
            stat_row(
                ui,
                "Skipped oversized",
                &widgets::group_digits(stats.skipped_oversized),
                count_color(stats.skipped_oversized),
            );
            stat_row(
                ui,
                "Skipped excluded",
                &widgets::group_digits(stats.skipped_excluded),
                count_color(stats.skipped_excluded),
            );
            stat_row(
                ui,
                "Skipped output",
                &widgets::group_digits(stats.skipped_output),
                count_color(stats.skipped_output),
            );
            stat_row(
                ui,
                "Skipped unreadable",
                &widgets::group_digits(stats.skipped_unreadable),
                count_color(stats.skipped_unreadable),
            );
        });
}

fn stat_section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.add(Label::new(widgets::bold(title, 10.0, theme::FAINT)));
    ui.add_space(1.0);
}

fn stat_row(ui: &mut Ui, label: &str, value: &str, value_color: Color32) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 25.0), egui::Sense::hover());
    let painter = ui.painter().clone();

    let label_galley =
        painter.layout_no_wrap(label.to_owned(), theme::font_regular(12.5), theme::MUTED);
    let label_width = label_galley.size().x;
    painter.galley(
        Pos2::new(
            rect.left() + 2.0,
            rect.center().y - label_galley.size().y / 2.0,
        ),
        label_galley,
        theme::MUTED,
    );

    let max_width = (rect.width() - label_width - 24.0).max(40.0);
    let max_chars = ((max_width / 7.0).floor() as usize).max(6);
    let elided = widgets::elide(value, max_chars);
    let was_elided = elided != value;
    let value_galley = painter.layout_no_wrap(elided, theme::font_bold(12.5), value_color);
    painter.galley(
        Pos2::new(
            rect.right() - 2.0 - value_galley.size().x,
            rect.center().y - value_galley.size().y / 2.0,
        ),
        value_galley,
        value_color,
    );
    painter.hline(
        rect.x_range(),
        rect.bottom() - 1.0,
        Stroke::new(1.0, Color32::from_rgb(0xEE, 0xF1, 0xF5)),
    );

    if was_elided {
        let _ = response.on_hover_text(value);
    }
}

fn preview_view(ui: &mut Ui, rendered: &str) {
    let height = (ui.available_height() - 4.0).max(120.0);
    egui::Frame::new()
        .fill(theme::BG)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 2.0).max(0.0));
            ui.set_min_height((height - 26.0).max(60.0));
            ScrollArea::both()
                .id_salt("pack-preview-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(rendered)
                                .font(egui::FontId::new(12.0, egui::FontFamily::Monospace))
                                .color(theme::TEXT),
                        )
                        .selectable(true)
                        .extend(),
                    );
                });
        });
}

fn validate_root(input: &str) -> Result<PathBuf, String> {
    if input.is_empty() {
        return Err("Choose a source folder first.".to_string());
    }
    let path = Path::new(input);
    if !path.exists() {
        return Err(format!("Source folder does not exist: {input}"));
    }
    if !path.is_dir() {
        return Err(format!("Source path is not a folder: {input}"));
    }
    path.canonicalize()
        .map_err(|error| format!("Could not open {input}: {error}"))
}

fn parse_budget(input: &str) -> Result<usize, String> {
    let cleaned: String = input
        .chars()
        .filter(|ch| !matches!(ch, ',' | '_' | ' ' | '\t'))
        .collect();
    if cleaned.is_empty() {
        return Err("Enter a token budget.".to_string());
    }
    let value: usize = cleaned
        .parse()
        .map_err(|_| "Token budget must be a whole number.".to_string())?;
    if value == 0 {
        return Err("Token budget must be at least 1.".to_string());
    }
    Ok(value)
}

/// Human-friendly labels for the summary card; the Stats view keeps the exact
/// rule names so it matches CLI output.
fn secret_summary(types: &[&str]) -> String {
    types
        .iter()
        .map(|name| match *name {
            "OPENAI_OR_STRIPE_KEY" => "OpenAI / Stripe keys",
            "GITHUB_TOKEN" => "GitHub tokens",
            "GITHUB_PAT" => "GitHub PATs",
            "AWS_ACCESS_KEY" => "AWS access keys",
            "AWS_TEMP_KEY" => "AWS temp keys",
            "JWT" => "JWTs",
            "PRIVATE_KEY" => "private keys",
            "ENV_SECRET" => ".env secrets",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn parse_globs(input: &str) -> Vec<String> {
    input
        .split([',', ';', '\n', '\r'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn files_per_second(outcome: &PackOutcome) -> usize {
    let seconds = outcome.elapsed.as_secs_f64();
    if seconds > 0.0 {
        (outcome.result.input_files as f64 / seconds) as usize
    } else {
        0
    }
}

fn count_color(value: usize) -> Color32 {
    if value > 0 {
        theme::TEXT
    } else {
        theme::MUTED
    }
}

fn format_name(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Xml => "XML",
        OutputFormat::Markdown => "Markdown",
    }
}

fn format_meta(format: OutputFormat) -> (&'static str, &'static str, &'static str) {
    match format {
        OutputFormat::Xml => ("XML", "xml", "context.xml"),
        OutputFormat::Markdown => ("Markdown", "md", "context.md"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_validation_accepts_separators_and_rejects_bad_values() {
        assert_eq!(parse_budget("100,000"), Ok(100_000));
        assert_eq!(parse_budget(" 50_000 "), Ok(50_000));
        assert!(parse_budget("").is_err());
        assert!(parse_budget("0").is_err());
        assert!(parse_budget("12k").is_err());
    }

    #[test]
    fn globs_split_on_commas_semicolons_and_newlines() {
        assert_eq!(
            parse_globs("src/**, *.rs;\n tests/** ,, README.md "),
            vec!["src/**", "*.rs", "tests/**", "README.md"]
        );
        assert!(parse_globs("  \n , ;").is_empty());
    }

    #[test]
    fn secret_summary_translates_rule_names() {
        assert_eq!(
            secret_summary(&["OPENAI_OR_STRIPE_KEY", "GITHUB_TOKEN", "CUSTOM_RULE"]),
            "OpenAI / Stripe keys · GitHub tokens · CUSTOM_RULE"
        );
    }

    #[test]
    fn background_job_packs_and_renders_markdown() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .expect("write fixture");
        let request = PackRequest {
            root: dir.path().canonicalize().expect("canonical root"),
            budget: 1_000,
            format: OutputFormat::Markdown,
            skeleton: false,
            redact: true,
            max_file_bytes: 1024 * 1024,
            include: Vec::new(),
            exclude: Vec::new(),
        };
        let ctx = egui::Context::default();
        let job = PackJob::spawn(&ctx, request).expect("spawn worker");
        let deadline = Instant::now() + Duration::from_secs(10);
        let outcome = loop {
            match job.poll() {
                Some(result) => break result.expect("pack succeeds"),
                None => {
                    assert!(Instant::now() < deadline, "pack worker timed out");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        };
        assert_eq!(outcome.rendered_format, OutputFormat::Markdown);
        assert_eq!(outcome.result.files.len(), 1);
        assert_eq!(outcome.result.files[0].path, "main.rs");
        assert!(outcome.rendered.starts_with("# Repository Context"));
        assert!(outcome.rendered.contains("main.rs"));
    }

    #[test]
    fn validate_root_rejects_missing_and_file_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello").expect("write fixture");
        assert!(validate_root("").is_err());
        assert!(validate_root(&dir.path().join("missing").to_string_lossy()).is_err());
        assert!(validate_root(&file.to_string_lossy()).is_err());
        assert!(validate_root(&dir.path().to_string_lossy()).is_ok());
    }
}

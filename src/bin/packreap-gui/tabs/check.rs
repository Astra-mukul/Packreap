use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, Label, Layout, Margin, Pos2, ScrollArea, Stroke, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};
use packreap::check::{CheckOptions, CheckReport, CheckStatus, SecretLocation};
use packreap::paths::display_path;

use crate::jobs::{CheckJob, CheckOutcome, CheckRequest};
use crate::theme;
use crate::widgets::{self, StatCard, Tone};

use super::{dropped_directory, folder_label, initial_root_input, parse_globs, validate_root};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckDetail {
    Secrets,
    Artifacts,
    Filters,
}

enum ConfigAction {
    None,
    Browse,
    Run,
}

pub struct CheckTab {
    root_input: String,
    max_file_size_input: String,
    include_input: String,
    exclude_input: String,
    detail: CheckDetail,
    job: Option<CheckJob>,
    run_started: Option<Instant>,
    outcome: Option<CheckOutcome>,
    error: Option<String>,
}

impl CheckTab {
    pub fn new() -> Self {
        Self {
            root_input: initial_root_input(),
            max_file_size_input: "1MB".to_string(),
            include_input: String::new(),
            exclude_input: String::new(),
            detail: CheckDetail::Secrets,
            job: None,
            run_started: None,
            outcome: None,
            error: None,
        }
    }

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
            if let Some(dir) = dropped_directory(&path) {
                self.root_input = display_path(&dir);
                self.error = None;
                break;
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.as_ref() else {
            return;
        };
        match job.poll() {
            Some(Ok(outcome)) => {
                self.job = None;
                self.run_started = None;
                self.detail = if outcome.report.secret_count > 0 {
                    CheckDetail::Secrets
                } else if outcome.report.artifact_count > 0 {
                    CheckDetail::Artifacts
                } else {
                    CheckDetail::Filters
                };
                self.outcome = Some(outcome);
                self.error = None;
            }
            Some(Err(message)) => {
                self.job = None;
                self.run_started = None;
                self.error = Some(message);
            }
            None => ctx.request_repaint_after(CheckJob::poll_interval()),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let available = ui.available_size();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.allocate_ui_with_layout(
                Vec2::new(316.0, available.y),
                Layout::top_down(Align::Min),
                |ui| self.show_config(ui, ctx),
            );
            let right_width = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(right_width, available.y),
                Layout::top_down(Align::Min),
                |ui| self.show_results(ui, ctx),
            );
        });
    }

    fn show_config(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let running = self.job.is_some();
        let dragging = !ctx.input(|input| input.raw.hovered_files.is_empty());
        let root_trimmed = self.root_input.trim().to_string();
        let root_check = validate_root(&root_trimmed);
        let root_name = (!root_trimmed.is_empty()).then(|| folder_label(&root_trimmed));
        let size_check = packreap::cli::parse_size_arg(&self.max_file_size_input);
        let mut action = ConfigAction::None;

        widgets::card_fill(ui, |ui| {
            let footer_h = if running { 88.0 } else { 54.0 };
            let scroll_h = (ui.available_height() - footer_h).max(140.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), scroll_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ScrollArea::vertical()
                        .id_salt("check-config-scroll")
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
                            widgets::section_label(ui, "MAX FILE SIZE");
                            widgets::text_field(ui, &mut self.max_file_size_input, "1MB", false);
                            if let Err(message) = &size_check {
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

                            ui.add_space(8.0);
                            widgets::caption(
                                ui,
                                "Read-only audit. Secret values are reported by rule and line, never displayed.",
                                theme::MUTED,
                            );
                            ui.add_space(4.0);
                        });
                },
            );

            ui.add_space(8.0);
            let label = if running { "Auditing..." } else { "Run check" };
            if widgets::primary_button(ui, label, !running) {
                action = ConfigAction::Run;
            }
            if running {
                widgets::caption(
                    ui,
                    "Running in the background; this window stays responsive.",
                    theme::MUTED,
                );
            }
        });

        match action {
            ConfigAction::Browse => {
                let mut dialog = rfd::FileDialog::new().set_title("Choose a folder to audit");
                if let Ok(root) = &root_check {
                    dialog = dialog.set_directory(root);
                } else if let Ok(current) = std::env::current_dir() {
                    dialog = dialog.set_directory(current);
                }
                if let Some(dir) = dialog.pick_folder() {
                    self.root_input = display_path(&dir);
                    self.error = None;
                }
            }
            ConfigAction::Run => self.start_run(ctx),
            ConfigAction::None => {}
        }
    }

    fn start_run(&mut self, ctx: &egui::Context) {
        self.error = None;
        let root = match validate_root(self.root_input.trim()) {
            Ok(root) => root,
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
        let request = CheckRequest {
            root,
            options: CheckOptions {
                max_file_bytes,
                include: parse_globs(&self.include_input),
                exclude: parse_globs(&self.exclude_input),
            },
        };
        match CheckJob::spawn(ctx, request) {
            Ok(job) => {
                self.job = Some(job);
                self.run_started = Some(Instant::now());
                self.outcome = None;
            }
            Err(message) => self.error = Some(message),
        }
    }

    fn show_results(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 10.0;

        if self.job.is_some() {
            self.show_running(ui, ctx);
            return;
        }

        if self.outcome.is_none() {
            if let Some(message) = &self.error {
                widgets::banner(ui, Tone::Error, "Check failed", message);
            }
            self.show_empty(ui);
            return;
        }

        let mut next_detail = self.detail;
        {
            let outcome = self.outcome.as_ref().expect("outcome checked above");
            if let Some(message) = &self.error {
                widgets::banner(ui, Tone::Error, "Check failed", message);
            }

            let report = &outcome.report;
            ui.horizontal(|ui| {
                let folder = folder_label(&display_path(&outcome.root));
                let meta = format!(
                    "{}  |  {}  |  {} files",
                    widgets::elide(&folder, 24),
                    widgets::elapsed_label(outcome.elapsed.as_secs_f64()),
                    widgets::group_digits(report.files_scanned)
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(Label::new(widgets::bold("Audit report", 17.0, theme::TEXT)));
                    ui.add(Label::new(widgets::regular(
                        widgets::elide(&meta, 52),
                        11.5,
                        theme::MUTED,
                    )));
                });
            });

            status_banner(ui, report);
            summary_cards(ui, report);

            widgets::card_fill(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(286.0, 36.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            widgets::segmented(
                                ui,
                                "check-detail",
                                &mut next_detail,
                                &[
                                    (CheckDetail::Secrets, "Secrets"),
                                    (CheckDetail::Artifacts, "Artifacts"),
                                    (CheckDetail::Filters, "Filters"),
                                ],
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let summary = match next_detail {
                            CheckDetail::Secrets => {
                                format!("{} finding(s)", report.secret_count)
                            }
                            CheckDetail::Artifacts => {
                                format!("{} reclaimable", report.artifact_bytes_human)
                            }
                            CheckDetail::Filters => {
                                format!("{} scanned", widgets::group_digits(report.files_scanned))
                            }
                        };
                        ui.add(Label::new(widgets::regular(summary, 11.0, theme::MUTED)));
                    });
                });

                match next_detail {
                    CheckDetail::Secrets => secrets_view(ui, report),
                    CheckDetail::Artifacts => artifacts_view(ui, report),
                    CheckDetail::Filters => filters_view(ui, report),
                }
            });
        }
        self.detail = next_detail;
    }

    fn show_running(&self, ui: &mut Ui, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_millis(50));
        let elapsed = self
            .run_started
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let folder = folder_label(&self.root_input);
        widgets::card_fill(ui, |ui| {
            let height = ui.available_height();
            ui.vertical_centered(|ui| {
                ui.add_space((height * 0.2).clamp(30.0, 120.0));
                ui.add(egui::Spinner::new().size(30.0).color(theme::ACCENT));
                ui.add_space(10.0);
                ui.add(Label::new(widgets::bold(
                    "Auditing repository...",
                    19.0,
                    theme::TEXT,
                )));
                ui.add(Label::new(widgets::regular(
                    format!(
                        "Scanning sources, secrets, and artifacts in {}",
                        widgets::elide(&folder, 30)
                    ),
                    12.5,
                    theme::MUTED,
                )));
                ui.add_space(26.0);
                widgets::indeterminate_bar(ui, 240.0);
                ui.add_space(8.0);
                ui.add(Label::new(widgets::regular(
                    format!(
                        "{} elapsed  |  running in the background",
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
                widgets::icon_badge(ui, 76.0, widgets::NavIcon::Check);
                ui.add_space(14.0);
                ui.add(Label::new(widgets::bold(
                    "Pre-flight before sharing",
                    20.0,
                    theme::TEXT,
                )));
                ui.add_space(2.0);
                ui.add(Label::new(widgets::regular(
                    "Run a read-only audit for leaked secrets, build artifacts, and oversized files.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add(Label::new(widgets::regular(
                    "Findings show file paths, rules, and line numbers without revealing values.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::chip(ui, "Secret scan", theme::ERROR, theme::ERROR_SOFT);
                    widgets::chip(ui, "Artifact audit", theme::WARN, theme::WARN_SOFT);
                    widgets::chip(ui, "Read-only", theme::SUCCESS, theme::SUCCESS_SOFT);
                });
            });
        });
    }
}

fn status_banner(ui: &mut Ui, report: &CheckReport) {
    match report.status {
        CheckStatus::Ready => widgets::banner(
            ui,
            Tone::Success,
            "Ready to share",
            "No secrets, build artifacts, or oversized files were found.",
        ),
        CheckStatus::Review => {
            let mut parts: Vec<String> = Vec::new();
            if report.artifact_count > 0 {
                parts.push(format!(
                    "{} build artifact(s) ({} reclaimable) found.",
                    report.artifact_count, report.artifact_bytes_human
                ));
            }
            if report.skipped_oversized > 0 {
                parts.push(format!(
                    "{} file(s) exceeded the max file size.",
                    report.skipped_oversized
                ));
            }
            let message = if parts.is_empty() {
                "Review the check warnings before sharing this repository.".to_string()
            } else {
                parts.join(" ")
            };
            widgets::banner(ui, Tone::Warn, "Review before sharing", &message);
        }
        CheckStatus::Blocked => {
            let message = format!(
                "{} secret-like value(s) in {} file(s). Redact or remove them before sharing.",
                report.secret_count,
                report.secret_files.len()
            );
            widgets::banner(ui, Tone::Error, "Secrets detected", &message);
        }
    }
}

fn summary_cards(ui: &mut Ui, report: &CheckReport) {
    let skipped = report.skipped_binary
        + report.skipped_lockfile
        + report.skipped_minified
        + report.skipped_oversized
        + report.skipped_excluded
        + report.skipped_unreadable;
    let secrets = if report.secret_count == 0 {
        StatCard {
            label: "Secrets",
            value: "0".to_string(),
            sub: "none detected".to_string(),
            value_color: theme::SUCCESS,
            progress: None,
        }
    } else {
        StatCard {
            label: "Secrets",
            value: widgets::group_digits(report.secret_count),
            sub: report.secret_types.join(", "),
            value_color: theme::ERROR,
            progress: None,
        }
    };
    let cards = [
        StatCard {
            label: "Files scanned",
            value: widgets::group_digits(report.files_scanned),
            sub: format!(
                "{}  |  ~{} tokens",
                humansize::format_size(report.input_bytes, humansize::DECIMAL),
                widgets::group_digits(report.input_tokens)
            ),
            value_color: theme::TEXT,
            progress: None,
        },
        secrets,
        StatCard {
            label: "Artifacts",
            value: widgets::group_digits(report.artifact_count),
            sub: if report.artifact_count == 0 {
                "none found".to_string()
            } else {
                format!("{} reclaimable", report.artifact_bytes_human)
            },
            value_color: if report.artifact_count > 0 {
                theme::WARN
            } else {
                theme::MUTED
            },
            progress: None,
        },
        StatCard {
            label: "Skipped files",
            value: widgets::group_digits(skipped),
            sub: format!(
                "{} oversized  |  {} binary",
                report.skipped_oversized, report.skipped_binary
            ),
            value_color: if report.skipped_oversized > 0 {
                theme::WARN
            } else {
                theme::TEXT
            },
            progress: None,
        },
    ];

    let gap = 10.0;
    let total_width = ui.available_width();
    let per_row = if total_width >= 500.0 { 4 } else { 2 };
    let card_width = ((total_width - gap * (per_row as f32 - 1.0)) / per_row as f32).max(90.0);
    for chunk in cards.chunks(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for card in chunk {
                widgets::stat_card(ui, card_width, 104.0, card);
            }
        });
    }
}

fn secrets_view(ui: &mut Ui, report: &CheckReport) {
    if report.secret_files.is_empty() {
        centered_note(
            ui,
            "No secrets detected",
            "The redactor rules did not match any source files.",
            theme::SUCCESS,
        );
        return;
    }

    let rows: Vec<(&str, &SecretLocation)> = report
        .secret_files
        .iter()
        .flat_map(|file| file.hits.iter().map(move |hit| (file.path.as_str(), hit)))
        .collect();
    let table_height = (ui.available_height() - 4.0).max(120.0);
    TableBuilder::new(ui)
        .id_salt("check-secrets-table")
        .striped(true)
        .resizable(false)
        .cell_layout(Layout::left_to_right(Align::Center))
        .cell_margin(Margin::symmetric(8, 3))
        .column(Column::remainder().clip(true))
        .column(Column::exact(64.0))
        .column(Column::exact(188.0))
        .min_scrolled_height(table_height)
        .max_scroll_height(table_height)
        .auto_shrink([false, false])
        .header(26.0, |mut header| {
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("FILE", 10.0, theme::MUTED)));
            });
            header.col(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(Label::new(widgets::regular("LINE", 10.0, theme::MUTED)));
                });
            });
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("RULE", 10.0, theme::MUTED)));
            });
        })
        .body(|body| {
            body.rows(24.0, rows.len(), |mut row| {
                let (path, hit) = rows[row.index()];
                row.col(|ui| {
                    ui.add(
                        Label::new(widgets::regular(path.to_string(), 12.5, theme::TEXT))
                            .truncate()
                            .show_tooltip_when_elided(true),
                    );
                });
                row.col(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(Label::new(widgets::bold(
                            hit.line.to_string(),
                            12.0,
                            theme::TEXT,
                        )));
                    });
                });
                row.col(|ui| {
                    widgets::chip(ui, &hit.rule, theme::ERROR, theme::ERROR_SOFT);
                });
            });
        });
}

fn artifacts_view(ui: &mut Ui, report: &CheckReport) {
    if report.artifacts.is_empty() {
        centered_note(
            ui,
            "No build artifacts found",
            "Nothing for the Clean tab to reclaim in this audit.",
            theme::SUCCESS,
        );
        return;
    }

    let table_height = (ui.available_height() - 4.0).max(120.0);
    TableBuilder::new(ui)
        .id_salt("check-artifacts-table")
        .striped(true)
        .resizable(false)
        .cell_layout(Layout::left_to_right(Align::Center))
        .cell_margin(Margin::symmetric(8, 3))
        .column(Column::remainder().clip(true))
        .column(Column::exact(84.0))
        .column(Column::exact(88.0))
        .min_scrolled_height(table_height)
        .max_scroll_height(table_height)
        .auto_shrink([false, false])
        .header(26.0, |mut header| {
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("PATH", 10.0, theme::MUTED)));
            });
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("KIND", 10.0, theme::MUTED)));
            });
            header.col(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(Label::new(widgets::regular("SIZE", 10.0, theme::MUTED)));
                });
            });
        })
        .body(|body| {
            body.rows(24.0, report.artifacts.len(), |mut row| {
                let artifact = &report.artifacts[row.index()];
                row.col(|ui| {
                    ui.add(
                        Label::new(widgets::regular(artifact.path.clone(), 12.5, theme::TEXT))
                            .truncate()
                            .show_tooltip_when_elided(true),
                    );
                });
                row.col(|ui| {
                    ui.add(Label::new(widgets::regular(
                        artifact.kind.clone(),
                        12.0,
                        theme::MUTED,
                    )));
                });
                row.col(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(Label::new(widgets::bold(
                            artifact.size_human.clone(),
                            12.0,
                            theme::TEXT,
                        )));
                    });
                });
            });
        });
}

fn filters_view(ui: &mut Ui, report: &CheckReport) {
    let scroll_height = (ui.available_height() - 4.0).max(120.0);
    ScrollArea::vertical()
        .id_salt("check-filters-scroll")
        .auto_shrink([false, false])
        .max_height(scroll_height)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            stat_section(ui, "AUDIT");
            stat_row(ui, "Source folder", &report.root, theme::TEXT);
            stat_row(
                ui,
                "Elapsed",
                &format!("{:.2} ms", report.duration_ms),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Files scanned",
                &widgets::group_digits(report.files_scanned),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Input size",
                &humansize::format_size(report.input_bytes, humansize::DECIMAL),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Estimated tokens",
                &widgets::group_digits(report.input_tokens),
                theme::TEXT,
            );

            stat_section(ui, "SCAN FILTERS");
            stat_row(
                ui,
                "Skipped binary",
                &widgets::group_digits(report.skipped_binary),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Skipped lockfiles",
                &widgets::group_digits(report.skipped_lockfile),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Skipped minified",
                &widgets::group_digits(report.skipped_minified),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Skipped oversized",
                &widgets::group_digits(report.skipped_oversized),
                if report.skipped_oversized > 0 {
                    theme::WARN
                } else {
                    theme::TEXT
                },
            );
            stat_row(
                ui,
                "Skipped excluded",
                &widgets::group_digits(report.skipped_excluded),
                theme::TEXT,
            );
            stat_row(
                ui,
                "Skipped unreadable",
                &widgets::group_digits(report.skipped_unreadable),
                theme::TEXT,
            );
        });
}

fn centered_note(ui: &mut Ui, title: &str, body: &str, tone: Color32) {
    let height = ui.available_height();
    ui.vertical_centered(|ui| {
        ui.add_space((height * 0.14).clamp(18.0, 72.0));
        widgets::icon_badge(ui, 58.0, widgets::NavIcon::Check);
        ui.add_space(8.0);
        ui.add(Label::new(widgets::bold(title, 17.0, tone)));
        ui.add_space(2.0);
        ui.add(Label::new(widgets::regular(body, 12.5, theme::MUTED)));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn run_job(root: PathBuf, options: CheckOptions) -> CheckOutcome {
        let ctx = egui::Context::default();
        let job = CheckJob::spawn(&ctx, CheckRequest { root, options }).expect("spawn check job");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match job.poll() {
                Some(result) => return result.expect("check succeeds"),
                None => {
                    assert!(Instant::now() < deadline, "check worker timed out");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    #[test]
    fn background_job_reports_blocked_without_leaking_values() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().canonicalize().expect("canonical root");
        std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"x\"\n").expect("manifest");
        std::fs::create_dir_all(root.join("src")).expect("src dir");
        let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
        std::fs::write(
            root.join("src/main.rs"),
            format!("fn main() {{\n    let _ = \"{secret}\";\n}}\n"),
        )
        .expect("source");
        std::fs::create_dir_all(root.join("target/debug")).expect("target dir");
        std::fs::write(root.join("target/debug/blob"), "artifact").expect("artifact");

        let outcome = run_job(root, CheckOptions::default());
        assert_eq!(outcome.report.status, CheckStatus::Blocked);
        assert_eq!(outcome.report.secret_count, 1);
        assert_eq!(outcome.report.artifact_count, 1);
        assert_eq!(outcome.report.secret_files[0].hits[0].line, 2);
        let debug = format!("{:?}", outcome.report);
        assert!(!debug.contains(secret), "secret value must not be retained");
    }

    #[test]
    fn background_job_honors_exclude_globs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().canonicalize().expect("canonical root");
        std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"x\"\n").expect("manifest");
        std::fs::create_dir_all(root.join("src")).expect("src dir");
        std::fs::write(
            root.join("src/main.rs"),
            "fn main() {\n    let _ = \"sk-abcdefghijklmnopqrstuvwxyz012345\";\n}\n",
        )
        .expect("source");

        let outcome = run_job(
            root,
            CheckOptions {
                exclude: vec!["src/**".to_string()],
                ..CheckOptions::default()
            },
        );
        assert_eq!(outcome.report.status, CheckStatus::Ready);
        assert_eq!(outcome.report.secret_count, 0);
        assert_eq!(outcome.report.files_scanned, 1);
    }
}

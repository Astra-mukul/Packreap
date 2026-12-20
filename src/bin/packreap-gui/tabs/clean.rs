use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Label, Layout, Margin, ScrollArea, Ui, Vec2};
use egui_extras::{Column, TableBuilder};
use packreap::cleaner::CleanOptions;
use packreap::paths::display_path;

use crate::jobs::{CleanJob, CleanOutcome, CleanRequest};
use crate::theme;
use crate::widgets::{self, StatCard, Tone};

use super::{dropped_directory, folder_label, initial_root_input, parse_globs, validate_root};

enum ConfigAction {
    None,
    Browse,
    Run,
}

pub struct CleanTab {
    root_input: String,
    min_age_input: String,
    dry_run: bool,
    permanent: bool,
    exclude_input: String,
    job: Option<CleanJob>,
    run_started: Option<Instant>,
    outcome: Option<CleanOutcome>,
    error: Option<String>,
}

impl CleanTab {
    pub fn new() -> Self {
        Self {
            root_input: initial_root_input(),
            min_age_input: String::new(),
            dry_run: true,
            permanent: false,
            exclude_input: String::new(),
            job: None,
            run_started: None,
            outcome: None,
            error: None,
        }
    }

    /// Accept folders dropped anywhere on the window while this tab is active.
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
                self.outcome = Some(outcome);
                self.error = None;
            }
            Some(Err(message)) => {
                self.job = None;
                self.run_started = None;
                self.error = Some(message);
            }
            None => ctx.request_repaint_after(CleanJob::poll_interval()),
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
        let root_name = folder_label(&root_trimmed);
        let root_name = (!root_trimmed.is_empty()).then_some(root_name);
        let min_age_check = parse_min_age(&self.min_age_input);
        let mut action = ConfigAction::None;

        widgets::card_fill(ui, |ui| {
            let footer_h = if running { 88.0 } else { 54.0 };
            let scroll_h = (ui.available_height() - footer_h).max(140.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), scroll_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ScrollArea::vertical()
                        .id_salt("clean-config-scroll")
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
                            widgets::section_label(ui, "CLEANUP MODE");
                            widgets::toggle(
                                ui,
                                "Preview only (dry run)",
                                "Scan and report without deleting anything",
                                &mut self.dry_run,
                            );
                            widgets::toggle(
                                ui,
                                "Permanently delete",
                                "Skip the OS Trash when dry run is off",
                                &mut self.permanent,
                            );
                            if !self.dry_run && self.permanent {
                                widgets::caption(
                                    ui,
                                    "Permanent deletion cannot be recovered.",
                                    theme::ERROR,
                                );
                            } else if !self.dry_run {
                                widgets::caption(
                                    ui,
                                    "Artifacts are moved to the operating system Trash.",
                                    theme::MUTED,
                                );
                            } else {
                                widgets::caption(
                                    ui,
                                    "Nothing on disk will be changed in dry-run mode.",
                                    theme::MUTED,
                                );
                            }

                            ui.add_space(8.0);
                            widgets::section_label(ui, "MIN AGE (DAYS)");
                            widgets::text_field(
                                ui,
                                &mut self.min_age_input,
                                "Optional, e.g. 30",
                                false,
                            );
                            match &min_age_check {
                                Ok(Some(days)) => widgets::caption(
                                    ui,
                                    &format!(
                                        "Only artifacts untouched for at least {days} day(s)."
                                    ),
                                    theme::MUTED,
                                ),
                                Ok(None) => widgets::caption(
                                    ui,
                                    "Leave blank to consider artifacts of any age.",
                                    theme::MUTED,
                                ),
                                Err(message) => widgets::caption(ui, message, theme::ERROR),
                            }

                            ui.add_space(8.0);
                            widgets::section_label(ui, "EXCLUDE DIRS");
                            widgets::text_field(
                                ui,
                                &mut self.exclude_input,
                                "e.g. dist, build*, **/fixtures/dist",
                                true,
                            );
                            widgets::caption(
                                ui,
                                "Comma or newline separated names or globs to protect.",
                                theme::MUTED,
                            );
                            ui.add_space(4.0);
                        });
                },
            );

            ui.add_space(8.0);
            let label = if running {
                "Scanning artifacts..."
            } else if self.dry_run {
                "Preview cleanup"
            } else if self.permanent {
                "Permanently delete"
            } else {
                "Clean to Trash"
            };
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
                let mut dialog = rfd::FileDialog::new().set_title("Choose a folder to clean");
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
        let min_age_days = match parse_min_age(&self.min_age_input) {
            Ok(days) => days,
            Err(message) => {
                self.error = Some(message);
                return;
            }
        };
        let request = CleanRequest {
            root,
            options: CleanOptions {
                min_age_days,
                dry_run: self.dry_run,
                permanent: self.permanent,
                exclude_dirs: parse_globs(&self.exclude_input),
            },
        };
        match CleanJob::spawn(ctx, request) {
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
                widgets::banner(ui, Tone::Error, "Clean failed", message);
            }
            self.show_empty(ui);
            return;
        }

        let outcome = self.outcome.as_ref().expect("outcome checked above");
        if let Some(message) = &self.error {
            widgets::banner(ui, Tone::Error, "Clean failed", message);
        }

        ui.horizontal(|ui| {
            let folder = folder_label(&display_path(&outcome.root));
            let meta = format!(
                "{}  |  {}  |  {} artifact(s)",
                widgets::elide(&folder, 24),
                widgets::elapsed_label(outcome.elapsed.as_secs_f64()),
                widgets::group_digits(outcome.result.artifacts.len())
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(Label::new(widgets::bold(
                    "Cleanup result",
                    17.0,
                    theme::TEXT,
                )));
                ui.add(Label::new(widgets::regular(
                    widgets::elide(&meta, 52),
                    11.5,
                    theme::MUTED,
                )));
            });
        });

        summary_cards(ui, outcome);

        if !outcome.result.errors.is_empty() {
            let mut preview = outcome
                .result
                .errors
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            if outcome.result.errors.len() > 3 {
                preview.push_str(&format!(
                    "; +{} more error(s)",
                    outcome.result.errors.len() - 3
                ));
            }
            widgets::banner(ui, Tone::Error, "Some artifacts were skipped", &preview);
        }

        widgets::card_fill(ui, |ui| {
            if outcome.result.artifacts.is_empty() {
                let height = ui.available_height();
                ui.vertical_centered(|ui| {
                    ui.add_space((height * 0.16).clamp(20.0, 80.0));
                    widgets::icon_badge(ui, 64.0, widgets::NavIcon::Clean);
                    ui.add_space(10.0);
                    ui.add(Label::new(widgets::bold(
                        "No artifacts matched",
                        18.0,
                        theme::TEXT,
                    )));
                    ui.add_space(2.0);
                    ui.add(Label::new(widgets::regular(
                        "Try clearing the min-age filter or relaxing exclude globs.",
                        12.5,
                        theme::MUTED,
                    )));
                });
            } else {
                artifacts_table(ui, outcome);
            }
        });
    }

    fn show_running(&self, ui: &mut Ui, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_millis(50));
        let elapsed = self
            .run_started
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let folder = folder_label(&self.root_input);
        let action = if self.dry_run {
            "Scanning build artifacts"
        } else if self.permanent {
            "Permanently removing build artifacts"
        } else {
            "Moving build artifacts to Trash"
        };
        widgets::card_fill(ui, |ui| {
            let height = ui.available_height();
            ui.vertical_centered(|ui| {
                ui.add_space((height * 0.2).clamp(30.0, 120.0));
                ui.add(egui::Spinner::new().size(30.0).color(theme::ACCENT));
                ui.add_space(10.0);
                ui.add(Label::new(widgets::bold(action, 19.0, theme::TEXT)));
                ui.add(Label::new(widgets::regular(
                    format!("Working on {}", widgets::elide(&folder, 34)),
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
                widgets::icon_badge(ui, 76.0, widgets::NavIcon::Clean);
                ui.add_space(14.0);
                ui.add(Label::new(widgets::bold(
                    "Reclaim disk space safely",
                    20.0,
                    theme::TEXT,
                )));
                ui.add_space(2.0);
                ui.add(Label::new(widgets::regular(
                    "Choose a folder, then preview or clean cross-language build artifacts.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add(Label::new(widgets::regular(
                    "Dry-run is on by default; real cleanup moves items to the OS Trash.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::chip(ui, "Dry-run preview", theme::ACCENT, theme::ACCENT_SOFT);
                    widgets::chip(ui, "Trash by default", theme::SUCCESS, theme::SUCCESS_SOFT);
                    widgets::chip(ui, "Age & glob filters", theme::ACCENT, theme::ACCENT_SOFT);
                });
            });
        });
    }
}

fn summary_cards(ui: &mut Ui, outcome: &CleanOutcome) {
    let result = &outcome.result;
    let mode_value = if outcome.dry_run {
        "Dry run"
    } else if outcome.permanent {
        "Permanent"
    } else {
        "Trash"
    };
    let mode_sub = if outcome.dry_run {
        "nothing changed"
    } else if outcome.permanent {
        "cannot be undone"
    } else {
        "recoverable from Trash"
    };
    let mode_color = if !outcome.dry_run && outcome.permanent {
        theme::ERROR
    } else if outcome.dry_run {
        theme::ACCENT
    } else {
        theme::SUCCESS
    };
    let freed_label = if outcome.dry_run {
        "Reclaimable"
    } else {
        "Reclaimed"
    };
    let freed_sub = if outcome.dry_run {
        "preview only".to_string()
    } else if outcome.permanent {
        "permanently removed".to_string()
    } else {
        "moved to Trash".to_string()
    };
    let kinds = kind_summary(result);
    let errors = result.errors.len();

    let cards = [
        StatCard {
            label: freed_label,
            value: result.total_freed_human.clone(),
            sub: freed_sub,
            value_color: if result.total_freed_bytes > 0 {
                theme::ACCENT
            } else {
                theme::MUTED
            },
            progress: None,
        },
        StatCard {
            label: "Artifacts",
            value: widgets::group_digits(result.artifacts.len()),
            sub: kinds,
            value_color: if result.artifacts.is_empty() {
                theme::MUTED
            } else {
                theme::TEXT
            },
            progress: None,
        },
        StatCard {
            label: "Errors",
            value: widgets::group_digits(errors),
            sub: if errors == 0 {
                "none".to_string()
            } else {
                "see details below".to_string()
            },
            value_color: if errors > 0 {
                theme::ERROR
            } else {
                theme::MUTED
            },
            progress: None,
        },
        StatCard {
            label: "Mode",
            value: mode_value.to_string(),
            sub: mode_sub.to_string(),
            value_color: mode_color,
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

fn kind_summary(result: &packreap::cleaner::CleanResult) -> String {
    if result.artifacts.is_empty() {
        return "none found".to_string();
    }
    let mut unique: Vec<String> = Vec::new();
    for artifact in &result.artifacts {
        if !unique.contains(&artifact.kind) {
            unique.push(artifact.kind.clone());
        }
    }
    if unique.len() > 3 {
        let extra = unique.len() - 3;
        format!("{}, +{} more", unique[..3].join(", "), extra)
    } else {
        unique.join(", ")
    }
}

fn artifacts_table(ui: &mut Ui, outcome: &CleanOutcome) {
    let table_height = (ui.available_height() - 4.0).max(120.0);
    TableBuilder::new(ui)
        .id_salt("clean-artifacts-table")
        .striped(true)
        .resizable(false)
        .cell_layout(Layout::left_to_right(Align::Center))
        .cell_margin(Margin::symmetric(8, 3))
        .column(Column::remainder().clip(true))
        .column(Column::exact(84.0))
        .column(Column::exact(84.0))
        .column(Column::exact(108.0))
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
            header.col(|ui| {
                ui.add(Label::new(widgets::regular("STATUS", 10.0, theme::MUTED)));
            });
        })
        .body(|body| {
            body.rows(24.0, outcome.result.artifacts.len(), |mut row| {
                let artifact = &outcome.result.artifacts[row.index()];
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
                row.col(|ui| {
                    if artifact.status == "deleted" {
                        widgets::chip(ui, "deleted", theme::SUCCESS, theme::SUCCESS_SOFT);
                    } else if outcome.dry_run {
                        widgets::chip(ui, "would delete", theme::WARN, theme::WARN_SOFT);
                    } else {
                        widgets::chip(ui, &artifact.status, theme::MUTED, theme::SURFACE_SOFT);
                    }
                });
            });
        });
}

fn parse_min_age(input: &str) -> Result<Option<u64>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let days: u64 = trimmed
        .parse()
        .map_err(|_| "Min age must be a whole number of days.".to_string())?;
    Ok(Some(days))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_age_accepts_blank_and_whole_days() {
        assert_eq!(parse_min_age(""), Ok(None));
        assert_eq!(parse_min_age("  30 "), Ok(Some(30)));
        assert_eq!(parse_min_age("0"), Ok(Some(0)));
        assert!(parse_min_age("-1").is_err());
        assert!(parse_min_age("7d").is_err());
    }

    #[test]
    fn background_job_previews_artifacts_without_deleting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().canonicalize().expect("canonical root");
        std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"x\"\n").expect("write manifest");
        std::fs::create_dir_all(root.join("target/debug")).expect("create target");
        std::fs::write(root.join("target/debug/blob"), vec![b'x'; 4096]).expect("write blob");

        let request = CleanRequest {
            root: root.clone(),
            options: CleanOptions {
                dry_run: true,
                ..CleanOptions::default()
            },
        };
        let ctx = egui::Context::default();
        let job = CleanJob::spawn(&ctx, request).expect("spawn clean worker");
        let deadline = Instant::now() + Duration::from_secs(10);
        let outcome = loop {
            match job.poll() {
                Some(result) => break result.expect("clean succeeds"),
                None => {
                    assert!(Instant::now() < deadline, "clean worker timed out");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        };
        assert!(outcome.dry_run);
        assert_eq!(outcome.result.artifacts.len(), 1);
        assert_eq!(outcome.result.artifacts[0].status, "would_delete");
        assert!(outcome.result.total_freed_bytes >= 4096);
        assert!(root.join("target").exists());
    }
}

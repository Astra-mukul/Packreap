use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Label, Layout, ScrollArea, Ui, Vec2};
use packreap::paths::display_path;
use packreap_graph_core::SymbolKind;
use packreap_graph_daemon::DaemonStatus;
use packreap_graph_mcp::BridgeBackend;
use serde_json::Value;

use crate::jobs::{GraphJob, GraphOperation, GraphOutcome, GraphRequest};
use crate::theme;
use crate::widgets::{self, StatCard, Tone};

use super::{dropped_directory, folder_label, initial_root_input, validate_root};

#[derive(Clone, Copy, PartialEq, Eq)]
enum GraphView {
    Status,
    Search,
    Context,
    Skeleton,
    Impact,
    Files,
}

impl GraphView {
    const ALL: [GraphView; 6] = [
        GraphView::Status,
        GraphView::Search,
        GraphView::Context,
        GraphView::Skeleton,
        GraphView::Impact,
        GraphView::Files,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Search => "Search",
            Self::Context => "Context",
            Self::Skeleton => "Skeleton",
            Self::Impact => "Impact",
            Self::Files => "Files",
        }
    }

    fn action_label(self) -> &'static str {
        match self {
            Self::Status => "Refresh status",
            Self::Search => "Search symbols",
            Self::Context => "Assemble context",
            Self::Skeleton => "Show skeleton",
            Self::Impact => "Analyze impact",
            Self::Files => "List files",
        }
    }
}

enum ConfigAction {
    None,
    Browse,
    Run,
    Index,
    Shutdown,
    CopyMcp,
}

pub struct GraphTab {
    root_input: String,
    view: GraphView,
    query_input: String,
    kind_filter: Option<SymbolKind>,
    limit_input: String,
    symbol_input: String,
    file_hint_input: String,
    depth: usize,
    path_input: String,
    backend: Option<(PathBuf, Arc<BridgeBackend>)>,
    job: Option<GraphJob>,
    run_started: Option<Instant>,
    running_title: String,
    outcome: Option<GraphOutcome>,
    error: Option<String>,
    mcp_notice: Option<String>,
    copy_notice: Option<String>,
}

impl GraphTab {
    pub fn new() -> Self {
        Self {
            root_input: initial_root_input(),
            view: GraphView::Status,
            query_input: String::new(),
            kind_filter: None,
            limit_input: "20".to_string(),
            symbol_input: String::new(),
            file_hint_input: String::new(),
            depth: 1,
            path_input: String::new(),
            backend: None,
            job: None,
            run_started: None,
            running_title: String::new(),
            outcome: None,
            error: None,
            mcp_notice: None,
            copy_notice: None,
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
                self.outcome = Some(outcome);
                self.error = None;
                self.copy_notice = None;
            }
            Some(Err(message)) => {
                self.job = None;
                self.run_started = None;
                self.error = Some(message);
            }
            None => ctx.request_repaint_after(GraphJob::poll_interval()),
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
        let limit_check = parse_limit(&self.limit_input);
        let mut action = ConfigAction::None;

        widgets::card_fill(ui, |ui| {
            let footer_h = if running { 112.0 } else { 96.0 };
            let scroll_h = (ui.available_height() - footer_h).max(160.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), scroll_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ScrollArea::vertical()
                        .id_salt("graph-config-scroll")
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
                            widgets::section_label(ui, "GRAPH VIEW");
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                for view in GraphView::ALL {
                                    if widgets::mini_chip(ui, view.label(), self.view == view) {
                                        self.view = view;
                                        if view == GraphView::Impact && self.depth == 0 {
                                            self.depth = 1;
                                        }
                                        self.error = None;
                                    }
                                }
                            });
                            ui.add_space(4.0);

                            match self.view {
                                GraphView::Status => {
                                    widgets::caption(
                                        ui,
                                        "Daemon health, hot-cache counters, and graph statistics. Starts a local index if no daemon is running.",
                                        theme::MUTED,
                                    );
                                }
                                GraphView::Search => {
                                    widgets::section_label(ui, "SYMBOL QUERY");
                                    widgets::text_field(
                                        ui,
                                        &mut self.query_input,
                                        "e.g. greet (blank lists all)",
                                        false,
                                    );
                                    ui.add_space(4.0);
                                    widgets::section_label(ui, "KIND FILTER");
                                    let options = [
                                        (None, "Any"),
                                        (Some(SymbolKind::Function), "Function"),
                                        (Some(SymbolKind::Struct), "Struct"),
                                        (Some(SymbolKind::Class), "Class"),
                                        (Some(SymbolKind::Interface), "Interface"),
                                        (Some(SymbolKind::Method), "Method"),
                                        (Some(SymbolKind::Constant), "Constant"),
                                    ];
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                        for (kind, label) in options {
                                            if widgets::mini_chip(
                                                ui,
                                                label,
                                                self.kind_filter == kind,
                                            ) {
                                                self.kind_filter = kind;
                                            }
                                        }
                                    });
                                    ui.add_space(4.0);
                                    widgets::section_label(ui, "RESULT LIMIT");
                                    widgets::text_field(
                                        ui,
                                        &mut self.limit_input,
                                        "1-100 (default 20)",
                                        false,
                                    );
                                    if let Err(message) = &limit_check {
                                        widgets::caption(ui, message, theme::ERROR);
                                    } else {
                                        widgets::caption(
                                            ui,
                                            "Searches names, qualified names, signatures, and docs.",
                                            theme::MUTED,
                                        );
                                    }
                                }
                                GraphView::Context => {
                                    widgets::section_label(ui, "SYMBOL");
                                    widgets::text_field(
                                        ui,
                                        &mut self.symbol_input,
                                        "Name or qualified name",
                                        false,
                                    );
                                    ui.add_space(2.0);
                                    widgets::section_label(ui, "FILE HINT (OPTIONAL)");
                                    widgets::text_field(
                                        ui,
                                        &mut self.file_hint_input,
                                        "e.g. src/lib.rs",
                                        false,
                                    );
                                    ui.add_space(2.0);
                                    widgets::section_label(ui, "DEPTH");
                                    depth_chips(ui, &mut self.depth, 0..=3);
                                    widgets::caption(
                                        ui,
                                        "0 returns exact source only; up to 3 expands callers and callees.",
                                        theme::MUTED,
                                    );
                                }
                                GraphView::Skeleton => {
                                    widgets::section_label(ui, "FILE PATH");
                                    widgets::text_field(
                                        ui,
                                        &mut self.path_input,
                                        "e.g. src/lib.rs",
                                        false,
                                    );
                                    widgets::caption(
                                        ui,
                                        "Signature-only outline of an indexed file with imports and symbols.",
                                        theme::MUTED,
                                    );
                                }
                                GraphView::Impact => {
                                    widgets::section_label(ui, "SYMBOL");
                                    widgets::text_field(
                                        ui,
                                        &mut self.symbol_input,
                                        "Name or qualified name",
                                        false,
                                    );
                                    ui.add_space(2.0);
                                    widgets::section_label(ui, "FILE HINT (OPTIONAL)");
                                    widgets::text_field(
                                        ui,
                                        &mut self.file_hint_input,
                                        "e.g. src/lib.rs",
                                        false,
                                    );
                                    ui.add_space(2.0);
                                    widgets::section_label(ui, "DEPTH");
                                    depth_chips(ui, &mut self.depth, 1..=3);
                                    widgets::caption(
                                        ui,
                                        "Shows callers, implementors, and importers affected by a change.",
                                        theme::MUTED,
                                    );
                                }
                                GraphView::Files => {
                                    widgets::caption(
                                        ui,
                                        "Lists every indexed source file with language, line count, and token count.",
                                        theme::MUTED,
                                    );
                                }
                            }

                            ui.add_space(10.0);
                            widgets::section_label(ui, "MCP SERVER");
                            widgets::caption(
                                ui,
                                "Expose this graph to AI agents over MCP stdio. Copy the config for your MCP client:",
                                theme::MUTED,
                            );
                            widgets::code_snippet(ui, "packreap mcp --root <folder>");
                            ui.add_space(2.0);
                            if widgets::secondary_button(ui, "Copy MCP config", !running) {
                                action = ConfigAction::CopyMcp;
                            }
                            if let Some(notice) = &self.mcp_notice {
                                widgets::status_line(ui, Tone::Success, notice);
                            }
                            ui.add_space(4.0);
                        });
                },
            );

            ui.add_space(8.0);
            let label = if running {
                "Working..."
            } else {
                self.view.action_label()
            };
            if widgets::primary_button(ui, label, !running) {
                match action {
                    ConfigAction::CopyMcp => {}
                    _ => action = ConfigAction::Run,
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::secondary_button(ui, "Index repository", !running) {
                    action = ConfigAction::Index;
                }
                if widgets::secondary_button(ui, "Stop daemon", !running) {
                    action = ConfigAction::Shutdown;
                }
            });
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
                let mut dialog = rfd::FileDialog::new().set_title("Choose a project folder");
                if let Ok(root) = &root_check {
                    dialog = dialog.set_directory(root);
                } else if let Ok(current) = std::env::current_dir() {
                    dialog = dialog.set_directory(current);
                }
                if let Some(dir) = dialog.pick_folder() {
                    self.root_input = display_path(&dir);
                    self.error = None;
                    self.mcp_notice = None;
                }
            }
            ConfigAction::Run => self.start_view(ctx),
            ConfigAction::Index => self.start_operation(ctx, GraphOperation::IndexAll),
            ConfigAction::Shutdown => self.start_operation(ctx, GraphOperation::Shutdown),
            ConfigAction::CopyMcp => {
                let config = mcp_config_json(&self.root_input);
                ctx.copy_text(config);
                self.mcp_notice = Some("Copied MCP server config to clipboard.".to_string());
                ctx.request_repaint();
            }
            ConfigAction::None => {}
        }
    }

    fn start_view(&mut self, ctx: &egui::Context) {
        let operation = match self.view {
            GraphView::Status => GraphOperation::Status,
            GraphView::Files => GraphOperation::Files,
            GraphView::Search => {
                let limit = match parse_limit(&self.limit_input) {
                    Ok(limit) => limit,
                    Err(message) => {
                        self.error = Some(message);
                        return;
                    }
                };
                GraphOperation::Search {
                    query: self.query_input.trim().to_string(),
                    kind: self.kind_filter,
                    limit,
                }
            }
            GraphView::Context => {
                let symbol = self.symbol_input.trim().to_string();
                if symbol.is_empty() {
                    self.error = Some("Enter a symbol name for context.".to_string());
                    return;
                }
                GraphOperation::Context {
                    symbol,
                    file_hint: optional_text(&self.file_hint_input),
                    depth: self.depth.min(3),
                }
            }
            GraphView::Skeleton => {
                let path = self.path_input.trim().to_string();
                if path.is_empty() {
                    self.error = Some("Enter a project-relative file path.".to_string());
                    return;
                }
                GraphOperation::Skeleton { path }
            }
            GraphView::Impact => {
                let symbol = self.symbol_input.trim().to_string();
                if symbol.is_empty() {
                    self.error = Some("Enter a symbol name for impact analysis.".to_string());
                    return;
                }
                GraphOperation::Impact {
                    symbol,
                    file_hint: optional_text(&self.file_hint_input),
                    depth: self.depth.clamp(1, 3),
                }
            }
        };
        self.start_operation(ctx, operation);
    }

    fn start_operation(&mut self, ctx: &egui::Context, operation: GraphOperation) {
        self.error = None;
        self.copy_notice = None;
        let root = match validate_root(self.root_input.trim()) {
            Ok(root) => root,
            Err(message) => {
                self.error = Some(message);
                return;
            }
        };
        let backend = self.backend_for(&root);
        let title = operation.title().to_string();
        match GraphJob::spawn(ctx, backend, GraphRequest { root, operation }) {
            Ok(job) => {
                self.job = Some(job);
                self.run_started = Some(Instant::now());
                self.running_title = title;
                self.outcome = None;
            }
            Err(message) => self.error = Some(message),
        }
    }

    fn backend_for(&mut self, root: &Path) -> Arc<BridgeBackend> {
        if let Some((cached_root, backend)) = &self.backend {
            if cached_root == root {
                return Arc::clone(backend);
            }
        }
        let backend = Arc::new(BridgeBackend::new(root.to_path_buf(), None, true));
        self.backend = Some((root.to_path_buf(), Arc::clone(&backend)));
        backend
    }

    fn show_results(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = 10.0;

        if self.job.is_some() {
            self.show_running(ui, ctx);
            return;
        }

        if self.outcome.is_none() {
            if let Some(message) = &self.error {
                widgets::banner(ui, Tone::Error, "Graph request failed", message);
            }
            self.show_empty(ui);
            return;
        }

        let mut copy_clicked = false;
        {
            let outcome = self.outcome.as_ref().expect("outcome checked above");
            if let Some(message) = &self.error {
                widgets::banner(ui, Tone::Error, "Graph request failed", message);
            }

            ui.horizontal(|ui| {
                let folder = folder_label(&display_path(&outcome.root));
                let meta = format!(
                    "{}  |  {}",
                    widgets::elide(&folder, 26),
                    widgets::elapsed_label(outcome.elapsed.as_secs_f64())
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(Label::new(widgets::bold(
                        outcome.operation.title(),
                        17.0,
                        theme::TEXT,
                    )));
                    ui.add(Label::new(widgets::regular(
                        widgets::elide(&meta, 52),
                        11.5,
                        theme::MUTED,
                    )));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::secondary_button(ui, "Copy output", true) {
                        copy_clicked = true;
                    }
                });
            });

            match outcome.daemon_running {
                Some(true) => {
                    ui.horizontal(|ui| {
                        widgets::chip(ui, "daemon connected", theme::SUCCESS, theme::SUCCESS_SOFT);
                        if let Some(notice) = &self.copy_notice {
                            widgets::status_line(ui, Tone::Success, notice);
                        }
                    });
                }
                Some(false) => {
                    ui.horizontal(|ui| {
                        widgets::chip(ui, "local index", theme::ACCENT, theme::ACCENT_SOFT);
                        if let Some(notice) = &self.copy_notice {
                            widgets::status_line(ui, Tone::Success, notice);
                        }
                    });
                }
                None => {
                    if let Some(notice) = &self.copy_notice {
                        widgets::status_line(ui, Tone::Success, notice);
                    }
                }
            }

            if outcome.operation == GraphOperation::Status {
                if let Some(value) = &outcome.json {
                    if let Ok(status) = serde_json::from_value::<DaemonStatus>(value.clone()) {
                        status_cards(ui, &status);
                    }
                }
            }

            metadata_chips(ui, outcome);

            widgets::card_fill(ui, |ui| {
                let height = (ui.available_height() - 4.0).max(140.0);
                widgets::code_panel(ui, "graph-output-panel", height, &outcome.text);
            });
        }

        if copy_clicked {
            if let Some(outcome) = &self.outcome {
                ctx.copy_text(outcome.text.clone());
            }
            self.copy_notice = Some("Copied graph output to clipboard.".to_string());
            ctx.request_repaint();
        }
    }

    fn show_running(&self, ui: &mut Ui, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_millis(50));
        let elapsed = self
            .run_started
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let folder = folder_label(&self.root_input);
        let title = if self.running_title.is_empty() {
            "Code graph"
        } else {
            self.running_title.as_str()
        };
        widgets::card_fill(ui, |ui| {
            let height = ui.available_height();
            ui.vertical_centered(|ui| {
                ui.add_space((height * 0.2).clamp(30.0, 120.0));
                ui.add(egui::Spinner::new().size(30.0).color(theme::ACCENT));
                ui.add_space(10.0);
                ui.add(Label::new(widgets::bold(title, 19.0, theme::TEXT)));
                ui.add(Label::new(widgets::regular(
                    format!(
                        "Querying the code graph for {}",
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
                ui.add_space((height * 0.14).clamp(20.0, 84.0));
                widgets::icon_badge(ui, 76.0, widgets::NavIcon::Graph);
                ui.add_space(14.0);
                ui.add(Label::new(widgets::bold(
                    "Code graph & MCP",
                    20.0,
                    theme::TEXT,
                )));
                ui.add_space(2.0);
                ui.add(Label::new(widgets::regular(
                    "Index Rust, TypeScript, and Python with Tree-sitter, then query symbols,",
                    13.0,
                    theme::MUTED,
                )));
                ui.add(Label::new(widgets::regular(
                    "skeletons, impact radius, and surgical context without leaving Packreap.",
                    13.0,
                    theme::MUTED,
                )));
                ui.add_space(12.0);
                ui.add(Label::new(widgets::regular(
                    "Status and queries use a running daemon or fall back to a local one-shot index.",
                    12.0,
                    theme::MUTED,
                )));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::chip(ui, "AST index", theme::ACCENT, theme::ACCENT_SOFT);
                    widgets::chip(ui, "Surgical context", theme::SUCCESS, theme::SUCCESS_SOFT);
                    widgets::chip(ui, "MCP stdio", theme::ACCENT, theme::ACCENT_SOFT);
                });
            });
        });
    }
}

fn depth_chips(ui: &mut Ui, depth: &mut usize, range: std::ops::RangeInclusive<usize>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for value in range {
            if widgets::mini_chip(ui, &value.to_string(), *depth == value) {
                *depth = value;
            }
        }
    });
}

fn metadata_chips(ui: &mut Ui, outcome: &GraphOutcome) {
    let Some(value) = &outcome.json else {
        return;
    };
    let mut chips: Vec<String> = Vec::new();
    match &outcome.operation {
        GraphOperation::Search { .. } => {
            if let Some(items) = value.as_array() {
                chips.push(format!("{} match(es)", items.len()));
            }
        }
        GraphOperation::Context { .. } | GraphOperation::Skeleton { .. } => {
            if let Some(tokens) = value.get("token_count").and_then(Value::as_u64) {
                chips.push(format!("{tokens} tokens"));
            }
            if let Some(savings) = value.get("savings_percent").and_then(Value::as_f64) {
                chips.push(format!("{savings:.1}% saved"));
            }
            if let Some(baseline) = value.get("baseline_tokens").and_then(Value::as_u64) {
                chips.push(format!("{baseline} baseline tokens"));
            }
        }
        GraphOperation::IndexAll => {
            if let Some(errors) = value.get("errors").and_then(Value::as_array) {
                if !errors.is_empty() {
                    chips.push(format!("{} index error(s)", errors.len()));
                }
            }
        }
        _ => {}
    }
    if chips.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for chip in chips {
            widgets::chip(ui, &chip, theme::ACCENT, theme::ACCENT_SOFT);
        }
    });
}

fn status_cards(ui: &mut Ui, status: &DaemonStatus) {
    let stats = &status.stats;
    let savings = if stats.total_file_tokens > 0 {
        ((1.0 - stats.total_symbol_tokens as f64 / stats.total_file_tokens as f64) * 100.0).max(0.0)
    } else {
        0.0
    };
    let cards = [
        StatCard {
            label: "Indexed files",
            value: widgets::group_digits(stats.files),
            sub: match stats.last_index_ms {
                Some(ms) => format!("last index {ms:.1} ms"),
                None => "no index pass yet".to_string(),
            },
            value_color: theme::TEXT,
            progress: None,
        },
        StatCard {
            label: "Symbols",
            value: widgets::group_digits(stats.symbols),
            sub: format!("{} symbol tokens", stats.total_symbol_tokens),
            value_color: theme::TEXT,
            progress: None,
        },
        StatCard {
            label: "Edges",
            value: widgets::group_digits(stats.edges),
            sub: format!(
                "{} resolved | {} imports",
                stats.resolved_edges, stats.imports
            ),
            value_color: theme::TEXT,
            progress: None,
        },
        StatCard {
            label: "Symbol token savings",
            value: format!("{savings:.0}%"),
            sub: format!("{} file tokens", stats.total_file_tokens),
            value_color: theme::ACCENT,
            progress: Some((savings / 100.0) as f32),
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

fn parse_limit(input: &str) -> Result<usize, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(20);
    }
    let value: usize = trimmed
        .parse()
        .map_err(|_| "Limit must be a whole number.".to_string())?;
    Ok(value.clamp(1, 100))
}

fn optional_text(input: &str) -> Option<String> {
    let trimmed = input.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn mcp_config_json(root_input: &str) -> String {
    let root = optional_text(root_input).unwrap_or_else(|| ".".to_string());
    let config = serde_json::json!({
        "mcpServers": {
            "packreap": {
                "command": "packreap",
                "args": ["mcp", "--root", root]
            }
        }
    });
    serde_json::to_string_pretty(&config).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_graph_job(root: PathBuf, operation: GraphOperation) -> GraphOutcome {
        let backend = Arc::new(BridgeBackend::new(root.clone(), None, true));
        let ctx = egui::Context::default();
        let job = GraphJob::spawn(&ctx, backend, GraphRequest { root, operation })
            .expect("spawn graph job");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match job.poll() {
                Some(result) => return result.expect("graph job succeeds"),
                None => {
                    assert!(Instant::now() < deadline, "graph job timed out");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    fn fixture_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname=\"fixture\"\n").expect("manifest");
        std::fs::create_dir_all(root.join("src")).expect("src dir");
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn greet_user(name: &str) -> String {\n    format!(\"hello {name}\")\n}\n",
        )
        .expect("source");
        dir
    }

    #[test]
    fn graph_worker_status_and_search_use_local_fallback() {
        let dir = fixture_repo();
        let root = dir.path().canonicalize().expect("canonical root");

        let status = run_graph_job(root.clone(), GraphOperation::Status);
        assert_eq!(status.daemon_running, Some(false));
        assert!(status.text.contains("Packreap Graph daemon"));
        let value = status.json.expect("status json");
        let parsed: DaemonStatus = serde_json::from_value(value).expect("status payload");
        assert_eq!(parsed.stats.files, 1);
        assert_eq!(parsed.stats.symbols, 1);

        let search = run_graph_job(
            root,
            GraphOperation::Search {
                query: "greet".to_string(),
                kind: None,
                limit: 20,
            },
        );
        assert!(search.text.contains("greet_user"), "text: {}", search.text);
    }

    #[test]
    fn limit_parsing_and_mcp_config_are_valid() {
        assert_eq!(parse_limit(""), Ok(20));
        assert_eq!(parse_limit(" 15 "), Ok(15));
        assert_eq!(parse_limit("0"), Ok(1));
        assert_eq!(parse_limit("500"), Ok(100));
        assert!(parse_limit("many").is_err());

        let config = mcp_config_json(r"C:\projects\demo");
        let value: Value = serde_json::from_str(&config).expect("valid JSON config");
        assert_eq!(
            value["mcpServers"]["packreap"]["command"],
            Value::String("packreap".to_string())
        );
        assert_eq!(
            value["mcpServers"]["packreap"]["args"],
            serde_json::json!(["mcp", "--root", r"C:\projects\demo"])
        );
    }
}

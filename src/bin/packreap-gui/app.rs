use eframe::egui::{self, Align, CornerRadius, Label, Layout, Margin, Sense, Stroke, Ui, Vec2};

use crate::tabs::{check::CheckTab, clean::CleanTab, graph::GraphTab, pack::PackTab};
use crate::theme;
use crate::widgets::{self, NavIcon};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Pack,
    Clean,
    Check,
    Graph,
}

pub struct PackreapApp {
    tab: Tab,
    pack: PackTab,
    clean: CleanTab,
    check: CheckTab,
    graph: GraphTab,
}

impl PackreapApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        Self {
            tab: Tab::Pack,
            pack: PackTab::new(),
            clean: CleanTab::new(),
            check: CheckTab::new(),
            graph: GraphTab::new(),
        }
    }

    fn header(&self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            let (mark_rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
            let painter = ui.painter().clone();
            painter.rect_filled(mark_rect, CornerRadius::same(10), theme::ACCENT);
            widgets::paint_icon(
                &painter,
                mark_rect.shrink(8.0),
                NavIcon::Pack,
                egui::Color32::WHITE,
            );

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add(Label::new(widgets::bold("Packreap", 19.0, theme::TEXT)));
                ui.add(Label::new(widgets::regular(
                    "Local context toolkit for AI coding agents",
                    11.0,
                    theme::MUTED,
                )));
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::chip(
                    ui,
                    concat!("v", env!("CARGO_PKG_VERSION")),
                    theme::MUTED,
                    theme::SURFACE_SOFT,
                );
                offline_chip(ui);
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.add_space(2.0);
        ui.add(Label::new(widgets::bold("WORKSPACE", 10.0, theme::FAINT)));
        ui.add_space(2.0);

        let items = [
            (
                Tab::Pack,
                NavIcon::Pack,
                "Pack",
                "Pack & redact context",
                None,
            ),
            (
                Tab::Clean,
                NavIcon::Clean,
                "Clean",
                "Clean build artifacts",
                None,
            ),
            (
                Tab::Check,
                NavIcon::Check,
                "Check",
                "Pre-flight audit",
                None,
            ),
            (
                Tab::Graph,
                NavIcon::Graph,
                "Graph",
                "Code graph & MCP",
                None,
            ),
        ];
        for (tab, icon, title, caption, badge) in items {
            if widgets::nav_item(ui, icon, title, caption, self.tab == tab, badge) {
                self.tab = tab;
                ui.ctx().request_repaint();
            }
        }

        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            let width = ui.available_width();
            ui.add_space(2.0);
            widgets::sidebar_tip(ui, width);
        });
    }
}

fn offline_chip(ui: &mut Ui) {
    egui::Frame::new()
        .fill(theme::SUCCESS_SOFT)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.0, theme::SUCCESS);
                ui.add(Label::new(widgets::regular(
                    "Offline & local",
                    10.5,
                    theme::SUCCESS,
                )));
            });
        });
}

impl eframe::App for PackreapApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pack.poll(ctx);
        self.clean.poll(ctx);
        self.check.poll(ctx);
        self.graph.poll(ctx);
        match self.tab {
            Tab::Pack => self.pack.handle_dropped(ctx),
            Tab::Clean => self.clean.handle_dropped(ctx),
            Tab::Check => self.check.handle_dropped(ctx),
            Tab::Graph => self.graph.handle_dropped(ctx),
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        let header = egui::Panel::top("packreap-header")
            .frame(theme::top_frame())
            .exact_size(66.0)
            .resizable(false)
            .show_separator_line(false)
            .show(ui, |ui| self.header(ui));

        let sidebar = egui::Panel::left("packreap-sidebar")
            .frame(theme::side_frame())
            .exact_size(220.0)
            .resizable(false)
            .show_separator_line(false)
            .show(ui, |ui| self.sidebar(ui));

        // Read the tab after the sidebar so a click switches content in the
        // same frame.
        let tab = self.tab;
        egui::CentralPanel::default()
            .frame(theme::central_frame())
            .show(ui, |ui| match tab {
                Tab::Pack => self.pack.show(ui, &ctx),
                Tab::Clean => self.clean.show(ui, &ctx),
                Tab::Check => self.check.show(ui, &ctx),
                Tab::Graph => self.graph.show(ui, &ctx),
            });

        // Crisp one-pixel separators between the chrome and the content area.
        let screen = ui.max_rect();
        let stroke = Stroke::new(1.0, theme::BORDER);
        let painter = ui.painter();
        painter.hline(screen.x_range(), header.response.rect.max.y, stroke);
        painter.vline(
            sidebar.response.rect.max.x,
            egui::Rangef::new(header.response.rect.max.y, screen.max.y),
            stroke,
        );
    }
}

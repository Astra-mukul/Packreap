pub mod pack;

use eframe::egui::{Label, Ui};

use crate::{theme, widgets};

fn placeholder_chips(ui: &mut Ui, chips: &[&str]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for text in chips {
            widgets::chip(ui, text, theme::MUTED, theme::SURFACE_SOFT);
        }
    });
}

pub fn clean_placeholder(ui: &mut Ui) {
    widgets::card_fill(ui, |ui| {
        let height = ui.available_height();
        ui.vertical_centered(|ui| {
            ui.add_space((height * 0.14).clamp(24.0, 104.0));
            widgets::icon_badge(ui, 76.0, widgets::NavIcon::Clean);
            ui.add_space(14.0);
            widgets::chip(ui, "COMING SOON", theme::WARN, theme::WARN_SOFT);
            ui.add_space(8.0);
            ui.add(Label::new(widgets::bold(
                "Clean workspace",
                22.0,
                theme::TEXT,
            )));
            ui.add_space(6.0);
            ui.add(Label::new(widgets::regular(
                "Review build artifacts and reclaim disk space without leaving this window.",
                13.0,
                theme::MUTED,
            )));
            ui.add(Label::new(widgets::regular(
                "The cleaner already ships in the CLI, with safe dry-runs and recovery",
                13.0,
                theme::MUTED,
            )));
            ui.add(Label::new(widgets::regular(
                "through the operating system trash.",
                13.0,
                theme::MUTED,
            )));
            ui.add_space(18.0);
            widgets::code_snippet(ui, "packreap clean . --dry-run");
            ui.add_space(14.0);
            placeholder_chips(
                ui,
                &["Dry-run preview", "Trash by default", "Age & glob filters"],
            );
        });
    });
}

pub fn check_placeholder(ui: &mut Ui) {
    widgets::card_fill(ui, |ui| {
        let height = ui.available_height();
        ui.vertical_centered(|ui| {
            ui.add_space((height * 0.14).clamp(24.0, 104.0));
            widgets::icon_badge(ui, 76.0, widgets::NavIcon::Check);
            ui.add_space(14.0);
            widgets::chip(ui, "PLANNED", theme::ACCENT, theme::ACCENT_SOFT);
            ui.add_space(8.0);
            ui.add(Label::new(widgets::bold(
                "Pre-flight check",
                22.0,
                theme::TEXT,
            )));
            ui.add_space(6.0);
            ui.add(Label::new(widgets::regular(
                "A single review screen to confirm a repository is packed, redacted,",
                13.0,
                theme::MUTED,
            )));
            ui.add(Label::new(widgets::regular(
                "and ready to share with an AI assistant is planned for a future release.",
                13.0,
                theme::MUTED,
            )));
            ui.add(Label::new(widgets::regular(
                "It is not part of this build — use the trusted Pack tab for now.",
                13.0,
                theme::MUTED,
            )));
            ui.add_space(18.0);
            widgets::code_snippet(ui, "packreap pack . --stats");
            ui.add_space(14.0);
            placeholder_chips(ui, &["Secret review", "Budget guard", "Share-ready"]);
        });
    });
}

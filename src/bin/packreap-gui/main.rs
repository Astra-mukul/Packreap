#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod app;
mod jobs;
mod tabs;
mod theme;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Packreap")
            .with_app_id("packreap")
            .with_inner_size([1180.0, 600.0])
            .with_min_inner_size([960.0, 560.0]),
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "Packreap",
        options,
        Box::new(|cc| Ok(Box::new(app::PackreapApp::new(cc)))),
    )
}

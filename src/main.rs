#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
#[cfg(test)]
mod bench;
mod doc;
mod images;
mod layout;
mod overlay;
mod parse;

use eframe::egui;

fn main() -> eframe::Result {
    let path = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    // Start reading the file before the window/GL context is created.
    let pending = path.clone().map(doc::spawn_load);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("markdowned")
            .with_inner_size([900.0, 700.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native("markdowned", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, path, pending)))))
}

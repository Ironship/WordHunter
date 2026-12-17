mod app;
mod model;
mod srs;
mod store;
mod tokenizer;
mod views;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 840.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title("Word Hunter — native experiment"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Word Hunter (native experiment)",
        options,
        Box::new(|_cc| Ok(Box::new(app::WordHunterApp::new()))),
    )
}

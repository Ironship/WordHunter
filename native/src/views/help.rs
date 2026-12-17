use crate::app::WordHunterApp;
use eframe::egui;

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    ui.label(
        "Native experiment: egui/glow port of Word Hunter. \
Data is stored in a separate experimental state.yaml (not yet compatible \
with the production records/v1 store). See native/README.md.",
    );
}

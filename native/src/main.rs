#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> eframe::Result {
    if std::env::args().any(|arg| arg == "--ct2-translate") {
        let code = wordhunter_native::offline_translator::run_worker();
        std::process::exit(code);
    }
    wordhunter_native::run_desktop()
}

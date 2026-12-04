// No console window for the GUI in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! disktree window. Optional argument: a drive or folder to scan at start,
//! e.g. `disktree.exe C:`.

fn main() -> eframe::Result {
    let initial = std::env::args().nth(1);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("disktree")
            .with_inner_size([1360.0, 880.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "disktree",
        options,
        Box::new(move |cc| Ok(Box::new(disktree::ui::DiskTreeApp::new(cc, initial)))),
    )
}

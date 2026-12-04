// No console window for the GUI in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! disktree window. Optional argument: a drive or folder to scan at start,
//! e.g. `disktree.exe C:`.

use disktree::ui::layout::{Layout, on_a_monitor};

fn main() -> eframe::Result {
    let initial = std::env::args().nth(1);
    // Last run's window place, panes and sorting.
    let file = Layout::default_path();
    let layout = file.as_deref().map(Layout::load).unwrap_or_default();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("disktree")
        .with_inner_size([1360.0, 880.0])
        .with_min_inner_size([800.0, 500.0])
        // Window and taskbar icon; the exe file icon comes from build.rs.
        .with_icon(std::sync::Arc::new(
            eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon_256.png")).unwrap_or_default(),
        ));
    if let Some(p) = layout.placement.filter(on_a_monitor) {
        viewport = viewport
            .with_inner_size([p.w / p.scale, p.h / p.scale])
            .with_position([p.x / p.scale, p.y / p.scale])
            .with_maximized(p.maximized);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "disktree",
        options,
        Box::new(move |cc| {
            let app = disktree::ui::DiskTreeApp::new(cc, initial);
            Ok(Box::new(match file {
                Some(f) => app.remembering(f, layout),
                None => app,
            }))
        }),
    )
}

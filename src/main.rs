// No console window for the GUI in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! disktree window. Optional argument: a drive or folder to scan at start,
//! e.g. `disktree.exe C:`.

use disktree::ui::layout::{Layout, on_a_monitor};

fn main() -> eframe::Result {
    log_crashes();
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
    let r = eframe::run_native(
        "disktree",
        options,
        Box::new(move |cc| {
            let app = disktree::ui::DiskTreeApp::new(cc, initial);
            Ok(Box::new(match file {
                Some(f) => app.remembering(f, layout),
                None => app,
            }))
        }),
    );
    // Without a console nobody would see why the window never opened (for
    // example no usable graphics driver): say it.
    if let Err(e) = &r {
        message_box(&format!("disktree could not open its window:\n\n{e}"));
    }
    r
}

/// The release build has no console, so a crash would leave no trace.
/// Append what happened to `crash.log` in the settings folder
/// (`%APPDATA%\disktree`, `~/.config/disktree` on Linux); when the window's
/// own thread fails, also say so on screen.
fn log_crashes() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let text = format!(
            "--- unix time {secs}, disktree {}, thread {thread}\n{info}\n{}\n",
            env!("CARGO_PKG_VERSION"),
            std::backtrace::Backtrace::force_capture()
        );
        let file = disktree::ui::layout::config_dir().map(|d| d.join("crash.log"));
        if let Some(f) = &file {
            use std::io::Write;
            let _ = std::fs::create_dir_all(f.parent().unwrap());
            if let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
                let _ = out.write_all(text.as_bytes());
            }
        }
        if thread == "main" {
            let place = file.map(|f| f.display().to_string()).unwrap_or_default();
            message_box(&format!("disktree stopped because of an error:\n\n{info}\n\nDetails: {place}"));
        }
        default(info);
    }));
}

#[cfg(windows)]
fn message_box(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::HSTRING;
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("disktree"), MB_ICONERROR | MB_OK);
    }
}

/// On Linux: the terminal it was started from, and a desktop dialog when
/// `zenity` is installed.
#[cfg(unix)]
fn message_box(text: &str) {
    eprintln!("{text}");
    let _ = std::process::Command::new("zenity")
        .args(["--error", "--title=disktree", "--no-markup", "--text", text])
        .status();
}

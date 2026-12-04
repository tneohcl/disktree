//! Render the real disktree window off-screen to a PNG (for before/after
//! comparisons). Read-only like the app: it only scans.
//!
//!   cargo run --release --example shot -- <path> <out.png> [width height pixels_per_point wait_secs]

use eframe::egui;
use egui_kittest::Harness;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let path = a.first().cloned().unwrap_or_else(|| "C:\\".into());
    let out = a.get(1).cloned().unwrap_or_else(|| "shot.png".into());
    let w: f32 = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(1360.0);
    let h: f32 = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(880.0);
    let ppp: f32 = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let wait: u64 = a.get(5).and_then(|v| v.parse().ok()).unwrap_or(15);

    let mut harness = Harness::builder()
        .with_size([w, h])
        .with_pixels_per_point(ppp)
        .wgpu()
        .build_eframe(|cc| disktree::ui::DiskTreeApp::new(cc, Some(path.clone())));
    // Let the background scan finish, then settle the layout.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(wait) {
        harness.step();
        std::thread::sleep(Duration::from_millis(100));
    }
    harness.run_steps(4);
    let img = harness.render().expect("render");
    img.save(&out).expect("save png");
    println!("saved {out} ({}x{})", img.width(), img.height());

    // Optional: maximize / drag a splitter / restore, saving each state.
    if a.get(6).map(|s| s == "resize").unwrap_or(false) {
        let stem = out.trim_end_matches(".png").to_string();
        let save = |h: &mut Harness<'_, disktree::ui::DiskTreeApp>, tag: &str| {
            h.run_steps(4);
            let img = h.render().expect("render");
            let p = format!("{stem}_{tag}.png");
            img.save(&p).expect("save");
            let (m, s) = h.state().pane_fractions();
            println!("saved {p} ({}x{})  map {:.3} side {:.3}", img.width(), img.height(), m, s);
        };
        harness.set_size(egui::Vec2::new(1920.0, 1040.0));
        save(&mut harness, "max");
        harness.set_size(egui::Vec2::new(w, h));
        save(&mut harness, "restored");
        // Drag the map splitter up by 120 px: the map should grow and keep its
        // new share through another maximize.
        let edge = harness.state().map_top_edge();
        let x = w * 0.3;
        harness.hover_at(egui::pos2(x, edge));
        harness.run_steps(2);
        harness.event(egui::Event::PointerButton { pos: egui::pos2(x, edge), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        harness.run_steps(2);
        for k in 1..=12 {
            harness.event(egui::Event::PointerMoved(egui::pos2(x, edge - 10.0 * k as f32)));
            harness.step();
        }
        harness.event(egui::Event::PointerButton { pos: egui::pos2(x, edge - 120.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        save(&mut harness, "dragged");
        harness.set_size(egui::Vec2::new(1920.0, 1040.0));
        save(&mut harness, "dragged_max");
        harness.set_size(egui::Vec2::new(w, h));
        save(&mut harness, "dragged_restored");
    }
}

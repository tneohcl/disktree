//! Render the real disktree window off-screen to a PNG (for before/after
//! comparisons). Read-only like the app: it only scans.
//!
//!   cargo run --release --example shot -- <path> <out.png> [width height pixels_per_point wait_secs]
//!
//! A path of `-` starts with no scan (the start screen). THEME=light renders
//! the light appearance. SEARCH="query" shows the Search tab with it run.
//! DEMO=1 hides the saved-scan mark (screenshots of `examples/demo_scan.rs`).

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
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
        .build_eframe(|cc| disktree::ui::DiskTreeApp::new(cc, (path != "-").then(|| path.clone())));
    if std::env::var("THEME").is_ok_and(|t| t == "light") {
        harness.ctx.set_theme(egui::ThemePreference::System);
        harness.input_mut().system_theme = Some(egui::Theme::Light);
    }
    // Let the background scan finish, then settle the layout.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(wait) {
        harness.step();
        std::thread::sleep(Duration::from_millis(100));
    }
    harness.run_steps(4);
    // DEMO=1: a README shot of the made-up demo scan, without the saved-scan mark.
    if std::env::var("DEMO").is_ok() {
        harness.state_mut().hide_saved_mark();
        harness.run_steps(2);
    }
    // SEARCH="*.mov >1GB" shows the Search tab with that query run.
    if let Ok(q) = std::env::var("SEARCH") {
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        harness.run_steps(2);
        harness.event(egui::Event::Text(q));
        harness.run_steps(1);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
    }
    let img = harness.render().expect("render");
    img.save(&out).expect("save png");
    let (m, s) = harness.state().pane_fractions();
    println!("saved {out} ({}x{})  map {m:.3} side {s:.3}  map top {:.0}", img.width(), img.height(), harness.state().map_top_edge());

    // Optional: open the drive picker and save that too.
    if a.get(6).map(|s| s == "drives").unwrap_or(false) {
        harness.get_by_label("Drive").click();
        harness.run_steps(4);
        std::thread::sleep(Duration::from_secs(2));
        harness.run_steps(4);
        let img = harness.render().expect("render");
        let p = out.replace(".png", "_drives.png");
        img.save(&p).expect("save");
        println!("saved {p}");
    }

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

        // Drag the Name column's right edge (NAME_DRAG px, default 100), then maximize and
        // restore: Name should keep the extra 100 px and also take the new space.
        let cols = |h: &Harness<'_, disktree::ui::DiskTreeApp>| h.state().tree_columns();
        let (before, edge) = cols(&harness);
        let x0 = edge.x + 4.0; // the resize line sits in the gap after the cell
        let dx: f32 = std::env::var("NAME_DRAG").ok().and_then(|v| v.parse().ok()).unwrap_or(100.0) / 10.0;
        harness.hover_at(egui::pos2(x0, edge.y));
        harness.run_steps(2);
        harness.event(egui::Event::PointerButton { pos: egui::pos2(x0, edge.y), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        harness.run_steps(2);
        for k in 1..=10 {
            harness.event(egui::Event::PointerMoved(egui::pos2(x0 + dx * k as f32, edge.y)));
            harness.step();
        }
        harness.event(egui::Event::PointerButton { pos: egui::pos2(x0 + 10.0 * dx, edge.y), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        save(&mut harness, "name_dragged");
        let after = cols(&harness).0;
        harness.set_size(egui::Vec2::new(1920.0, 1040.0));
        save(&mut harness, "name_max");
        let maxed = cols(&harness).0;
        harness.set_size(egui::Vec2::new(w, h));
        save(&mut harness, "name_restored");
        let back = cols(&harness).0;
        let f = |c: [f32; 6]| c.iter().map(|v| format!("{v:.0}")).collect::<Vec<_>>().join(" ");
        println!("columns before   {}", f(before));
        println!("name dragged     {}", f(after));
        println!("maximized        {}", f(maxed));
        println!("restored         {}", f(back));
    }
}

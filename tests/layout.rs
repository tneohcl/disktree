//! The remembered window layout: the file format, and the window restoring
//! and writing it.

use disktree::treemap::Weight;
use eframe::egui;
use disktree::ui::DiskTreeApp;
use disktree::ui::layout::{Layout, Placement, SideTab, SortCol};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::time::{Duration, Instant};

fn sample() -> Layout {
    Layout {
        placement: Some(Placement { x: 120.0, y: 80.0, w: 1500.0, h: 900.0, scale: 1.5, maximized: true }),
        map_share: 0.62,
        side_share: 0.3,
        sort: SortCol::Name,
        sort_desc: false,
        weight: Weight::Size,
        side: SideTab::Types,
        search: " *.mov >1GB path:a=b ".into(),
        force_walk: true,
        quick_walk: false,
    }
}

#[test]
fn saved_layout_reads_back_the_same() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("sub").join("layout.txt");
    sample().save(&f).unwrap();
    assert_eq!(Layout::load(&f), sample());
}

#[test]
fn a_missing_or_damaged_file_means_the_defaults() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(Layout::load(&d.path().join("nope.txt")), Layout::default());
    let l = Layout::parse("garbage\nmap_share=banana\nx=10\nsort=sideways\nmap_share=7\n");
    assert_eq!(l.placement, None, "half a window position is no position");
    assert_eq!(l.sort, Layout::default().sort);
    assert_eq!(l.map_share, 0.9, "out-of-range shares are clamped");
    // A tab between search terms stays a separator.
    let s = Layout { search: "*.mov\t>1GB".into(), ..Layout::default() };
    assert_eq!(Layout::parse(&s.to_text()).search, "*.mov >1GB");
}

/// Clicking rows (the mouse held down for a few frames, like a real click)
/// must never resize the panes: only a drag of a splitter may. A long file
/// name in Largest files used to widen the side pane a little on every click.
#[test]
fn clicking_rows_never_resizes_the_panes() {
    let d = tempfile::tempdir().unwrap();
    let data = d.path().join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    let long = format!("{}.bin", "a_very_long_file_name_that_wants_a_wide_column_".repeat(4));
    std::fs::write(data.join(&long), vec![1u8; 9000]).unwrap();
    std::fs::write(data.join("sub").join("b.bin"), vec![1u8; 5000]).unwrap();
    let root = data.to_str().unwrap().to_string();
    let start = Layout { placement: None, side_share: 0.2, side: SideTab::Largest, ..sample() };
    let file = d.path().join("layout.txt");
    let mut h = Harness::builder()
        .with_size([1200.0, 800.0])
        .build_eframe(move |cc| DiskTreeApp::new(cc, Some(root.clone())).remembering(file.clone(), start.clone()));
    let t0 = Instant::now();
    while !h.state().is_idle_with_tree() {
        assert!(t0.elapsed() < Duration::from_secs(20));
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(3);
    let before = h.state().pane_fractions();
    for name in ["sub", long.as_str(), "sub", long.as_str(), "sub"] {
        let at = h.get_all_by_label(name).next().expect("row").rect().center();
        h.hover_at(at);
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.run_steps(4);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run_steps(3);
    }
    let after = h.state().pane_fractions();
    assert!(
        (after.0 - before.0).abs() < 0.001 && (after.1 - before.1).abs() < 0.001,
        "panes moved on clicks: map/side {before:?} -> {after:?}"
    );

    // A drag that starts on the side pane's splitter still resizes it, and
    // the new share stays after the button is released.
    let x = h.state().side_left_edge();
    let y = h.state().map_top_edge() / 2.0;
    h.hover_at(egui::pos2(x, y));
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: egui::pos2(x, y), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run_steps(2);
    for k in 1..=10 {
        h.event(egui::Event::PointerMoved(egui::pos2(x - 12.0 * k as f32, y)));
        h.step();
    }
    h.event(egui::Event::PointerButton { pos: egui::pos2(x - 120.0, y), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(4);
    // egui starts a drag only after the pointer has moved a few pixels, so
    // with these coarse moves the pane follows the last ~60 px of 120.
    let dragged = h.state().pane_fractions().1;
    assert!(dragged > after.1 + 0.04, "the splitter drag widened the side pane: {} -> {dragged}", after.1);
    h.run_steps(5);
    assert_eq!(h.state().pane_fractions().1, dragged, "the new width stays after release");
}

#[test]
fn the_window_restores_the_layout_and_writes_changes() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("data")).unwrap();
    std::fs::write(d.path().join("data").join("a.bin"), vec![1u8; 5000]).unwrap();
    let file = d.path().join("layout.txt");
    let root = d.path().join("data").to_str().unwrap().to_string();
    let (f2, start) = (file.clone(), Layout { placement: None, ..sample() });
    let mut h = Harness::builder()
        .with_size([1200.0, 800.0])
        .build_eframe(move |cc| DiskTreeApp::new(cc, Some(root.clone())).remembering(f2.clone(), start.clone()));
    let t0 = Instant::now();
    while !h.state().is_idle_with_tree() {
        assert!(t0.elapsed() < Duration::from_secs(20));
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(3);
    let (map, side) = h.state().pane_fractions();
    assert!((map - 0.62).abs() < 0.01 && (side - 0.3).abs() < 0.01, "shares restored: {map} {side}");
    assert_eq!(h.state().layout().sort, SortCol::Name);
    let l = h.state().layout();
    assert_eq!((l.search.as_str(), l.force_walk, l.quick_walk), (" *.mov >1GB path:a=b ", true, false), "search and scan options restored");

    // Switch the side pane to "Largest files": written about a second later.
    h.get_by_label("Largest files").click();
    let t0 = Instant::now();
    while !file.exists() || Layout::load(&file).side != SideTab::Largest {
        assert!(t0.elapsed() < Duration::from_secs(5), "layout not written");
        h.step();
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved = Layout::load(&file);
    assert_eq!((saved.sort, saved.weight), (SortCol::Name, Weight::Size), "the rest kept");
}

//! The remembered window layout: the file format, and the window restoring
//! and writing it.

use disktree::treemap::Weight;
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

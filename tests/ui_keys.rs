//! The real window, driven off-screen (no GPU, no UAC): keyboard moves,
//! the delete dialog, and a permanent delete of a scratch file.

use disktree::ui::DiskTreeApp;
use eframe::egui::{self, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::fs;
use std::time::{Duration, Instant};

fn app(path: &str) -> Harness<'static, DiskTreeApp> {
    let p = path.to_string();
    let mut h = Harness::builder().with_size([1200.0, 800.0]).build_eframe(move |cc| DiskTreeApp::new(cc, Some(p.clone())));
    wait(&mut h);
    h
}

fn wait(h: &mut Harness<'static, DiskTreeApp>) {
    let start = Instant::now();
    while !h.state().is_idle_with_tree() {
        assert!(start.elapsed() < Duration::from_secs(20), "scan or delete did not finish");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(3);
}

fn key(h: &mut Harness<'static, DiskTreeApp>, k: Key, m: Modifiers) {
    h.key_press_modifiers(m, k);
    h.run_steps(2);
}

fn sel(h: &Harness<'static, DiskTreeApp>) -> String {
    h.state().selected_path().unwrap()
}

fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let big = d.path().join("big");
    fs::create_dir(&big).unwrap();
    fs::write(big.join("one.bin"), vec![1u8; 300_000]).unwrap();
    fs::write(big.join("two.bin"), vec![2u8; 200_000]).unwrap();
    fs::create_dir(d.path().join("small")).unwrap();
    fs::write(d.path().join("small").join("s.txt"), vec![3u8; 50_000]).unwrap();
    fs::write(d.path().join("loose.dat"), vec![4u8; 100_000]).unwrap();
    d
}

#[test]
fn arrows_walk_the_tree() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    let j = |s: &str| format!("{root}\\{s}");
    assert_eq!(sel(&h), format!("{root}\\"), "root selected after the scan");
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(sel(&h), j("big"), "largest child first");
    key(&mut h, Key::ArrowRight, Modifiers::NONE); // expand
    assert_eq!(sel(&h), j("big"));
    key(&mut h, Key::ArrowRight, Modifiers::NONE); // into it
    assert_eq!(sel(&h), j("big\\one.bin"));
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(sel(&h), j("big\\two.bin"));
    key(&mut h, Key::ArrowLeft, Modifiers::NONE); // file: go to parent
    assert_eq!(sel(&h), j("big"));
    key(&mut h, Key::ArrowLeft, Modifiers::NONE); // collapse
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(sel(&h), j("loose.dat"), "collapsed: next row is the next sibling");
    key(&mut h, Key::End, Modifiers::NONE);
    assert_eq!(sel(&h), j("small"));
    key(&mut h, Key::Home, Modifiers::NONE);
    assert_eq!(sel(&h), format!("{root}\\"));
}

#[test]
fn delete_key_asks_and_escape_cancels() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::Delete, Modifiers::NONE);
    assert_eq!(h.state().delete_pending(), None, "the scanned root itself cannot be deleted");
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    key(&mut h, Key::Delete, Modifiers::NONE);
    assert_eq!(h.state().delete_pending(), Some((format!("{root}\\big"), false)));
    h.get_by_label("Move to Recycle Bin");
    key(&mut h, Key::Escape, Modifiers::NONE);
    assert_eq!(h.state().delete_pending(), None);
    assert!(d.path().join("big").exists(), "nothing deleted");
}

#[test]
fn shift_delete_removes_permanently_after_confirming() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    let before = h.state().root_files();
    key(&mut h, Key::End, Modifiers::NONE); // "small"
    key(&mut h, Key::Delete, Modifiers::SHIFT);
    assert_eq!(h.state().delete_pending(), Some((format!("{root}\\small"), true)));
    h.get_by_label("Delete permanently").click();
    h.run_steps(2);
    wait(&mut h);
    assert!(!d.path().join("small").exists(), "folder deleted on disk");
    assert_eq!(h.state().root_files(), before - 1, "and taken out of the tree");
    assert_eq!(sel(&h), format!("{root}\\"), "selection moves to the parent");
}

#[test]
fn clicking_a_row_then_arrows_still_work() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    h.get_all_by_label("loose.dat").next().unwrap().click();
    h.run_steps(2);
    assert_eq!(sel(&h), format!("{root}\\loose.dat"));
    key(&mut h, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(sel(&h), format!("{root}\\big"));
    let _ = egui::Id::unique("unused");
}

#[test]
fn shift_delete_as_windows_sends_it() {
    // egui-winit turns Shift+Delete into a "cut" command on Windows; the app
    // must treat that as Shift+Delete, not miss it.
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::End, Modifiers::NONE);
    h.event_modifiers(egui::Event::Cut, Modifiers::SHIFT);
    h.run_steps(2);
    assert_eq!(h.state().delete_pending(), Some((format!("{root}\\small"), true)));
    key(&mut h, Key::Escape, Modifiers::NONE);
    // Ctrl+C arrives as "copy" and must not open anything.
    h.event_modifiers(egui::Event::Copy, Modifiers::COMMAND);
    h.run_steps(2);
    assert_eq!(h.state().delete_pending(), None);
    assert!(d.path().join("small").exists());
}

#[test]
fn map_pane_keeps_its_height_frame_after_frame() {
    // The map's panel shrank a fraction of a pixel per frame (text rounding)
    // until it was a third of its share; it must hold still.
    let d = fixture();
    let mut h = app(d.path().to_str().unwrap());
    let top = h.state().map_top_edge();
    h.run_steps(120);
    let after = h.state().map_top_edge();
    assert!((after - top).abs() < 0.5, "map top moved from {top} to {after}");
    assert!((h.state().pane_fractions().0 - 0.48).abs() < 0.01);
}

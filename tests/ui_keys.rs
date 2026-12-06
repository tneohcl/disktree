//! The real window, driven off-screen (no GPU, no UAC): keyboard moves,
//! the delete dialog, and a permanent delete of a scratch file.

use disktree::session::Disk;
use disktree::ui::DiskTreeApp;
use std::sync::Arc;
use eframe::egui::{self, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::fs;
use std::time::{Duration, Instant};

/// A path written with `\`, in the platform's own separator.
fn p(s: String) -> String {
    s.replace('\\', &disktree::SEP.to_string())
}

fn app(path: &str) -> Harness<'static, DiskTreeApp> {
    app_with(path, Disk::default())
}

fn app_with(path: &str, disk: Disk) -> Harness<'static, DiskTreeApp> {
    let p = path.to_string();
    let mut h = Harness::builder().with_size([1200.0, 800.0]).build_eframe(move |cc| DiskTreeApp::with_disk(cc, Some(p.clone()), disk.clone()));
    wait(&mut h);
    h
}

/// Files under the scanned root.
fn files(h: &Harness<'static, DiskTreeApp>) -> u64 {
    let t = h.state().session().tree().unwrap();
    t.node(t.root).t_files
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
    let j = |s: &str| p(format!("{root}\\{s}"));
    assert_eq!(sel(&h), p(format!("{root}\\")), "root selected after the scan");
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
    assert_eq!(sel(&h), p(format!("{root}\\")));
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
    assert_eq!(h.state().delete_pending(), Some((p(format!("{root}\\big")), false)));
    h.get_by_label(if cfg!(windows) { "Move to Recycle Bin" } else { "Move to Trash" });
    key(&mut h, Key::Escape, Modifiers::NONE);
    assert_eq!(h.state().delete_pending(), None);
    assert!(d.path().join("big").exists(), "nothing deleted");
}

#[test]
fn shift_delete_removes_permanently_after_confirming() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    let before = files(&h);
    key(&mut h, Key::End, Modifiers::NONE); // "small"
    key(&mut h, Key::Delete, Modifiers::SHIFT);
    assert_eq!(h.state().delete_pending(), Some((p(format!("{root}\\small")), true)));
    h.get_by_label("Delete permanently").click();
    h.run_steps(2);
    wait(&mut h);
    assert!(!d.path().join("small").exists(), "folder deleted on disk");
    assert_eq!(files(&h), before - 1, "and taken out of the tree");
    assert_eq!(sel(&h), p(format!("{root}\\")), "selection moves to the parent");
}

/// Click the tree's own row for `label` (the leftmost; the side lists show
/// names too).
fn click_in_tree(h: &mut Harness<'static, DiskTreeApp>, label: &str) {
    h.get_all_by_label(label).min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x)).unwrap().click();
    h.run_steps(2);
}

#[test]
fn clicking_a_row_then_arrows_still_work() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    click_in_tree(&mut h, "loose.dat");
    h.run_steps(2);
    assert_eq!(sel(&h), p(format!("{root}\\loose.dat")));
    key(&mut h, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\big")));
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
    assert_eq!(h.state().delete_pending(), Some((p(format!("{root}\\small")), true)));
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

/// Put events into the next frame exactly as given (one frame, in order).
fn frame(h: &mut Harness<'static, DiskTreeApp>, events: Vec<egui::Event>) {
    h.input_mut().events.extend(events);
    h.run_steps(2);
}

#[test]
fn fast_shift_delete_in_one_frame_still_asks() {
    use egui::Event::{Cut, ModifiersChanged as Mods};
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::End, Modifiers::NONE);
    let small = Some((p(format!("{root}\\small")), true));
    // Shift down, cut, Shift up, all before the frame runs.
    frame(&mut h, vec![Mods(Modifiers::SHIFT), Cut, Mods(Modifiers::NONE)]);
    assert_eq!(h.state().delete_pending(), small, "released before the frame");
    key(&mut h, Key::Escape, Modifiers::NONE);
    // Shift still held.
    frame(&mut h, vec![Mods(Modifiers::SHIFT), Cut]);
    assert_eq!(h.state().delete_pending(), small, "held");
    key(&mut h, Key::Escape, Modifiers::NONE);
    frame(&mut h, vec![Mods(Modifiers::NONE)]);
    // Shift pressed in one frame, the key in the next.
    frame(&mut h, vec![Mods(Modifiers::SHIFT)]);
    frame(&mut h, vec![Cut, Mods(Modifiers::NONE)]);
    assert_eq!(h.state().delete_pending(), small, "Shift from the previous frame");
    key(&mut h, Key::Escape, Modifiers::NONE);
    // Ctrl+X is also "cut" and must never delete, nor Ctrl+Shift+X.
    frame(&mut h, vec![Mods(Modifiers::COMMAND), Cut, Mods(Modifiers::NONE)]);
    assert_eq!(h.state().delete_pending(), None, "Ctrl+X");
    frame(&mut h, vec![Mods(Modifiers::COMMAND | Modifiers::SHIFT), Cut, Mods(Modifiers::NONE)]);
    assert_eq!(h.state().delete_pending(), None, "Ctrl+Shift+X");
    // Shift released in an earlier frame: a plain cut is not Shift+Delete.
    frame(&mut h, vec![Mods(Modifiers::SHIFT)]);
    frame(&mut h, vec![Mods(Modifiers::NONE)]);
    frame(&mut h, vec![Cut]);
    assert_eq!(h.state().delete_pending(), None, "Shift already up");
    assert!(d.path().join("small").exists());
}

#[test]
fn cut_in_the_path_box_is_not_a_delete() {
    use egui::Event::{Cut, ModifiersChanged as Mods};
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::End, Modifiers::NONE);
    key(&mut h, Key::L, Modifiers::COMMAND); // focus the path box
    frame(&mut h, vec![Mods(Modifiers::SHIFT), Cut, Mods(Modifiers::NONE)]);
    assert_eq!(h.state().delete_pending(), None, "the text box gets the cut");
    assert!(d.path().join("small").exists());
}

/// A real delete that waits first, so a test can act while it runs.
fn slow_disk() -> Disk {
    Disk {
        delete: Arc::new(|p, perm| {
            std::thread::sleep(Duration::from_millis(1500));
            disktree::win::delete_path(p, perm)
        }),
        ..Disk::default()
    }
}

/// Start a slow permanent delete of `small` and return once it is running.
fn slow_delete_of_small(h: &mut Harness<'static, DiskTreeApp>) {
    key(h, Key::End, Modifiers::NONE);
    key(h, Key::Delete, Modifiers::SHIFT);
    h.get_by_label("Delete permanently").click();
    h.run_steps(2);
    assert!(h.state().session().deleting().is_some());
}

#[test]
fn no_scan_starts_while_a_delete_runs() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app_with(&root, slow_disk());
    slow_delete_of_small(&mut h);
    let scans = h.state().session().generation();
    // F5, and Enter in the path box: both refused while deleting. (A scan of
    // this tiny folder can finish within a frame, so count finished scans
    // rather than asking whether one is running.)
    key(&mut h, Key::F5, Modifiers::NONE);
    assert!(h.state().session().scanning().is_none(), "F5 started a scan during a delete");
    key(&mut h, Key::L, Modifiers::COMMAND);
    key(&mut h, Key::Enter, Modifiers::NONE);
    assert!(h.state().session().scanning().is_none(), "Enter started a scan during a delete");
    wait(&mut h);
    assert_eq!(h.state().session().generation(), scans, "no scan ran during the delete");
    assert!(!d.path().join("small").exists());
    key(&mut h, Key::Escape, Modifiers::NONE); // leave the path box
    key(&mut h, Key::F5, Modifiers::NONE);
    wait(&mut h);
    assert_eq!(h.state().session().generation(), scans + 1, "F5 works again afterwards");
}

#[test]
fn map_pane_keeps_its_height_while_the_pointer_moves_over_it() {
    // At 150% scaling, where panel rounding made the map grow as the mouse
    // moved over it (each move repaints).
    let d = fixture();
    let p = d.path().to_str().unwrap().to_string();
    let mut h = Harness::builder()
        .with_size([1360.0, 880.0])
        .with_pixels_per_point(1.5)
        .build_eframe(move |cc| DiskTreeApp::new(cc, Some(p.clone())));
    wait(&mut h);
    let top = h.state().map_top_edge();
    let mut tops = Vec::new();
    for k in 0..120 {
        let x = 20.0 + (k % 50) as f32 * 22.0;
        let y = top + 60.0 + (k % 7) as f32 * 30.0;
        h.hover_at(egui::pos2(x, y));
        h.step();
        // Now and then long enough for a tooltip to open.
        std::thread::sleep(Duration::from_millis(if k % 40 == 39 { 900 } else { 5 }));
        h.step();
        tops.push(h.state().map_top_edge());
    }
    h.run_steps(3);
    let after = h.state().map_top_edge();
    assert!((after - top).abs() < 0.5, "map top moved from {top} to {after}: {:?}", &tops[..20]);
}

#[test]
fn map_pane_keeps_its_height_at_every_display_scale() {
    let d = fixture();
    for ppp in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
        let p = d.path().to_str().unwrap().to_string();
        let mut h = Harness::builder()
            .with_size([1360.0, 880.0])
            .with_pixels_per_point(ppp)
            .build_eframe(move |cc| DiskTreeApp::new(cc, Some(p.clone())));
        wait(&mut h);
        let top = h.state().map_top_edge();
        h.run_steps(200);
        let after = h.state().map_top_edge();
        assert!((after - top).abs() < 0.5, "at {ppp}x the map top moved from {top} to {after}");
    }
}

#[test]
fn ctrl_f_finds_files_and_a_result_click_selects_it() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::F, Modifiers::COMMAND);
    h.run_steps(2);
    h.event(egui::Event::Text("*.bin".into()));
    h.run_steps(1);
    key(&mut h, Key::Enter, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.query_by_label_contains("2 items").is_some(), "the count of matches shows");
    h.get_all_by_label("two.bin").last().unwrap().click();
    h.run_steps(2);
    assert_eq!(sel(&h), p(format!("{root}\\big\\two.bin")), "a clicked result is selected in the tree");
}

#[test]
fn a_bad_query_says_why() {
    let d = fixture();
    let mut h = app(d.path().to_str().unwrap());
    key(&mut h, Key::F, Modifiers::COMMAND);
    h.run_steps(2);
    h.event(egui::Event::Text(">1XB".into()));
    h.run_steps(1);
    key(&mut h, Key::Enter, Modifiers::NONE);
    assert!(h.query_by_label_contains("not a size unit").is_some());
}

#[test]
fn f5_keeps_open_folders_and_the_selection() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    key(&mut h, Key::ArrowRight, Modifiers::NONE); // open big
    key(&mut h, Key::ArrowRight, Modifiers::NONE); // into it
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\big\\two.bin")));
    fs::write(d.path().join("big").join("three.bin"), vec![5u8; 10]).unwrap();
    key(&mut h, Key::F5, Modifiers::NONE);
    wait(&mut h);
    assert_eq!(files(&h), 5, "it really scanned again");
    assert_eq!(sel(&h), p(format!("{root}\\big\\two.bin")), "same item selected");
    assert_eq!(h.get_all_by_label("three.bin").count(), 2, "big is still open (in the tree, and in Largest)");
    // Gone since the scan: the selection falls back to the top.
    fs::remove_file(d.path().join("big").join("two.bin")).unwrap();
    key(&mut h, Key::F5, Modifiers::NONE);
    wait(&mut h);
    assert_eq!(sel(&h), p(format!("{root}\\")));
}

#[test]
fn ctrl_f5_scans_only_the_selected_items_folder() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    key(&mut h, Key::ArrowRight, Modifiers::NONE); // open big
    key(&mut h, Key::ArrowRight, Modifiers::NONE); // into it
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\big\\two.bin")));
    fs::write(d.path().join("big").join("three.bin"), vec![5u8; 10]).unwrap();
    fs::write(d.path().join("small").join("not_yet.bin"), vec![5u8; 10]).unwrap();
    let scans = h.state().session().generation();
    key(&mut h, Key::F5, Modifiers::COMMAND);
    wait(&mut h);
    assert_eq!(h.state().session().generation(), scans + 1);
    assert_eq!(files(&h), 5, "big scanned again, small not");
    assert_eq!(sel(&h), p(format!("{root}\\big\\two.bin")), "same item selected");
    assert_eq!(h.get_all_by_label("three.bin").count(), 2, "big is still open (in the tree, and in Largest)");
    assert!(h.state().notice().is_some_and(|n| n.starts_with("Scanned") && n.contains("again")), "{:?}", h.state().notice());
}

#[test]
fn arrows_follow_the_largest_list_after_a_click_in_it() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    h.get_all_by_label("two.bin").last().unwrap().click();
    h.run_steps(2);
    assert_eq!(sel(&h), p(format!("{root}\\big\\two.bin")));
    key(&mut h, Key::Home, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\big\\one.bin")), "the list's first, not the tree's top");
    key(&mut h, Key::End, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\small\\s.txt")), "the list's last");
    key(&mut h, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\loose.dat")));
    // A click in the tree hands the arrows back to the tree.
    click_in_tree(&mut h, "big");
    key(&mut h, Key::Home, Modifiers::NONE);
    assert_eq!(sel(&h), p(format!("{root}\\")));
}

#[test]
fn a_file_type_lists_its_files() {
    let d = fixture();
    let mut h = app(d.path().to_str().unwrap());
    h.get_by_label("By file type").click();
    h.run_steps(2);
    h.get_by_label(".bin").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("2 items").is_some(), "Search shows the two .bin files");
}

#[test]
fn the_toolbar_fits_the_smallest_window() {
    let d = fixture();
    let p = d.path().to_str().unwrap().to_string();
    for w in [800.0, 1000.0, 1200.0] {
        let p = p.clone();
        let mut h = Harness::builder().with_size([w, 500.0]).build_eframe(move |cc| DiskTreeApp::new(cc, Some(p.clone())));
        wait(&mut h);
        let scan = h.get_by_label_contains("Scan").rect();
        // The path box: the only text box on the Largest files tab.
        let path = h.get_by_role(egui::Role::TextInput).rect();
        let names: &[&str] = if cfg!(windows) { &["Save as CSV", "Run as administrator"] } else { &["Save as CSV"] };
        for &name in names {
            let b = h.get_by_label(name).rect();
            assert!(scan.max.x <= b.min.x && path.max.x <= b.min.x, "{w}: {name} overlaps the path box or Scan");
            assert!(b.max.x <= w, "{w}: {name} is cut off");
        }
    }
}

fn ctrl_click_in_tree(h: &mut Harness<'static, DiskTreeApp>, label: &str) {
    h.get_all_by_label(label).min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x)).unwrap().click_modifiers(Modifiers::COMMAND);
    h.run_steps(2);
}

#[test]
fn ctrl_click_marks_several_and_one_confirm_deletes_them() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    click_in_tree(&mut h, "loose.dat");
    ctrl_click_in_tree(&mut h, "small");
    assert!(h.query_by_label_contains("2 items marked").is_some(), "the selected item joins: loose.dat and small");
    key(&mut h, Key::Delete, Modifiers::SHIFT);
    assert_eq!(h.state().batch_pending(), Some((2, true)));
    h.get_by_label("Delete permanently").click();
    h.run_steps(2);
    wait(&mut h);
    assert!(!d.path().join("loose.dat").exists() && !d.path().join("small").exists());
    assert!(d.path().join("big").exists());
    assert!(h.state().notice().unwrap().starts_with("Deleted: 2 items"), "{:?}", h.state().notice());
}

#[test]
fn a_plain_click_or_escape_unmarks() {
    let d = fixture();
    let mut h = app(d.path().to_str().unwrap());
    click_in_tree(&mut h, "loose.dat");
    ctrl_click_in_tree(&mut h, "small");
    ctrl_click_in_tree(&mut h, "small");
    assert!(h.query_by_label_contains("1 item marked").is_some(), "a second Ctrl+click unmarks");
    key(&mut h, Key::Escape, Modifiers::NONE);
    assert!(h.query_by_label_contains("marked").is_none());
    ctrl_click_in_tree(&mut h, "small");
    click_in_tree(&mut h, "big");
    assert!(h.query_by_label_contains("marked").is_none(), "a plain click unmarks");
    key(&mut h, Key::Delete, Modifiers::NONE);
    assert_eq!(h.state().batch_pending(), None, "Delete without marks is the single-item dialog");
    assert!(h.state().delete_pending().is_some());
}

#[test]
fn a_saved_scan_opens_from_the_command_line_and_stays_safe() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let p = disktree::scan::Progress::default();
    let t = disktree::walk::scan_walk_with(&root, &p, true).unwrap();
    let file = tempfile::tempdir().unwrap();
    let saved = file.path().join("x.dtree");
    t.save(fs::File::create(&saved).unwrap(), disktree::win::now_filetime(), false).unwrap();
    // The disk changes after the save: the folder "small" is now a file.
    fs::remove_dir_all(d.path().join("small")).unwrap();
    fs::write(d.path().join("small"), b"someone else's").unwrap();
    let s = saved.to_str().unwrap().to_string();
    let mut h = Harness::builder().with_size([1200.0, 800.0]).build_eframe(move |cc| DiskTreeApp::new(cc, Some(s.clone())));
    wait(&mut h);
    assert_eq!(files(&h), t.node(t.root).t_files, "the saved scan, not a new one");
    assert!(h.query_by_label_contains("Saved scan x.dtree").is_some(), "says it is a saved scan");
    // Deleting the saved "small" is refused: it is not what was scanned.
    click_in_tree(&mut h, "small");
    key(&mut h, Key::Delete, Modifiers::SHIFT);
    h.get_by_label("Delete permanently").click();
    h.run_steps(2);
    wait(&mut h);
    assert!(h.state().notice().unwrap().contains("changed"), "{:?}", h.state().notice());
    assert_eq!(fs::read(d.path().join("small")).unwrap(), b"someone else's");
}

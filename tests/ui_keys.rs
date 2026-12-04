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
    let small = Some((format!("{root}\\small"), true));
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

/// Start a slow permanent delete of `small` and return once it is running.
fn slow_delete_of_small(h: &mut Harness<'static, DiskTreeApp>) {
    h.state_mut().set_delete_delay(Duration::from_millis(1500));
    key(h, Key::End, Modifiers::NONE);
    key(h, Key::Delete, Modifiers::SHIFT);
    h.get_by_label("Delete permanently").click();
    h.run_steps(2);
    assert!(h.state().is_deleting());
}

#[test]
fn no_scan_starts_while_a_delete_runs() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    slow_delete_of_small(&mut h);
    let scans = h.state().scans_installed();
    // F5, and Enter in the path box: both refused while deleting. (A scan of
    // this tiny folder can finish within a frame, so count finished scans
    // rather than asking whether one is running.)
    key(&mut h, Key::F5, Modifiers::NONE);
    assert!(!h.state().is_scanning(), "F5 started a scan during a delete");
    key(&mut h, Key::L, Modifiers::COMMAND);
    key(&mut h, Key::Enter, Modifiers::NONE);
    assert!(!h.state().is_scanning(), "Enter started a scan during a delete");
    wait(&mut h);
    assert_eq!(h.state().scans_installed(), scans, "no scan ran during the delete");
    assert!(!d.path().join("small").exists());
    key(&mut h, Key::Escape, Modifiers::NONE); // leave the path box
    key(&mut h, Key::F5, Modifiers::NONE);
    wait(&mut h);
    assert_eq!(h.state().scans_installed(), scans + 1, "F5 works again afterwards");
}

#[test]
fn a_delete_finishing_after_a_new_scan_leaves_the_new_tree_alone() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let other = tempfile::tempdir().unwrap();
    for i in 0..3 {
        fs::write(other.path().join(format!("f{i}.bin")), vec![9u8; 1000]).unwrap();
    }
    let mut h = app(&root);
    slow_delete_of_small(&mut h);
    // A scan that slipped through (any route): the tree is replaced.
    h.state_mut().install_scan_now(other.path().to_str().unwrap());
    let files = h.state().root_files();
    wait(&mut h);
    assert!(!d.path().join("small").exists(), "the delete itself ran");
    assert_eq!(h.state().root_files(), files, "the new tree was not touched");
    assert_eq!(h.state().selected_path(), Some(format!("{}\\", other.path().to_str().unwrap())));
    assert!(h.state().notice().unwrap_or_default().contains("F5"), "{:?}", h.state().notice());
}

#[test]
fn windows_menu_follows_the_delete_rules() {
    let d = fixture();
    let root = d.path().to_str().unwrap().to_string();
    let mut h = app(&root);
    assert_eq!(h.state().menu_guarded(), Some(true), "the scanned root: no Delete / Cut / Rename");
    key(&mut h, Key::End, Modifiers::NONE);
    assert_eq!(h.state().menu_guarded(), Some(false), "an ordinary folder keeps them");
    slow_delete_of_small(&mut h);
    key(&mut h, Key::Home, Modifiers::NONE);
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(h.state().menu_guarded(), Some(true), "while a delete runs");
    wait(&mut h);
}

mod after_a_windows_command {
    use super::*;
    use disktree::ui::app::Probe;

    fn setup(probe: impl Fn(&str) -> Probe + Send + Sync + 'static) -> (tempfile::TempDir, Harness<'static, DiskTreeApp>, String) {
        let d = fixture();
        let root = d.path().to_str().unwrap().to_string();
        let mut h = app(&root);
        h.state_mut().set_probe(probe, Duration::from_millis(300));
        key(&mut h, Key::End, Modifiers::NONE); // "small"
        (d, h, root)
    }

    fn run(h: &mut Harness<'static, DiskTreeApp>, verb: &str) {
        let ctx = h.ctx.clone();
        h.state_mut().after_windows_command(&ctx, verb);
        let start = Instant::now();
        while h.state().is_watching() {
            assert!(start.elapsed() < Duration::from_secs(5));
            h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        h.run_steps(2);
    }

    #[test]
    fn deleted_and_not_found_leaves_the_tree() {
        let (_d, mut h, root) = setup(|_| Probe::Missing);
        let before = h.state().root_files();
        run(&mut h, "delete");
        assert_eq!(h.state().root_files(), before - 1);
        assert_eq!(sel(&h), format!("{root}\\"));
    }

    #[test]
    fn access_denied_or_network_down_keeps_the_item() {
        let (_d, mut h, root) = setup(|_| Probe::Failed("Access is denied. (os error 5)".into()));
        let before = h.state().root_files();
        run(&mut h, "delete");
        assert_eq!(h.state().root_files(), before, "an error is not proof of deletion");
        assert_eq!(sel(&h), format!("{root}\\small"));
        assert!(h.state().notice().unwrap().contains("Couldn't check"));
    }

    #[test]
    fn a_share_that_drops_for_a_moment_then_answers_keeps_the_item() {
        let calls = std::sync::atomic::AtomicU32::new(0);
        let (_d, mut h, _root) = setup(move |_| {
            if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 2 {
                Probe::Failed("The network name cannot be found. (os error 67)".into())
            } else {
                Probe::Present
            }
        });
        let before = h.state().root_files();
        run(&mut h, "properties");
        assert_eq!(h.state().root_files(), before);
        assert_eq!(h.state().notice(), None);
    }

    #[test]
    fn renamed_or_moved_is_not_counted_as_deleted() {
        let (_d, mut h, _root) = setup(|_| Probe::Missing);
        let before = h.state().root_files();
        run(&mut h, "rename");
        assert_eq!(h.state().root_files(), before, "the data still exists somewhere");
        assert!(h.state().notice().unwrap().contains("F5"));
    }

    #[test]
    fn an_answer_after_a_rescan_is_dropped() {
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("x.bin"), vec![1u8; 10]).unwrap();
        let (_d, mut h, _root) = setup(|_| {
            std::thread::sleep(Duration::from_millis(200));
            Probe::Missing
        });
        let ctx = h.ctx.clone();
        h.state_mut().after_windows_command(&ctx, "delete");
        h.state_mut().install_scan_now(other.path().to_str().unwrap());
        let files = h.state().root_files();
        std::thread::sleep(Duration::from_millis(400));
        h.run_steps(4);
        assert!(!h.state().is_watching());
        assert_eq!(h.state().root_files(), files);
    }

    #[test]
    fn probe_of_real_paths() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().to_str().unwrap();
        assert_eq!(disktree::ui::app::probe_path(p), Probe::Present);
        assert_eq!(disktree::ui::app::probe_path(&format!("{p}\\nope")), Probe::Missing);
        assert_eq!(disktree::ui::app::probe_path(&format!("{p}\\nope\\deeper")), Probe::Missing, "path not found too");
    }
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

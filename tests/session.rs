//! The session's rules, without a window: one job at a time, which items
//! can be deleted, and what happens after a Windows menu command.

use disktree::model::flags;
use disktree::scan::ScanRequest;
use disktree::session::{Disk, Event, Probe, Session, probe_path};
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("big")).unwrap();
    fs::write(d.path().join("big").join("one.bin"), vec![1u8; 300_000]).unwrap();
    fs::create_dir(d.path().join("small")).unwrap();
    fs::write(d.path().join("small").join("s.txt"), vec![3u8; 50_000]).unwrap();
    d
}

fn req(path: &str) -> ScanRequest {
    ScanRequest { path: path.to_string(), force_walk: true, skip_streams: true }
}

/// Poll until `done` says so; returns every event seen.
fn until(s: &mut Session, mut done: impl FnMut(&Session, &[Event]) -> bool) -> Vec<Event> {
    let start = Instant::now();
    let mut seen = Vec::new();
    loop {
        seen.extend(s.poll());
        if done(s, &seen) {
            return seen;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "timed out; events so far: {seen:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn scanned(root: &str, disk: Disk) -> Session {
    let mut s = Session::new(disk, || {});
    s.scan(req(root)).unwrap();
    until(&mut s, |_, e| e.contains(&Event::Scanned));
    s
}

fn node(s: &Session, name: &str) -> u32 {
    let t = s.tree().unwrap();
    (0..t.nodes.len() as u32).find(|&i| t.name(i) == name && !t.node(i).has(flags::DELETED)).unwrap()
}

fn files(s: &Session) -> u64 {
    let t = s.tree().unwrap();
    t.node(t.root).t_files
}

fn notices(events: &[Event]) -> Vec<String> {
    events.iter().filter_map(|e| if let Event::Notice(m, _) = e { Some(m.clone()) } else { None }).collect()
}

/// A real delete that waits first, so a test can act while it runs.
fn slow_disk() -> Disk {
    Disk {
        delete: Arc::new(|p, perm| {
            std::thread::sleep(Duration::from_millis(600));
            disktree::win::delete_path(p, perm)
        }),
        ..Disk::default()
    }
}

#[test]
fn delete_removes_the_item_from_disk_and_tree() {
    let d = fixture();
    let mut s = scanned(d.path().to_str().unwrap(), Disk::default());
    let before = files(&s);
    s.delete(node(&s, "small"), true).unwrap();
    let ev = until(&mut s, |s, _| !s.is_busy());
    assert!(ev.contains(&Event::Removed), "{ev:?}");
    assert!(!d.path().join("small").exists());
    assert_eq!(files(&s), before - 1);
    assert!(notices(&ev)[0].starts_with("Deleted:"), "{ev:?}");
}

#[test]
fn no_scan_starts_while_a_delete_runs() {
    let d = fixture();
    let mut s = scanned(d.path().to_str().unwrap(), slow_disk());
    s.delete(node(&s, "small"), true).unwrap();
    let generation = s.generation();
    assert!(s.scan(req(d.path().to_str().unwrap())).is_err(), "a scan during a delete would give its nodes new meanings");
    assert!(s.scanning().is_none());
    until(&mut s, |s, _| !s.is_busy());
    assert_eq!(s.generation(), generation);
    s.scan(req(d.path().to_str().unwrap())).unwrap();
    until(&mut s, |_, e| e.contains(&Event::Scanned));
    assert_eq!(s.generation(), generation + 1, "scans work again afterwards");
}

#[test]
fn what_can_be_deleted() {
    let d = fixture();
    let mut s = scanned(d.path().to_str().unwrap(), slow_disk());
    let root = s.tree().unwrap().root;
    assert!(s.delete_blocked(root).is_some(), "the scanned folder itself");
    assert_eq!(s.delete_blocked(node(&s, "big")), None, "an ordinary folder");
    s.delete(node(&s, "small"), true).unwrap();
    assert!(s.delete_blocked(node(&s, "big")).is_some(), "anything while a delete runs");
    assert!(s.delete(node(&s, "big"), true).is_err());
    until(&mut s, |s, _| !s.is_busy());
    assert!(d.path().join("big").exists());
}

mod after_a_windows_command {
    use super::*;

    fn setup(probe: impl Fn(&str) -> Probe + Send + Sync + 'static) -> (tempfile::TempDir, Session) {
        let d = fixture();
        let disk = Disk { probe: Arc::new(probe), watch_limit: Duration::from_millis(300), ..Disk::default() };
        let s = scanned(d.path().to_str().unwrap(), disk);
        (d, s)
    }

    fn run(s: &mut Session, verb: &str) -> Vec<Event> {
        s.watch_after_command(node(s, "small"), verb);
        until(s, |s, _| !s.is_watching())
    }

    #[test]
    fn deleted_and_not_found_leaves_the_tree() {
        let (_d, mut s) = setup(|_| Probe::Missing);
        let before = files(&s);
        let ev = run(&mut s, "delete");
        assert!(ev.contains(&Event::Removed));
        assert_eq!(files(&s), before - 1);
    }

    #[test]
    fn access_denied_or_network_down_keeps_the_item() {
        let (_d, mut s) = setup(|_| Probe::Failed("Access is denied. (os error 5)".into()));
        let before = files(&s);
        let ev = run(&mut s, "delete");
        assert_eq!(files(&s), before, "an error is not proof of deletion");
        assert!(notices(&ev)[0].contains("Couldn't check"));
    }

    #[test]
    fn a_share_that_drops_for_a_moment_then_answers_keeps_the_item() {
        let calls = std::sync::atomic::AtomicU32::new(0);
        let (_d, mut s) = setup(move |_| {
            if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 2 {
                Probe::Failed("The network name cannot be found. (os error 67)".into())
            } else {
                Probe::Present
            }
        });
        let before = files(&s);
        let ev = run(&mut s, "properties");
        assert_eq!(files(&s), before);
        assert!(ev.is_empty(), "{ev:?}");
    }

    #[test]
    fn renamed_or_moved_is_not_counted_as_deleted() {
        let (_d, mut s) = setup(|_| Probe::Missing);
        let before = files(&s);
        let ev = run(&mut s, "rename");
        assert_eq!(files(&s), before, "the data still exists somewhere");
        assert!(notices(&ev)[0].contains("F5"));
    }

    #[test]
    fn an_answer_after_a_rescan_is_dropped() {
        let other = tempfile::tempdir().unwrap();
        // Enough items that the watched node's id is a real, removable item
        // in the new tree too: a stale answer applied there would show.
        for k in 0..6 {
            fs::create_dir(other.path().join(format!("d{k}"))).unwrap();
            fs::write(other.path().join(format!("d{k}")).join("x.bin"), vec![1u8; 10]).unwrap();
        }
        use std::sync::atomic::{AtomicBool, Ordering};
        // The watcher's answer is held back until the rescan has finished,
        // so it is certain to arrive late.
        let (release, answered) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (r2, a2) = (release.clone(), answered.clone());
        let probe = move |_: &str| {
            while !r2.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            a2.store(true, Ordering::SeqCst);
            Probe::Missing
        };
        // Every worker calls `wake` after it has sent its answer, so a new
        // wake after the release means the watcher's answer is in the
        // channel: the polls below are sure to see it if it is not dropped.
        let wakes = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let w2 = wakes.clone();
        let d = fixture();
        let disk = Disk { probe: Arc::new(probe), watch_limit: Duration::from_millis(300), ..Disk::default() };
        let mut s = Session::new(disk, move || {
            w2.fetch_add(1, Ordering::SeqCst);
        });
        s.scan(req(d.path().to_str().unwrap())).unwrap();
        until(&mut s, |_, e| e.contains(&Event::Scanned));
        let watched = node(&s, "small");
        s.watch_after_command(watched, "delete");
        s.scan(req(other.path().to_str().unwrap())).unwrap();
        let mut ev = until(&mut s, |_, e| e.contains(&Event::Scanned));
        {
            let t = s.tree().unwrap();
            assert!((watched as usize) < t.nodes.len() && watched != t.root, "the stale id names a real item now");
        }
        assert!(!answered.load(Ordering::SeqCst), "the watcher answered before the rescan ended");
        let files_now = files(&s);
        let woken = wakes.load(Ordering::SeqCst);
        release.store(true, Ordering::SeqCst);
        let t0 = Instant::now();
        while wakes.load(Ordering::SeqCst) == woken {
            assert!(t0.elapsed() < Duration::from_secs(20), "the watcher never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(answered.load(Ordering::SeqCst));
        ev.extend(s.poll());
        assert!(!ev.contains(&Event::Removed), "{ev:?}");
        assert_eq!(files(&s), files_now);
    }

    #[test]
    fn probe_of_real_paths() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().to_str().unwrap();
        assert_eq!(probe_path(p), Probe::Present);
        assert_eq!(probe_path(&format!("{p}\\nope")), Probe::Missing);
        assert_eq!(probe_path(&format!("{p}\\nope\\deeper")), Probe::Missing, "path not found too");
    }
}

mod stop {
    use super::*;

    fn with_scanner(
        f: impl Fn(&ScanRequest, &disktree::scan::Progress) -> Result<disktree::model::Tree, String> + Send + Sync + 'static,
    ) -> Session {
        Session::new(Disk { scan: Arc::new(f), stop_grace: Duration::from_millis(200), ..Disk::default() }, || {})
    }

    #[test]
    fn a_stopped_walk_keeps_what_it_read() {
        let d = fixture();
        // Stopped before it starts: still a tree, marked as partial.
        let mut s = with_scanner(|r, p| {
            p.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            disktree::scan::scan(r, p)
        });
        s.scan(req(d.path().to_str().unwrap())).unwrap();
        s.stop_scan();
        let ev = until(&mut s, |s, _| !s.is_busy());
        assert!(ev.contains(&Event::Scanned), "{ev:?}");
        let t = s.tree().unwrap();
        assert!(t.stats.stopped);
        assert!(t.stats.note.as_deref().unwrap().contains("stopped before the end"));
    }

    #[test]
    fn a_scanner_stuck_on_a_slow_drive_is_let_go() {
        let d = fixture();
        // A scanner that never answers (and ignores Stop) for one path,
        // as a call to a dead share can.
        let mut s2 = with_scanner(|r, p| {
            if r.path.ends_with("slow") {
                std::thread::sleep(Duration::from_secs(10));
                return Err("never".into());
            }
            disktree::scan::scan(r, p)
        });
        s2.scan(req(d.path().to_str().unwrap())).unwrap();
        until(&mut s2, |_, e| e.contains(&Event::Scanned));
        let files_before = files(&s2);
        s2.scan(req(&format!("{}\\slow", d.path().display()))).unwrap();
        let t0 = Instant::now();
        s2.stop_scan();
        let ev = until(&mut s2, |s, _| !s.is_busy());
        assert!(t0.elapsed() < Duration::from_secs(2), "let go after the grace time, not after the scanner");
        assert!(notices(&ev)[0].contains("did not answer"), "{ev:?}");
        assert_eq!(files(&s2), files_before, "the last tree stays");
        s2.scan(req(d.path().to_str().unwrap())).unwrap();
        until(&mut s2, |_, e| e.contains(&Event::Scanned));
    }

    #[test]
    fn a_cancelled_scan_is_a_notice_not_a_failure() {
        let mut s = with_scanner(|_, _| Err("cancelled".into()));
        s.scan(req("C:\\")).unwrap();
        let ev = until(&mut s, |s, _| !s.is_busy());
        assert_eq!(ev, vec![Event::Notice("Scan stopped.".into(), false)]);
    }
}

mod batch {
    use super::*;

    fn wide_fixture() -> tempfile::TempDir {
        let d = fixture();
        fs::write(d.path().join("a.tmp"), vec![1u8; 10_000]).unwrap();
        fs::write(d.path().join("b.tmp"), vec![1u8; 10_000]).unwrap();
        d
    }

    #[test]
    fn several_items_go_one_after_another_with_one_summary() {
        let d = wide_fixture();
        let mut s = scanned(d.path().to_str().unwrap(), Disk::default());
        let before = files(&s);
        // big/one.bin is inside big: big takes it.
        let items = [node(&s, "a.tmp"), node(&s, "big"), node(&s, "one.bin"), node(&s, "b.tmp")];
        s.delete_many(&items, true).unwrap();
        assert!(s.is_busy());
        let ev = until(&mut s, |s, _| !s.is_busy());
        assert!(!d.path().join("a.tmp").exists() && !d.path().join("big").exists() && !d.path().join("b.tmp").exists());
        assert!(d.path().join("small").exists());
        assert_eq!(files(&s), before - 3, "a.tmp, b.tmp and big's one file");
        let n = notices(&ev);
        assert_eq!(n.len(), 1, "one summary: {n:?}");
        assert!(n[0].starts_with("Deleted: 3 items"), "{n:?}");
    }

    #[test]
    fn an_item_changed_since_the_scan_is_skipped_and_named() {
        let d = wide_fixture();
        let mut s = scanned(d.path().to_str().unwrap(), Disk::default());
        fs::remove_file(d.path().join("b.tmp")).unwrap();
        s.delete_many(&[node(&s, "a.tmp"), node(&s, "b.tmp")], true).unwrap();
        let ev = until(&mut s, |s, _| !s.is_busy());
        let n = notices(&ev);
        assert!(n[0].starts_with("Deleted: 1 item") && n[0].contains("Skipped 1: b.tmp"), "{n:?}");
        assert!(!d.path().join("a.tmp").exists());
    }

    #[test]
    fn nothing_deletable_is_refused_with_the_reasons() {
        let d = wide_fixture();
        let mut s = scanned(d.path().to_str().unwrap(), Disk::default());
        let root = s.tree().unwrap().root;
        let e = s.delete_many(&[root], true).unwrap_err();
        assert!(e.contains("Nothing was deleted") && e.contains("scanned drive or folder"), "{e}");
        assert!(!s.is_busy());
    }

    #[test]
    fn both_names_of_a_hard_linked_file_count_once() {
        // 1 MB file with a second name: deleting both frees 1 MB, not 2,
        // in either order, and no data is left to other links.
        for first in ["x.bin", "y.bin"] {
            let d = wide_fixture();
            fs::write(d.path().join("x.bin"), vec![3u8; 1 << 20]).unwrap();
            fs::hard_link(d.path().join("x.bin"), d.path().join("y.bin")).unwrap();
            let mut s = scanned(d.path().to_str().unwrap(), Disk::default());
            let other = if first == "x.bin" { "y.bin" } else { "x.bin" };
            s.delete_many(&[node(&s, first), node(&s, other)], true).unwrap();
            let ev = until(&mut s, |s, _| !s.is_busy());
            let n = notices(&ev);
            assert!(n[0].starts_with("Deleted: 2 items (1.00 MB)"), "{n:?}");
            assert!(!n[0].contains("hard links"), "{n:?}");
        }
        // One name only: nothing is freed, and the summary says why.
        let d = wide_fixture();
        fs::write(d.path().join("x.bin"), vec![3u8; 1 << 20]).unwrap();
        fs::hard_link(d.path().join("x.bin"), d.path().join("y.bin")).unwrap();
        let mut s = scanned(d.path().to_str().unwrap(), Disk::default());
        let counted = if s.tree().unwrap().node(node(&s, "x.bin")).t_alloc > 0 { "x.bin" } else { "y.bin" };
        s.delete_many(&[node(&s, counted), node(&s, "a.tmp")], true).unwrap();
        let ev = until(&mut s, |s, _| !s.is_busy());
        let n = notices(&ev);
        assert!(n[0].contains("Other hard links still use"), "{n:?}");
    }

    #[test]
    fn an_error_or_a_cancel_stops_the_rest() {
        for (answer, says) in [(Err("Access is denied".to_string()), "Stopped at"), (Ok(false), "Cancelled; 2 not deleted")] {
            let d = wide_fixture();
            let disk = Disk {
                delete: Arc::new(move |p, perm| if p.ends_with("a.tmp") { answer.clone() } else { disktree::win::delete_path(p, perm) }),
                ..Disk::default()
            };
            let mut s = scanned(d.path().to_str().unwrap(), disk);
            s.delete_many(&[node(&s, "a.tmp"), node(&s, "b.tmp")], true).unwrap();
            let ev = until(&mut s, |s, _| !s.is_busy());
            let n = notices(&ev);
            assert!(n[0].contains(says), "{n:?}");
            assert!(d.path().join("b.tmp").exists(), "the rest is left alone");
        }
    }
}

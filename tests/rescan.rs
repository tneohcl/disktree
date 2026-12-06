//! Scanning one folder again: the new contents replace the old, totals and
//! hard links come out as a full scan would count them, and the rest of
//! the tree is kept.

use disktree::model::{Entry, ScanMode, ScanStats, Tree, TreeBuilder, VolumeInfo, flags};
use disktree::scan::ScanRequest;
use disktree::session::{Disk, Event, Session};
use std::fs;
use std::time::{Duration, Instant};

const R: u32 = TreeBuilder::ROOT;

fn find(t: &Tree, path: &[&str]) -> u32 {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    t.find_below_root(&names).unwrap_or_else(|| panic!("{path:?} not found"))
}

/// Both trees have the same live items, each with the same totals.
fn same_totals(a: &Tree, b: &Tree) {
    let live = |t: &Tree| (0..t.nodes.len() as u32).filter(|&i| !t.node(i).has(flags::DELETED)).count();
    assert_eq!(live(a), live(b), "live items");
    for i in 0..a.nodes.len() as u32 {
        if a.node(i).has(flags::DELETED) {
            continue;
        }
        let j = b.find_below_root(&a.names_below_root(i)).unwrap_or_else(|| panic!("{} missing", a.path(i)));
        let (x, y) = (a.node(i), b.node(j));
        assert_eq!(
            (x.alloc, x.t_size, x.t_alloc, x.t_files, x.t_dirs, x.t_mtime, x.flags),
            (y.alloc, y.t_size, y.t_alloc, y.t_files, y.t_dirs, y.t_mtime, y.flags),
            "{}",
            a.path(i)
        );
        assert_eq!(a.ext_name(i), b.ext_name(j), "{}", a.path(i));
    }
}

fn file(size: u64, mtime: u64) -> Entry {
    Entry { size, alloc: size.div_ceil(4096) * 4096, mtime, ..Default::default() }
}

/// A walk of `C:\b` with file IDs: (name, size, file ID).
fn walk_of_b(files: &[(&str, u64, u64)]) -> Tree {
    let mut s = TreeBuilder::new(r"C:\b");
    let mut seen: Vec<u64> = Vec::new();
    for &(name, size, id) in files {
        let mut e = file(size, 1);
        if seen.contains(&id) {
            e.flags |= flags::LINK_DUP;
        }
        seen.push(id);
        let n = s.add(R, name, e);
        s.add_link(id, n);
    }
    s.finish(ScanStats::default())
}

#[test]
fn a_folder_scanned_again_replaces_its_contents_and_keeps_the_rest() {
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    b.add(a, "x.iso", file(100_000, 5));
    let bd = b.add(R, "b", Entry::dir());
    b.add(bd, "y.txt", file(50_000, 9));
    let c = b.add(bd, "c", Entry { flags: flags::ERROR, ..Entry::dir() });
    b.add(c, "z.mov", file(10_000, 7));
    let t = b.finish(ScanStats { errors: 1, ..Default::default() });

    let mut s = TreeBuilder::new(r"C:\b");
    s.set_root_entry(Entry { is_dir: true, mtime: 4, ..Default::default() });
    s.add(R, "y.txt", file(70_000, 3));
    s.add(R, "w.flac", file(5_000, 11));
    let d = s.add(R, "d", Entry::dir());
    s.add(d, "q", file(1, 2));
    let u = t.with_folder(find(&t, &["b"]), &s.finish(ScanStats::default()), None).unwrap();

    let mut f = TreeBuilder::new(r"C:\");
    let a = f.add(R, "a", Entry::dir());
    f.add(a, "x.iso", file(100_000, 5));
    let bd = f.add(R, "b", Entry { mtime: 4, ..Entry::dir() });
    f.add(bd, "y.txt", file(70_000, 3));
    f.add(bd, "w.flac", file(5_000, 11));
    let d = f.add(bd, "d", Entry::dir());
    f.add(d, "q", file(1, 2));
    same_totals(&u, &f.finish(ScanStats::default()));
    assert_eq!(u.stats.errors, 0, "the unreadable folder left with the old contents");
    assert!(u.ext_summary().iter().any(|e| u.exts[e.ext as usize] == "flac"), "a new extension is known");
    assert!(!u.ext_summary().iter().any(|e| u.exts[e.ext as usize] == "mov"), "a gone one is not");
    assert_eq!(t.node(t.root).t_files, 3, "the old tree is left as it was");
}

/// a\x and b\y are two names of file 42; `counted_in_a` says which holds
/// the bytes. Then b is scanned again.
fn linked(counted_in_a: bool, mode: ScanMode) -> Tree {
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    let dup = |on: bool| Entry { flags: if on { flags::LINK_DUP } else { 0 }, ..file(100_000, 1) };
    let x = b.add(a, "x", dup(!counted_in_a));
    let bd = b.add(R, "b", Entry::dir());
    let y = b.add(bd, "y", dup(counted_in_a));
    b.add_link(42, x);
    b.add_link(42, y);
    b.finish(ScanStats { mode, ..Default::default() })
}

fn again(t: &Tree, files: &[(&str, u64, u64)]) -> Tree {
    t.with_folder(find(t, &["b"]), &walk_of_b(files), None).unwrap()
}

#[test]
fn a_hard_link_to_a_file_outside_counts_once_wherever_it_was_counted() {
    for counted_in_a in [true, false] {
        let u = again(&linked(counted_in_a, ScanMode::Walk), &[("y", 100_000, 42)]);
        assert_eq!((u.node(u.root).t_files, u.node(u.root).t_size), (2, 100_000), "one copy ({counted_in_a})");
        let dups = [["a", "x"], ["b", "y"]].iter().filter(|p| u.node(find(&u, &p[..])).has(flags::LINK_DUP)).count();
        assert_eq!(dups, 1, "one name holds the bytes");
        if counted_in_a {
            assert!(!u.node(find(&u, &["a", "x"])).has(flags::LINK_DUP), "the name that counted still does");
        }
        // And it still counts once after it is deleted from the new tree.
        let mut v = u.clone();
        v.remove(find(&v, &["b", "y"]));
        assert_eq!(v.node(v.root).t_size, 100_000);
    }
}

#[test]
fn hard_links_are_matched_by_file_id_not_by_name() {
    let t = linked(true, ScanMode::Walk);
    let renamed = again(&t, &[("y renamed", 100_000, 42)]);
    assert_eq!(renamed.node(renamed.root).t_size, 100_000, "a renamed link is still the same file");
    let replaced = again(&t, &[("y", 100_000, 99)]);
    assert_eq!(replaced.node(replaced.root).t_size, 200_000, "another file of the same size at that name is another file");
    let two = again(&t, &[("y", 100_000, 42), ("y2", 100_000, 42)]);
    assert_eq!((two.node(two.root).t_size, two.node(two.root).t_files), (100_000, 3));
    let own = again(&t, &[("p", 100_000, 7), ("p2", 100_000, 7)]);
    assert_eq!(own.node(own.root).t_size, 200_000, "a\\x, and p once");
    assert!(!own.node(find(&own, &["a", "x"])).has(flags::LINK_DUP), "x has no other name now");
}

#[test]
fn an_mft_tree_matches_a_walks_file_id_by_record_number_and_keeps_index_sizes() {
    let t = linked(false, ScanMode::Mft);
    let u = again(&t, &[("y", 100_000, (3 << 48) | 42)]);
    assert_eq!(u.node(u.root).t_size, 100_000, "record 42, sequence 3 is record 42");

    let mut b = TreeBuilder::new(r"C:\");
    let bd = b.add(R, "b", Entry { alloc: 8192, ..Entry::dir() });
    b.add(bd, "sub", Entry { alloc: 4096, ..Entry::dir() });
    let t = b.finish(ScanStats { mode: ScanMode::Mft, ..Default::default() });
    let mut s = TreeBuilder::new(r"C:\b");
    s.add(R, "sub", Entry::dir());
    s.add(R, "new", Entry::dir());
    let u = t.with_folder(find(&t, &["b"]), &s.finish(ScanStats::default()), None).unwrap();
    assert_eq!(u.node(find(&u, &["b"])).alloc, 8192, "the folder keeps its index size");
    assert_eq!(u.node(find(&u, &["b", "sub"])).alloc, 4096);
    assert_eq!(u.node(u.root).t_alloc, 12288);
}

#[test]
fn the_not_scanned_filler_is_sized_again_from_the_drive() {
    let mut b = TreeBuilder::new(r"C:\");
    let bd = b.add(R, "b", Entry::dir());
    b.add(bd, "old", file(4096, 1));
    b.add(R, "[not scanned: system & unreadable]", Entry { size: 40_960, alloc: 40_960, flags: flags::SYNTHETIC, ..Default::default() });
    let vol = |used: u64| VolumeInfo { total: 1 << 30, free: (1 << 30) - used, cluster: 4096, fs: "NTFS".into() };
    let t = b.finish(ScanStats { mode: ScanMode::Walk, volume: Some(vol(45_056)), ..Default::default() });
    // A folder unreadable before (counted in the filler) is read now.
    let mut s = TreeBuilder::new(r"C:\b");
    s.add(R, "old", file(4096, 1));
    s.add(R, "was hidden", file(20_480, 1));
    let u = t.with_folder(find(&t, &["b"]), &s.finish(ScanStats::default()), Some(vol(45_056))).unwrap();
    assert_eq!(u.node(u.root).t_alloc, 45_056, "the drive's used space, not more");
    let filler = find(&u, &["[not scanned: system & unreadable]"]);
    assert_eq!(u.node(filler).t_alloc, 20_480);
    // Without the drive's numbers the filler is kept as it was.
    let s2 = walk_of_b(&[("old", 4096, 1)]);
    let k = t.with_folder(find(&t, &["b"]), &s2, None).unwrap();
    assert_eq!(k.node(find(&k, &["[not scanned: system & unreadable]"])).t_alloc, 40_960);
}

#[test]
fn the_root_a_file_or_a_deleted_folder_cannot_be_scanned_on_its_own() {
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    b.add(a, "f", file(1, 1));
    let mut t = b.finish(ScanStats::default());
    let sub = TreeBuilder::new("x").finish(ScanStats::default());
    assert!(t.with_folder(t.root, &sub, None).is_err());
    assert!(t.with_folder(find(&t, &["a", "f"]), &sub, None).is_err());
    let a = find(&t, &["a"]);
    t.remove(a);
    assert!(t.with_folder(a, &sub, None).is_err());
}

#[cfg(windows)]
#[test]
fn a_tree_with_a_folder_scanned_again_saves_and_loads() {
    let t = again(&linked(false, ScanMode::Walk), &[("y", 100_000, 42)]);
    let t = again(&t, &[("y", 100_000, 42), ("z", 5, 8)]);
    let mut v = Vec::new();
    t.save(&mut v, 1, false).unwrap();
    let u = Tree::load(&v).unwrap().tree;
    same_totals(&t, &u);
    assert_eq!(u.node(u.root).t_size, 100_005);
}

fn until(s: &mut Session, mut done: impl FnMut(&[Event]) -> bool) -> Vec<Event> {
    let start = Instant::now();
    let mut seen = Vec::new();
    loop {
        seen.extend(s.poll());
        if done(&seen) {
            return seen;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "timed out; events so far: {seen:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn live(s: &Session, name: &str) -> u32 {
    let t = s.tree().unwrap();
    (0..t.nodes.len() as u32).find(|&i| t.name(i) == name && !t.node(i).has(flags::DELETED)).unwrap()
}

fn fixture() -> (tempfile::TempDir, Session) {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("big")).unwrap();
    fs::write(d.path().join("big").join("one.bin"), vec![1u8; 300_000]).unwrap();
    fs::create_dir(d.path().join("small")).unwrap();
    fs::write(d.path().join("small").join("s.txt"), vec![3u8; 50_000]).unwrap();
    fs::hard_link(d.path().join("big").join("one.bin"), d.path().join("small").join("link.bin")).unwrap();
    let mut s = Session::new(Disk::default(), || {});
    s.scan(ScanRequest { path: d.path().to_str().unwrap().into(), force_walk: true, skip_streams: true }).unwrap();
    until(&mut s, |e| e.contains(&Event::Scanned));
    (d, s)
}

fn refreshed(ev: &[Event]) -> bool {
    ev.iter().any(|e| matches!(e, Event::Refreshed(_)))
}

#[test]
fn the_session_scans_one_folder_again_on_disk() {
    let (d, mut s) = fixture();
    let t = s.tree().unwrap();
    assert_eq!(t.node(t.root).t_size, 350_000, "the hard link counts once");
    assert!(s.rescan_blocked(t.root).is_some(), "the root is F5's");
    assert!(s.rescan_blocked(live(&s, "one.bin")).is_some(), "a file is not a folder");

    fs::write(d.path().join("small").join("new.bin"), vec![2u8; 70_000]).unwrap();
    fs::remove_file(d.path().join("small").join("s.txt")).unwrap();
    fs::rename(d.path().join("small").join("link.bin"), d.path().join("small").join("renamed.bin")).unwrap();
    s.rescan_folder(live(&s, "small")).unwrap();
    assert!(s.rescan_folder(live(&s, "small")).is_err(), "one scan at a time");
    let ev = until(&mut s, refreshed);
    assert!(ev.iter().any(|e| matches!(e, Event::Refreshed(m) if m.contains("2 files"))), "{ev:?}");
    let t = s.tree().unwrap();
    assert_eq!(t.node(t.root).t_files, 3);
    assert_eq!(t.node(t.root).t_size, 370_000, "the renamed hard link still counts once");
    assert_eq!(s.kinds().len(), t.nodes.len(), "every item has a kind");

    // A folder that is gone now is refused, on the worker.
    fs::remove_dir_all(d.path().join("big")).unwrap();
    let before = s.generation();
    s.rescan_folder(live(&s, "big")).unwrap();
    let ev = until(&mut s, |e| e.iter().any(|e| matches!(e, Event::Notice(..))));
    assert!(ev.iter().any(|e| matches!(e, Event::Notice(m, true) if m.contains("no longer"))), "{ev:?}");
    assert_eq!(s.generation(), before, "nothing changed");
}

#[test]
fn a_stopped_folder_scan_changes_nothing() {
    let (d, mut s) = fixture();
    fs::write(d.path().join("small").join("new.bin"), vec![2u8; 70_000]).unwrap();
    let before = (s.generation(), s.tree().unwrap().node(0).t_size);
    s.rescan_folder(live(&s, "small")).unwrap();
    s.stop_scan();
    let ev = until(&mut s, |e| e.iter().any(|e| matches!(e, Event::Notice(..))));
    assert!(ev.iter().any(|e| matches!(e, Event::Notice(m, false) if m.contains("nothing changed"))), "{ev:?}");
    assert!(!refreshed(&ev));
    assert_eq!((s.generation(), s.tree().unwrap().node(0).t_size), before);
}

fn again_at(t: &Tree, folder: &str, files: &[(&str, u64, u64)]) -> Tree {
    let mut s = TreeBuilder::new(&format!(r"C:\{folder}"));
    for &(name, size, id) in files {
        let n = s.add(R, name, file(size, 1));
        s.add_link(id, n);
    }
    t.with_folder(find(t, &[folder]), &s.finish(ScanStats::default()), None).unwrap()
}

#[test]
fn a_linked_file_that_grew_is_seen_at_its_new_size_by_every_name() {
    let u = again(&linked(true, ScanMode::Walk), &[("y", 200_000, 42)]);
    assert_eq!(u.node(u.root).t_size, 200_000);
    assert_eq!(u.node(find(&u, &["a", "x"])).size, 200_000, "the other name is the same file");
}

#[test]
fn scanning_the_folder_with_the_counted_name_again_keeps_it_counted_there() {
    let t = linked(true, ScanMode::Walk);
    let u = again_at(&t, "a", &[("x", 100_000, 42)]);
    assert!(!u.node(find(&u, &["a", "x"])).has(flags::LINK_DUP));
    assert!(u.node(find(&u, &["b", "y"])).has(flags::LINK_DUP), "the untouched folder is unchanged");
    assert_eq!(u.node(find(&u, &["b"])).t_size, 0);
}

#[test]
fn a_file_whose_other_name_moved_away_is_still_known_later() {
    // a\x and b\y are one file; y moves to c (empty at the scan). Scanning
    // b and then c again still counts the file once.
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    let x = b.add(a, "x", file(100_000, 1));
    let bd = b.add(R, "b", Entry::dir());
    let y = b.add(bd, "y", Entry { flags: flags::LINK_DUP, ..file(100_000, 1) });
    b.add(R, "c", Entry::dir());
    b.add_link(42, x);
    b.add_link(42, y);
    let t = b.finish(ScanStats::default());
    let t = again_at(&t, "b", &[]);
    let t = again_at(&t, "c", &[("y", 100_000, 42)]);
    assert_eq!(t.node(t.root).t_size, 100_000);
}

#[test]
fn the_drive_figures_are_updated_and_a_filler_can_come_back() {
    let vol = |used: u64| VolumeInfo { total: 1 << 30, free: (1 << 30) - used, cluster: 4096, fs: "NTFS".into() };
    let mut b = TreeBuilder::new(r"C:\");
    let bd = b.add(R, "b", Entry::dir());
    b.add(bd, "old", file(4096, 1));
    let t = b.finish(ScanStats { mode: ScanMode::Walk, volume: Some(vol(4096)), ..Default::default() });
    let u = t.with_folder(find(&t, &["b"]), &walk_of_b(&[("old", 4096, 1)]), Some(vol(16_384))).unwrap();
    assert_eq!(u.stats.volume.as_ref().unwrap().used(), 16_384);
    assert_eq!(u.node(find(&u, &["[not scanned: system & unreadable]"])).t_alloc, 12_288);
    // An MFT tree has no filler; its figures are still updated.
    let mut m = t.clone();
    m.stats.mode = ScanMode::Mft;
    let u = m.with_folder(find(&m, &["b"]), &walk_of_b(&[("old", 4096, 1)]), Some(vol(16_384))).unwrap();
    assert_eq!(u.stats.volume.as_ref().unwrap().used(), 16_384);
    assert!(u.find_below_root(&["[not scanned: system & unreadable]".to_string()]).is_none());
}

#[test]
fn a_windows_delete_seen_after_a_folder_scan_still_takes_the_item_out() {
    let (d, _) = fixture();
    // The item answers "gone" only after the folder scan has finished.
    let disk = Disk {
        probe: std::sync::Arc::new(|p: &str| {
            std::thread::sleep(Duration::from_millis(400));
            if p.ends_with("s.txt") { disktree::session::Probe::Missing } else { disktree::session::Probe::Present }
        }),
        ..Disk::default()
    };
    let mut s = Session::new(disk, || {});
    s.scan(ScanRequest { path: d.path().to_str().unwrap().into(), force_walk: true, skip_streams: true }).unwrap();
    until(&mut s, |e| e.contains(&Event::Scanned));
    s.watch_after_command(live(&s, "s.txt"), "delete");
    s.rescan_folder(live(&s, "big")).unwrap();
    until(&mut s, refreshed);
    let ev = until(&mut s, |e| e.contains(&Event::Removed));
    assert!(ev.iter().any(|e| matches!(e, Event::Notice(m, false) if m.contains("s.txt"))), "{ev:?}");
    let t = s.tree().unwrap();
    assert!(!(0..t.nodes.len() as u32).any(|i| t.name(i) == "s.txt" && !t.node(i).has(flags::DELETED)));
}

#[test]
fn a_windows_delete_seen_during_a_folder_scan_is_applied_after_it() {
    let (d, _) = fixture();
    for i in 0..2000 {
        fs::write(d.path().join("big").join(format!("f{i}.bin")), b"x").unwrap();
    }
    let disk = Disk {
        probe: std::sync::Arc::new(|p: &str| {
            if p.ends_with("s.txt") { disktree::session::Probe::Missing } else { disktree::session::Probe::Present }
        }),
        ..Disk::default()
    };
    let mut s = Session::new(disk, || {});
    s.scan(ScanRequest { path: d.path().to_str().unwrap().into(), force_walk: true, skip_streams: false }).unwrap();
    until(&mut s, |e| e.contains(&Event::Scanned));
    s.rescan_folder(live(&s, "big")).unwrap();
    s.watch_after_command(live(&s, "s.txt"), "delete");
    // The watcher answers at once; the folder scan takes longer.
    let ev = until(&mut s, |e| e.contains(&Event::Removed));
    let at = |f: fn(&Event) -> bool| ev.iter().position(f).unwrap();
    assert!(at(|e| matches!(e, Event::Refreshed(_))) < at(|e| *e == Event::Removed), "{ev:?}");
    let t = s.tree().unwrap();
    assert!(!(0..t.nodes.len() as u32).any(|i| t.name(i) == "s.txt" && !t.node(i).has(flags::DELETED)), "it stays deleted");
}

#[test]
fn a_file_restored_during_a_folder_scan_is_not_taken_out_afterwards() {
    let (d, _) = fixture();
    for i in 0..2000 {
        fs::write(d.path().join("big").join(format!("f{i}.bin")), b"x").unwrap();
    }
    // Gone at the first look (during the folder scan), back at every later one.
    let looks = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let l2 = looks.clone();
    let disk = Disk {
        probe: std::sync::Arc::new(move |p: &str| {
            let first = l2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            if p.ends_with("s.txt") && first { disktree::session::Probe::Missing } else { disktree::session::Probe::Present }
        }),
        watch_limit: Duration::from_millis(300),
        ..Disk::default()
    };
    let mut s = Session::new(disk, || {});
    s.scan(ScanRequest { path: d.path().to_str().unwrap().into(), force_walk: true, skip_streams: false }).unwrap();
    until(&mut s, |e| e.contains(&Event::Scanned));
    s.rescan_folder(live(&s, "big")).unwrap();
    s.watch_after_command(live(&s, "s.txt"), "delete");
    until(&mut s, refreshed);
    let start = Instant::now();
    let mut ev = Vec::new();
    while s.is_watching() {
        ev.extend(s.poll());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    ev.extend(s.poll());
    assert!(!ev.contains(&Event::Removed), "{ev:?}");
    live(&s, "s.txt");
    assert!(looks.load(std::sync::atomic::Ordering::SeqCst) > 1, "it was looked at again");
}

#[test]
fn a_file_restored_during_a_stopped_folder_scan_is_not_taken_out() {
    let (d, _) = fixture();
    for i in 0..2000 {
        fs::write(d.path().join("big").join(format!("f{i}.bin")), b"x").unwrap();
    }
    let looks = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let l2 = looks.clone();
    let disk = Disk {
        probe: std::sync::Arc::new(move |p: &str| {
            let first = l2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            if p.ends_with("s.txt") && first { disktree::session::Probe::Missing } else { disktree::session::Probe::Present }
        }),
        watch_limit: Duration::from_millis(300),
        ..Disk::default()
    };
    let mut s = Session::new(disk, || {});
    s.scan(ScanRequest { path: d.path().to_str().unwrap().into(), force_walk: true, skip_streams: false }).unwrap();
    until(&mut s, |e| e.contains(&Event::Scanned));
    s.watch_after_command(live(&s, "s.txt"), "delete");
    s.rescan_folder(live(&s, "big")).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    s.stop_scan();
    let start = Instant::now();
    let mut ev = Vec::new();
    while s.is_watching() || s.scanning().is_some() {
        ev.extend(s.poll());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    ev.extend(s.poll());
    assert!(!ev.contains(&Event::Removed), "{ev:?}");
    live(&s, "s.txt");
}

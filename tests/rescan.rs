//! Scanning one folder again: the new contents replace the old in place,
//! totals and hard links come out as a full scan would count them, and
//! everything outside the folder keeps its id.

use disktree::model::{Entry, ScanStats, Tree, TreeBuilder, flags};
use disktree::scan::ScanRequest;
use disktree::session::{Disk, Event, Session};
use std::fs;
use std::time::{Duration, Instant};

const R: u32 = TreeBuilder::ROOT;

fn find(t: &Tree, path: &[&str]) -> u32 {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    t.find_below_root(&names).unwrap_or_else(|| panic!("{path:?} not found"))
}

/// Every live item of `a` has the same totals as the same item of `b`, and
/// both have the same live items.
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
            (x.t_size, x.t_alloc, x.t_files, x.t_dirs, x.t_mtime, x.has(flags::LINK_DUP)),
            (y.t_size, y.t_alloc, y.t_files, y.t_dirs, y.t_mtime, y.has(flags::LINK_DUP)),
            "{}",
            a.path(i)
        );
        assert_eq!(a.ext_name(i), b.ext_name(j), "{}", a.path(i));
        let mut ca: Vec<String> = a.children(i).iter().map(|&c| a.name(c).to_string()).collect();
        let mut cb: Vec<String> = b.children(j).iter().map(|&c| b.name(c).to_string()).collect();
        ca.sort();
        cb.sort();
        assert_eq!(ca, cb, "children of {}", a.path(i));
    }
}

fn file(size: u64, mtime: u64) -> Entry {
    Entry { size, alloc: size.div_ceil(4096) * 4096, mtime, ..Default::default() }
}

#[test]
fn a_folder_scanned_again_replaces_its_contents_and_keeps_the_rest() {
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    b.add(a, "x.iso", file(100_000, 5));
    let bd = b.add(R, "b", Entry::dir());
    b.add(bd, "y.txt", file(50_000, 9));
    let c = b.add(bd, "c", Entry::dir());
    b.add(c, "z.mov", file(10_000, 7));
    let mut t = b.finish(ScanStats::default());
    let (x, old_y, old_z) = (find(&t, &["a", "x.iso"]), find(&t, &["b", "y.txt"]), find(&t, &["b", "c", "z.mov"]));

    let mut s = TreeBuilder::new(r"C:\b");
    s.add(R, "y.txt", file(70_000, 3));
    s.add(R, "w.flac", file(5_000, 11));
    let d = s.add(R, "d", Entry::dir());
    s.add(d, "q", file(1, 2));
    t.graft(find(&t, &["b"]), s.finish(ScanStats::default())).unwrap();

    assert_eq!(find(&t, &["a", "x.iso"]), x, "ids outside the folder stay");
    assert!(t.node(old_y).has(flags::DELETED) && t.node(old_z).has(flags::DELETED), "the old contents are gone");

    let mut f = TreeBuilder::new(r"C:\");
    let a = f.add(R, "a", Entry::dir());
    f.add(a, "x.iso", file(100_000, 5));
    let bd = f.add(R, "b", Entry::dir());
    f.add(bd, "y.txt", file(70_000, 3));
    f.add(bd, "w.flac", file(5_000, 11));
    let d = f.add(bd, "d", Entry::dir());
    f.add(d, "q", file(1, 2));
    same_totals(&t, &f.finish(ScanStats::default()));
    assert!(t.ext_summary().iter().any(|e| t.exts[e.ext as usize] == "flac"), "a new extension is known");
    assert!(!t.ext_summary().iter().any(|e| t.exts[e.ext as usize] == "mov"), "a gone one is not");
}

/// a\x and b\y are two names of one file; `counted` says which holds the
/// bytes. Then b is scanned again and finds `y`.
fn linked(counted_in_a: bool, y: &[(&str, u64)], sub_links: &[(&str, &str)]) -> Tree {
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    let dup = |on: bool| Entry { flags: if on { flags::LINK_DUP } else { 0 }, ..file(100_000, 1) };
    let x = b.add(a, "x", dup(!counted_in_a));
    let bd = b.add(R, "b", Entry::dir());
    let yy = b.add(bd, "y", dup(counted_in_a));
    b.add_link(42, x);
    b.add_link(42, yy);
    let mut t = b.finish(ScanStats::default());
    let mut s = TreeBuilder::new(r"C:\b");
    let mut ids = Vec::new();
    for (name, size) in y {
        ids.push((*name, s.add(R, name, file(*size, 1))));
    }
    let id = |n: &str| ids.iter().find(|i| i.0 == n).unwrap().1;
    for (first, second) in sub_links {
        // Built as a walk builds it: the second name is the uncounted one.
        s.mark(id(second), flags::LINK_DUP);
        s.add_link(7, id(first));
        s.add_link(7, id(second));
    }
    t.graft(find(&t, &["b"]), s.finish(ScanStats::default())).unwrap();
    t
}

#[test]
fn a_hard_link_counted_outside_the_folder_stays_counted_once() {
    let t = linked(true, &[("y", 100_000)], &[]);
    assert_eq!(t.node(t.root).t_files, 2);
    assert_eq!(t.node(t.root).t_size, 100_000, "one copy");
    assert!(t.node(find(&t, &["b", "y"])).has(flags::LINK_DUP));
}

#[test]
fn a_hard_link_counted_inside_the_folder_hands_its_bytes_out_and_back() {
    let t = linked(false, &[("y", 100_000)], &[]);
    assert_eq!(t.node(t.root).t_size, 100_000, "one copy");
    assert!(!t.node(find(&t, &["a", "x"])).has(flags::LINK_DUP), "the outside name counts now");
    assert!(t.node(find(&t, &["b", "y"])).has(flags::LINK_DUP));
}

#[test]
fn a_file_of_another_size_at_a_linked_name_is_a_new_file() {
    let t = linked(true, &[("y", 200_000)], &[]);
    assert_eq!(t.node(t.root).t_size, 300_000);
    assert!(!t.node(find(&t, &["b", "y"])).has(flags::LINK_DUP));
}

#[test]
fn links_inside_the_folder_join_the_outside_name_together() {
    // b\y and a new b\y2 are both names of a\x now.
    let t = linked(true, &[("y", 100_000), ("y2", 100_000)], &[("y", "y2")]);
    assert_eq!(t.node(t.root).t_size, 100_000, "one copy");
    assert_eq!(t.node(t.root).t_files, 3);
    // And a group of its own, not linked outside, keeps its own count.
    let t = linked(true, &[("p", 100_000), ("p2", 100_000)], &[("p", "p2")]);
    assert_eq!(t.node(t.root).t_size, 200_000, "a\\x, and p once");
}

#[test]
fn the_root_a_file_or_a_deleted_folder_cannot_be_grafted_onto() {
    let mut b = TreeBuilder::new(r"C:\");
    let a = b.add(R, "a", Entry::dir());
    b.add(a, "f", file(1, 1));
    let mut t = b.finish(ScanStats::default());
    let sub = || TreeBuilder::new("x").finish(ScanStats::default());
    assert!(t.graft(t.root, sub()).is_err());
    assert!(t.graft(find(&t, &["a", "f"]), sub()).is_err());
    let a = find(&t, &["a"]);
    t.remove(a);
    assert!(t.graft(a, sub()).is_err());
}

#[test]
fn a_twice_grafted_tree_saves_and_loads() {
    let mut t = linked(false, &[("y", 100_000)], &[]);
    let mut s = TreeBuilder::new(r"C:\b");
    s.add(R, "y", file(100_000, 1));
    t.graft(find(&t, &["b"]), s.finish(ScanStats::default())).unwrap();
    let mut v = Vec::new();
    t.save(&mut v, 1, false).unwrap();
    let u = Tree::load(&v).unwrap().tree;
    same_totals(&t, &u);
    assert_eq!(u.node(u.root).t_size, 100_000);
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

#[test]
fn the_session_scans_one_folder_again_on_disk() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("big")).unwrap();
    fs::write(d.path().join("big").join("one.bin"), vec![1u8; 300_000]).unwrap();
    fs::create_dir(d.path().join("small")).unwrap();
    fs::write(d.path().join("small").join("s.txt"), vec![3u8; 50_000]).unwrap();
    let mut s = Session::new(Disk::default(), || {});
    s.scan(ScanRequest { path: d.path().to_str().unwrap().into(), force_walk: true, skip_streams: true }).unwrap();
    until(&mut s, |e| e.contains(&Event::Scanned));
    let one = live(&s, "one.bin");
    let t = s.tree().unwrap();
    assert!(s.rescan_blocked(t.root).is_some(), "the root is F5's");
    assert!(s.rescan_blocked(one).is_some(), "a file is not a folder");

    fs::write(d.path().join("small").join("new.bin"), vec![2u8; 70_000]).unwrap();
    fs::remove_file(d.path().join("small").join("s.txt")).unwrap();
    let small = live(&s, "small");
    s.rescan_folder(small, true).unwrap();
    assert!(s.rescan_folder(small, true).is_err(), "one scan at a time");
    let ev = until(&mut s, |e| e.iter().any(|e| matches!(e, Event::Refreshed(_))));
    assert!(ev.iter().any(|e| matches!(e, Event::Refreshed(m) if m.contains("1 file"))), "{ev:?}");
    let t = s.tree().unwrap();
    assert_eq!(live(&s, "one.bin"), one, "ids outside the folder stay");
    assert_eq!(t.node(t.root).t_files, 2);
    assert_eq!(t.node(t.root).t_size, 370_000);
    assert_eq!(s.kinds().len(), t.nodes.len(), "every item has a kind");

    // A folder that is gone now is refused before any scan.
    fs::remove_dir_all(d.path().join("big")).unwrap();
    assert!(s.rescan_folder(live(&s, "big"), true).is_err());
}

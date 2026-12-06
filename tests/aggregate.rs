//! Size aggregation, counts, ordering, orphans and summaries.

use disktree::format;
use disktree::model::{Entry, NONE, ScanStats, TreeBuilder, extension_of, flags};
#[cfg(windows)]
use disktree::scan::{is_drive_root, normalise};

fn file(size: u64, alloc: u64, mtime: u64) -> Entry {
    Entry { size, alloc, mtime, ..Default::default() }
}

#[test]
fn totals_roll_up_to_every_ancestor() {
    let mut b = TreeBuilder::new("X:\\");
    let a = b.add(0, "a", Entry::dir());
    let aa = b.add(a, "aa", Entry::dir());
    b.add(aa, "one.bin", file(100, 4096, 10));
    b.add(aa, "two.bin", file(5000, 8192, 30));
    b.add(a, "three.txt", file(7, 0, 20)); // resident in the MFT: no clusters
    b.add(0, "top.dat", file(1, 4096, 5));
    let t = b.finish(ScanStats::default());

    let root = t.node(t.root);
    assert_eq!(root.t_size, 100 + 5000 + 7 + 1);
    assert_eq!(root.t_alloc, 4096 + 8192 + 4096);
    assert_eq!(root.t_files, 4);
    assert_eq!(root.t_dirs, 2);
    assert_eq!(root.t_mtime, 30);

    let a_node = t.node(a);
    assert_eq!(a_node.t_size, 5107);
    assert_eq!(a_node.t_alloc, 12288);
    assert_eq!(a_node.t_files, 3);
    assert_eq!(a_node.t_dirs, 1);
    assert_eq!(t.node(aa).t_files, 2);
    assert_eq!(t.node(aa).t_dirs, 0);
}

#[test]
fn directory_own_bytes_are_counted() {
    // NTFS directories own index blocks; they belong in "size on disk".
    let mut b = TreeBuilder::new("X:\\");
    let d = b.add(0, "big folder", Entry { alloc: 65536, ..Entry::dir() });
    b.add(d, "f", file(10, 4096, 0));
    let t = b.finish(ScanStats::default());
    assert_eq!(t.node(d).t_alloc, 65536 + 4096);
    assert_eq!(t.node(d).t_size, 10);
}

#[test]
fn children_sorted_largest_first() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "small", file(1, 1, 0));
    b.add(0, "big", file(1000, 1000, 0));
    b.add(0, "mid", file(50, 50, 0));
    let t = b.finish(ScanStats::default());
    let names: Vec<&str> = t.children(t.root).iter().map(|&c| t.name(c)).collect();
    assert_eq!(names, ["big", "mid", "small"]);
}

#[cfg(windows)]
#[test]
fn parents_can_be_set_after_children_are_added() {
    // The MFT reader meets children before their parent folders.
    let mut b = TreeBuilder::new("X:\\");
    let f = b.add(NONE, "late.txt", file(10, 4096, 0));
    let d = b.add(NONE, "dir", Entry::dir());
    b.set_parent(f, d);
    b.set_parent(d, 0);
    let t = b.finish(ScanStats::default());
    assert_eq!(t.path(f), "X:\\dir\\late.txt");
    assert_eq!(t.node(t.root).t_size, 10);
    assert_eq!(t.stats.orphans, 0);
}

#[test]
fn orphans_are_kept_and_counted() {
    let mut b = TreeBuilder::new("X:\\");
    let lost = b.add(NONE, "lost.bin", file(300, 4096, 0));
    // Parent that is a file, not a folder: also an orphan.
    let notdir = b.add(0, "plain", file(1, 4096, 0));
    let weird = b.add(notdir, "child", file(2, 4096, 0));
    let t = b.finish(ScanStats::default());
    assert_eq!(t.stats.orphans, 2);
    let od = t.node(lost).parent;
    assert_eq!(t.name(od), "[orphaned]");
    assert!(t.node(od).has(flags::SYNTHETIC));
    assert_eq!(t.node(weird).parent, od);
    // Bytes are not lost.
    assert_eq!(t.node(t.root).t_size, 303);
    // The synthetic folder is not counted as a real folder.
    assert_eq!(t.node(t.root).t_dirs, 0);
}

#[test]
fn parent_cycles_do_not_hang_or_lose_bytes() {
    let mut b = TreeBuilder::new("X:\\");
    let a = b.add(NONE, "a", Entry::dir());
    let c = b.add(a, "c", Entry::dir());
    b.set_parent(a, c); // a <-> c
    b.add(c, "f", file(42, 4096, 0));
    let t = b.finish(ScanStats::default());
    assert_eq!(t.node(t.root).t_size, 42);
    assert!(t.stats.orphans >= 1);
}

#[test]
fn extension_summary_and_largest_files() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "a.MP4", file(900, 900, 0));
    b.add(0, "b.mp4", file(100, 100, 0));
    b.add(0, "c.txt", file(50, 4096, 0));
    b.add(0, "Makefile", file(5, 5, 0));
    b.add(0, ".gitignore", file(1, 1, 0));
    let t = b.finish(ScanStats::default());

    let s = t.ext_summary();
    let mp4 = s.iter().find(|e| t.exts[e.ext as usize] == "mp4").unwrap();
    assert_eq!((mp4.files, mp4.size, mp4.alloc), (2, 1000, 1000));
    // Sorted by size on disk: .txt (4096) first.
    assert_eq!(t.exts[s[0].ext as usize], "txt");
    let none = s.iter().find(|e| e.ext == 0).unwrap();
    assert_eq!(none.files, 2); // Makefile and .gitignore have no extension

    let top = t.largest_files(2, false);
    assert_eq!(top.iter().map(|&i| t.name(i)).collect::<Vec<_>>(), ["a.MP4", "b.mp4"]);
    let top_disk = t.largest_files(1, true);
    assert_eq!(t.name(top_disk[0]), "c.txt");
}

#[test]
fn extension_rules() {
    assert_eq!(extension_of("photo.JPG"), "jpg");
    assert_eq!(extension_of("archive.tar.gz"), "gz");
    assert_eq!(extension_of(".hidden"), "");
    assert_eq!(extension_of("noext"), "");
    assert_eq!(extension_of("trailing."), "");
    assert_eq!(extension_of("weird.thisextensionistoolong"), "");
}

#[cfg(windows)]
#[test]
fn paths_and_ancestry() {
    let mut b = TreeBuilder::new("C:\\");
    let u = b.add(0, "Users", Entry::dir());
    let me = b.add(u, "me", Entry::dir());
    let f = b.add(me, "notes.txt", file(1, 1, 0));
    let t = b.finish(ScanStats::default());
    assert_eq!(t.path(t.root), "C:\\");
    assert_eq!(t.path(u), "C:\\Users");
    assert_eq!(t.path(f), "C:\\Users\\me\\notes.txt");
    assert_eq!(t.ancestry(f), vec![t.root, u, me, f]);
}

#[test]
fn sort_by_name_then_back() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "b", file(3, 3, 0));
    b.add(0, "A", file(1, 1, 0));
    b.add(0, "c", file(2, 2, 0));
    let mut t = b.finish(ScanStats::default());
    t.sort_children_by(|t, a, b| t.name(a).to_lowercase().cmp(&t.name(b).to_lowercase()));
    let names: Vec<&str> = t.children(t.root).iter().map(|&c| t.name(c)).collect();
    assert_eq!(names, ["A", "b", "c"]);
}

#[cfg(windows)]
#[test]
fn path_normalising() {
    assert!(is_drive_root("C:"));
    assert!(is_drive_root("c:\\"));
    assert!(is_drive_root("d:/"));
    assert!(!is_drive_root("C:\\x"));
    assert_eq!(normalise("c:"), "C:\\");
    assert_eq!(normalise("d:/Projects/"), "D:\\Projects");
}

#[test]
fn formatting() {
    assert_eq!(format::bytes(512), "512 bytes");
    assert_eq!(format::bytes(1536), "1.50 KB");
    assert_eq!(format::bytes(20 * 1024 * 1024), "20.0 MB");
    assert_eq!(format::bytes(300 * 1024 * 1024 * 1024), "300 GB");
    assert_eq!(format::count(1234567), "1,234,567");
    assert_eq!(format::count(12), "12");
    assert!((format::percent(1, 4) - 25.0).abs() < 1e-9);
    assert_eq!(format::percent(1, 0), 0.0);
}

#[test]
fn remove_takes_a_subtree_out_of_every_total() {
    let mut b = TreeBuilder::new("X:\\");
    let a = b.add(0, "a", Entry::dir());
    let sub = b.add(a, "sub", Entry::dir());
    b.add(sub, "f1.mp4", Entry::file(100, 4096));
    b.add(sub, "f2.mp4", Entry::file(50, 4096));
    b.add(a, "keep.txt", Entry::file(10, 4096));
    let mut t = b.finish(ScanStats::default());
    let find = |t: &disktree::model::Tree, name: &str| (0..t.nodes.len() as u32).find(|&n| t.name(n) == name).unwrap();
    let (a, sub) = (find(&t, "a"), find(&t, "sub"));
    assert!(t.remove(sub));
    assert!(!t.remove(sub), "twice is a no-op");
    assert!(!t.remove(t.root), "the root stays");
    assert_eq!(t.children(a).len(), 1);
    let root = t.node(t.root);
    assert_eq!((root.t_size, root.t_alloc, root.t_files, root.t_dirs), (10, 4096, 1, 1));
    assert_eq!(t.node(a).t_files, 1);
    assert!(t.largest_files(10, true).iter().all(|&n| t.name(n) == "keep.txt"));
    assert_eq!(t.ext_summary().iter().map(|e| e.files).sum::<u64>(), 1, "only keep.txt left by type");
}

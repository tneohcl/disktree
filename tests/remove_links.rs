//! Removing names of hard-linked files from a scanned tree must leave the
//! same totals and summaries as a fresh scan of what is left.

use disktree::model::{Entry, ScanStats, Tree, TreeBuilder, flags};
use disktree::scan::Progress;
use disktree::walk::scan_walk;
use std::fs;

/// Everything a user sees that depends on totals.
#[derive(Debug, PartialEq)]
struct Seen {
    size: u64,
    alloc: u64,
    files: u64,
    dirs: u64,
    largest: Vec<(String, u64)>,
    types: Vec<(String, u64, u64, u64)>,
}

fn seen(t: &Tree) -> Seen {
    let r = t.node(t.root);
    let mut largest: Vec<(String, u64)> =
        t.largest_files(100, true).into_iter().map(|n| (t.name(n).to_string(), t.node(n).t_alloc)).collect();
    largest.sort();
    let mut types: Vec<(String, u64, u64, u64)> =
        t.ext_summary().into_iter().filter(|s| s.files > 0).map(|s| (t.exts[s.ext as usize].clone(), s.size, s.alloc, s.files)).collect();
    types.sort();
    Seen { size: r.t_size, alloc: r.t_alloc, files: r.t_files, dirs: r.t_dirs, largest, types }
}

fn find(t: &Tree, name: &str) -> u32 {
    (0..t.nodes.len() as u32).find(|&i| t.name(i) == name && !t.node(i).has(flags::DELETED)).unwrap()
}

/// `dirs` under the root; `names` ("dir/file") are names of one hard-linked
/// file, the first one counted; plus an unrelated `d3/other.txt`.
fn tree(dirs: &[&str], names: &[&str]) -> Tree {
    let mut b = TreeBuilder::new("X:\\");
    let mut ids = std::collections::HashMap::new();
    for d in dirs {
        ids.insert(*d, b.add(0, d, Entry::dir()));
    }
    for (k, n) in names.iter().enumerate() {
        let (d, f) = n.split_once('/').unwrap();
        let mut e = Entry::file(1000, 4096);
        if k > 0 {
            e.flags |= flags::LINK_DUP;
        }
        let idx = b.add(ids[d], f, e);
        if names.len() > 1 {
            b.add_link(77, idx);
        }
    }
    b.add(ids["d3"], "other.txt", Entry::file(50, 4096));
    b.finish(ScanStats::default())
}

const ALL: [&str; 3] = ["d1/a.bin", "d2/b.bin", "d2/c.bin"];
const DIRS: [&str; 3] = ["d1", "d2", "d3"];

#[test]
fn removing_the_counted_name_keeps_the_bytes_on_a_surviving_link() {
    let mut t = tree(&DIRS, &ALL);
    let r = t.remove_item(find(&t, "a.bin")).unwrap();
    assert_eq!(r.promoted, 1);
    assert_eq!(seen(&t), seen(&tree(&DIRS, &["d2/b.bin", "d2/c.bin"])));
    assert_eq!(t.node(t.root).t_size, 1050, "the data is still on disk");
}

#[test]
fn removing_an_extra_name_changes_only_the_count() {
    let mut t = tree(&DIRS, &ALL);
    assert_eq!(t.remove_item(find(&t, "b.bin")).unwrap().promoted, 0);
    assert_eq!(seen(&t), seen(&tree(&DIRS, &["d1/a.bin", "d2/c.bin"])));
}

#[test]
fn removing_every_name_frees_the_bytes() {
    let mut t = tree(&DIRS, &ALL);
    for n in ["a.bin", "c.bin", "b.bin"] {
        t.remove_item(find(&t, n)).unwrap();
    }
    assert_eq!(seen(&t), seen(&tree(&DIRS, &[])));
    assert_eq!(t.node(t.root).t_size, 50);
}

#[test]
fn removing_a_folder_with_the_counted_name_promotes_a_link_outside_it() {
    let mut t = tree(&DIRS, &ALL);
    assert_eq!(t.remove_item(find(&t, "d1")).unwrap().promoted, 1);
    assert_eq!(seen(&t), seen(&tree(&["d2", "d3"], &["d2/b.bin", "d2/c.bin"])));
}

#[test]
fn removing_a_folder_with_every_name_promotes_nothing() {
    let mut t = tree(&DIRS, &["d2/b.bin", "d2/c.bin"]);
    assert_eq!(t.remove_item(find(&t, "d2")).unwrap().promoted, 0);
    assert_eq!(seen(&t), seen(&tree(&["d1", "d3"], &[])));
}

/// The real walk scanner: delete names on disk and in the scanned tree, then
/// compare with a fresh scan.
#[test]
fn walk_tree_matches_a_rescan_after_removing_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for d in ["a", "b", "c"] {
        fs::create_dir(root.join(d)).unwrap();
    }
    fs::write(root.join("a").join("big.bin"), vec![7u8; 200_000]).unwrap();
    fs::hard_link(root.join("a").join("big.bin"), root.join("b").join("same.bin")).unwrap();
    fs::hard_link(root.join("a").join("big.bin"), root.join("c").join("again.bin")).unwrap();
    fs::write(root.join("small.txt"), b"hello").unwrap();
    let rp = root.to_str().unwrap();
    let scan = || scan_walk(rp, &Progress::default()).unwrap();

    let mut t = scan();
    // Remove whichever name was counted, on disk and in the tree.
    let counted = ["big.bin", "same.bin", "again.bin"].into_iter().map(|n| find(&t, n)).find(|&n| !t.node(n).has(flags::LINK_DUP)).unwrap();
    fs::remove_file(t.path(counted)).unwrap();
    assert_eq!(t.remove_item(counted).unwrap().promoted, 1);
    assert_eq!(seen(&t), seen(&scan()), "after removing the counted name");

    // Then a whole folder holding the (new) counted name.
    let counted = ["big.bin", "same.bin", "again.bin"]
        .into_iter()
        .filter_map(|n| (0..t.nodes.len() as u32).find(|&i| t.name(i) == n && !t.node(i).has(flags::DELETED)))
        .find(|&n| !t.node(n).has(flags::LINK_DUP))
        .unwrap();
    let folder = t.node(counted).parent;
    fs::remove_dir_all(t.path(folder)).unwrap();
    assert_eq!(t.remove_item(folder).unwrap().promoted, 1);
    assert_eq!(seen(&t), seen(&scan()), "after removing its folder");
}

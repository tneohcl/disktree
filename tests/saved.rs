//! Saved scans: what is opened again is the scan that was saved, and a
//! damaged file is refused without a crash or a hang.

use disktree::model::{Entry, NONE, ScanStats, Tree, TreeBuilder};
use std::fs;

fn real_tree() -> (tempfile::TempDir, Tree) {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("sub")).unwrap();
    fs::write(d.path().join("sub").join("a.mov"), vec![1u8; 300_000]).unwrap();
    fs::write(d.path().join("b.txt"), vec![2u8; 5_000]).unwrap();
    fs::write(d.path().join("名前.dat"), vec![3u8; 7_000]).unwrap();
    // A second name for a.mov: a hard-link group in the tree.
    fs::hard_link(d.path().join("sub").join("a.mov"), d.path().join("link.mov")).unwrap();
    let p = disktree::scan::Progress::default();
    let t = disktree::walk::scan_walk_with(d.path().to_str().unwrap(), &p, true).unwrap();
    (d, t)
}

fn bytes_of(t: &Tree) -> Vec<u8> {
    let mut v = Vec::new();
    t.save(&mut v, 123_456, false).unwrap();
    v
}

fn listing(t: &Tree) -> Vec<(String, u64, u64, u8)> {
    let mut v: Vec<_> = (0..t.nodes.len() as u32).map(|i| (t.path(i), t.node(i).t_alloc, t.node(i).t_files, t.node(i).flags)).collect();
    v.sort();
    v
}

#[test]
fn a_saved_scan_opens_as_it_was() {
    let (_d, t) = real_tree();
    let s = Tree::load(&bytes_of(&t)).unwrap();
    assert_eq!(s.saved_at, 123_456);
    let u = s.tree;
    assert_eq!(listing(&u), listing(&t));
    assert_eq!(u.exts, t.exts);
    assert_eq!(u.stats.mode, t.stats.mode);
    assert_eq!(u.node(u.root).t_alloc, t.node(t.root).t_alloc);
    // The hard-link group came back: removing the counted name hands its
    // bytes to the other name, as in the original tree.
    let counted = |t: &Tree| (0..t.nodes.len() as u32).find(|&i| t.name(i).ends_with(".mov") && t.node(i).alloc > 0).unwrap();
    let (mut t2, mut u2) = (t.clone(), u);
    let (a, b) = (counted(&t2), counted(&u2));
    assert_eq!(t2.remove_item(a), u2.remove_item(b));
    assert_eq!(listing(&t2), listing(&u2));
}

#[test]
fn a_stopped_scan_keeps_its_note_and_volume() {
    let mut b = TreeBuilder::new(if cfg!(windows) { "X:\\" } else { "/x" });
    b.add(0, "f", Entry::file(10, 4096));
    let mut t = b.finish(ScanStats::default());
    t.stats.stopped = true;
    t.stats.note = Some("stopped before the end".into());
    t.stats.volume = Some(disktree::model::VolumeInfo { total: 100, free: 40, cluster: 4096, fs: "NTFS".into() });
    let u = Tree::load(&bytes_of(&t)).unwrap().tree;
    assert!(u.stats.stopped);
    assert_eq!(u.stats.note.as_deref(), Some("stopped before the end"));
    assert_eq!(u.stats.volume.unwrap().used(), 60);
}

#[test]
fn a_damaged_file_is_refused_without_a_crash() {
    let (_d, t) = real_tree();
    let good = bytes_of(&t);
    assert!(Tree::load(b"PK\x03\x04 a zip").unwrap_err().contains("not a disktree"));
    // Cut short anywhere.
    for len in (0..good.len()).step_by(7) {
        assert!(Tree::load(&good[..len]).is_err(), "cut at {len}");
    }
    // Any byte changed: refused, or (if harmless) a tree whose walks end.
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..3000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let mut bad = good.clone();
        let at = (seed % bad.len() as u64) as usize;
        bad[at] ^= (seed >> 32) as u8 | 1;
        if let Ok(disktree::model::Saved { tree: u, .. }) = Tree::load(&bad) {
            for i in 0..u.nodes.len() as u32 {
                let _ = u.path(i);
                let _ = u.ancestry(i);
                let _ = u.ext_name(i);
                let _ = u.children(i);
            }
            let _ = disktree::kind::node_kinds(&u);
            let _ = u.largest_files(10, true);
            let _ = u.ext_summary();
            assert!(u.node(u.root).parent == NONE || (u.node(u.root).parent as usize) < u.nodes.len());
            // Deletes work on an opened scan too.
            let mut v = u.clone();
            for i in 0..v.nodes.len() as u32 {
                if i != v.root {
                    let _ = v.remove_item(i);
                }
            }
        }
    }
}

//! Hard links are counted once; junctions and symlinks are listed but never
//! followed. Uses the real directory-walk scanner on a scratch folder.

use disktree::model::{Entry, ScanStats, Tree, TreeBuilder, flags};
use disktree::scan::Progress;
use disktree::walk::scan_walk;
use std::fs;
use std::path::Path;
#[cfg(windows)]
use std::process::Command;

fn write(p: &Path, n: usize) {
    fs::write(p, vec![b'x'; n]).unwrap();
}

fn find(t: &Tree, name: &str) -> Vec<u32> {
    (0..t.nodes.len() as u32).filter(|&i| t.name(i) == name).collect()
}

#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) -> bool {
    Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn builder_counts_extra_links_once() {
    let mut b = TreeBuilder::new("X:\\");
    let d1 = b.add(0, "d1", Entry::dir());
    let d2 = b.add(0, "d2", Entry::dir());
    b.add(d1, "data.bin", Entry::file(1000, 4096));
    b.add(d2, "data.bin", Entry { flags: flags::LINK_DUP, ..Entry::file(1000, 4096) });
    let t = b.finish(ScanStats::default());
    assert_eq!(t.node(t.root).t_size, 1000);
    assert_eq!(t.node(t.root).t_alloc, 4096);
    assert_eq!(t.node(d2).t_size, 0);
    // Both names are still listed, and both count as entries.
    assert_eq!(t.node(t.root).t_files, 2);
    // Only the counted link is a "largest file".
    assert_eq!(t.largest_files(10, false).len(), 1);
    // The extension summary counts the bytes once.
    let s = t.ext_summary();
    assert_eq!(s[0].size, 1000);
}

#[test]
fn walk_counts_hard_links_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("a")).unwrap();
    fs::create_dir(root.join("b")).unwrap();
    write(&root.join("a").join("big.bin"), 100_000);
    fs::hard_link(root.join("a").join("big.bin"), root.join("b").join("same.bin")).unwrap();
    fs::hard_link(root.join("a").join("big.bin"), root.join("b").join("again.bin")).unwrap();
    write(&root.join("small.txt"), 10);

    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    let r = t.node(t.root);
    assert_eq!(r.t_size, 100_010, "hard-linked bytes must be counted once");
    assert_eq!(r.t_files, 4);
    let dups = (0..t.nodes.len() as u32).filter(|&i| t.node(i).has(flags::LINK_DUP)).count();
    assert_eq!(dups, 2);
    // Breadth-first, name order: the link in "a" is the one that counts.
    let big = find(&t, "big.bin")[0];
    assert!(!t.node(big).has(flags::LINK_DUP));
    assert!(t.node(big).alloc >= 100_000);
}

#[cfg(windows)]
#[test]
fn walk_does_not_follow_junctions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let real = root.join("real");
    fs::create_dir(&real).unwrap();
    write(&real.join("payload.bin"), 50_000);
    // A junction back up to the root would loop forever if followed.
    assert!(make_junction(&root.join("loop"), root), "mklink /J failed");
    assert!(make_junction(&root.join("alias"), &real), "mklink /J failed");

    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    assert_eq!(t.node(t.root).t_size, 50_000, "junction targets must not be counted again");
    for name in ["loop", "alias"] {
        let j = find(&t, name);
        assert_eq!(j.len(), 1);
        let n = t.node(j[0]);
        assert!(n.is_dir() && n.has(flags::REPARSE), "{name} should be a reparse folder");
        assert!(t.children(j[0]).is_empty(), "{name} must not be entered");
    }
    assert_eq!(find(&t, "payload.bin").len(), 1);
}

#[test]
fn walk_does_not_follow_directory_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let real = root.join("real");
    fs::create_dir(&real).unwrap();
    write(&real.join("x.bin"), 1234);
    // On Windows this needs Developer Mode or admin; skip quietly when not allowed.
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&real, root.join("sym"));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&real, root.join("sym"));
    if made.is_err() {
        eprintln!("symlink creation not permitted here; skipping");
        return;
    }
    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    assert_eq!(t.node(t.root).t_size, 1234);
    let s = find(&t, "sym");
    assert!(t.node(s[0]).has(flags::REPARSE));
    assert!(t.children(s[0]).is_empty());
}

#[test]
fn walk_matches_known_sizes_and_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut expect = 0u64;
    for d in 0..5 {
        let dp = root.join(format!("d{d}"));
        fs::create_dir(&dp).unwrap();
        for f in 0..20 {
            let n = (d * 1000 + f * 37) as usize;
            write(&dp.join(format!("f{f}.dat")), n);
            expect += n as u64;
        }
    }
    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    let r = t.node(t.root);
    assert_eq!(r.t_size, expect);
    assert_eq!(r.t_files, 100);
    assert_eq!(r.t_dirs, 5);
    // Size on disk: whole clusters, except tiny files that live inside the MFT.
    assert!(r.t_alloc > 0 && r.t_alloc <= expect + 100 * 4096, "alloc {}", r.t_alloc);
}

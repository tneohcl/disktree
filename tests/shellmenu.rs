//! The Windows Explorer menu, built for a scratch file but never shown.

#![cfg(windows)]

use disktree::shellmenu::{is_destructive, verbs};

#[test]
fn guarded_menu_has_no_delete_cut_or_rename() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("scratch.txt");
    std::fs::write(&f, b"x").unwrap();
    let path = f.to_str().unwrap();
    for extended in [false, true] {
        let open = verbs(path, extended, false).expect("menu");
        assert!(open.iter().any(|v| v == "delete"), "unguarded menu offers delete: {open:?}");
        let guarded = verbs(path, extended, true).expect("menu");
        assert!(!guarded.iter().any(|v| is_destructive(v)), "guarded menu still has {guarded:?}");
        assert!(guarded.iter().any(|v| v == "properties"), "harmless commands stay: {guarded:?}");
    }
    assert!(f.exists());
}

#[test]
fn destructive_verbs() {
    for v in ["delete", "cut", "rename"] {
        assert!(is_destructive(v));
    }
    for v in ["open", "properties", "copy", "copyaspath", ""] {
        assert!(!is_destructive(v));
    }
}

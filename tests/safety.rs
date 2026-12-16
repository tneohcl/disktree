//! Delete safety and tree state found by the 2026-12-05 review: items with
//! a made-up path, scans that start inside a protected folder, items that
//! changed on disk after the scan, extended network paths, and folder dates
//! after a delete.

use disktree::kind::{Kind, inside_system_folder, node_kinds};
#[cfg(windows)]
use disktree::model::NONE;
use disktree::model::{Entry, ScanStats, TreeBuilder, flags};
use disktree::scan::ScanRequest;
use disktree::session::{Disk, Event, Session, changed_since_scan};
use std::fs;
#[cfg(windows)]
use std::process::Command;
use std::time::{Duration, Instant};

/// A junction on Windows (no admin needed), a symlink on Linux.
fn junction(link: &std::path::Path, target: &std::path::Path) -> bool {
    #[cfg(windows)]
    return Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success();
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link).is_ok();
}

fn file(size: u64, mtime: u64) -> Entry {
    Entry { size, alloc: size, mtime, ..Default::default() }
}

/// Last modified, as the scanners record it (a FILETIME).
fn mtime_of(p: &std::path::Path) -> u64 {
    let md = fs::symlink_metadata(p).unwrap();
    #[cfg(windows)]
    return std::os::windows::fs::MetadataExt::last_write_time(&md);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        disktree::win::unix_to_filetime(md.mtime(), md.mtime_nsec())
    }
}

#[cfg(windows)]
#[test]
fn nothing_inside_the_orphaned_folder_is_real() {
    let mut b = TreeBuilder::new("C:\\");
    let lost = b.add(NONE, "lost.txt", file(10, 0));
    let real = b.add(0, "real.txt", file(10, 0));
    let t = b.finish(ScanStats::default());
    let od = t.node(lost).parent;
    assert!(t.node(od).has(flags::SYNTHETIC) && !t.node(lost).has(flags::SYNTHETIC));
    assert_eq!(t.path(lost), "C:\\[orphaned]\\lost.txt", "a made-up path");
    assert!(t.is_synthetic(lost), "so the orphan counts as made up");
    assert!(!t.is_synthetic(real));
}

#[test]
fn a_scan_that_starts_inside_a_system_folder_keeps_it_protected() {
    for root in ["C:\\System Volume Information", "C:\\$Extend\\$RmMetadata", "\\\\?\\D:\\$Recycle.Bin\\S-1-5"] {
        assert!(inside_system_folder(root), "{root}");
        let mut b = TreeBuilder::new(root);
        let x = b.add(0, "data.bin", file(10, 0));
        let t = b.finish(ScanStats::default());
        assert_eq!(node_kinds(&t)[x as usize], Kind::System, "{root}");
    }
    for root in ["C:\\Users", "C:\\", "D:\\work\\$tmp", "\\\\server\\$share"] {
        assert!(!inside_system_folder(root), "{root}");
    }
}

#[cfg(windows)]
#[test]
fn extended_network_paths_are_remote() {
    assert!(disktree::win::is_remote("\\\\?\\UNC\\server\\share\\x"));
    assert!(disktree::win::is_remote("\\\\?\\unc\\server\\share"));
    assert!(disktree::win::is_remote("\\\\server\\share"));
    assert!(!disktree::win::is_remote("\\\\?\\C:\\Windows"));
    assert!(!disktree::win::is_remote("\\\\.\\C:"));
    assert!(!disktree::win::is_remote("C:\\资料\\x"), "no panic when byte 8 is inside a character");
}

#[test]
fn a_delete_takes_its_date_out_of_the_folders_above() {
    let mut b = TreeBuilder::new("X:\\");
    let a = b.add(0, "a", Entry { mtime: 100, ..Entry::dir() });
    b.add(a, "old.txt", file(1, 200));
    let new = b.add(a, "new.txt", file(1, 900));
    let mut t = b.finish(ScanStats::default());
    assert_eq!(t.node(a).t_mtime, 900);
    assert!(t.remove(new));
    assert_eq!(t.node(a).t_mtime, 200, "the newest one left");
    assert_eq!(t.node(t.root).t_mtime, 200);
}

fn scanned(root: &str) -> Session {
    let mut s = Session::new(Disk::default(), || {});
    s.scan(ScanRequest { path: root.to_string(), force_walk: true, skip_streams: true }).unwrap();
    let t0 = Instant::now();
    while !s.poll().contains(&Event::Scanned) {
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    s
}

fn node(s: &Session, name: &str) -> u32 {
    let t = s.tree().unwrap();
    (0..t.nodes.len() as u32).find(|&i| t.name(i) == name).unwrap()
}

#[test]
fn a_delete_refuses_items_that_changed_since_the_scan() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("work");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("keep.txt"), b"precious").unwrap();
    fs::write(d.path().join("swap"), b"was a file").unwrap();
    fs::write(d.path().join("gone.txt"), b"x").unwrap();
    let mut s = scanned(d.path().to_str().unwrap());
    let t = s.tree().unwrap();
    for n in [node(&s, "keep.txt"), node(&s, "swap"), node(&s, "gone.txt")] {
        assert_eq!(changed_since_scan(t, n, false), None, "unchanged at first");
    }

    // A file became a folder; another file disappeared.
    fs::remove_file(d.path().join("swap")).unwrap();
    fs::create_dir(d.path().join("swap")).unwrap();
    fs::remove_file(d.path().join("gone.txt")).unwrap();
    // The folder was moved away and a junction to somewhere else put in
    // its place: a delete by path would follow it.
    let elsewhere = d.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), b"someone else's").unwrap();
    fs::rename(&dir, d.path().join("work_moved")).unwrap();
    let ok = junction(&dir, &elsewhere);
    assert!(ok, "mklink /J (no admin needed)");

    let t = s.tree().unwrap();
    assert!(changed_since_scan(t, node(&s, "swap"), false).unwrap().contains("changed"));
    assert!(changed_since_scan(t, node(&s, "gone.txt"), false).unwrap().contains("no longer"));
    assert!(changed_since_scan(t, node(&s, "keep.txt"), false).unwrap().contains("link"));
    let keep = node(&s, "keep.txt");
    assert!(s.delete(keep, true).is_err(), "refused");
    assert_eq!(fs::read(elsewhere.join("keep.txt")).unwrap(), b"someone else's", "the junction's target is untouched");
}

#[test]
fn a_scanned_folder_replaced_by_a_junction_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("work");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("keep.txt"), b"precious").unwrap();
    let elsewhere = d.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), b"someone else's").unwrap();
    let mut s = scanned(root.to_str().unwrap());
    let keep = node(&s, "keep.txt");
    assert_eq!(s.action_blocked(keep), None);
    fs::rename(&root, d.path().join("work_moved")).unwrap();
    let ok = junction(&root, &elsewhere);
    assert!(ok);
    assert!(s.action_blocked(keep).unwrap().contains("link"), "the Windows menu uses this check too");
    assert!(s.delete(keep, true).is_err());
    assert_eq!(fs::read(elsewhere.join("keep.txt")).unwrap(), b"someone else's");
}

#[cfg(windows)]
#[test]
fn the_desktop_explorer_starts_programs_for_us() {
    // The route "Restart without administrator rights" takes: Explorer runs
    // the program, so it gets Explorer's (normal user) rights. A hidden cmd
    // writes a marker to prove it ran.
    let d = tempfile::tempdir().unwrap();
    let marker = d.path().join("ran.txt");
    let args = format!("/c echo ok> \"{}\"", marker.display());
    disktree::win::shell_execute_as_user("cmd.exe", &args, false).unwrap();
    let t0 = Instant::now();
    while !marker.exists() {
        assert!(t0.elapsed() < Duration::from_secs(20), "Explorer never started the program");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
#[test]
fn a_drive_that_does_not_answer_says_why() {
    use disktree::win::drive_problem;
    use windows::core::{Error, HRESULT};
    let e = |c: u32| Error::from_hresult(HRESULT(c as i32));
    assert_eq!(drive_problem(&e(0x8031_0000)), "locked by BitLocker");
    assert_eq!(drive_problem(&e(0x8007_0005)), "access denied");
    assert_eq!(drive_problem(&e(0x8007_0015)), "not ready (no disk?)");
    assert_eq!(drive_problem(&e(0x8007_0043)), "not connected");
    assert_eq!(drive_problem(&e(0x8007_001F)), "not responding");
}

#[test]
fn a_walk_stopped_early_marks_the_folders_it_did_not_reach() {
    use disktree::scan::Progress;
    use std::sync::atomic::Ordering;
    let d = tempfile::tempdir().unwrap();
    for i in 0..300 {
        let sub = d.path().join(format!("d{i:03}"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("x.bin"), b"12345").unwrap();
    }
    let p = Progress::default();
    let root = d.path().to_str().unwrap().to_string();
    let t = std::thread::scope(|sc| {
        // Stop as soon as the top folder has been listed.
        sc.spawn(|| {
            while p.files.load(Ordering::Relaxed) == 0 {
                std::hint::spin_loop();
            }
            p.cancel.store(true, Ordering::Relaxed);
        });
        disktree::walk::scan_walk_with(&root, &p, false).unwrap()
    });
    assert!(t.stats.stopped);
    assert_eq!(t.children(t.root).len(), 300, "the top folder was read");
    let unreached = t.children(t.root).iter().filter(|&&c| t.node(c).has(flags::ERROR)).count();
    assert!(unreached > 0, "some folders were not reached before Stop");
    assert_eq!(t.stats.errors as usize, unreached, "each one is counted as unreadable");
    for &c in t.children(t.root) {
        let read = !t.children(c).is_empty();
        assert!(read != t.node(c).has(flags::ERROR), "a folder is either read or marked");
    }
}

#[test]
fn a_saved_scan_catches_a_folder_replaced_by_a_junction_before_it_was_opened() {
    // The swap happens between saving and opening: what counts is what the
    // folder was when it was scanned (saved with the scan), not when opened.
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("work");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("keep.txt"), b"precious").unwrap();
    let elsewhere = d.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), b"someone else's").unwrap();
    let s = scanned(root.to_str().unwrap());
    let mut file = Vec::new();
    s.tree().unwrap().save(&mut file, 1, s.root_link()).unwrap();
    fs::rename(&root, d.path().join("work_moved")).unwrap();
    let ok = junction(&root, &elsewhere);
    assert!(ok);
    let saved = disktree::model::Tree::load(&file).unwrap();
    let mut s = Session::new(Disk::default(), || {});
    s.open_saved(saved.tree, saved.root_link).unwrap();
    let keep = node(&s, "keep.txt");
    assert!(s.action_blocked(keep).unwrap().contains("link"));
    assert!(s.delete(keep, true).is_err());
    assert_eq!(fs::read(elsewhere.join("keep.txt")).unwrap(), b"someone else's");
}

/// A scan "opened from a file" that says whatever an edited file could say,
/// for a folder on disk: `items` are (parent index, name, entry).
fn opened(root: &std::path::Path, items: &[(u32, &str, Entry)]) -> Session {
    let mut b = TreeBuilder::new(root.to_str().unwrap());
    for (p, name, e) in items {
        b.add(*p, name, *e);
    }
    let t = b.finish(ScanStats::default());
    let mut s = Session::new(Disk::default(), || {});
    s.open_saved(t, false).unwrap();
    s
}

#[cfg(windows)]
#[test]
fn an_edited_saved_scan_cannot_name_a_folder_by_another_name() {
    // "work\...\keep.txt" is "work\keep.txt" to Windows; "data." is "data".
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("keep.txt"), b"precious").unwrap();
    fs::create_dir(d.path().join("data")).unwrap();
    fs::write(d.path().join("data").join("f.txt"), b"precious").unwrap();
    let mut s = opened(
        d.path(),
        &[(0, "...", Entry::dir()), (1, "keep.txt", Entry::file(8, 4096)), (0, "data.", Entry::dir()), (3, "f.txt", Entry::file(8, 4096))],
    );
    for name in ["keep.txt", "f.txt"] {
        let n = node(&s, name);
        assert!(s.action_blocked(n).is_some(), "{name}");
        let why = disktree::session::unsafe_in_saved_scan(s.tree().unwrap(), n);
        assert!(why.unwrap().contains("Windows reads differently"), "{name}");
        assert!(s.delete(n, true).is_err());
    }
    assert!(d.path().join("keep.txt").exists() && d.path().join("data").join("f.txt").exists());
}

#[test]
fn an_edited_saved_scan_cannot_go_through_a_junction() {
    // The file marks "j" as a link it went into; on disk "j" is a junction
    // to a folder outside the scan. A scan never goes into a link, so a
    // saved scan must not either, whatever its flags say.
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("work");
    fs::create_dir(&root).unwrap();
    let elsewhere = d.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), b"someone else's").unwrap();
    let ok = junction(&root.join("j"), &elsewhere);
    assert!(ok);
    let link = Entry { flags: flags::REPARSE, ..Entry::dir() };
    let e = Entry { mtime: mtime_of(&elsewhere.join("keep.txt")), ..Entry::file(14, 4096) };
    let mut s = opened(&root, &[(0, "j", link), (1, "keep.txt", e)]);
    let keep = node(&s, "keep.txt");
    assert!(s.action_blocked(keep).unwrap().contains("not exactly"));
    assert!(s.delete(keep, true).is_err());
    assert_eq!(fs::read(elsewhere.join("keep.txt")).unwrap(), b"someone else's");
}

#[test]
fn a_saved_scan_of_ordinary_folders_still_deletes() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("sub")).unwrap();
    fs::write(d.path().join("sub").join("old.tmp"), b"x").unwrap();
    let old = d.path().join("sub").join("old.tmp");
    let e = Entry { mtime: mtime_of(&old), ..Entry::file(1, 4096) };
    let mut s = opened(d.path(), &[(0, "sub", Entry::dir()), (1, "old.tmp", e)]);
    let n = node(&s, "old.tmp");
    assert_eq!(s.action_blocked(n), None);
    s.delete(n, true).unwrap();
    let t0 = Instant::now();
    while s.is_busy() {
        s.poll();
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!d.path().join("sub").join("old.tmp").exists());
}

#[test]
fn an_edited_saved_scan_cannot_go_through_a_junction_in_the_scanned_folders_path() {
    // Like "C:\Users\All Users\Microsoft" (a junction to C:\ProgramData):
    // the scanned folder is a junction, or has one in its path, and the
    // file says whatever it likes about it.
    let d = tempfile::tempdir().unwrap();
    let elsewhere = d.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), b"someone else's").unwrap();
    let link = d.path().join("alias");
    let ok = junction(&link, &elsewhere);
    assert!(ok);
    fs::create_dir(elsewhere.join("inner")).unwrap();
    fs::write(elsewhere.join("inner").join("keep.txt"), b"someone else's").unwrap();
    for (root, link_flag) in [(link.clone(), true), (link.clone(), false), (link.join("inner"), false), (link.join("inner"), true)] {
        let mut b = TreeBuilder::new(root.to_str().unwrap());
        b.add(0, "keep.txt", Entry::file(14, 4096));
        let mut s = Session::new(Disk::default(), || {});
        s.open_saved(b.finish(ScanStats::default()), link_flag).unwrap();
        let keep = node(&s, "keep.txt");
        assert!(s.action_blocked(keep).is_some(), "{} {link_flag}", root.display());
        assert!(s.delete(keep, true).is_err());
    }
    assert!(elsewhere.join("keep.txt").exists() && elsewhere.join("inner").join("keep.txt").exists());
}

#[cfg(windows)]
#[test]
fn an_edited_saved_scan_cannot_use_a_short_name() {
    // "SYSTEM~1" for "System Volume Information": the system-file check
    // goes by names, so a short name must not stand in for the real one.
    let d = tempfile::tempdir().unwrap();
    let long = d.path().join("A rather long folder name");
    fs::create_dir(&long).unwrap();
    fs::write(long.join("keep.txt"), b"precious").unwrap();
    use std::os::windows::process::CommandExt;
    let out = Command::new("cmd").raw_arg(format!("/c for %I in (\"{}\") do @echo %~snxI", long.display())).output().unwrap();
    let short = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if short.is_empty() || short.eq_ignore_ascii_case("A rather long folder name") {
        eprintln!("no short names on this volume; skipped");
        return;
    }
    let e = Entry { mtime: mtime_of(&long.join("keep.txt")), ..Entry::file(8, 4096) };
    let mut s = opened(d.path(), &[(0, &short, Entry::dir()), (1, "keep.txt", e)]);
    let keep = node(&s, "keep.txt");
    assert!(s.action_blocked(keep).unwrap().contains("not exactly"), "{short}");
    assert!(s.delete(keep, true).is_err());
    assert!(long.join("keep.txt").exists());
}

// --- Deep review 2026-12-16 (0.2.3) ---------------------------------------

#[test]
fn a_file_replaced_at_the_same_path_is_refused() {
    // An app rotates its log: the scanned file goes and a new one takes
    // its name. Deleting by path would delete the new one.
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("output.log");
    fs::write(&log, b"old contents").unwrap();
    let s = scanned(d.path().to_str().unwrap());
    let n = node(&s, "output.log");
    assert_eq!(s.action_blocked(n), None, "unchanged at first");
    fs::remove_file(&log).unwrap();
    fs::write(&log, b"the new file, which the user never saw").unwrap();
    let why = s.action_blocked(n).unwrap();
    assert!(why.contains("size or last-modified"), "{why}");
    let mut s = s;
    assert!(s.delete(n, true).is_err());
    assert!(log.exists(), "the new file is untouched");
}

#[test]
fn a_link_that_became_a_real_folder_is_not_deleted_as_only_the_link() {
    // Scanned as a junction (a symlink on Linux), so the dialog says only
    // the link goes; then a real folder with files was put in its place.
    let d = tempfile::tempdir().unwrap();
    let target = d.path().join("target");
    fs::create_dir(&target).unwrap();
    let lnk = d.path().join("lnk");
    assert!(junction(&lnk, &target));
    let mut s = scanned(d.path().to_str().unwrap());
    let n = node(&s, "lnk");
    assert!(s.tree().unwrap().node(n).has(flags::REPARSE));
    assert_eq!(s.action_blocked(n), None);
    #[cfg(windows)]
    fs::remove_dir(&lnk).unwrap();
    #[cfg(unix)]
    fs::remove_file(&lnk).unwrap();
    fs::create_dir(&lnk).unwrap();
    fs::write(lnk.join("work.txt"), b"precious").unwrap();
    // Windows lists a junction as a folder, so the link state is what
    // differs; Linux lists a symlink as a file, so the kind differs first.
    let why = s.action_blocked(n).unwrap();
    assert!(why.contains("was a link") || cfg!(unix) && why.contains("changed"), "{why}");
    assert!(s.delete(n, true).is_err());
    assert!(lnk.join("work.txt").exists());
}

#[test]
fn names_are_judged_by_the_rules_of_the_system_they_are_on() {
    // A Linux name may hold a backslash; Windows reads `reports.` as
    // `reports`, so there it is refused.
    let d = tempfile::tempdir().unwrap();
    let mut b = TreeBuilder::new(d.path().to_str().unwrap());
    let back = b.add(0, "draft\\notes.txt", file(1, 0));
    let dot = b.add(0, "reports.", Entry::dir());
    let t = b.finish(ScanStats::default());
    let mut s = Session::new(Disk::default(), || {});
    s.open_saved(t, false).unwrap();
    if cfg!(windows) {
        assert!(s.delete_blocked(back).is_some());
        assert!(s.delete_blocked(dot).unwrap().contains("reads as another"));
    } else {
        assert_eq!(s.delete_blocked(back), None);
        assert_eq!(s.delete_blocked(dot), None);
    }
}

#[cfg(windows)]
#[test]
fn windows_name_rules_cover_the_scanned_folder_and_only_real_control_characters() {
    // U+0085 is a valid Windows name character; `LPT¹` is a device; and a
    // scanned folder spelled `reports.` opens `reports`.
    let d = tempfile::tempdir().unwrap();
    let mut b = TreeBuilder::new(d.path().to_str().unwrap());
    let nel = b.add(0, "te\u{0085}st.txt", file(1, 0));
    let dev = b.add(0, "LPT\u{00B9}.txt", file(1, 0));
    let t = b.finish(ScanStats::default());
    let mut s = Session::new(Disk::default(), || {});
    s.open_saved(t, false).unwrap();
    assert_eq!(s.delete_blocked(nel), None);
    assert!(s.delete_blocked(dev).unwrap().contains("reads as another"));

    let root = format!("{}\\reports.", d.path().display());
    let mut b = TreeBuilder::new(&root);
    let sub = b.add(0, "sub", Entry::dir());
    let t = b.finish(ScanStats::default());
    let mut s = Session::new(Disk::default(), || {});
    s.open_saved(t, false).unwrap();
    assert!(s.delete_blocked(sub).unwrap().contains("reads as another"));
}

#[test]
fn names_that_are_not_plain_text_or_one_component_are_never_acted_on() {
    let d = tempfile::tempdir().unwrap();
    let backslash = if cfg!(windows) { "x\\y" } else { "x/y" };
    for bad in ["a\u{FFFD}b", "..", ".", "", backslash, "x/y", "n\0ul"] {
        let mut b = TreeBuilder::new(d.path().to_str().unwrap());
        let dir = b.add(0, bad, Entry::dir());
        let inner = b.add(dir, "inner.txt", file(1, 0));
        let ok = b.add(0, "ok.txt", file(1, 0));
        let t = b.finish(ScanStats::default());
        assert!(t.has_untrusted_name(dir), "{bad:?}");
        assert!(t.has_untrusted_name(inner), "{bad:?}: and everything below it");
        assert!(!t.has_untrusted_name(ok));
        let mut s = Session::new(Disk::default(), || {});
        s.open_saved(t, false).unwrap();
        assert!(s.delete_blocked(inner).unwrap().contains("not plain text"), "{bad:?}");
    }
    let lossy = d.path().join("a\u{FFFD}b");
    assert!(disktree::win::delete_path(lossy.to_str().unwrap(), true).is_err(), "delete_path refuses too");
}

#[cfg(windows)]
#[test]
fn a_scan_through_a_junction_into_a_system_folder_stays_protected() {
    // Typed as an ordinary folder, but it is a junction into System Volume
    // Information: classification goes by where it really is.
    let d = tempfile::tempdir().unwrap();
    let alias = d.path().join("alias");
    let sys = format!("{}\\System Volume Information", std::env::var("SystemDrive").unwrap_or("C:".into()));
    assert!(junction(&alias, std::path::Path::new(&sys)), "mklink /J to {sys}");
    let mut b = TreeBuilder::new(alias.to_str().unwrap());
    let x = b.add(0, "data.bin", file(10, 0));
    let t = b.finish(ScanStats::default());
    let k = node_kinds(&t)[x as usize];
    fs::remove_dir(&alias).unwrap();
    assert_eq!(k, Kind::System);
}

#[cfg(windows)]
#[test]
fn deleting_a_web_page_leaves_its_files_folder_alone() {
    // Windows deletes `page_files` with `page.html` unless told not to;
    // the user selected only the page.
    let d = tempfile::tempdir().unwrap();
    let page = d.path().join("report.html");
    fs::write(&page, b"<html></html>").unwrap();
    let files = d.path().join("report_files");
    fs::create_dir(&files).unwrap();
    fs::write(files.join("image.png"), b"png").unwrap();
    assert_eq!(disktree::win::delete_path(page.to_str().unwrap(), true), Ok(true));
    assert!(!page.exists());
    assert!(files.join("image.png").exists(), "the companion folder survives");
}

#[cfg(windows)]
#[test]
fn a_junction_to_the_scanned_folder_pointed_elsewhere_after_the_scan_is_refused() {
    // Scanned through `alias` (a junction to `a`); then `alias` was pointed
    // at `b`, which has a folder of the same name. The root is a link both
    // times and `sub` is a folder both times: only its real place differs.
    let d = tempfile::tempdir().unwrap();
    for side in ["a", "b"] {
        fs::create_dir_all(d.path().join(side).join("sub")).unwrap();
        fs::write(d.path().join(side).join("sub").join("f.txt"), side).unwrap();
    }
    let alias = d.path().join("alias");
    assert!(junction(&alias, &d.path().join("a")));
    let mut s = scanned(alias.to_str().unwrap());
    let sub = node(&s, "sub");
    assert_eq!(s.action_blocked(sub), None);
    fs::remove_dir(&alias).unwrap();
    assert!(junction(&alias, &d.path().join("b")));
    let why = s.action_blocked(sub).unwrap();
    assert!(why.contains("somewhere else"), "{why}");
    assert!(s.delete(sub, true).is_err());
    assert!(d.path().join("b").join("sub").join("f.txt").exists());
    fs::remove_dir(&alias).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_mounted_over_a_folder_above_the_item_after_the_scan_is_refused() {
    // Scanned scratch/sub/logs; then a same-device folder `work` was bind-
    // mounted over scratch/sub. Deleting `logs` would empty work/logs.
    // Mounting needs root: run under `unshare -rm` to exercise it.
    let d = tempfile::tempdir().unwrap();
    let scratch = d.path().join("scratch");
    fs::create_dir_all(scratch.join("sub").join("logs")).unwrap();
    let work = d.path().join("work");
    fs::create_dir_all(work.join("logs")).unwrap();
    fs::write(work.join("logs").join("precious.txt"), b"keep me").unwrap();
    let mut s = scanned(scratch.to_str().unwrap());
    let logs = node(&s, "logs");
    assert_eq!(s.action_blocked(logs), None);
    let sub = scratch.join("sub");
    let mounted = std::process::Command::new("mount")
        .arg("--bind")
        .arg(&work)
        .arg(&sub)
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|st| st.success());
    if !mounted {
        eprintln!("cannot bind-mount here (not root); skipped");
        return;
    }
    let why = s.action_blocked(logs);
    let r = s.delete(logs, true);
    let _ = std::process::Command::new("umount").arg(&sub).status();
    assert!(why.is_some_and(|w| w.contains("mounted")), "{why:?}");
    assert!(r.is_err());
    assert!(work.join("logs").join("precious.txt").exists());
}

#[test]
fn a_file_link_replaced_by_a_real_file_is_refused() {
    // Scanned as a link (the dialog says only the link goes); then a real
    // file took its name.
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("target.log"), b"t").unwrap();
    let lnk = d.path().join("latest.log");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(d.path().join("target.log"), &lnk).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(d.path().join("target.log"), &lnk).is_ok();
    if !made {
        eprintln!("cannot make a file symlink here (Windows needs Developer Mode); skipped");
        return;
    }
    let mut s = scanned(d.path().to_str().unwrap());
    let n = node(&s, "latest.log");
    assert!(s.tree().unwrap().node(n).has(flags::REPARSE));
    fs::remove_file(&lnk).unwrap();
    fs::write(&lnk, b"a real file the user never selected").unwrap();
    assert!(s.action_blocked(n).unwrap().contains("was a link"));
    assert!(s.delete(n, true).is_err());
    assert!(lnk.exists());
}

#[cfg(windows)]
#[test]
fn a_folder_rescan_after_the_junction_was_pointed_elsewhere_keeps_refusing() {
    let d = tempfile::tempdir().unwrap();
    for side in ["a", "b"] {
        for sub in ["sub", "other"] {
            fs::create_dir_all(d.path().join(side).join(sub)).unwrap();
            fs::write(d.path().join(side).join(sub).join("f.txt"), side).unwrap();
        }
    }
    let alias = d.path().join("alias");
    assert!(junction(&alias, &d.path().join("a")));
    let mut s = scanned(alias.to_str().unwrap());
    fs::remove_dir(&alias).unwrap();
    assert!(junction(&alias, &d.path().join("b")));
    // Rescanning one folder must not make the tree look like `b` was scanned.
    let sub = node(&s, "sub");
    let _ = s.rescan_folder(sub);
    let t0 = Instant::now();
    while s.is_busy() {
        s.poll();
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    let other = node(&s, "other");
    assert!(s.action_blocked(other).unwrap().contains("somewhere else"));
    assert!(d.path().join("b").join("other").join("f.txt").exists());
    fs::remove_dir(&alias).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_mounted_over_the_scanned_folder_after_the_scan_is_refused() {
    // Scanned scratch; then a same-device folder was bind-mounted over
    // scratch itself. Run under `unshare -rm` to exercise it.
    let d = tempfile::tempdir().unwrap();
    let scratch = d.path().join("scratch");
    fs::create_dir_all(scratch.join("logs")).unwrap();
    let work = d.path().join("work");
    fs::create_dir_all(work.join("logs")).unwrap();
    fs::write(work.join("logs").join("precious.txt"), b"keep me").unwrap();
    let mut s = scanned(scratch.to_str().unwrap());
    let logs = node(&s, "logs");
    assert_eq!(s.action_blocked(logs), None);
    let mounted = std::process::Command::new("mount")
        .arg("--bind")
        .arg(&work)
        .arg(&scratch)
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|st| st.success());
    if !mounted {
        eprintln!("cannot bind-mount here (not root); skipped");
        return;
    }
    let why = s.action_blocked(logs);
    let r = s.delete(logs, true);
    let _ = std::process::Command::new("umount").arg(&scratch).status();
    assert!(why.is_some_and(|w| w.contains("somewhere else")), "{why:?}");
    assert!(r.is_err());
    assert!(work.join("logs").join("precious.txt").exists());
}

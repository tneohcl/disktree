//! Linux only: the walk on a scratch folder (symlinks never followed, size
//! on disk from st_blocks, sparse files), the mount list parsing, and the
//! Linux side of the path tests that use Windows paths elsewhere.

#![cfg(unix)]

use disktree::export::write_tree;
use disktree::model::{Entry, NONE, ScanStats, Tree, TreeBuilder, flags};
use disktree::scan::{is_drive_root, normalise};
use disktree::scan::Progress;
use disktree::walk::scan_walk;
use disktree::win::{
    DriveKind, Mount, delete_path, mount_at_or_below, mount_kind, mounted_inside, parse_mount_points, parse_mounts,
    unescape_mount,
};
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

fn find(t: &Tree, name: &str) -> Vec<u32> {
    (0..t.nodes.len() as u32).filter(|&i| t.name(i) == name).collect()
}

#[test]
fn symlink_loops_are_listed_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("d")).unwrap();
    fs::write(root.join("d").join("x.bin"), vec![1u8; 5000]).unwrap();
    // Back up to the root, to its own folder, and to nowhere.
    symlink(root, root.join("d").join("up")).unwrap();
    symlink(".", root.join("d").join("self")).unwrap();
    symlink(root.join("missing"), root.join("dangling")).unwrap();

    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    assert_eq!(t.node(t.root).t_size, 5000);
    for name in ["up", "self", "dangling"] {
        let s = find(&t, name);
        assert_eq!(s.len(), 1, "{name}");
        let n = t.node(s[0]);
        assert!(n.has(flags::REPARSE), "{name} should be marked as a link");
        assert_eq!(n.size, 0, "{name}: a link's target is not counted");
        assert!(t.children(s[0]).is_empty(), "{name} must not be entered");
    }
    assert_eq!(find(&t, "x.bin").len(), 1);
}

#[test]
fn size_on_disk_is_st_blocks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let f = root.join("data.bin");
    fs::write(&f, vec![7u8; 10_000]).unwrap();
    let blocks = fs::metadata(&f).unwrap().blocks() * 512;

    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    let n = t.node(find(&t, "data.bin")[0]);
    assert_eq!(n.size, 10_000);
    assert_eq!(n.alloc, blocks);
}

#[test]
fn sparse_files_count_only_their_blocks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let f = root.join("sparse.img");
    let file = fs::File::create(&f).unwrap();
    file.set_len(64 << 20).unwrap();
    drop(file);
    let md = fs::metadata(&f).unwrap();
    if md.blocks() * 512 >= md.len() {
        eprintln!("this file system does not make sparse files; skipping");
        return;
    }
    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    let n = t.node(find(&t, "sparse.img")[0]);
    assert_eq!(n.size, 64 << 20);
    assert_eq!(n.alloc, md.blocks() * 512);
    assert!(n.has(flags::SPARSE));
    assert!(t.node(t.root).t_alloc < 1 << 20);
}

#[test]
fn hard_links_count_once_across_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("a")).unwrap();
    fs::create_dir(root.join("b")).unwrap();
    fs::write(root.join("a").join("one"), vec![0u8; 40_000]).unwrap();
    fs::hard_link(root.join("a").join("one"), root.join("b").join("two")).unwrap();

    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    assert_eq!(t.node(t.root).t_size, 40_000);
    assert!(!t.node(find(&t, "one")[0]).has(flags::LINK_DUP));
    assert!(t.node(find(&t, "two")[0]).has(flags::LINK_DUP));
}

#[test]
fn mount_lines_are_parsed_and_unescaped() {
    let text = "/dev/sda1 / ext4 rw,relatime 0 0\n\
                proc /proc proc rw 0 0\n\
                /dev/sdb1 /mnt/my\\040data ext4 rw 0 0\n\
                server:/export /mnt/nfs nfs4 rw 0 0\n\
                \n\
                broken-line\n";
    let m = parse_mounts(text);
    assert_eq!(m.len(), 4);
    assert_eq!(m[0], Mount { source: "/dev/sda1".into(), point: "/".into(), fs: "ext4".into() });
    assert_eq!(m[2].point, "/mnt/my data");
    assert_eq!(unescape_mount("a\\011b\\012c\\134d"), "a\tb\nc\\d");
    // A lone backslash or a short escape stays as it is.
    assert_eq!(unescape_mount("x\\0"), "x\\0");
}

#[test]
fn pseudo_and_system_mounts_are_not_drives() {
    let kind = |src: &str, point: &str, fs: &str| mount_kind(&Mount { source: src.into(), point: point.into(), fs: fs.into() });
    assert_eq!(kind("/dev/sda1", "/", "ext4"), Some(DriveKind::Fixed));
    assert_eq!(kind("/dev/sdb1", "/mnt/data", "xfs"), Some(DriveKind::Fixed));
    assert_eq!(kind("/dev/sdc1", "/media/usb", "vfat"), Some(DriveKind::Removable));
    assert_eq!(kind("server:/x", "/mnt/nfs", "nfs4"), Some(DriveKind::Network));
    assert_eq!(kind("//srv/share", "/mnt/smb", "cifs"), Some(DriveKind::Network));
    assert_eq!(kind("proc", "/proc", "proc"), None);
    assert_eq!(kind("tmpfs", "/run/user/1000", "tmpfs"), None);
    assert_eq!(kind("/dev/loop3", "/snap/core/1", "squashfs"), None);
    assert_eq!(kind("/dev/sda2", "/boot/efi", "vfat"), None);
}

#[test]
fn paths_use_slashes() {
    let mut b = TreeBuilder::new("/");
    let u = b.add(0, "home", Entry::dir());
    let me = b.add(u, "me", Entry::dir());
    let f = b.add(me, "notes.txt", Entry::file(1, 1));
    let lost = b.add(NONE, "lost.txt", Entry::file(1, 1));
    let late = b.add(NONE, "late.txt", Entry::file(1, 1));
    let d = b.add(NONE, "dir", Entry::dir());
    b.set_parent(late, d);
    b.set_parent(d, me);
    let t = b.finish(ScanStats::default());
    assert_eq!(t.path(t.root), "/");
    assert_eq!(t.path(u), "/home");
    assert_eq!(t.path(f), "/home/me/notes.txt");
    assert_eq!(t.path(late), "/home/me/dir/late.txt");
    assert_eq!(t.path(lost), "/[orphaned]/lost.txt");
    assert!(t.is_synthetic(lost));
    assert_eq!(t.ancestry(f), vec![t.root, u, me, f]);

    let mut b = TreeBuilder::new("/data");
    let a = b.add(0, "a", Entry::dir());
    let g = b.add(a, "g", Entry::file(1, 1));
    let t = b.finish(ScanStats::default());
    assert_eq!(t.path(g), "/data/a/g");
}

#[test]
fn linux_paths_normalise() {
    assert_eq!(normalise("/"), "/");
    assert_eq!(normalise("//home//me/"), "/home/me");
    assert_eq!(normalise("/home/./me/../you"), "/home/you");
    assert_eq!(normalise("/.."), "/");
    assert_eq!(normalise("\"/srv/x\""), "/srv/x");
    if let Ok(home) = std::env::var("HOME") {
        assert_eq!(normalise("~"), normalise(&home));
        assert_eq!(normalise("~/x"), format!("{}/x", normalise(&home)));
    }
    let here = std::env::current_dir().unwrap();
    assert_eq!(normalise("rel"), format!("{}/rel", here.display()));
    assert!(is_drive_root("/"));
    assert!(is_drive_root("//"));
}

#[test]
fn csv_paths_use_slashes() {
    let mut b = TreeBuilder::new("/x");
    let s = b.add(0, "shots", Entry::dir());
    b.add(s, "clip, \"final\".mp4", Entry::file(10, 4096));
    let t = b.finish(ScanStats::default());
    let mut out = Vec::new();
    write_tree(&t, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[1].starts_with("/x,Folder,"), "{}", lines[1]);
    assert!(lines[2].starts_with("/x/shots,Folder,"), "{}", lines[2]);
    assert!(text.contains("\"/x/shots/clip, \"\"final\"\".mp4\",File,"), "{text}");
}

// From the 2026-12-06 review of the port.

#[test]
fn a_permanent_delete_never_reaches_another_file_system() {
    // Mounting needs root, so the check is asked as if the folder's own
    // device were another one: then everything inside counts as mounted.
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().join("folder");
    fs::create_dir_all(d.join("sub")).unwrap();
    fs::write(d.join("sub").join("f"), b"x").unwrap();
    let dev = fs::metadata(&d).unwrap().dev();
    assert_eq!(mounted_inside(&d, dev), None, "all on one file system");
    assert!(mounted_inside(&d, dev.wrapping_add(1)).is_some());
    assert_eq!(delete_path(d.to_str().unwrap(), true), Ok(true), "a plain folder still deletes");
}

#[test]
fn a_name_that_is_not_text_is_never_deleted() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let raw = std::ffi::OsStr::from_bytes(b"bad-\xff");
    fs::write(root.join(raw), b"raw").unwrap();
    fs::write(root.join("bad-\u{FFFD}"), b"real").unwrap();
    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    let both = find(&t, "bad-\u{FFFD}");
    assert_eq!(both.len(), 2, "both are shown, with the same name");
    for n in both {
        assert!(delete_path(&t.path(n), true).is_err());
        assert!(delete_path(&t.path(n), false).is_err());
    }
    assert!(root.join(raw).exists() && root.join("bad-\u{FFFD}").exists());
}

#[test]
fn a_folder_whose_items_cannot_be_looked_at_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    if disktree::win::is_elevated() {
        eprintln!("root reads everything; skipping");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("f.bin"), vec![0u8; 50_000]).unwrap();
    // Listed (r) but not entered (no x): every look at an item fails.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o444)).unwrap();
    let t = scan_walk(root.to_str().unwrap(), &Progress::default());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let t = t.unwrap();
    let n = find(&t, "locked")[0];
    assert!(t.node(n).has(flags::ERROR), "marked unreadable, not empty");
    assert!(t.stats.errors >= 1);
}

#[test]
fn quotes_go_only_when_they_enclose_the_path() {
    assert_eq!(normalise("/data/run'"), "/data/run'");
    assert_eq!(normalise("/data/\"x\""), "/data/\"x\"");
    assert_eq!(normalise("'/data/a b'"), "/data/a b");
    assert_eq!(normalise("  \"/data/x\"  "), "/data/x");
}

#[test]
fn odd_mount_names_keep_the_other_mounts() {
    let bytes = b"/dev/sdb1 /mnt/\xff ext4 rw 0 0\n/dev/sda1 / ext4 rw 0 0\n";
    let m = parse_mounts(&String::from_utf8_lossy(bytes));
    assert_eq!(m.len(), 2);
    assert_eq!(m[1].point, "/");
    // A no-break space is part of the name; only plain spaces separate.
    let m = parse_mounts("srv:/x /mnt/my\u{a0}disk nfs4 rw 0 0");
    assert_eq!(m[0].point, "/mnt/my\u{a0}disk");
    assert_eq!(m[0].fs, "nfs4");
}

#[test]
fn a_hard_linked_symlink_counts_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    symlink("x".repeat(300), root.join("a")).unwrap();
    // link(2) does not follow the symlink: a second name for the link itself.
    if fs::hard_link(root.join("a"), root.join("b")).is_err() {
        eprintln!("this file system cannot hard-link a symlink; skipping");
        return;
    }
    let t = scan_walk(root.to_str().unwrap(), &Progress::default()).unwrap();
    let dups = ["a", "b"].iter().filter(|n| t.node(find(&t, n)[0]).has(flags::LINK_DUP)).count();
    assert_eq!(dups, 1, "one name counts, the other is marked");
}

#[test]
fn a_device_mounted_many_times_is_one_drive() {
    use disktree::win::{dedupe_with, parse_mountinfo};
    // A sandbox's view: the host root under /run/host/root, with bind mounts of
    // parts of it, and a share seen twice.
    let text = "\
10 1 252:0 / /run/host/root ro - xfs /dev/mapper/vg-root ro\n\
11 1 252:0 /home /home ro - xfs /dev/mapper/vg-root ro\n\
12 1 252:0 /usr/share/icons /run/host/share/icons ro - xfs /dev/mapper/vg-root ro\n\
13 1 259:6 / /mnt/data ro - xfs /dev/nvme1n1p2 ro\n\
14 1 259:6 / /run/host/root/mnt/data ro - xfs /dev/nvme1n1p2 ro\n\
15 1 0:60 / /mnt/nas/home ro - cifs //nas/home ro\n\
16 1 0:60 / /run/host/root/mnt/nas/home ro - cifs //nas/home ro\n";
    let info = parse_mountinfo(text);
    assert_eq!(info[1], ("/home".into(), "252:0".into(), "/home".into()));
    let mut out: Vec<(String, DriveKind)> = info
        .iter()
        .map(|(p, d, _)| (p.clone(), if d == "0:60" { DriveKind::Network } else { DriveKind::Fixed }))
        .collect();
    dedupe_with(&mut out, &info);
    let mut points: Vec<&str> = out.iter().map(|(p, _)| p.as_str()).collect();
    points.sort();
    assert_eq!(points, ["/mnt/data", "/mnt/nas/home", "/run/host/root"]);
}

#[test]
fn a_host_drive_in_a_sandbox_is_judged_by_its_real_path() {
    let efi = Mount { source: "/dev/nvme0n1p1".into(), point: "/run/host/root/boot/efi".into(), fs: "vfat".into() };
    assert_eq!(mount_kind(&efi), None);
    let data = Mount { source: "/dev/nvme1n1p2".into(), point: "/run/host/root/mnt/data".into(), fs: "xfs".into() };
    assert_eq!(mount_kind(&data), Some(DriveKind::Fixed));
}

#[test]
fn the_home_folder_is_listed_as_a_drive_labelled_home() {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() || !std::path::Path::new(&home).is_dir() {
        return;
    }
    let home = home.trim_end_matches('/').to_string();
    assert!(disktree::win::drive_letters(false).iter().any(|(p, _)| *p == home));
    let d = disktree::win::probe_drive(home, DriveKind::Fixed).unwrap();
    assert_eq!(d.label, "Home");
}

#[test]
fn a_programs_mount_under_tmp_is_not_a_drive() {
    let mount = |point: &str, fs: &str| Mount { source: "x".into(), point: point.into(), fs: fs.into() };
    assert_eq!(mount_kind(&mount("/tmp/RustDesk-1000/cliprdr-server", "fuse")), None);
    assert_eq!(mount_kind(&mount("/run/host/root/tmp/RustDesk-1000/cliprdr-server", "fuse")), None);
    assert_eq!(mount_kind(&mount("/tmp/nas", "fuse.sshfs")), Some(DriveKind::Network));
}

#[test]
fn the_mount_table_lists_bind_mounts_by_path() {
    let text = b"22 1 8:2 / / rw - ext4 /dev/sda2 rw\n\
                 40 22 8:2 /work /scratch/my\\040bind rw - ext4 /dev/sda2 rw\n\
                 41 22 0:5 / /proc rw - proc proc rw\n";
    let points = parse_mount_points(text);
    assert_eq!(points, vec![b"/".to_vec(), b"/scratch/my bind".to_vec(), b"/proc".to_vec()]);
    assert_eq!(mount_at_or_below(b"/scratch", &points), Some(&b"/scratch/my bind"[..]));
    assert_eq!(mount_at_or_below(b"/scratch/", &points), Some(&b"/scratch/my bind"[..]));
    assert_eq!(mount_at_or_below(b"/scratch/my bind", &points), Some(&b"/scratch/my bind"[..]), "the folder itself");
    assert_eq!(mount_at_or_below(b"/scratch/my", &points), None, "a name that only starts the same");
    assert_eq!(mount_at_or_below(b"/home/me", &points), None);
    assert!(mount_at_or_below(b"/", &points).is_some());
}

#[test]
fn a_permanent_delete_never_empties_a_bind_mounted_folder() {
    // A bind mount of a folder of the same file system has the same device
    // number, so only the mount table shows it. Mounting needs root: run
    // this under `unshare -rm` (a user and mount namespace) to exercise it.
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let scratch = tmp.path().join("scratch");
    let bind = scratch.join("bind");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&bind).unwrap();
    fs::write(work.join("precious.txt"), b"keep me").unwrap();
    let mounted = std::process::Command::new("mount")
        .arg("--bind")
        .arg(&work)
        .arg(&bind)
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !mounted {
        eprintln!("cannot bind-mount here (not root); skipped");
        return;
    }
    assert_eq!(fs::metadata(&bind).unwrap().dev(), fs::metadata(&scratch).unwrap().dev(), "same device number");
    let r = delete_path(scratch.to_str().unwrap(), true);
    let r2 = delete_path(bind.to_str().unwrap(), true);
    let _ = std::process::Command::new("umount").arg(&bind).status();
    assert!(r.is_err_and(|e| e.contains("mounted inside")), "the folder holding the bind mount is refused");
    assert!(r2.is_err_and(|e| e.contains("mounted folder")), "the bind mount itself is refused");
    assert_eq!(fs::read(work.join("precious.txt")).unwrap(), b"keep me");

    // The walk lists the bind mount but does not count what it shows twice.
    let _ = std::process::Command::new("mount").arg("--bind").arg(&work).arg(&bind).status();
    let t = scan_walk(tmp.path().to_str().unwrap(), &Progress::default()).unwrap();
    let _ = std::process::Command::new("umount").arg(&bind).status();
    let b = find(&t, "bind")[0];
    assert!(t.node(b).has(flags::REPARSE), "listed as a mount point");
    assert!(t.children(b).is_empty(), "not entered");
}

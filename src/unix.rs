//! The platform layer on Linux: the same functions as `win.rs`, so the rest
//! of disktree calls one set of names on both.
//!
//! * Drives are the mounted file systems (`/proc/self/mounts`), without the
//!   kernel's own (`/proc`, `/sys`, tmpfs, ...); space comes from `statvfs`.
//! * Delete moves to the freedesktop Trash (the `trash` crate), or deletes
//!   outright when asked.
//! * "Show in Explorer" opens the folder with `xdg-open`.
//! * Save and Open dialogs use `zenity` or `kdialog` when one is installed.
//! * There is no administrator restart and no Explorer menu entry.

use crate::model::VolumeInfo;
use std::ffi::CString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// True when running as root. Not needed for anything: a Linux scan reads
/// what the user can read, as on Windows without admin.
pub fn is_elevated() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// What kind of drive (mounted file system) it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Network,
    Removable,
}

/// One drive for the drive picker.
#[derive(Clone, Debug)]
pub struct DriveInfo {
    /// Where it is mounted, e.g. `/` or `/mnt/data`.
    pub root: String,
    pub kind: DriveKind,
    /// A short name: the last part of the mount point ("System" for `/`).
    pub label: String,
    /// The source of a network mount (`server:/export`, `//server/share`).
    pub remote: Option<String>,
    /// Capacity and free space; `None` when it did not answer.
    pub info: Option<VolumeInfo>,
    /// Why `info` is missing, in a few words.
    pub problem: String,
}

/// One line of `/proc/self/mounts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub source: String,
    pub point: String,
    pub fs: String,
}

/// File systems that hold no files of the user's: the kernel's own views,
/// memory-backed ones and read-only package images.
const PSEUDO_FS: &[&str] = &[
    "proc",
    "sysfs",
    "devtmpfs",
    "devpts",
    "tmpfs",
    "ramfs",
    "cgroup",
    "cgroup2",
    "securityfs",
    "pstore",
    "bpf",
    "debugfs",
    "tracefs",
    "mqueue",
    "hugetlbfs",
    "configfs",
    "fusectl",
    "binfmt_misc",
    "autofs",
    "rpc_pipefs",
    "nsfs",
    "efivarfs",
    "selinuxfs",
    "squashfs",
    "overlay",
    "fuse.gvfsd-fuse",
    "fuse.portal",
    "fuse.snapfuse",
    "fuse.lxcfs",
    "none",
    "rootfs",
];

/// File systems reached over a network (or, in WSL, Windows' own drives).
const NETWORK_FS: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "smbfs",
    "fuse.sshfs",
    "sshfs",
    "davfs",
    "fuse.davfs2",
    "9p",
    "drvfs",
    "afs",
    "ceph",
    "glusterfs",
];

/// Mount points under these are system plumbing, not drives.
const SKIP_UNDER: &[&str] = &[
    "/proc",
    "/sys",
    "/dev",
    "/run/user",
    "/snap",
    "/usr/lib/wsl",
    "/mnt/wslg",
    "/var/lib/docker",
    "/boot/efi",
    // WSL mounts its kernel headers here.
    "/usr/src",
];

/// Undo the octal escapes `/proc/self/mounts` uses for spaces and the like.
pub fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse the text of `/proc/self/mounts`.
pub fn parse_mounts(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split(' ').filter(|f| !f.is_empty());
            let (source, point, fs) = (f.next()?, f.next()?, f.next()?);
            Some(Mount {
                source: unescape_mount(source),
                point: unescape_mount(point),
                fs: fs.to_string(),
            })
        })
        .collect()
}

/// Every mount, as the kernel lists them (later mounts over earlier ones).
pub fn mounts() -> Vec<Mount> {
    std::fs::read("/proc/self/mounts")
        .map(|b| parse_mounts(&String::from_utf8_lossy(&b)))
        .unwrap_or_default()
}

/// One line of `/proc/self/mountinfo`: (mount point, device major:minor, root).
/// The root is the part of the device's tree the mount shows, `/` for the whole device.
pub fn parse_mountinfo(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split(' ').filter(|f| !f.is_empty());
            let (_id, _parent, dev, root, point) = (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
            Some((unescape_mount(point), dev.to_string(), unescape_mount(root)))
        })
        .collect()
}

/// A sandbox (Flatpak) shows the host's drives again under this folder.
const HOST_ROOT: &str = "/run/host/root";

/// Whether a mount is a drive worth showing, and what kind.
pub fn mount_kind(m: &Mount) -> Option<DriveKind> {
    if PSEUDO_FS.contains(&m.fs.as_str()) {
        return None;
    }
    // Judge a host drive seen through a sandbox by its real path.
    let real = match m.point.strip_prefix(HOST_ROOT) {
        Some(rest) if rest.starts_with('/') => rest,
        _ => m.point.as_str(),
    };
    let under = |dir: &str| real == dir || real.starts_with(&format!("{dir}/"));
    if SKIP_UNDER.iter().any(|d| under(d)) {
        return None;
    }
    // Local mounts under /tmp are programs' own (RustDesk's clipboard), not drives.
    if under("/tmp") && !NETWORK_FS.contains(&m.fs.as_str()) {
        return None;
    }
    if NETWORK_FS.contains(&m.fs.as_str()) {
        Some(DriveKind::Network)
    } else if under("/media") || under("/run/media") {
        Some(DriveKind::Removable)
    } else {
        Some(DriveKind::Fixed)
    }
}

/// The drives as (mount point, kind), `/` first, each mount point once.
pub fn drive_letters(removable: bool) -> Vec<(String, DriveKind)> {
    let mut out: Vec<(String, DriveKind)> = Vec::new();
    for m in mounts() {
        let Some(kind) = mount_kind(&m) else { continue };
        if kind == DriveKind::Removable && !removable {
            continue;
        }
        // A single file can be mounted too (a sandbox does it for /etc files): not a drive.
        if kind != DriveKind::Network && !Path::new(&m.point).is_dir() {
            out.retain(|(p, _)| *p != m.point);
            continue;
        }
        // A later mount on the same point hides the earlier one.
        out.retain(|(p, _)| *p != m.point);
        out.push((m.point, kind));
    }
    dedupe_by_device(&mut out);
    // The home folder is not a mount, but it is the first place to look for space.
    if let Some(h) = home_dir()
        && !out.iter().any(|(p, _)| *p == h)
    {
        out.push((h, DriveKind::Fixed));
    }
    out.sort_by_key(|(p, k)| (p != "/", *k == DriveKind::Network, p.clone()));
    out
}

/// The user's home folder, when `$HOME` names an existing folder.
fn home_dir() -> Option<String> {
    let h = std::env::var("HOME").ok()?;
    let h = h.trim_end_matches('/').to_string();
    (!h.is_empty() && Path::new(&h).is_dir()).then_some(h)
}

/// A device mounted more than once (bind mounts, a sandbox's copies of the host's
/// drives) is one drive. Keep the mount that shows the whole device, else the
/// shortest path.
fn dedupe_by_device(out: &mut Vec<(String, DriveKind)>) {
    let Ok(text) = std::fs::read("/proc/self/mountinfo") else { return };
    dedupe_with(out, &parse_mountinfo(&String::from_utf8_lossy(&text)));
}

/// [`dedupe_by_device`] on given `parse_mountinfo` lines.
pub fn dedupe_with(out: &mut Vec<(String, DriveKind)>, info: &[(String, String, String)]) {
    let find = |p: &str| info.iter().rev().find(|(pt, _, _)| pt == p).cloned();
    let mut best: std::collections::HashMap<String, (bool, usize, String)> = std::collections::HashMap::new();
    for (p, _) in out.iter() {
        let Some((_, dev, root)) = find(p) else { continue };
        let key = (root != "/", p.len());
        let better = best.get(&dev).is_none_or(|(w, l, _)| key < (*w, *l));
        if better {
            best.insert(dev, (key.0, key.1, p.clone()));
        }
    }
    out.retain(|(p, _)| match find(p) {
        Some((_, dev, _)) => best.get(&dev).is_some_and(|(_, _, keep)| keep == p),
        None => true,
    });
}

/// The mounted file systems for the drive picker. Network mounts can be
/// slow to answer, so call this off the UI thread.
pub fn list_drives(removable: bool) -> Vec<DriveInfo> {
    drive_letters(removable)
        .into_iter()
        .filter_map(|(root, kind)| probe_drive(root, kind))
        .collect()
}

/// Ask one mount for its space.
pub fn probe_drive(root: String, kind: DriveKind) -> Option<DriveInfo> {
    // A single file can be mounted too (WSL's `/init`): not a drive. Network
    // mounts are not asked here, as a dead server would hold this up.
    if kind != DriveKind::Network && !Path::new(&root).is_dir() {
        return None;
    }
    let remote = if kind == DriveKind::Network {
        mount_of(&root).map(|m| m.source)
    } else {
        None
    };
    let (info, problem) = match volume_status(&root) {
        Ok(v) => (Some(v), String::new()),
        Err(e) => (None, drive_problem(&e)),
    };
    let label = if root == "/" || root == HOST_ROOT {
        "System".to_string()
    } else if home_dir().as_deref() == Some(root.as_str()) {
        "Home".to_string()
    } else {
        Path::new(&root)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Some(DriveInfo {
        label,
        root,
        kind,
        remote,
        info,
        problem,
    })
}

/// Every drive (as [`list_drives`]), each asked on its own thread and sent
/// as soon as it answers. The channel closes when the last one has answered.
pub fn stream_drives(
    removable: bool,
    done: impl Fn() + Send + Sync + 'static,
) -> crossbeam_channel::Receiver<DriveInfo> {
    let (tx, rx) = crossbeam_channel::unbounded();
    let done = std::sync::Arc::new(done);
    for (root, kind) in drive_letters(removable) {
        let (tx, done) = (tx.clone(), done.clone());
        let _ = std::thread::Builder::new()
            .name("drive".into())
            .spawn(move || {
                if let Some(d) = probe_drive(root, kind) {
                    let _ = tx.send(d);
                }
                drop(tx);
                done();
            });
    }
    rx
}

/// A few words for why a mount did not answer.
pub fn drive_problem(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EACCES) | Some(libc::EPERM) => "access denied".into(),
        Some(libc::ENOENT) | Some(libc::ENOTDIR) => "not mounted".into(),
        Some(libc::EIO)
        | Some(libc::ETIMEDOUT)
        | Some(libc::EHOSTDOWN)
        | Some(libc::EHOSTUNREACH)
        | Some(libc::ESTALE) => "not connected".into(),
        _ => "not responding".into(),
    }
}

/// The mount `path` lies on (the longest mount point that contains it).
pub fn mount_of(path: &str) -> Option<Mount> {
    let inside = |p: &str| p == "/" || path == p || path.starts_with(&format!("{p}/"));
    mounts()
        .into_iter()
        .filter(|m| inside(&m.point))
        .max_by_key(|m| m.point.len())
}

/// The server and share of a network mount, by its mount point.
pub fn unc_of(root: &str) -> Option<String> {
    mount_of(root)
        .filter(|m| NETWORK_FS.contains(&m.fs.as_str()))
        .map(|m| m.source)
}

/// True for a path on a network mount.
pub fn is_remote(path: &str) -> bool {
    mount_of(path).is_some_and(|m| NETWORK_FS.contains(&m.fs.as_str()))
}

/// True when `path` is a mount point: a "drive root" in disktree's terms,
/// whose used space can be compared with what a scan finds.
pub fn is_mount_point(path: &str) -> bool {
    mounts().iter().any(|m| m.point == path)
}

/// Local drives' mount points, `/` first.
pub fn fixed_drives() -> Vec<String> {
    drive_letters(false)
        .into_iter()
        .filter(|(_, k)| *k == DriveKind::Fixed)
        .map(|(p, _)| p)
        .collect()
}

/// Capacity, free space, block size and file system of the mount at `root`.
pub fn volume_info(root: &str) -> Option<VolumeInfo> {
    volume_status(root).ok()
}

/// [`volume_info`], with the error when it did not answer.
pub fn volume_status(root: &str) -> std::io::Result<VolumeInfo> {
    let c =
        CString::new(root).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let unit = s.f_frsize as u64;
    let fs = mount_of(root).map(|m| m.fs).unwrap_or_default();
    Ok(VolumeInfo {
        total: s.f_blocks as u64 * unit,
        free: s.f_bfree as u64 * unit,
        cluster: unit.max(512),
        fs,
    })
}

/// Open the folder holding `path` (or `path` itself, for a folder) in the
/// file manager. Only opens a window.
pub fn show_in_explorer(path: &str) {
    let p = Path::new(path);
    let dir = if p.is_dir() {
        p
    } else {
        p.parent().unwrap_or(p)
    };
    let _ = Command::new("xdg-open")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// No administrator restart on Linux: a scan reads what the user can read.
pub fn relaunch_as_admin(_args: &[&str]) -> bool {
    false
}

/// No administrator restart on Linux, so nothing to drop.
pub fn relaunch_as_user(_args: &[&str]) -> Result<(), String> {
    Err("not available on Linux".into())
}

/// No Explorer right-click entry on Linux.
pub fn explorer_menu() -> Option<String> {
    None
}

/// No Explorer right-click entry on Linux.
pub fn set_explorer_menu(_on: bool) -> Result<(), String> {
    Err("not available on Linux".into())
}

/// Now, as a FILETIME (100 ns ticks since 1601 UTC), the unit the tree keeps
/// times in on every platform.
pub fn now_filetime() -> u64 {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    unix.as_nanos() as u64 / 100 + 116_444_736_000_000_000
}

/// A file's modification time (seconds and nanoseconds since 1970) as a FILETIME.
pub fn unix_to_filetime(secs: i64, nanos: i64) -> u64 {
    let ticks = (secs as i128 + 11_644_473_600) * 10_000_000 + nanos as i128 / 100;
    ticks.clamp(0, u64::MAX as i128) as u64
}

/// FILETIME to a local "YYYY-MM-DD HH:MM" string.
pub fn filetime_local(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    let secs = (ft / 10_000_000) as i64 - 11_644_473_600;
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return String::new();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// Local midnight at the start of the day `y-m-d`, as a FILETIME.
pub fn local_midnight(y: i32, m: u32, d: u32) -> Option<u64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = m as i32 - 1;
    tm.tm_mday = d as i32;
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    // mktime normalises 31 February into March: refuse days that moved.
    if t == -1 || tm.tm_mday != d as i32 || tm.tm_mon != m as i32 - 1 {
        return None;
    }
    Some(unix_to_filetime(t as i64, 0))
}

/// Save dialog for a CSV file. `None` when cancelled.
pub fn save_csv_dialog(owner: Option<isize>, suggested: &str) -> Option<PathBuf> {
    file_dialog(owner, Some(suggested), "CSV (comma separated)", "csv")
}

/// Save (`suggested` given) or Open dialog for one kind of file, through
/// `zenity` or `kdialog`. Without either, Save writes to the suggested name
/// in Downloads (or home) and Open is not available. `None` when cancelled.
pub fn file_dialog(
    _owner: Option<isize>,
    suggested: Option<&str>,
    kind: &str,
    ext: &str,
) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let dir = [home.join("Downloads"), home.clone()]
        .into_iter()
        .find(|d| d.is_dir())
        .unwrap_or(home);
    let start = dir.join(suggested.unwrap_or(""));
    let filter = format!("{kind} | *.{ext}");
    let mut zenity = Command::new("zenity");
    zenity.args([
        "--file-selection",
        "--title=disktree",
        &format!("--file-filter={filter}"),
    ]);
    if suggested.is_some() {
        zenity.args(["--save", "--confirm-overwrite"]);
    }
    zenity.arg(format!("--filename={}", start.display()));
    let mut kdialog = Command::new("kdialog");
    kdialog
        .arg(if suggested.is_some() {
            "--getsavefilename"
        } else {
            "--getopenfilename"
        })
        .arg(&start)
        .arg(format!("*.{ext}|{kind}"));
    for mut cmd in [zenity, kdialog] {
        match cmd.stdin(Stdio::null()).stderr(Stdio::null()).output() {
            Ok(out) if out.status.success() => {
                let p = String::from_utf8_lossy(&out.stdout)
                    .trim_end_matches('\n')
                    .to_string();
                if p.is_empty() {
                    return None;
                }
                let mut p = PathBuf::from(p);
                if suggested.is_some() && p.extension().is_none() {
                    p.set_extension(ext);
                }
                return Some(p);
            }
            Ok(_) => return None, // cancelled
            Err(_) => continue,   // not installed
        }
    }
    suggested.map(|_| start)
}

/// Every mount point in this process's view, as raw bytes, from
/// `/proc/self/mountinfo`. Unlike a device number this sees bind mounts:
/// a folder of the same file system mounted elsewhere has the same
/// `st_dev` as its surroundings. `None` when the table cannot be read.
pub fn mount_points() -> Option<Vec<Vec<u8>>> {
    std::fs::read("/proc/self/mountinfo").ok().map(|b| parse_mount_points(&b))
}

/// The mount points (fifth field) of `mountinfo` text, octal escapes undone.
pub fn parse_mount_points(text: &[u8]) -> Vec<Vec<u8>> {
    text.split(|&c| c == b'\n')
        .filter_map(|l| l.split(|&c| c == b' ').filter(|f| !f.is_empty()).nth(4))
        .map(|f| {
            let mut out = Vec::with_capacity(f.len());
            let mut i = 0;
            while i < f.len() {
                if f[i] == b'\\' && i + 3 < f.len() && f[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
                    out.push((f[i + 1] - b'0').wrapping_mul(64).wrapping_add((f[i + 2] - b'0') * 8 + (f[i + 3] - b'0')));
                    i += 4;
                } else {
                    out.push(f[i]);
                    i += 1;
                }
            }
            out
        })
        .collect()
}

/// The first of `points` that is `dir` itself or lies below it (`dir` is a
/// real path, with no link on the way).
pub fn mount_at_or_below<'a>(dir: &[u8], points: &'a [Vec<u8>]) -> Option<&'a [u8]> {
    mount_at_or_below_inner(dir, points)
}

/// Every mount's ID (the mount table's first field, unique while it is
/// mounted) and mount point, in the table's order.
pub fn mount_ids() -> Option<Vec<(String, Vec<u8>)>> {
    let b = std::fs::read("/proc/self/mountinfo").ok()?;
    Some(
        b.split(|&c| c == b'\n')
            .filter_map(|l| {
                let id = l.split(|&c| c == b' ').next().filter(|f| !f.is_empty())?;
                let point = parse_mount_points(l).pop()?;
                Some((String::from_utf8_lossy(id).into_owned(), point))
            })
            .collect(),
    )
}

fn mount_at_or_below_inner<'a>(dir: &[u8], points: &'a [Vec<u8>]) -> Option<&'a [u8]> {
    let dir = match dir {
        [rest @ .., b'/'] if !rest.is_empty() => rest,
        d => d,
    };
    points.iter().map(Vec::as_slice).find(|p| *p == dir || (p.starts_with(dir) && (dir == b"/" || p.get(dir.len()) == Some(&b'/'))))
}

/// The first item below `dir` (not following links) on a device other
/// than `dev`: a drive mounted inside it. Also an item that cannot be
/// looked at, as nothing is known about what it is.
pub fn mounted_inside(dir: &Path, dev: u64) -> Option<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Some(dir.to_path_buf()) };
    for item in rd {
        let Ok(item) = item else { return Some(dir.to_path_buf()) };
        let p = item.path();
        let Ok(md) = p.symlink_metadata() else { return Some(p) };
        if md.dev() != dev {
            return Some(p);
        }
        if md.is_dir()
            && let Some(m) = mounted_inside(&p, dev)
        {
            return Some(m);
        }
    }
    None
}

/// Delete `path` (a file, or a folder with everything in it). The caller
/// has already asked the user. With `permanent` false it goes to the Trash;
/// with `permanent` true it is deleted outright. A link is removed itself,
/// never what it points to. Returns `Ok(true)` when the item is gone.
pub fn delete_path(path: &str, permanent: bool) -> Result<bool, String> {
    // A name that is not valid text on disk was read with a replacement
    // character, so the path may name another item (or none): refuse.
    if path.contains('\u{FFFD}') {
        return Err("a name in its path is not plain text on disk, so disktree cannot be sure which item it is; use a file manager".into());
    }
    let md = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if permanent {
        // Deleting a folder deletes what is mounted inside it too, which
        // the scan never looked at: refuse.
        let parent_dev = Path::new(path.trim_end_matches('/'))
            .parent()
            .and_then(|p| std::fs::symlink_metadata(p).ok())
            .map(|m| m.dev());
        if parent_dev.is_some_and(|d| d != md.dev()) {
            return Err("it is a mounted drive; unmount it instead".into());
        }
        if md.is_dir()
            && let Some(m) = mounted_inside(Path::new(path), md.dev())
        {
            return Err(format!("it holds a mounted drive ({}); unmount that first", m.display()));
        }
        // A bind mount of a folder of the same file system has the same
        // device number, so the check above cannot see it; the kernel's
        // mount table can. Deleting through one would empty the folder it
        // shows, which the user never selected.
        if md.is_dir() {
            use std::os::unix::ffi::OsStrExt;
            let real = std::fs::canonicalize(path).map_err(|e| format!("could not check it for mounted folders: {e}"))?;
            let points = mount_points().ok_or("the list of mounted folders (/proc/self/mountinfo) could not be read, so a folder mounted inside it cannot be ruled out; use a file manager")?;
            if let Some(m) = mount_at_or_below(real.as_os_str().as_bytes(), &points) {
                let m = String::from_utf8_lossy(m);
                return Err(if m.as_bytes() == real.as_os_str().as_bytes() {
                    "it is a mounted folder; unmount it instead".to_string()
                } else {
                    format!("a folder is mounted inside it ({m}); unmount that first")
                });
            }
        }
        let r = if md.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        r.map_err(|e| format!("could not delete it: {e}"))?;
    } else {
        trash::delete(path).map_err(|e| format!("could not move it to the Trash: {e}"))?;
    }
    Ok(std::fs::symlink_metadata(path).is_err())
}

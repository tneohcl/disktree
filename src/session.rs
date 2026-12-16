//! Everything the window does to the disk, apart from drawing it: scanning,
//! deleting, and watching an item after a command from the Windows menu
//! (Windows only; Linux has no such menu).
//!
//! The session owns the scanned [`Tree`]. Work runs on worker threads and
//! its results come back through [`Session::poll`], which applies them to
//! the tree. Two rules live here so the window never has to think about
//! them:
//!
//! * One thing at a time: no scan starts while a delete runs, and nothing is
//!   deleted while a scan or another delete runs.
//! * A result never touches a tree it was not started on. Node ids belong to
//!   one tree; a watcher whose answer arrives after a rescan is dropped.

use crate::format::bytes;
use crate::kind::{Kind, node_kinds_at, real_root};
use crate::model::{Tree, flags};
use crate::scan::{Progress, ScanRequest, scan};
use crossbeam_channel::{Receiver, bounded};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Whether metadata (read without following links) is of a link: a
/// junction, symbolic link or mount point on Windows, a symbolic link on
/// Linux.
#[cfg(windows)]
fn md_is_link(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x400 != 0
}
#[cfg(unix)]
fn md_is_link(md: &std::fs::Metadata) -> bool {
    md.file_type().is_symlink()
}

/// Whether metadata (read without following links) is of a folder, as the
/// scanners list it (on Windows a junction to a folder is a folder).
#[cfg(windows)]
fn md_is_dir(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x10 != 0
}
#[cfg(unix)]
fn md_is_dir(md: &std::fs::Metadata) -> bool {
    md.file_type().is_dir()
}

/// Last modified, as a FILETIME (the unit the tree keeps).
#[cfg(windows)]
fn md_mtime(md: &std::fs::Metadata) -> u64 {
    use std::os::windows::fs::MetadataExt;
    md.last_write_time()
}
#[cfg(unix)]
fn md_mtime(md: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    crate::win::unix_to_filetime(md.mtime(), md.mtime_nsec())
}

/// Why an item whose path holds U+FFFD (or another name that is not one
/// plain path component) is not deleted: see [`Tree::has_untrusted_name`].
pub const LOSSY_NAME: &str =
    "a name in its path is not plain text on disk, so disktree cannot be sure which item it is; use a file manager";

/// Why the item at `n`'s path no longer looks like the one scanned, if it
/// does not: it is gone; a file became a folder (or back); a folder on the
/// way to it became a link (junction); the item itself became a link or
/// stopped being one (so "only the link" is never a whole folder); or, for
/// a file, its size or last-modified time differ, as when an app replaced
/// it with a new file of the same name. A path cannot prove it is the same
/// item, but a replacement has to match all of these to pass. Folders are
/// matched by kind and link state only: their own time changes whenever
/// something inside them does. `root_was_link`: whether the scanned folder
/// itself was a link when the scan finished ([`is_link`]).
pub fn changed_since_scan(t: &Tree, n: u32, root_was_link: bool) -> Option<&'static str> {
    if n == t.root || is_link(&t.path(t.root)) != root_was_link {
        return Some("the scanned folder itself became a link (or stopped being one) since the scan; rescan");
    }
    for a in t.ancestry(n).into_iter().filter(|&a| a != t.root) {
        let nd = t.node(a);
        let md = match std::fs::symlink_metadata(t.path(a)) {
            Ok(md) => md,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some("it is no longer where the scan found it; rescan"),
            Err(_) => return Some("it could not be checked on disk; rescan"),
        };
        if md_is_link(&md) && !nd.has(flags::REPARSE) {
            return Some("a folder on its path became a link since the scan; rescan");
        }
        if a != n {
            continue;
        }
        if md_is_dir(&md) != nd.is_dir() {
            return Some("it changed on disk since the scan; rescan");
        }
        // Became a link: a delete would act on whatever it points to.
        // Stopped being one: the dialog said only the link goes, and a real
        // file or folder took its place. (A cloud file brought back on disk
        // is refused too, until a rescan: it cannot be told apart.)
        if md_is_link(&md) != nd.has(flags::REPARSE) {
            return Some("it was a link or mount point when scanned and is not now (or the other way round); rescan");
        }
        // Hard-linked files are left out: a directory walk reads their size
        // and time from the folder listing, which Windows updates lazily for
        // a file's other names.
        if !nd.is_dir() && !nd.has(flags::REPARSE) && !t.in_link_group(n) && (md.len() != nd.size || md_mtime(&md) != nd.mtime) {
            return Some("its size or last-modified time changed since the scan (it may be another file now); rescan");
        }
    }
    #[cfg(unix)]
    if mounted_on_the_way(t, n) {
        return Some("a folder on its path is a mounted folder now; rescan");
    }
    None
}

/// On Linux: whether a folder between the scanned folder and `n` is a
/// mount point now. The scan never enters one, so one there was mounted
/// since, and a bind mount of a folder of the same file system looks like
/// any other folder: only the mount table tells.
#[cfg(unix)]
fn mounted_on_the_way(t: &Tree, n: u32) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let (Ok(root), Some(parent)) = (std::fs::canonicalize(t.path(t.root)), std::path::Path::new(&t.path(n)).parent().map(|p| p.to_path_buf())) else {
        return false;
    };
    let Ok(parent) = std::fs::canonicalize(parent) else { return false };
    let (root, parent) = (root.as_os_str().as_bytes(), parent.as_os_str().as_bytes());
    let points = crate::win::mount_points().unwrap_or_default();
    points.iter().any(|p| {
        p.len() > root.len()
            && p.starts_with(root)
            && (root == b"/" || p.get(root.len()) == Some(&b'/'))
            && (p.as_slice() == parent || parent.starts_with(p) && parent.get(p.len()) == Some(&b'/'))
    })
}

/// More checks for an item of a scan opened from a file, which may have
/// been edited to say anything. The item's path must be exactly Windows'
/// own final path for it: no link anywhere on the way (the scanned folder
/// included, whatever the file says), no short `~1` name, no doubled `\`,
/// no name Windows reads as another (trailing dot or space, device names).
/// So the path is the item the tree describes, by its real name, and the
/// system-file check (which goes by names) sees what a fresh scan sees.
/// Links themselves are not deleted from a saved scan.
#[cfg(windows)]
pub fn unsafe_in_saved_scan(t: &Tree, n: u32) -> Option<&'static str> {
    const RESCAN: &str = "its path on disk is not exactly the one saved (a link, short name or another spelling); rescan to delete it";
    let path = t.path(n);
    let want = verbatim(&path);
    let rest = want.strip_prefix(r"\\?\UNC\").or_else(|| want.strip_prefix(r"\\?\").and_then(|r| r.get(3..))).unwrap_or("");
    if !rest.split('\\').all(windows_name) {
        return Some("a name in its path is one Windows reads differently; rescan to delete it");
    }
    match std::fs::symlink_metadata(&path) {
        Ok(md) if md_is_link(&md) => return Some("it is a link; rescan to delete it"),
        Ok(_) => {}
        Err(_) => return Some(RESCAN),
    }
    let Ok(real) = std::fs::canonicalize(&path) else { return Some(RESCAN) };
    let real = real.to_string_lossy().to_string();
    // A mapped drive's final path is its share's.
    let want = match (want.strip_prefix(r"\\?\"), real.starts_with(r"\\?\UNC\")) {
        (Some(p), true) if p.as_bytes().get(1) == Some(&b':') => match crate::win::unc_of(&p[..3]) {
            Some(unc) => format!(r"\\?\UNC\{}{}", unc.trim_start_matches('\\'), &p[2..]),
            None => want,
        },
        _ => want,
    };
    // NTFS names are case-insensitive: a path typed in another case is
    // the same item.
    if real.trim_end_matches('\\').to_lowercase() != want.trim_end_matches('\\').to_lowercase() {
        return Some(RESCAN);
    }
    None
}

/// On Linux: the item's path must be exactly its real path, with no
/// symbolic link anywhere on the way (the scanned folder included) and no
/// `.` or `..`, so the path is the item the tree describes. Links
/// themselves are not deleted from a saved scan.
#[cfg(unix)]
pub fn unsafe_in_saved_scan(t: &Tree, n: u32) -> Option<&'static str> {
    const RESCAN: &str = "its path on disk is not exactly the one saved (a link on the way, or another spelling); rescan to delete it";
    let path = t.path(n);
    match std::fs::symlink_metadata(&path) {
        Ok(md) if md_is_link(&md) => return Some("it is a link; rescan to delete it"),
        Ok(_) => {}
        Err(_) => return Some(RESCAN),
    }
    let Ok(real) = std::fs::canonicalize(&path) else {
        return Some(RESCAN);
    };
    let want = if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path.as_str()
    };
    if real.to_string_lossy() != want {
        return Some(RESCAN);
    }
    None
}

/// `path` in the `\\?\` form Windows gives final paths in.
#[cfg(windows)]
fn verbatim(path: &str) -> String {
    if path.starts_with(r"\\?\") {
        path.to_string()
    } else if let Some(unc) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{path}")
    }
}

/// Whether a name from `n` up to the scanned folder is one Windows would
/// read as another item's: `reports.` opens `reports`.
/// The scanned folder's own path counts too: a walk opens it as typed.
#[cfg(windows)]
fn windows_spelling_differs(t: &Tree, n: u32) -> bool {
    let root = t.path(t.root);
    let rest = root
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| root.strip_prefix(r"\\"))
        .map(|r| r.splitn(3, '\\').nth(2).unwrap_or(""))
        .unwrap_or_else(|| {
            let r = root.strip_prefix(r"\\?\").unwrap_or(&root);
            r.get(3..).unwrap_or("")
        });
    rest.split('\\').filter(|c| !c.is_empty()).any(|c| !windows_name(c))
        || t.ancestry(n).into_iter().filter(|&a| a != t.root).any(|a| !windows_name(t.name(a)))
}
#[cfg(unix)]
fn windows_spelling_differs(_: &Tree, _: u32) -> bool {
    false
}

/// A name Windows takes as it is: no trailing dot or space, no wildcard or
/// control character (U+0001 to U+001F), not a device name (`CON`, `NUL`,
/// `COM1`, `LPT¹`, ...).
#[cfg(windows)]
fn windows_name(s: &str) -> bool {
    let base = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |p: &str| {
        base.strip_prefix(p).is_some_and(|d| {
            let mut c = d.chars();
            matches!((c.next(), c.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
    };
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    !s.ends_with(['.', ' ']) && !s.contains(['<', '>', '"', '|', '?', '*']) && !s.chars().any(|c| c <= '\u{1F}') && !device
}

/// Whether `n` on disk is still what was scanned ([`changed_since_scan`]);
/// for a scan opened from a file, which could have been edited, also
/// [`unsafe_in_saved_scan`].
fn disk_check(t: &Tree, n: u32, root: &RootState, from_file: bool) -> Option<&'static str> {
    if root.id.is_some() && root_identity(t) != root.id {
        return Some("the scanned folder's path leads somewhere else now (a link, mapped drive or mount changed); rescan");
    }
    changed_since_scan(t, n, root.link).or_else(|| if from_file { unsafe_in_saved_scan(t, n) } else { None })
}

/// What the scanned folder itself was when the tree was made.
#[derive(Clone, Debug, Default)]
struct RootState {
    /// It was a link ([`is_link`]).
    link: bool,
    /// Which folder its path led to ([`root_identity`]), to catch a link,
    /// mapped drive or mount on the way that was changed since.
    id: Option<String>,
}

/// Which folder the scanned folder's path leads to now. On Windows: its
/// real location ([`real_root`]), or for a mapped drive the share it is
/// mapped to (a share itself is not asked: it may not answer). On Linux:
/// its real path and the mount it is on (the mount table's ID), so a
/// folder mounted over it, or over a folder above it, shows.
#[cfg(windows)]
pub fn root_identity(t: &Tree) -> Option<String> {
    let typed = t.path(t.root);
    if !crate::win::is_remote(&typed) {
        return real_root(t);
    }
    let p = typed.strip_prefix(r"\\?\").unwrap_or(&typed);
    match p.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => Some(format!("mapped to {}", crate::win::unc_of(p).unwrap_or_default())),
        _ => None,
    }
}
#[cfg(unix)]
pub fn root_identity(t: &Tree) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let typed = t.path(t.root);
    let typed = if typed.len() > 1 { typed.trim_end_matches('/') } else { typed.as_str() };
    let path = if crate::win::is_remote(typed) { std::path::PathBuf::from(typed) } else { std::fs::canonicalize(typed).ok()? };
    let p = path.as_os_str().as_bytes();
    // Mounts stack: of those at or above the path, the last listed with the
    // longest mount point is the one in use.
    let mut best: Option<(usize, String)> = None;
    for (id, point) in crate::win::mount_ids()? {
        let covers = point == b"/" || p == point.as_slice() || p.starts_with(&point) && p.get(point.len()) == Some(&b'/');
        if covers && best.as_ref().is_none_or(|(len, _)| point.len() >= *len) {
            best = Some((point.len(), id));
        }
    }
    best.map(|(_, id)| format!("{} on mount {id}", path.display()))
}

/// Whether `path` is itself a link (junction, symbolic link, mount point).
pub fn is_link(path: &str) -> bool {
    // On Linux a trailing `/` (as the scanned folder's path has) makes even
    // lstat follow a link: ask about the name itself.
    let path = if cfg!(unix) && path.len() > 1 { path.trim_end_matches('/') } else { path };
    std::fs::symlink_metadata(path).is_ok_and(|md| md_is_link(&md))
}

/// What a check of a path on disk found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Present,
    /// Windows says it does not exist (file or path not found).
    Missing,
    /// Could not tell: access denied, network down, ...
    Failed(String),
}

/// Look at `path` without following links.
pub fn probe_path(path: &str) -> Probe {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Probe::Present,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Probe::Missing,
        Err(e) => Probe::Failed(e.to_string()),
    }
}

/// Deletes a path, permanently (`true`) or to the Recycle Bin. `Ok(false)`:
/// the user cancelled in a Windows dialog.
/// Runs a scan: [`crate::scan::scan`] or a stand-in (tests).
pub type ScanFn = Arc<dyn Fn(&ScanRequest, &Progress) -> Result<Tree, String> + Send + Sync>;

pub type DeleteFn = Arc<dyn Fn(&str, bool) -> Result<bool, String> + Send + Sync>;

/// How the session reaches the disk. [`Disk::default`] is the real disk.
#[derive(Clone)]
pub struct Disk {
    pub delete: DeleteFn,
    /// Look at a path (see [`probe_path`]).
    pub probe: Arc<dyn Fn(&str) -> Probe + Send + Sync>,
    /// How long to watch an item after a Windows menu command.
    pub watch_limit: Duration,
    /// The scanner ([`crate::scan::scan`]).
    pub scan: ScanFn,
    /// After Stop, how long to wait for the scanner to hand over what it
    /// read before letting go of it (a call to a dead share can hang).
    pub stop_grace: Duration,
}

impl Default for Disk {
    fn default() -> Self {
        Disk {
            delete: Arc::new(crate::win::delete_path),
            probe: Arc::new(probe_path),
            watch_limit: Duration::from_secs(30),
            scan: Arc::new(scan),
            stop_grace: Duration::from_secs(2),
        }
    }
}

/// The worker of [`Session::rescan_folder`]: check folder `n` of `snap` on
/// disk, walk it, and build the tree with its new contents, with a line for
/// the user.
#[allow(clippy::too_many_arguments)]
fn rescan(
    snap: &Tree,
    n: u32,
    root: &RootState,
    path: &str,
    skip_streams: bool,
    drive_figures: bool,
    progress: &Progress,
) -> Result<(Tree, String), String> {
    if let Some(why) = disk_check(snap, n, root, false) {
        return Err(why.to_string());
    }
    progress.set_phase("walking folders");
    let started = Instant::now();
    let skip = skip_streams || crate::win::is_remote(path);
    let mut sub = crate::walk::scan_walk_opts(path, progress, !skip, true)?;
    if sub.stats.stopped || progress.cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    // The walk counts a folder it could not list (or list to the end) as
    // an error and marks it, except the folder it started from.
    let marked = sub.nodes.iter().filter(|nd| nd.has(flags::ERROR)).count() as u64;
    if sub.stats.errors > marked {
        return Err("it could not be read to the end, so the scan's old contents were kept".into());
    }
    // The walk does not date the folder it starts from.
    if let Ok(md) = std::fs::metadata(path) {
        let r = sub.root as usize;
        sub.nodes[r].mtime = md_mtime(&md);
    }
    let volume = snap.stats.volume.as_ref().filter(|_| drive_figures).and_then(|_| crate::win::volume_info(&snap.path(snap.root)));
    let tree = snap.with_folder(n, &sub, volume)?;
    let r = &sub.nodes[sub.root as usize];
    let (files, errors) = (r.t_files, sub.stats.errors);
    let mut msg = format!(
        "Scanned {path} again: {} file{}, {} ({:.1} s)",
        crate::format::count(files),
        if files == 1 { "" } else { "s" },
        bytes(r.t_alloc),
        started.elapsed().as_secs_f64()
    );
    if errors > 0 {
        msg.push_str(&format!("; {} folder{} could not be read", crate::format::count(errors), if errors == 1 { "" } else { "s" }));
    }
    let streams = sub.stats.stream_errors;
    if streams > 0 {
        msg.push_str(&format!("; {} item{}: streams unreadable", crate::format::count(streams), if streams == 1 { "" } else { "s" }));
    }
    Ok((tree, msg))
}

/// What [`Session::poll`] applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A scan finished and its tree replaced the old one: node ids held from
    /// before mean nothing now.
    Scanned,
    /// One folder was scanned again and its contents replaced (see
    /// [`Session::rescan_folder`]): ids inside it mean nothing now, ids
    /// elsewhere still hold. The message says what was found.
    Refreshed(String),
    ScanFailed(String),
    /// Items were taken out of the tree (they now carry [`flags::DELETED`]).
    Removed,
    /// A message for the user; `true` when something went wrong.
    Notice(String, bool),
}

/// A scan in progress.
pub struct ScanJob {
    pub progress: Arc<Progress>,
    pub started: Instant,
    pub path: String,
    /// When Stop was pressed.
    pub stopped: Option<Instant>,
    /// Only this folder of the current tree is scanned again (its node, and
    /// the tree's generation when it started).
    folder: Option<(u32, u64)>,
    /// The new tree, and for a folder scan what to tell the user.
    rx: Receiver<Result<(Tree, String), String>>,
}

impl ScanJob {
    /// Whether this scans one folder of the current tree again.
    pub fn is_folder(&self) -> bool {
        self.folder.is_some()
    }
}

/// Several deletes, one after another (see [`Session::delete_many`]).
struct Batch {
    /// Items still to delete, each with its size on disk when confirmed.
    queue: std::collections::VecDeque<(u32, u64)>,
    permanent: bool,
    deleted: usize,
    /// The sizes (as confirmed) of the items deleted so far, and of the
    /// one being deleted.
    asked: u64,
    current: u64,
    /// What the scanned folder lost with each item deleted, summed: what
    /// was freed, counting each hard-linked file once.
    freed: u64,
    /// "name: why" for each item that was refused when its turn came.
    skipped: Vec<String>,
    /// What ended the batch early: the user cancelled, or an error.
    stopped: Option<String>,
}

struct DeleteJob {
    node: u32,
    path: String,
    permanent: bool,
    rx: Receiver<DeleteOutcome>,
}

/// What a delete worker found: `Err` when its own last check refused the
/// item and nothing was touched; otherwise what [`DeleteFn`] said.
type DeleteOutcome = Result<Result<bool, String>, &'static str>;

struct WatchJob {
    generation: u64,
    node: u32,
    /// The item by name, to find it again after a folder scan.
    names: Vec<String>,
    /// A folder scan ran meanwhile (finished, stopped or failed): an
    /// answer seen during it may be out of date.
    recheck: bool,
    path: String,
    verb: String,
    rx: Receiver<Probe>,
}

pub struct Session {
    /// Shared with a folder scan, which builds the next tree from it.
    tree: Option<Arc<Tree>>,
    kinds: Vec<Kind>,
    generation: u64,
    scanning: Option<ScanJob>,
    deleting: Option<DeleteJob>,
    batch: Option<Batch>,
    watching: Option<WatchJob>,
    disk: Disk,
    /// The scanned folder was a link when the scan finished.
    root_link: bool,
    /// Its real location then ([`real_root`]), for the kinds.
    root_real: Option<String>,
    /// Which folder its path led to then ([`root_identity`]).
    root_id: Option<String>,
    /// The tree was opened from a saved scan ([`Session::open_saved`]).
    from_file: bool,
    /// Called from a worker when its result is ready (the window repaints).
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Session {
    pub fn new(disk: Disk, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Session {
            tree: None,
            kinds: Vec::new(),
            generation: 0,
            scanning: None,
            deleting: None,
            batch: None,
            watching: None,
            disk,
            root_link: false,
            root_real: None,
            root_id: None,
            from_file: false,
            wake: Arc::new(wake),
        }
    }

    /// Whether the scanned folder was a link when it was scanned (saved
    /// with a scan, see [`Session::open_saved`]).
    fn root_state(&self) -> RootState {
        RootState { link: self.root_link, id: self.root_id.clone() }
    }

    /// Classify `tree`'s nodes by where its scanned folder really is, and
    /// remember that place.
    fn set_kinds(&mut self, tree: &Tree) {
        self.root_real = real_root(tree);
        self.root_id = root_identity(tree);
        self.kinds = node_kinds_at(tree, self.root_real.as_deref());
    }

    pub fn root_link(&self) -> bool {
        self.root_link
    }

    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_deref()
    }

    /// For reordering children (sorting). Removing items goes through
    /// [`Session::delete`], so the session can keep its rules. (A folder
    /// scan holds a snapshot: a change while it runs copies the tree.)
    pub fn tree_mut(&mut self) -> Option<&mut Tree> {
        self.tree.as_mut().map(Arc::make_mut)
    }

    /// Kind of every node of the current tree.
    pub fn kinds(&self) -> &[Kind] {
        &self.kinds
    }

    /// How many scans have replaced the tree so far.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn scanning(&self) -> Option<&ScanJob> {
        self.scanning.as_ref()
    }

    /// Path of the item being deleted.
    pub fn deleting(&self) -> Option<&str> {
        self.deleting.as_ref().map(|d| d.path.as_str())
    }

    pub fn is_watching(&self) -> bool {
        self.watching.is_some()
    }

    /// A scan or a delete is running (the watcher does not count: it only
    /// looks).
    pub fn is_busy(&self) -> bool {
        self.scanning.is_some() || self.deleting.is_some()
    }

    /// Start scanning. A scan already running is left alone. Refused, with
    /// the reason, while a delete runs.
    pub fn scan(&mut self, req: ScanRequest) -> Result<(), &'static str> {
        if self.scanning.is_some() {
            return Ok(());
        }
        if self.deleting.is_some() {
            return Err("Wait for the delete to finish before scanning again.");
        }
        let progress = Arc::new(Progress::default());
        let (tx, rx) = bounded(1);
        let (p2, wake, run) = (progress.clone(), self.wake.clone(), self.disk.scan.clone());
        let path = req.path.clone();
        std::thread::Builder::new()
            .name("scan".into())
            .spawn(move || {
                let _ = tx.send(run(&req, &p2).map(|t| (t, String::new())));
                wake();
            })
            .expect("spawn scan thread");
        self.scanning = Some(ScanJob { progress, started: Instant::now(), path, stopped: None, folder: None, rx });
        Ok(())
    }

    /// Why folder `n` cannot be scanned again on its own, if it cannot
    /// (from the tree alone: the disk is checked when the scan starts).
    pub fn rescan_blocked(&self, n: u32) -> Option<&'static str> {
        let t = self.tree.as_ref()?;
        let nd = t.node(n);
        if self.is_busy() {
            Some("wait for the current scan or delete to finish")
        } else if n == t.root {
            Some("it is the scanned drive or folder itself; F5 scans it again")
        } else if !nd.is_dir() || nd.has(flags::DELETED) || t.is_synthetic(n) {
            Some("only a folder found by the scan can be scanned again")
        } else if nd.has(flags::REPARSE) {
            Some("it is a link, which the scan does not follow")
        } else {
            None
        }
    }

    /// Scan folder `n` again with a directory walk and put what it finds in
    /// place of its contents ([`Tree::with_folder`]); the rest of the tree
    /// is kept. All of it runs on a worker, the checks of the folder on disk
    /// included. The walk counts alternate data streams as the tree did.
    /// Stop leaves the tree as it was.
    pub fn rescan_folder(&mut self, n: u32) -> Result<(), &'static str> {
        let Some(snap) = self.tree.clone() else { return Err("nothing is scanned") };
        if let Some(why) = self.rescan_blocked(n) {
            return Err(why);
        }
        let path = snap.path(n);
        let skip_streams = snap.stats.note.as_deref().is_some_and(|s| s.contains("alternate data streams not counted"));
        // A Windows-menu delete still being watched may already have freed
        // space the snapshot still counts: the drive's figures (and the
        // "not scanned" filler sized from them) wait for the next scan.
        let drive_figures = self.watching.is_none();
        if let Some(w) = &mut self.watching {
            w.recheck = true;
        }
        let root = self.root_state();
        let progress = Arc::new(Progress::default());
        let (tx, rx) = bounded(1);
        let (p2, wake, path2) = (progress.clone(), self.wake.clone(), path.clone());
        std::thread::Builder::new()
            .name("rescan".into())
            .spawn(move || {
                let _ = tx.send(rescan(&snap, n, &root, &path2, skip_streams, drive_figures, &p2));
                wake();
            })
            .expect("spawn scan thread");
        self.scanning = Some(ScanJob { progress, started: Instant::now(), path, stopped: None, folder: Some((n, self.generation)), rx });
        Ok(())
    }

    /// Show a saved scan ([`Tree::load`]) in place of the current tree.
    /// Deletes work as after a scan: each item is checked against the disk
    /// first, so a scan that is out of date cannot delete the wrong thing.
    /// `root_link`: whether the scanned folder was a link when it was
    /// scanned (saved with it), so a folder replaced by a junction since is
    /// caught.
    pub fn open_saved(&mut self, tree: Tree, root_link: bool) -> Result<(), &'static str> {
        if self.is_busy() {
            return Err("Wait for the current scan or delete to finish.");
        }
        self.set_kinds(&tree);
        self.root_link = root_link;
        self.from_file = true;
        self.tree = Some(Arc::new(tree));
        self.generation += 1;
        self.watching = None;
        Ok(())
    }

    /// Stop the scan. A walk hands over what it read so far; a scanner
    /// stuck in a slow call is let go after [`Disk::stop_grace`] (see
    /// [`Session::poll`]), so the window is never held up by it.
    pub fn stop_scan(&mut self) {
        if let Some(s) = &mut self.scanning {
            s.progress.cancel.store(true, Ordering::Relaxed);
            s.stopped.get_or_insert_with(Instant::now);
        }
    }

    /// Why `n` cannot be deleted (or deleted, cut or renamed from the
    /// Windows menu), if it cannot.
    pub fn delete_blocked(&self, n: u32) -> Option<&'static str> {
        let t = self.tree.as_ref()?;
        let nd = t.node(n);
        if self.is_busy() {
            Some("wait for the current scan or delete to finish")
        } else if n == t.root {
            Some("it is the scanned drive or folder itself")
        } else if t.is_synthetic(n) {
            Some("it is not a real file or folder, or its real place on disk is unknown")
        } else if nd.has(flags::DELETED) {
            Some("it is already deleted")
        } else if t.has_untrusted_name(n) {
            Some(LOSSY_NAME)
        } else if windows_spelling_differs(t, n) {
            Some("a name in its path is one Windows reads as another (trailing dot or space, or a device name); use a file manager")
        } else if self.kinds.get(n as usize) == Some(&Kind::System) {
            Some("Windows needs it (system file)")
        } else {
            None
        }
    }

    /// [`Session::delete_blocked`], then whether `n` still looks like the
    /// item scanned ([`changed_since_scan`]): the check for anything that
    /// deletes, cuts or renames, from the app or the Windows menu.
    pub fn action_blocked(&self, n: u32) -> Option<&'static str> {
        self.delete_blocked(n).or_else(|| self.disk_check(n))
    }

    /// Whether `n` on disk is still what was scanned; for a scan opened
    /// from a file, which could have been edited, also
    /// [`unsafe_in_saved_scan`].
    fn disk_check(&self, n: u32) -> Option<&'static str> {
        disk_check(self.tree.as_ref()?, n, &self.root_state(), self.from_file)
    }

    /// Delete `n` on a worker; [`Session::poll`] reports the outcome.
    pub fn delete(&mut self, n: u32, permanent: bool) -> Result<(), &'static str> {
        if let Some(why) = self.delete_blocked(n) {
            return Err(why);
        }
        if self.tree.is_none() {
            return Err("nothing is scanned");
        }
        if let Some(why) = self.disk_check(n) {
            return Err(why);
        }
        self.start_delete(n, permanent);
        Ok(())
    }

    fn start_delete(&mut self, n: u32, permanent: bool) {
        let Some(t) = &self.tree else { return };
        let path = t.path(n);
        let (tx, rx) = bounded(1);
        let (del, p2, wake) = (self.disk.delete.clone(), path.clone(), self.wake.clone());
        let (snap, root, from_file) = (t.clone(), self.root_state(), self.from_file);
        let _ = std::thread::Builder::new().name("delete".into()).spawn(move || {
            // Check again on the worker, right before deleting: the item may
            // have changed since the dialog was answered.
            let r = match disk_check(&snap, n, &root, from_file) {
                Some(why) => Err(why),
                None => Ok(del(&p2, permanent)),
            };
            let _ = tx.send(r);
            wake();
        });
        self.deleting = Some(DeleteJob { node: n, path, permanent, rx });
    }

    /// Delete several items, one after another. Items inside another of
    /// them are left to it. Each is checked when its turn comes, as
    /// [`Session::delete`] checks one ([`Session::action_blocked`]): a
    /// refused one is skipped and named in the summary. The batch stops at
    /// the first error, or when the user cancels a Windows dialog. One
    /// summary notice at the end. Refused, with the reasons, if nothing
    /// could be started.
    pub fn delete_many(&mut self, items: &[u32], permanent: bool) -> Result<(), String> {
        if self.is_busy() {
            return Err("wait for the current scan or delete to finish".into());
        }
        let t = self.tree.as_ref().ok_or("nothing is scanned")?;
        let queue = t.without_nested(items).into_iter().map(|n| (n, t.node(n).t_alloc)).collect();
        self.batch = Some(Batch { queue, permanent, deleted: 0, asked: 0, current: 0, freed: 0, skipped: Vec::new(), stopped: None });
        let mut out = Vec::new();
        self.next_in_batch(&mut out);
        match (self.deleting.is_some(), out.pop()) {
            (false, Some(Event::Notice(msg, _))) => Err(msg),
            _ => Ok(()),
        }
    }

    /// Start the batch's next deletable item, or end the batch with its
    /// summary.
    fn next_in_batch(&mut self, out: &mut Vec<Event>) {
        loop {
            let Some(b) = &mut self.batch else { return };
            let next = if b.stopped.is_none() { b.queue.pop_front() } else { None };
            let Some((n, size)) = next else {
                let b = self.batch.take().unwrap();
                out.push(batch_summary(&b));
                return;
            };
            let permanent = b.permanent;
            match self.action_blocked(n) {
                None => {
                    self.batch.as_mut().unwrap().current = size;
                    return self.start_delete(n, permanent);
                }
                Some(why) => {
                    let name = self.tree.as_ref().map(|t| t.name(n).to_string()).unwrap_or_default();
                    if let Some(b) = &mut self.batch {
                        b.skipped.push(format!("{name} ({why})"));
                    }
                }
            }
        }
    }

    /// After Windows menu command `verb` ran on `n`: watch whether the item
    /// leaves its path, and take it out of the tree if it was deleted.
    pub fn watch_after_command(&mut self, n: u32, verb: &str) {
        let Some(t) = &self.tree else { return };
        let path = t.path(n);
        let (tx, rx) = bounded(1);
        let (probe, limit, p2, wake) = (self.disk.probe.clone(), self.disk.watch_limit, path.clone(), self.wake.clone());
        let _ = std::thread::Builder::new().name("watch".into()).spawn(move || {
            let start = Instant::now();
            loop {
                // Errors are retried: a share can drop for a moment. At the
                // time limit, report what is seen then instead of guessing.
                let now = probe(&p2);
                if now == Probe::Missing || start.elapsed() >= limit {
                    let _ = tx.send(now);
                    wake();
                    return;
                }
                std::thread::sleep((limit / 4).clamp(Duration::from_millis(10), Duration::from_millis(300)));
            }
        });
        let names = t.names_below_root(n);
        self.watching = Some(WatchJob { generation: self.generation, node: n, names, recheck: false, path, verb: verb.to_string(), rx });
    }

    /// Apply finished work. Call once per frame.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(s) = &self.scanning
            && let Ok(r) = s.rx.try_recv()
        {
            let s = self.scanning.take().unwrap();
            match (r, s.folder) {
                // Stopped: whatever came back is not used.
                (_, Some(_)) if s.stopped.is_some() => out.push(Event::Notice("Folder scan stopped; nothing changed.".into(), false)),
                (Ok((tree, msg)), Some((_, generation))) => {
                    if generation == self.generation {
                        // Same scanned folder: keep what it was at the scan,
                        // so a link or mount changed since is still caught.
                        self.kinds = node_kinds_at(&tree, self.root_real.as_deref());
                        self.tree = Some(Arc::new(tree));
                        self.generation += 1;
                        out.push(Event::Refreshed(msg));
                    }
                }
                (Err(e), Some(_)) if e == "cancelled" => out.push(Event::Notice("Folder scan stopped; nothing changed.".into(), false)),
                (Err(e), Some(_)) => out.push(Event::Notice(format!("Couldn't scan {} again: {e}.", s.path), true)),
                (Ok((tree, _)), None) => {
                    self.set_kinds(&tree);
                    self.root_link = is_link(&tree.path(tree.root));
                    self.from_file = false;
                    self.tree = Some(Arc::new(tree));
                    self.generation += 1;
                    // Anything aimed at the old tree's nodes is void now.
                    self.watching = None;
                    out.push(Event::Scanned);
                }
                (Err(e), None) if e == "cancelled" => out.push(Event::Notice("Scan stopped.".into(), false)),
                (Err(e), None) => out.push(Event::ScanFailed(e)),
            }
        } else if let Some(s) = &self.scanning
            && s.stopped.is_some_and(|t| t.elapsed() >= self.disk.stop_grace)
        {
            // Its answer, if it ever comes, goes nowhere.
            let folder = self.scanning.take().is_some_and(|s| s.folder.is_some());
            let msg = if folder {
                "Folder scan stopped; nothing changed."
            } else {
                "Scan stopped. A slow drive did not answer in time, so this scan has no results."
            };
            out.push(Event::Notice(msg.into(), false));
        }
        if let Some(d) = &self.deleting
            && let Ok(r) = d.rx.try_recv()
        {
            let d = self.deleting.take().unwrap();
            // No scan can run during a delete, so `d.node` is still this
            // tree's.
            self.delete_done(d, r, &mut out);
        }
        // During a folder scan a removal would be undone by the tree it is
        // building (from a snapshot): the answer waits for the scan to end.
        let folder_scan = self.scanning.as_ref().is_some_and(|s| s.folder.is_some());
        if let Some(w) = &self.watching
            && !folder_scan
            && let Ok(found) = w.rx.try_recv()
        {
            let mut w = self.watching.take().unwrap();
            // After a folder scan (a full scan or another tree drops the
            // watcher) the item is found again by name, and "gone" is
            // looked at once more: the file may have been restored meanwhile.
            let node = if w.generation == self.generation {
                Some(w.node)
            } else {
                self.tree.as_ref().and_then(|t| t.find_below_root(&w.names))
            };
            let stale = w.recheck || w.generation != self.generation;
            match node {
                Some(n) if stale && found == Probe::Missing => self.watch_after_command(n, &w.verb),
                Some(n) => {
                    w.node = n;
                    self.watch_done(w, found, &mut out);
                }
                None => {}
            }
        }
        out
    }

    fn delete_done(&mut self, d: DeleteJob, r: DeleteOutcome, out: &mut Vec<Event>) {
        // Refused by the worker's last check: nothing was touched. A batch
        // skips it, as it skips one refused before it started.
        let r = match r {
            Ok(r) => r,
            Err(why) => {
                let name = self.tree.as_ref().map(|t| t.name(d.node).to_string()).unwrap_or_default();
                match &mut self.batch {
                    Some(b) => {
                        b.skipped.push(format!("{name} ({why})"));
                        return self.next_in_batch(out);
                    }
                    None => {
                        out.push(Event::Notice(format!("Not deleted: {} ({why}).", d.path), true));
                        return;
                    }
                }
            }
        };
        if self.batch.is_some() {
            let (mut deleted, mut stopped, mut freed) = (false, None, 0);
            match r {
                Ok(true) => {
                    let total = |s: &Self| s.tree.as_ref().map(|t| t.node(t.root).t_alloc).unwrap_or(0);
                    let before = total(self);
                    self.remove(d.node, out);
                    freed = before.saturating_sub(total(self));
                    deleted = true;
                }
                Ok(false) => stopped = Some(String::new()),
                Err(e) => {
                    if (self.disk.probe)(&d.path) == Probe::Missing {
                        self.remove(d.node, out);
                    }
                    stopped = Some(format!("{}: {e}", d.path));
                }
            }
            if let Some(b) = &mut self.batch {
                if deleted {
                    b.deleted += 1;
                    b.asked += b.current;
                    b.freed += freed;
                }
                b.stopped = stopped;
            }
            return self.next_in_batch(out);
        }
        match r {
            Ok(true) => {
                let size = self.tree.as_ref().map(|t| bytes(t.node(d.node).t_alloc)).unwrap_or_default();
                let promoted = self.remove(d.node, out);
                let how = if d.permanent { "Deleted" } else { "Moved to the Recycle Bin" };
                let mut msg = format!("{how}: {} ({size})", d.path);
                if promoted > 0 {
                    msg.push_str(". Other hard links still use some of this data, so that space was not freed");
                } else if !d.permanent {
                    msg.push_str(". The space is freed when the Recycle Bin is emptied");
                }
                out.push(Event::Notice(msg, false));
            }
            Ok(false) => out.push(Event::Notice("Delete cancelled.".into(), false)),
            Err(e) => {
                // Only a confirmed "not found" means it is gone; access
                // denied or a dropped network link do not.
                if (self.disk.probe)(&d.path) == Probe::Missing {
                    self.remove(d.node, out);
                }
                out.push(Event::Notice(format!("{e}. Part of it may be deleted: rescan to see what is left."), true));
            }
        }
    }

}

/// The one notice for a finished batch: what was deleted, skipped, and
/// why it stopped early if it did.
fn batch_summary(b: &Batch) -> Event {
    let mut msg = String::new();
    if b.deleted > 0 {
        let how = if b.permanent { "Deleted" } else { "Moved to the Recycle Bin" };
        let items = if b.deleted == 1 { "1 item".to_string() } else { format!("{} items", b.deleted) };
        msg = format!("{how}: {items} ({})", bytes(b.freed));
        // Less freed than the items' sizes: other names of hard-linked
        // files (not deleted) still hold that data.
        if b.freed < b.asked {
            msg.push_str(". Other hard links still use some of this data");
        }
    } else {
        msg.push_str("Nothing was deleted");
    }
    if !b.skipped.is_empty() {
        let shown: Vec<&str> = b.skipped.iter().take(3).map(|s| s.as_str()).collect();
        let more = if b.skipped.len() > 3 { format!(" and {} more", b.skipped.len() - 3) } else { String::new() };
        msg.push_str(&format!(". Skipped {}: {}{more}", b.skipped.len(), shown.join(", ")));
    }
    // The item the batch stopped on is not deleted either.
    let left = b.queue.len() + 1;
    match b.stopped.as_deref() {
        Some("") => msg.push_str(&format!(". Cancelled; {left} not deleted")),
        Some(e) => msg.push_str(&format!(". Stopped at {e}. Part of it may be deleted: rescan to see what is left")),
        None => {}
    }
    msg.push('.');
    let bad = b.deleted == 0 || b.stopped.as_deref().is_some_and(|e| !e.is_empty());
    Event::Notice(msg, bad)
}

impl Session {
    fn watch_done(&mut self, w: WatchJob, found: Probe, out: &mut Vec<Event>) {
        match found {
            Probe::Missing if w.verb == "delete" => {
                self.remove(w.node, out);
                out.push(Event::Notice(format!("Removed from disk: {}", w.path), false));
            }
            Probe::Missing => {
                // Renamed or moved, not deleted: the data still exists, so
                // the totals stay until a rescan shows where it went.
                out.push(Event::Notice(format!("{} is no longer at that path (renamed or moved?). Press F5 to rescan.", w.path), false));
            }
            Probe::Failed(e) => {
                out.push(Event::Notice(format!("Couldn't check {} after the Windows command: {e}. Press F5 to rescan.", w.path), true));
            }
            Probe::Present => {}
        }
    }

    /// Take `n` out of the tree. Returns how many hard links elsewhere took
    /// over its bytes.
    fn remove(&mut self, n: u32, out: &mut Vec<Event>) -> u32 {
        let Some(t) = self.tree.as_mut().map(Arc::make_mut) else { return 0 };
        let Some(r) = t.remove_item(n) else { return 0 };
        out.push(Event::Removed);
        r.promoted
    }
}

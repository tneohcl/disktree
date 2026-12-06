//! Picks a scanner: the MFT reader when it can, the directory walk otherwise.

use crate::model::{Entry, Tree, TreeBuilder, flags};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Instant;

/// Shared between the scanner and the UI.
#[derive(Default)]
pub struct Progress {
    /// Entries (or MFT records) processed so far.
    pub files: AtomicU64,
    /// Total expected (MFT records), 0 when unknown.
    pub total: AtomicU64,
    /// Bytes counted so far (walk only).
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
    phase: Mutex<String>,
}

impl Progress {
    pub fn set_phase(&self, s: &str) {
        *self.phase.lock().unwrap() = s.to_string();
    }
    pub fn phase(&self) -> String {
        self.phase.lock().unwrap().clone()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScanRequest {
    /// Drive root (`C:\`) or any folder.
    pub path: String,
    /// Skip the MFT reader even when it could be used.
    pub force_walk: bool,
    /// Walk only: skip the per-file stream query (faster; alternate data
    /// streams are then not counted, and the scan says so).
    pub skip_streams: bool,
}

/// True for `C:`, `C:\`, `c:/`.
#[cfg(windows)]
pub fn is_drive_root(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() == 2 || (b.len() == 3 && (b[2] == b'\\' || b[2] == b'/')))
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
}

/// Normalise to `C:\` or `C:\folder` (no trailing slash). Stray quotes are
/// dropped: Explorer's `"exe" "%1"` hands a drive over as `C:"`.
#[cfg(windows)]
pub fn normalise(p: &str) -> String {
    let p = p.trim().trim_matches('"').trim().replace('/', "\\");
    if is_drive_root(&p) {
        return format!("{}:\\", p[..1].to_ascii_uppercase());
    }
    let t = p.trim_end_matches('\\').to_string();
    if t.len() >= 2 && t.as_bytes()[1] == b':' { format!("{}{}", t[..1].to_ascii_uppercase(), &t[1..]) } else { t }
}

/// On Linux, a mount point (`/`, `/home`, `/mnt/data`): the place whose
/// used space a scan can be compared with.
#[cfg(unix)]
pub fn is_drive_root(p: &str) -> bool {
    let p = normalise(p);
    p == "/" || crate::win::is_mount_point(&p)
}

/// On Linux, normalise to `/` or `/folder`: no trailing or doubled `/`, no
/// `.` or `..`; `~` is the home folder and a relative path is taken from
/// the current folder.
#[cfg(unix)]
pub fn normalise(p: &str) -> String {
    let p = p.trim();
    // Quotes around a pasted path, not quote characters in a name.
    let p = ['"', '\'']
        .iter()
        .find_map(|&q| p.strip_prefix(q).and_then(|r| r.strip_suffix(q)))
        .map(str::trim)
        .unwrap_or(p);
    let p = match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", std::env::var("HOME").unwrap_or_default())
        }
        _ => p.to_string(),
    };
    let p = if p.starts_with('/') || p.is_empty() {
        p
    } else {
        std::env::current_dir()
            .map(|d| d.join(&p).to_string_lossy().into_owned())
            .unwrap_or(p)
    };
    let mut out: Vec<&str> = Vec::new();
    for s in p.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if s == ".." {
            out.pop();
        } else {
            out.push(s);
        }
    }
    format!("/{}", out.join("/"))
}

/// The MFT reader (Windows, elevated).
#[cfg(windows)]
fn read_mft(path: &str, progress: &Progress) -> Result<Tree, String> {
    crate::volume::scan_mft(path, progress)
}

/// Linux has no MFT to read; [`scan`] never asks there.
#[cfg(unix)]
fn read_mft(_path: &str, _progress: &Progress) -> Result<Tree, String> {
    Err("no MFT reader on this system".into())
}

/// Run a scan. Blocks; call it from a worker thread.
pub fn scan(req: &ScanRequest, progress: &Progress) -> Result<Tree, String> {
    let start = Instant::now();
    let path = normalise(&req.path);
    let drive = is_drive_root(&path);
    let remote = crate::win::is_remote(&path);
    // A share's space belongs to the whole server volume (other shares,
    // snapshots, quotas), so it is not compared with what the walk finds.
    let vol = if drive && !remote {
        crate::win::volume_info(&path)
    } else {
        None
    };
    // Linux has no MFT reader: there the walk is the scanner, without a note.
    let ntfs = cfg!(windows)
        && vol
            .as_ref()
            .map(|v| v.fs.eq_ignore_ascii_case("NTFS"))
            .unwrap_or(false);

    let mut note = None;
    let mut tree = None;
    if remote {
        note = Some("network drive: directory walk".into());
    } else if drive && ntfs && !req.force_walk {
        if crate::win::is_elevated() {
            progress.set_phase("reading MFT");
            match read_mft(&path, progress) {
                Ok(t) => tree = Some(t),
                Err(e) if e == "cancelled" => return Err(e),
                Err(e) => note = Some(format!("MFT read failed ({e}); used a directory walk")),
            }
        } else {
            note = Some("not running as administrator: used a directory walk (slower; system folders not counted)".into());
        }
    } else if drive && !ntfs && !req.force_walk && cfg!(windows) {
        note = Some("not NTFS: used a directory walk".into());
    }
    let mut tree = match tree {
        Some(t) => t,
        None => {
            progress.set_phase("walking folders");
            // Asking every file for its streams costs a network round trip
            // per file, so network walks always skip it.
            let skip = req.skip_streams || remote;
            let t = crate::walk::scan_walk_with(&path, progress, !skip)?;
            if skip && cfg!(windows) {
                let n = if remote {
                    "alternate data streams not counted"
                } else {
                    "alternate data streams not counted (quick walk)"
                };
                note = Some(match note {
                    Some(o) => format!("{o}; {n}"),
                    None => n.to_string(),
                });
            }
            // Make the space the walk could not see visible instead of hiding it.
            match &vol {
                // A stopped walk is short by design: no filler for that.
                Some(v) if !t.stats.stopped && v.used() > t.node(t.root).t_alloc => {
                    let gap = v.used() - t.node(t.root).t_alloc;
                    let (mut b, st) = TreeBuilder::reopen(t);
                    b.add(
                        TreeBuilder::ROOT,
                        "[not scanned: system & unreadable]",
                        Entry { is_dir: false, size: gap, alloc: gap, mtime: 0, flags: flags::SYNTHETIC },
                    );
                    b.finish(st)
                }
                _ => t,
            }
        }
    };
    if tree.stats.stopped {
        let n = "stopped before the end: partial results (folders not reached are marked unreadable)";
        note = Some(match note {
            Some(o) => format!("{n}; {o}"),
            None => n.to_string(),
        });
    }
    tree.stats.note = note;
    tree.stats.volume = vol;
    tree.stats.elapsed = start.elapsed();
    Ok(tree)
}

/// Total of the scanned bytes that are real (excludes the synthetic
/// "not scanned" filler), for comparing against the volume's used space.
pub fn counted_alloc(t: &Tree) -> u64 {
    let synthetic: u64 = t
        .children(t.root)
        .iter()
        .filter(|&&c| t.node(c).has(flags::SYNTHETIC) && !t.node(c).is_dir())
        .map(|&c| t.node(c).t_alloc)
        .sum();
    t.node(t.root).t_alloc - synthetic
}

/// The space Windows says is used that the scan could not see (the
/// "not scanned" filler), 0 when everything was read.
pub fn unscanned(t: &Tree) -> u64 {
    t.node(t.root).t_alloc - counted_alloc(t)
}

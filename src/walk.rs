//! Fallback scanner: parallel directory enumeration (no admin needed, works on
//! any file system).
//!
//! Each directory is listed with `GetFileInformationByHandleEx(FileIdBothDirectoryInfo)`
//! into a 256 KB buffer. That is the same batched enumeration `FindFirstFileEx`
//! with `FIND_FIRST_EX_LARGE_FETCH` gives, but each entry also carries its
//! allocation size (size on disk) and file ID (for counting hard links once)
//! without opening the file.
//!
//! Directory reparse points (junctions, symlinks, mount points) are listed but
//! never entered.
//!
//! Size on disk: a directory entry only knows the main data stream, so every
//! file (and folder) is also opened for attributes only and asked for its
//! streams (`FileStreamInfo`), which gives each stream's allocated size,
//! alternate data streams included. That is one extra open per file; when it
//! fails, the directory entry's figure is kept and the file is counted in
//! [`ScanStats::stream_errors`].
//!
//! On Linux each directory is read with `read_dir` and each entry asked for
//! its metadata without following links: size on disk is `st_blocks * 512`,
//! hard links are matched by device and inode, a folder's own blocks count
//! for it, and a folder on another file system (a mount point) is listed but
//! not entered, as a junction is on Windows. There are no streams to ask for.

use crate::SEP;
use crate::model::{Entry, NONE, ScanMode, ScanStats, Tree, TreeBuilder, flags};
use crate::scan::Progress;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::atomic::AtomicU64;

pub use sys::{list_dir_streams, stream_alloc};

/// Entry attributes, in Windows' bits on every platform.
pub const FA_DIRECTORY: u32 = 0x10;
pub const FA_REPARSE: u32 = 0x400;
pub const FA_SPARSE: u32 = 0x200;
pub const FA_COMPRESSED: u32 = 0x800;

/// Files are asked for their streams one by one (Windows only: Linux file
/// systems have no alternate data streams, and the listing already gives
/// the size on disk).
const PER_FILE_STREAMS: bool = cfg!(windows);

/// One raw directory entry.
#[derive(Clone, Debug)]
pub struct RawEntry {
    pub name: String,
    pub size: u64,
    pub alloc: u64,
    pub mtime: u64,
    pub attrs: u32,
    pub file_id: u64,
}

/// Parse a buffer of `FILE_ID_BOTH_DIR_INFO` records.
pub fn parse_dir_info(buf: &[u8], out: &mut Vec<RawEntry>) {
    let mut off = 0usize;
    loop {
        if off + 104 > buf.len() {
            break;
        }
        let r = &buf[off..];
        let rd32 = |o: usize| u32::from_le_bytes(r[o..o + 4].try_into().unwrap());
        let rd64 = |o: usize| u64::from_le_bytes(r[o..o + 8].try_into().unwrap());
        let next = rd32(0) as usize;
        let name_bytes = rd32(60) as usize;
        if 104 + name_bytes <= r.len() {
            let units: Vec<u16> =
                r[104..104 + name_bytes].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            let name = String::from_utf16_lossy(&units);
            if name != "." && name != ".." {
                out.push(RawEntry {
                    name,
                    mtime: rd64(24),
                    size: rd64(40),
                    alloc: rd64(48),
                    attrs: rd32(56),
                    file_id: rd64(96),
                });
            }
        }
        if next == 0 {
            break;
        }
        off += next;
    }
}

/// Allocated bytes of a file's streams, from a `FILE_STREAM_INFO` buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamAlloc {
    /// The unnamed data stream (`::$DATA`).
    pub main: u64,
    /// All named (alternate) data streams together.
    pub named: u64,
    /// How many named streams there are.
    pub named_count: u32,
}

impl StreamAlloc {
    pub fn total(&self) -> u64 {
        self.main + self.named
    }
}

/// Parse a buffer of `FILE_STREAM_INFO` records.
pub fn parse_stream_info(buf: &[u8]) -> StreamAlloc {
    let mut out = StreamAlloc::default();
    let mut off = 0usize;
    while off + 24 <= buf.len() {
        let r = &buf[off..];
        let rd32 = |o: usize| u32::from_le_bytes(r[o..o + 4].try_into().unwrap());
        let rd64 = |o: usize| u64::from_le_bytes(r[o..o + 8].try_into().unwrap());
        let next = rd32(0) as usize;
        let name_bytes = rd32(4) as usize;
        let alloc = rd64(16);
        let units: Vec<u16> = r[24..(24 + name_bytes).min(r.len())]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        if String::from_utf16_lossy(&units) == "::$DATA" {
            out.main = alloc;
        } else {
            out.named += alloc;
            out.named_count += 1;
        }
        if next == 0 {
            break;
        }
        off += next;
    }
    out
}

/// List one directory. `path` must be a full path.
pub fn list_dir(path: &str) -> Result<Vec<RawEntry>, String> {
    list_dir_streams(path).map(|(e, _, _)| e)
}

#[cfg(windows)]
mod sys {
    use super::{RawEntry, StreamAlloc, parse_dir_info, parse_stream_info};
    use crate::win::{Handle, wide};
    use windows::Win32::Foundation::{
        ERROR_HANDLE_EOF, ERROR_MORE_DATA, ERROR_NO_MORE_FILES, HANDLE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, FileStreamInfo,
        GetFileInformationByHandleEx, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;

    /// Ask an open handle for its streams. A folder without named streams
    /// answers "end of file": that is zero streams, not an error.
    fn query_streams(h: HANDLE, buf: &mut Vec<u8>) -> Result<StreamAlloc, String> {
        loop {
            let r = unsafe {
                GetFileInformationByHandleEx(
                    h,
                    FileStreamInfo,
                    buf.as_mut_ptr() as *mut _,
                    buf.len() as u32,
                )
            };
            match r {
                Ok(()) => return Ok(parse_stream_info(buf)),
                Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => {
                    return Ok(StreamAlloc::default());
                }
                Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() && buf.len() < (1 << 20) => {
                    let n = buf.len() * 4;
                    buf.resize(n, 0);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    /// Allocated size of every stream of the file or folder at `path` (a full
    /// path). Opens it for attributes only, without following reparse points.
    pub fn stream_alloc(path: &str) -> Result<StreamAlloc, String> {
        let p = if path.starts_with("\\\\") {
            path.to_string()
        } else {
            format!("\\\\?\\{path}")
        };
        let w = wide(&p);
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        let h = Handle(h);
        let mut buf = vec![0u8; 1024];
        query_streams(h.0, &mut buf)
    }

    /// List one directory and, from the same handle, the allocation of the
    /// folder's own named streams (`None` when that query failed). The flag is
    /// true when the listing broke off part way (a share dropped, say): the
    /// entries are the ones read before that.
    pub fn list_dir_streams(path: &str) -> Result<(Vec<RawEntry>, Option<u64>, bool), String> {
        let mut p = path.to_string();
        if !p.starts_with("\\\\") {
            p = format!("\\\\?\\{p}");
        }
        let w = wide(&p);
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        let h = Handle(h);
        let mut sbuf = vec![0u8; 1024];
        let own = query_streams(h.0, &mut sbuf).ok().map(|s| s.named);
        let mut buf = vec![0u8; 256 * 1024];
        let mut out = Vec::new();
        let mut first = true;
        let mut partial = false;
        loop {
            let class = if first {
                FileIdBothDirectoryRestartInfo
            } else {
                FileIdBothDirectoryInfo
            };
            first = false;
            let r = unsafe {
                GetFileInformationByHandleEx(
                    h.0,
                    class,
                    buf.as_mut_ptr() as *mut _,
                    buf.len() as u32,
                )
            };
            match r {
                Ok(()) => parse_dir_info(&buf, &mut out),
                Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
                Err(e) => {
                    if out.is_empty() {
                        return Err(e.to_string());
                    }
                    partial = true;
                    break;
                }
            }
        }
        Ok((out, own, partial))
    }
}

#[cfg(unix)]
mod sys {
    use super::{FA_DIRECTORY, FA_REPARSE, FA_SPARSE, RawEntry, StreamAlloc};
    use std::os::unix::fs::MetadataExt;

    /// An identity for a file from its device and inode, for counting hard
    /// links once (never 0, which means "no identity").
    pub fn file_id(dev: u64, ino: u64) -> u64 {
        (ino ^ dev.rotate_left(40)).max(1)
    }

    /// Size on disk of the file or folder at `path`, without following a link.
    pub fn stream_alloc(path: &str) -> Result<StreamAlloc, String> {
        let md = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        Ok(StreamAlloc {
            main: md.blocks() * 512,
            ..Default::default()
        })
    }

    /// One entry from its metadata. `parent_dev` is the listed folder's
    /// device: a folder on another one is a mount point, listed but not
    /// entered (marked as a link, like a junction on Windows).
    pub fn raw_entry(name: String, md: &std::fs::Metadata, parent_dev: u64) -> RawEntry {
        let ft = md.file_type();
        // On another file system: a mount point (a folder, or a single file
        // bound in), listed but not counted.
        let foreign = md.dev() != parent_dev;
        let alloc = if foreign { 0 } else { md.blocks() * 512 };
        let mut attrs = 0;
        if ft.is_dir() {
            attrs |= FA_DIRECTORY;
        }
        if ft.is_symlink() || foreign {
            attrs |= FA_REPARSE;
        }
        if ft.is_file() && alloc < md.size() {
            attrs |= FA_SPARSE;
        }
        // A folder's own blocks are counted with its listing; a link's
        // size is the length of the path it holds, which is no file's
        // content (Windows also lists links as 0 bytes).
        let content = ft.is_file() && !foreign;
        RawEntry {
            name,
            size: if content { md.size() } else { 0 },
            alloc: if ft.is_dir() { 0 } else { alloc },
            mtime: crate::win::unix_to_filetime(md.mtime(), md.mtime_nsec()),
            attrs,
            // A symlink can be hard-linked too.
            file_id: if !ft.is_dir() && !foreign {
                file_id(md.dev(), md.ino())
            } else {
                0
            },
        }
    }

    /// List one directory, with the folder's own size on disk (its blocks).
    /// The flag is true when the listing broke off part way.
    pub fn list_dir_streams(path: &str) -> Result<(Vec<RawEntry>, Option<u64>, bool), String> {
        let here = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        let rd = std::fs::read_dir(path).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut partial = false;
        for item in rd {
            let Ok(item) = item else {
                partial = true;
                break;
            };
            // Gone between the listing and the look: skip it. Any other
            // failure (no permission to look) leaves the folder unreadable.
            let md = match item.path().symlink_metadata() {
                Ok(md) => md,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    partial = true;
                    continue;
                }
            };
            let mut e = raw_entry(item.file_name().to_string_lossy().into_owned(), &md, here.dev());
            // A bind mount of a folder of the same file system has the same
            // device number: only the mount table tells. Listed, not entered,
            // like any other mount point.
            if md.is_dir() && md.dev() == here.dev() && is_mount_point(&item.path()) {
                e.attrs |= FA_REPARSE;
            }
            out.push(e);
        }
        Ok((out, Some(here.blocks() * 512), partial))
    }

    type Table = Option<(std::time::Instant, std::sync::Arc<std::collections::HashSet<Vec<u8>>>)>;
    static TABLE: std::sync::Mutex<Table> = std::sync::Mutex::new(None);

    /// Read the mount table afresh at the next [`is_mount_point`]: called
    /// when a walk starts, so it never goes by a table from before a mount.
    pub fn forget_mounts() {
        *TABLE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Whether `path` is a mount point, by the kernel's mount table (read
    /// when a walk starts, then again at most once a second: a walk asks for
    /// every folder).
    fn is_mount_point(path: &std::path::Path) -> bool {
        use std::collections::HashSet;
        use std::os::unix::ffi::OsStrExt;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let points = {
            let mut t = TABLE.lock().unwrap_or_else(|e| e.into_inner());
            match &*t {
                Some((at, p)) if at.elapsed() < Duration::from_secs(1) => p.clone(),
                _ => {
                    let p = Arc::new(crate::win::mount_points().unwrap_or_default().into_iter().collect::<HashSet<_>>());
                    *t = Some((Instant::now(), p.clone()));
                    p
                }
            }
        };
        points.contains(path.as_os_str().as_bytes())
    }
}

/// State the parallel walkers share.
struct Shared<'p> {
    next_id: AtomicU32,
    listings: Mutex<Vec<Listing>>,
    stream_errors: AtomicU64,
    progress: &'p Progress,
    streams: bool,
}

struct Listing {
    id: u32,
    entries: Vec<RawEntry>,
    /// For each entry: the id given to it if it is a directory we descend into.
    child_ids: Vec<u32>,
    error: bool,
    /// Named-stream bytes of the folder itself.
    own_alloc: u64,
}

/// Walk `root` (a drive root like `C:\` or any folder) in parallel, counting
/// every stream's allocation.
pub fn scan_walk(root: &str, progress: &Progress) -> Result<Tree, String> {
    scan_walk_with(root, progress, true)
}

/// Walk `root`; with `streams` false the per-file stream query is skipped
/// (about 4x faster on a system drive, but alternate data streams and
/// stale directory-entry sizes go uncounted).
pub fn scan_walk_with(root: &str, progress: &Progress, streams: bool) -> Result<Tree, String> {
    scan_walk_opts(root, progress, streams, false)
}

/// [`scan_walk_with`]; with `ids` every file with a file ID is put in a
/// link group under that ID, a group of one included, so a later step can
/// match files by identity (see [`Tree::with_folder`]).
pub fn scan_walk_opts(
    root: &str,
    progress: &Progress,
    streams: bool,
    ids: bool,
) -> Result<Tree, String> {
    #[cfg(unix)]
    sys::forget_mounts();
    let root = if root.ends_with(SEP) {
        root.to_string()
    } else {
        format!("{root}{SEP}")
    };

    // Fail early (and clearly) when the root itself is unreadable.
    list_dir(&root).map_err(|e| format!("cannot read {root}: {e}"))?;

    let sh = Shared {
        next_id: AtomicU32::new(1),
        listings: Mutex::new(Vec::new()),
        stream_errors: AtomicU64::new(0),
        progress,
        streams,
    };

    fn visit<'s, 'p: 's>(s: &rayon::Scope<'s>, path: String, id: u32, sh: &'s Shared<'p>) {
        let Shared { next_id, listings, stream_errors, progress, streams } = sh;
        let streams = *streams;
        if progress.cancel.load(Ordering::Relaxed) {
            return;
        }
        let (mut entries, error, own) = match list_dir_streams(&path) {
            // A listing cut short keeps what it read, and the folder is
            // marked unreadable so the missing part is not silently lost.
            Ok((e, own, partial)) => (e, partial, own),
            Err(_) => (Vec::new(), true, Some(0)),
        };
        let own = if streams || !PER_FILE_STREAMS {
            own
        } else {
            Some(0)
        };
        let mut failed = u64::from(own.is_none());
        let mut fp = path.clone();
        if !fp.ends_with(SEP) {
            fp.push(SEP);
        }
        let base_len = fp.len();
        for e in entries.iter_mut() {
            if !streams || !PER_FILE_STREAMS || e.attrs & FA_DIRECTORY != 0 {
                continue; // folders report their own streams when listed
            }
            fp.truncate(base_len);
            fp.push_str(&e.name);
            match stream_alloc(&fp) {
                Ok(sa) => e.alloc = sa.total(),
                Err(_) => failed += 1,
            }
        }
        if failed > 0 {
            stream_errors.fetch_add(failed, Ordering::Relaxed);
        }
        let mut child_ids = vec![NONE; entries.len()];
        let mut bytes = 0u64;
        for (k, e) in entries.iter().enumerate() {
            if e.attrs & FA_DIRECTORY != 0 {
                if e.attrs & FA_REPARSE == 0 {
                    let cid = next_id.fetch_add(1, Ordering::Relaxed);
                    child_ids[k] = cid;
                    let mut cp = path.clone();
                    if !cp.ends_with(SEP) {
                        cp.push(SEP);
                    }
                    cp.push_str(&e.name);
                    s.spawn(move |s2| visit(s2, cp, cid, sh));
                }
            } else {
                bytes += e.size;
            }
        }
        progress.files.fetch_add(entries.len() as u64, Ordering::Relaxed);
        progress.bytes.fetch_add(bytes, Ordering::Relaxed);
        listings.lock().unwrap().push(Listing { id, entries, child_ids, error, own_alloc: own.unwrap_or(0) });
    }

    let root_path = root.clone();
    // Opening files contends inside the kernel: on a 32-thread PC, 6-8 threads
    // beat 32 (11 s vs 14 s on C: with stream queries; 2.9 s vs 3.1 s without).
    let threads = std::env::var("RAYON_NUM_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            // Network listings wait on round trips rather than the local
            // kernel, so more of them in flight helps.
            // H:\ share, 43k items: 16 threads 71 s, 64 threads 44 s.
            if crate::win::is_remote(&root) {
                64
            } else {
                std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8)
            }
        });
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| e.to_string())?;
    pool.scope(|s| {
        let sh = &sh;
        s.spawn(move |s2| visit(s2, root_path, 0, sh));
    });
    // Stopped: keep what was read. Folders not reached are marked
    // unreadable below, so the gap is visible (and is:unreadable lists them).
    let stopped = progress.cancel.load(Ordering::Relaxed);
    progress.set_phase("building tree");

    let Shared { next_id, listings, stream_errors, .. } = sh;
    let mut listings = listings.into_inner().unwrap();
    let max_id = next_id.into_inner() as usize;
    let mut by_id: Vec<Option<Listing>> = (0..max_id).map(|_| None).collect();
    let total: usize = listings.iter().map(|l| l.entries.len()).sum();
    for l in listings.drain(..) {
        let id = l.id as usize;
        by_id[id] = Some(l);
    }

    let mut b = TreeBuilder::with_capacity(&root, total + 1);
    let mut node_of = vec![NONE; max_id];
    node_of[0] = TreeBuilder::ROOT;
    // File ID -> its first (counted) name, and whether its link group has
    // been recorded yet.
    let mut seen_ids: HashMap<u64, (u32, bool)> = HashMap::with_capacity(total);
    let mut errors = 0u64;
    // Breadth first from the root, so the first link of a hard-linked file met
    // in a shallow folder is the one that counts, deterministically.
    let mut queue = std::collections::VecDeque::from([0u32]);
    while let Some(id) = queue.pop_front() {
        let parent = node_of[id as usize];
        let Some(l) = by_id[id as usize].take() else {
            if parent != TreeBuilder::ROOT {
                b.mark(parent, flags::ERROR);
                errors += 1;
            }
            continue;
        };
        if l.own_alloc > 0 {
            if parent == TreeBuilder::ROOT {
                b.set_root_entry(Entry { is_dir: true, alloc: l.own_alloc, ..Default::default() });
            } else {
                b.add_alloc(parent, l.own_alloc);
            }
        }
        if l.error {
            errors += 1;
            if parent != TreeBuilder::ROOT {
                b.mark(parent, flags::ERROR);
            }
        }
        let mut order: Vec<usize> = (0..l.entries.len()).collect();
        order.sort_by(|&a, &c| l.entries[a].name.cmp(&l.entries[c].name));
        for k in order {
            let e = &l.entries[k];
            let mut fl = 0u8;
            if e.attrs & FA_REPARSE != 0 {
                fl |= flags::REPARSE;
            }
            if e.attrs & FA_SPARSE != 0 {
                fl |= flags::SPARSE;
            }
            if e.attrs & FA_COMPRESSED != 0 {
                fl |= flags::COMPRESSED;
            }
            if e.attrs & FA_DIRECTORY != 0 {
                let idx = b.add(parent, &e.name, Entry { is_dir: true, mtime: e.mtime, flags: fl, ..Default::default() });
                let cid = l.child_ids[k];
                if cid != NONE {
                    node_of[cid as usize] = idx;
                    queue.push_back(cid);
                }
            } else {
                let dup = e.file_id != 0 && seen_ids.contains_key(&e.file_id);
                if dup {
                    fl |= flags::LINK_DUP;
                }
                let idx = b.add(parent, &e.name, Entry { is_dir: false, size: e.size, alloc: e.alloc, mtime: e.mtime, flags: fl });
                if e.file_id != 0 {
                    match seen_ids.get_mut(&e.file_id) {
                        None => {
                            if ids {
                                b.add_link(e.file_id, idx);
                            }
                            seen_ids.insert(e.file_id, (idx, ids));
                        }
                        Some((first, recorded)) => {
                            if !*recorded {
                                b.add_link(e.file_id, *first);
                                *recorded = true;
                            }
                            b.add_link(e.file_id, idx);
                        }
                    }
                }
            }
        }
    }
    let stats = ScanStats { mode: ScanMode::Walk, errors, stream_errors: stream_errors.into_inner(), stopped, ..Default::default() };
    Ok(b.finish(stats))
}

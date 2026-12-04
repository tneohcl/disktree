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

use crate::model::{Entry, NONE, ScanMode, ScanStats, Tree, TreeBuilder, flags};
use crate::scan::Progress;
use crate::win::{Handle, wide};
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetFileInformationByHandleEx,
    OPEN_EXISTING,
};
use windows::core::PCWSTR;

const FA_DIRECTORY: u32 = 0x10;
const FA_REPARSE: u32 = 0x400;
const FA_SPARSE: u32 = 0x200;
const FA_COMPRESSED: u32 = 0x800;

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
                r[104..104 + name_bytes].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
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

/// List one directory. `path` must be a full path.
pub fn list_dir(path: &str) -> Result<Vec<RawEntry>, String> {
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
    let mut buf = vec![0u8; 256 * 1024];
    let mut out = Vec::new();
    let mut first = true;
    loop {
        let class = if first { FileIdBothDirectoryRestartInfo } else { FileIdBothDirectoryInfo };
        first = false;
        let r = unsafe { GetFileInformationByHandleEx(h.0, class, buf.as_mut_ptr() as *mut _, buf.len() as u32) };
        match r {
            Ok(()) => parse_dir_info(&buf, &mut out),
            Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
            Err(e) => {
                if out.is_empty() {
                    return Err(e.to_string());
                }
                break;
            }
        }
    }
    Ok(out)
}

struct Listing {
    id: u32,
    entries: Vec<RawEntry>,
    /// For each entry: the id given to it if it is a directory we descend into.
    child_ids: Vec<u32>,
    error: bool,
}

/// Walk `root` (a drive root like `C:\` or any folder) in parallel.
pub fn scan_walk(root: &str, progress: &Progress) -> Result<Tree, String> {
    let root = if root.ends_with('\\') { root.to_string() } else { format!("{root}\\") };
    // Fail early (and clearly) when the root itself is unreadable.
    list_dir(&root).map_err(|e| format!("cannot read {root}: {e}"))?;

    let next_id = AtomicU32::new(1);
    let listings: Mutex<Vec<Listing>> = Mutex::new(Vec::new());

    fn visit<'s>(
        s: &rayon::Scope<'s>,
        path: String,
        id: u32,
        next_id: &'s AtomicU32,
        listings: &'s Mutex<Vec<Listing>>,
        progress: &'s Progress,
    ) {
        if progress.cancel.load(Ordering::Relaxed) {
            return;
        }
        let (entries, error) = match list_dir(&path) {
            Ok(e) => (e, false),
            Err(_) => (Vec::new(), true),
        };
        let mut child_ids = vec![NONE; entries.len()];
        let mut bytes = 0u64;
        for (k, e) in entries.iter().enumerate() {
            if e.attrs & FA_DIRECTORY != 0 {
                if e.attrs & FA_REPARSE == 0 {
                    let cid = next_id.fetch_add(1, Ordering::Relaxed);
                    child_ids[k] = cid;
                    let mut cp = path.clone();
                    if !cp.ends_with('\\') {
                        cp.push('\\');
                    }
                    cp.push_str(&e.name);
                    s.spawn(move |s2| visit(s2, cp, cid, next_id, listings, progress));
                }
            } else {
                bytes += e.size;
            }
        }
        progress.files.fetch_add(entries.len() as u64, Ordering::Relaxed);
        progress.bytes.fetch_add(bytes, Ordering::Relaxed);
        listings.lock().unwrap().push(Listing { id, entries, child_ids, error });
    }

    let root_path = root.clone();
    rayon::scope(|s| {
        let (n, l, p) = (&next_id, &listings, progress);
        s.spawn(move |s2| visit(s2, root_path, 0, n, l, p));
    });
    if progress.cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    progress.set_phase("building tree");

    let mut listings = listings.into_inner().unwrap();
    let max_id = next_id.load(Ordering::Relaxed) as usize;
    let mut by_id: Vec<Option<Listing>> = (0..max_id).map(|_| None).collect();
    let total: usize = listings.iter().map(|l| l.entries.len()).sum();
    for l in listings.drain(..) {
        let id = l.id as usize;
        by_id[id] = Some(l);
    }

    let mut b = TreeBuilder::with_capacity(&root, total + 1);
    let mut node_of = vec![NONE; max_id];
    node_of[0] = TreeBuilder::ROOT;
    let mut seen_ids: HashSet<u64> = HashSet::with_capacity(total);
    let mut errors = 0u64;
    // Breadth first from the root, so the first link of a hard-linked file met
    // in a shallow folder is the one that counts, deterministically.
    let mut queue = std::collections::VecDeque::from([0u32]);
    while let Some(id) = queue.pop_front() {
        let Some(l) = by_id[id as usize].take() else { continue };
        let parent = node_of[id as usize];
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
                if e.file_id != 0 && !seen_ids.insert(e.file_id) {
                    fl |= flags::LINK_DUP;
                }
                b.add(parent, &e.name, Entry { is_dir: false, size: e.size, alloc: e.alloc, mtime: e.mtime, flags: fl });
            }
        }
    }
    let stats = ScanStats { mode: ScanMode::Walk, errors, ..Default::default() };
    Ok(b.finish(stats))
}

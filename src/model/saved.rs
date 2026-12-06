//! A scan saved to a file (`.dtree`) and opened again later, so a long scan
//! (a network share can take an hour) need not be repeated.
//!
//! Plain little-endian binary: a header, then the tree's own arrays as they
//! are in memory. Loading checks every count, offset and index against the
//! file, so a damaged or foreign file is an error, never a crash.

use super::{NONE, Node, ScanMode, ScanStats, Tree, VolumeInfo, flags};
use std::collections::HashMap;
use std::io::{self, Write};
use std::time::Duration;

const MAGIC: &[u8; 8] = b"DTREE\0\0\x02";

/// A scan read back from a file.
#[derive(Debug)]
pub struct Saved {
    pub tree: Tree,
    /// When it was saved (FILETIME).
    pub saved_at: u64,
    /// The scanned folder was a link (junction) when it was scanned: what
    /// the delete checks compare against, not what it is when opened.
    pub root_link: bool,
}

impl Tree {
    /// Write this tree to `out`. `saved_at` is a FILETIME, shown when it is
    /// opened again; `root_link` as in [`Saved`].
    pub fn save(&self, out: impl Write, saved_at: u64, root_link: bool) -> io::Result<()> {
        let mut w = io::BufWriter::with_capacity(1 << 20, out);
        w.write_all(MAGIC)?;
        put_u64(&mut w, saved_at)?;
        w.write_all(&[u8::from(root_link)])?;
        // Stats.
        let s = &self.stats;
        w.write_all(&[match s.mode {
            ScanMode::Mft => 0,
            ScanMode::Walk => 1,
            ScanMode::Synthetic => 2,
        }])?;
        for v in [s.elapsed.as_millis() as u64, s.errors, s.stream_errors, s.orphans, u64::from(s.stopped)] {
            put_u64(&mut w, v)?;
        }
        put_opt_str(&mut w, s.note.as_deref())?;
        match &s.volume {
            Some(v) => {
                w.write_all(&[1])?;
                for x in [v.total, v.free, v.cluster] {
                    put_u64(&mut w, x)?;
                }
                put_str(&mut w, &v.fs)?;
            }
            None => w.write_all(&[0])?,
        }
        // The tree.
        put_u64(&mut w, self.root as u64)?;
        put_str(&mut w, &self.names)?;
        put_u64(&mut w, self.exts.len() as u64)?;
        for e in &self.exts {
            put_str(&mut w, e)?;
        }
        put_u64(&mut w, self.children.len() as u64)?;
        for &c in &self.children {
            w.write_all(&c.to_le_bytes())?;
        }
        put_u64(&mut w, self.nodes.len() as u64)?;
        for n in &self.nodes {
            for v in [n.name_off, n.name_len, n.parent, n.children_start, n.children_len, n.ext] {
                w.write_all(&v.to_le_bytes())?;
            }
            w.write_all(&[n.flags])?;
            for v in [n.size, n.alloc, n.mtime, n.t_size, n.t_alloc, n.t_files, n.t_dirs, n.t_mtime] {
                put_u64(&mut w, v)?;
            }
        }
        put_u64(&mut w, self.links.len() as u64)?;
        for (id, names) in &self.links {
            put_u64(&mut w, *id)?;
            put_u64(&mut w, names.len() as u64)?;
            for &n in names {
                w.write_all(&n.to_le_bytes())?;
            }
        }
        w.flush()
    }

    /// Read a tree written by [`Tree::save`].
    pub fn load(bytes: &[u8]) -> Result<Saved, String> {
        let mut r = Reader { b: bytes, at: 0 };
        if r.take(8)? != MAGIC {
            return Err("not a disktree scan file (or from another version)".into());
        }
        let saved_at = r.u64()?;
        let root_link = r.u8()? == 1;
        let mode = match r.u8()? {
            0 => ScanMode::Mft,
            1 => ScanMode::Walk,
            _ => ScanMode::Synthetic,
        };
        let (ms, errors, stream_errors, orphans, stopped) = (r.u64()?, r.u64()?, r.u64()?, r.u64()?, r.u64()? != 0);
        let note = if r.u8()? == 1 { Some(r.string()?) } else { None };
        let volume = if r.u8()? == 1 {
            let (total, free, cluster) = (r.u64()?, r.u64()?, r.u64()?);
            Some(VolumeInfo { total, free, cluster, fs: r.string()? })
        } else {
            None
        };
        let stats = ScanStats { mode, elapsed: Duration::from_millis(ms), errors, stream_errors, orphans, note, volume, stopped };
        let root = r.u64()?;
        let names = r.string()?;
        let exts = (0..r.count(8)?).map(|_| r.string()).collect::<Result<Vec<_>, _>>()?;
        let children = (0..r.count(4)?).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
        let n_nodes = r.count(6 * 4 + 1 + 8 * 8)?;
        let mut nodes = Vec::with_capacity(n_nodes);
        for _ in 0..n_nodes {
            let (name_off, name_len, parent, children_start, children_len, ext) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
            let flags = r.u8()?;
            let mut v = [0u64; 8];
            for x in &mut v {
                *x = r.u64()?;
            }
            let [size, alloc, mtime, t_size, t_alloc, t_files, t_dirs, t_mtime] = v;
            nodes.push(Node {
                name_off,
                name_len,
                parent,
                children_start,
                children_len,
                flags,
                ext,
                size,
                alloc,
                mtime,
                t_size,
                t_alloc,
                t_files,
                t_dirs,
                t_mtime,
            });
        }
        let mut links = HashMap::new();
        let mut link_of = HashMap::new();
        for _ in 0..r.count(16)? {
            let id = r.u64()?;
            let group = (0..r.count(4)?).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
            for &n in &group {
                link_of.insert(n, id);
            }
            links.insert(id, group);
        }
        if r.at != bytes.len() {
            return Err("the file has extra data at the end".into());
        }
        if root >= nodes.len() as u64 {
            return Err("the file is damaged".into());
        }
        let tree = Tree { nodes, names, children, exts, root: root as u32, stats, links, link_of };
        if !well_formed(&tree) {
            return Err("the file is damaged".into());
        }
        Ok(Saved { tree, saved_at, root_link })
    }
}

/// Whether `t` is a tree the rest of the program can trust: every index in
/// range, names that are single path parts, and a real tree under the root
/// (each item listed once, under the parent it names), so every walk ends
/// and every path stays under the scanned folder. Items outside the root's
/// tree must be ones already deleted (taken out by [`Tree::remove_item`]).
fn well_formed(t: &Tree) -> bool {
    let n = t.nodes.len();
    if t.exts.is_empty() {
        return false;
    }
    let root = t.root as usize;
    let rn = &t.nodes[root];
    if rn.parent != NONE || !rn.is_dir() {
        return false;
    }
    let mut units = vec![0u32; n]; // each name's length in UTF-16 units
    for (i, nd) in t.nodes.iter().enumerate() {
        let (off, len) = (nd.name_off as usize, nd.name_len as usize);
        let kids_end = nd.children_start as u64 + nd.children_len as u64;
        let Some(name) = off.checked_add(len).and_then(|end| t.names.get(off..end)) else { return false };
        if kids_end > t.children.len() as u64
            || (nd.parent != NONE && nd.parent as usize >= n)
            || nd.ext as usize >= t.exts.len()
            || (!nd.is_dir() && nd.children_len != 0)
            || !(if i == root { root_name(name) } else { plain_name(name) })
        {
            return false;
        }
        units[i] = name.encode_utf16().count().min(MAX_PATH_UNITS + 1) as u32;
    }
    if t.link_of.keys().chain(t.links.values().flatten()).any(|&c| c as usize >= n) {
        return false;
    }
    // Each item is listed at most once, under the parent it names; the
    // root under none.
    let mut listed = vec![false; n];
    for (i, nd) in t.nodes.iter().enumerate() {
        let kids = &t.children[nd.children_start as usize..(nd.children_start + nd.children_len) as usize];
        for &c in kids {
            let c = c as usize;
            if c >= n || c == root || listed[c] || t.nodes[c].parent as usize != i {
                return false;
            }
            listed[c] = true;
        }
    }
    // Every parent chain ends (no loops, also among deleted items).
    let mut state = vec![0u8; n]; // 0 not seen, 1 on the current chain, 2 ends well
    for start in 0..n {
        let mut chain = Vec::new();
        let mut c = start;
        loop {
            match state[c] {
                2 => break,
                1 => return false,
                _ => {}
            }
            state[c] = 1;
            chain.push(c);
            let p = t.nodes[c].parent;
            if p == NONE {
                break;
            }
            c = p as usize;
        }
        for x in chain {
            state[x] = 2;
        }
    }
    // No path longer than Windows allows (a short file can otherwise
    // describe paths of gigabytes: deep folders sharing one long name).
    let mut path_len = vec![u32::MAX; n];
    for start in 0..n {
        let mut chain = Vec::new();
        let mut c = start;
        while path_len[c] == u32::MAX {
            chain.push(c);
            let p = t.nodes[c].parent;
            if p == NONE {
                break;
            }
            c = p as usize;
        }
        let mut len = if path_len[c] == u32::MAX { 0 } else { path_len[c] as usize };
        for &x in chain.iter().rev() {
            len += units[x] as usize + usize::from(t.nodes[x].parent != NONE);
            if len > MAX_PATH_UNITS {
                return false;
            }
            path_len[x] = len as u32;
        }
    }
    // Everything not deleted is in the root's tree.
    let mut reached = vec![false; n];
    let mut stack = vec![t.root];
    while let Some(i) = stack.pop() {
        reached[i as usize] = true;
        stack.extend_from_slice(t.children(i));
    }
    t.nodes.iter().enumerate().all(|(i, nd)| reached[i] || nd.has(flags::DELETED))
}

/// The longest path Windows takes, in UTF-16 units.
const MAX_PATH_UNITS: usize = 32_767;

/// One part of a path: not empty, not `.` or `..`, no separator, drive or
/// stream colon, or NUL. (Names Windows would read as another name, such as
/// a trailing dot, can be real on NTFS; deletes check those, see
/// [`crate::session::changed_since_scan`].)
#[cfg(windows)]
fn plain_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', ':', '\u{5c}', '\u{0}'])
}

/// On Linux a name may hold anything but `/` and NUL.
#[cfg(unix)]
fn plain_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\u{0}'])
}

/// A scanned folder as the scanner names it: `C:\`, `C:\a\b` or
/// `\\server\share\a`, also in the `\\?\C:\a` and `\\?\UNC\server\share`
/// forms (a trailing `\` allowed), each part a [`plain_name`].
#[cfg(windows)]
fn root_name(s: &str) -> bool {
    let (s, unc) = match (s.strip_prefix(r"\\?\UNC\"), s.strip_prefix(r"\\?\")) {
        (Some(r), _) => (r, true),
        (None, Some(r)) => (r, false),
        (None, None) => match s.strip_prefix(r"\\") {
            Some(r) => (r, true),
            None => (s, false),
        },
    };
    let (s, slash) = match s.strip_suffix('\\') {
        Some(r) => (r, true),
        None => (s, false),
    };
    let b = s.as_bytes();
    let rest = if unc {
        s
    } else if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (s.len() == 2 || b[2] == b'\\') {
        if s.len() == 2 {
            return slash; // `C:\`, not `C:`
        }
        &s[3..]
    } else {
        return false;
    };
    rest.split('\\').all(plain_name)
}

/// On Linux a scanned folder is an absolute path: `/` or `/a/b` (a trailing
/// `/` allowed), each part a [`plain_name`].
#[cfg(unix)]
fn root_name(s: &str) -> bool {
    match s.strip_prefix('/') {
        Some("") => true,
        Some(rest) => rest
            .strip_suffix('/')
            .unwrap_or(rest)
            .split('/')
            .all(plain_name),
        None => false,
    }
}

fn put_u64(w: &mut impl Write, v: u64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

fn put_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    put_u64(w, s.len() as u64)?;
    w.write_all(s.as_bytes())
}

fn put_opt_str(w: &mut impl Write, s: Option<&str>) -> io::Result<()> {
    match s {
        Some(s) => {
            w.write_all(&[1])?;
            put_str(w, s)
        }
        None => w.write_all(&[0]),
    }
}

/// Reads with bounds checks: running past the end is an error.
struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len()).ok_or("the file is cut short")?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    /// A count of items at least `min_size` bytes each: one the rest of the
    /// file cannot hold is an error (no huge allocation from a bad file).
    fn count(&mut self, min_size: usize) -> Result<usize, String> {
        let n = self.u64()?;
        if n.saturating_mul(min_size as u64) > (self.b.len() - self.at) as u64 {
            return Err("the file is cut short".into());
        }
        Ok(n as usize)
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.count(1)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "the file is damaged".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Entry, TreeBuilder};

    /// A scanned root as this platform names one.
    const ROOT: &str = if cfg!(windows) { "X:\\" } else { "/x" };

    /// X:\ (/x on Linux) with folder `a` holding file `f`.
    fn small() -> Tree {
        let mut b = TreeBuilder::new(ROOT);
        let a = b.add(0, "a", Entry::dir());
        b.add(a, "f", Entry::file(10, 4096));
        b.finish(ScanStats::default())
    }

    fn reload(t: &Tree) -> Result<Saved, String> {
        let mut v = Vec::new();
        t.save(&mut v, 1, false).unwrap();
        Tree::load(&v)
    }

    fn named(t: &Tree, name: &str) -> usize {
        (0..t.nodes.len()).find(|&i| t.name(i as u32) == name).unwrap()
    }

    #[test]
    fn a_good_tree_loads() {
        assert!(reload(&small()).is_ok());
    }

    #[test]
    fn a_root_that_lists_itself_is_refused() {
        // Would loop forever in every walk down the tree.
        let mut t = small();
        let r = t.root as usize;
        t.nodes[r].parent = t.root;
        let at = t.nodes[r].children_start as usize;
        t.children[at] = t.root;
        assert!(reload(&t).is_err());
        let mut t = small();
        t.nodes[r].parent = t.root;
        assert!(reload(&t).is_err());
    }

    #[test]
    fn an_item_listed_twice_is_refused() {
        // A chain of such folders makes walks take exponential time.
        let mut t = small();
        let a = named(&t, "a");
        let f = named(&t, "f") as u32;
        let start = t.children.len() as u32;
        t.children.extend([f, f]);
        t.nodes[a].children_start = start;
        t.nodes[a].children_len = 2;
        assert!(reload(&t).is_err());
    }

    #[test]
    fn an_item_outside_the_scanned_folder_is_refused() {
        // A file that is not under the root, with a full path as its name:
        // it would escape the system-file protection, which works down
        // from the root.
        let mut t = small();
        let f = named(&t, "f");
        let off = t.names.len() as u32;
        let path = if cfg!(windows) { "C:\\$Recycle.Bin\\x" } else { "/tmp/x" };
        t.names.push_str(path);
        t.nodes[f].name_off = off;
        t.nodes[f].name_len = path.len() as u32;
        assert!(reload(&t).is_err(), "a path as a name");
        let mut t = small();
        let a = named(&t, "a");
        t.nodes[a].children_len = 0; // f no longer listed, not deleted
        assert!(reload(&t).is_err(), "an unlisted item that is not deleted");
    }

    #[test]
    fn names_must_be_single_path_parts() {
        // On Linux `\` and `:` are ordinary name characters.
        let bad: &[&str] = if cfg!(windows) { &["..", ".", "", "a\\b", "a/b", "a:b"] } else { &["..", ".", "", "a/b", "a\0b"] };
        for &bad in bad {
            let mut t = small();
            let f = named(&t, "f");
            let off = t.names.len() as u32;
            t.names.push_str(bad);
            t.nodes[f].name_off = off;
            t.nodes[f].name_len = bad.len() as u32;
            assert!(reload(&t).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_file_with_contents_is_refused() {
        // A "file" holding items would hide them from the system-file check.
        let mut t = small();
        let a = named(&t, "a");
        let f = named(&t, "f");
        t.nodes[a].flags &= !flags::DIR;
        assert!(reload(&t).is_err());
        assert_eq!(t.nodes[f].children_len, 0);
    }

    #[test]
    fn paths_longer_than_windows_allows_are_refused() {
        // 2,000 folders deep, each named with 20 characters: 42,000 units.
        let mut b = TreeBuilder::new(ROOT);
        let mut p = 0;
        for _ in 0..2000 {
            p = b.add(p, "aaaaaaaaaaaaaaaaaaaa", Entry::dir());
        }
        assert!(reload(&b.finish(ScanStats::default())).is_err());
        let mut b = TreeBuilder::new(ROOT);
        let mut p = 0;
        for _ in 0..1000 {
            p = b.add(p, "aaaaaaaaaaaaaaaaaaaa", Entry::dir());
        }
        assert!(reload(&b.finish(ScanStats::default())).is_ok(), "21,000 units is fine");
    }

    #[cfg(windows)]
    #[test]
    fn the_root_must_be_a_full_path() {
        for good in [r"C:\", r"C:\a\b", r"C:\a\", r"\\srv\share", r"\\srv\share\x", r"\\?\D:\folder", r"\\?\D:\", r"\\?\UNC\srv\share\x"] {
            assert!(root_name(good), "{good}");
        }
        for bad in ["", "a", "C:", "C:a", r"C:\\", r"C:\..\x", r"C:\a\\b", r"\\srv\..", "/x", r"\\?\..\x"] {
            assert!(!root_name(bad), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_root_must_be_a_full_path() {
        for good in ["/", "/a/b", "/a/", "/a b/c:d", r"/a\b"] {
            assert!(root_name(good), "{good}");
        }
        for bad in ["", "a", "a/b", "//", "/a//b", "/..", "/a/../b", "/./a", r"C:\"] {
            assert!(!root_name(bad), "{bad}");
        }
    }

    #[test]
    fn deleted_items_and_the_link_flag_come_back() {
        let mut t = small();
        let a = named(&t, "a") as u32;
        assert!(t.remove(a));
        let mut v = Vec::new();
        t.save(&mut v, 7, true).unwrap();
        let s = Tree::load(&v).unwrap();
        assert!(s.root_link);
        assert_eq!(s.saved_at, 7);
        assert!(s.tree.node(a).has(flags::DELETED));
        assert_eq!(s.tree.children(s.tree.root).len(), 0);
    }
}

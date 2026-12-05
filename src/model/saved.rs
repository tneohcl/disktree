//! A scan saved to a file (`.dtree`) and opened again later, so a long scan
//! (a network share can take an hour) need not be repeated.
//!
//! Plain little-endian binary: a header, then the tree's own arrays as they
//! are in memory. Loading checks every count, offset and index against the
//! file, so a damaged or foreign file is an error, never a crash.

use super::{Node, ScanMode, ScanStats, Tree, VolumeInfo};
use std::collections::HashMap;
use std::io::{self, Write};
use std::time::Duration;

const MAGIC: &[u8; 8] = b"DTREE\0\0\x01";

impl Tree {
    /// Write this tree to `out`. `saved_at` is a FILETIME, shown when it is
    /// opened again.
    pub fn save(&self, out: impl Write, saved_at: u64) -> io::Result<()> {
        let mut w = io::BufWriter::with_capacity(1 << 20, out);
        w.write_all(MAGIC)?;
        put_u64(&mut w, saved_at)?;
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

    /// Read a tree written by [`Tree::save`], and when it was saved.
    pub fn load(bytes: &[u8]) -> Result<(Tree, u64), String> {
        let mut r = Reader { b: bytes, at: 0 };
        if r.take(8)? != MAGIC {
            return Err("not a disktree scan file (or from another version)".into());
        }
        let saved_at = r.u64()?;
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
        // Every index must point inside its array, so nothing can panic later.
        let bad = || Err::<(Tree, u64), String>("the file is damaged".into());
        let n = nodes.len() as u64;
        if root >= n || exts.is_empty() {
            return bad();
        }
        for nd in &nodes {
            let name_end = nd.name_off as u64 + nd.name_len as u64;
            let kids_end = nd.children_start as u64 + nd.children_len as u64;
            if name_end > names.len() as u64
                || !names.is_char_boundary(nd.name_off as usize)
                || !names.is_char_boundary(name_end as usize)
                || kids_end > children.len() as u64
                || (nd.parent != super::NONE && nd.parent as u64 >= n)
                || nd.ext as usize >= exts.len()
            {
                return bad();
            }
        }
        if children.iter().chain(link_of.keys()).any(|&c| c as u64 >= n) {
            return bad();
        }
        // No loops: every child names its parent back, and every chain of
        // parents ends (at the root or a detached item), so walks finish.
        for (i, nd) in nodes.iter().enumerate() {
            let kids = &children[nd.children_start as usize..(nd.children_start + nd.children_len) as usize];
            if kids.iter().any(|&c| nodes[c as usize].parent as usize != i) {
                return bad();
            }
        }
        let mut state = vec![0u8; nodes.len()]; // 0 not seen, 1 on the current chain, 2 ends well
        for start in 0..nodes.len() {
            let mut chain = Vec::new();
            let mut c = start;
            loop {
                match state[c] {
                    2 => break,
                    1 => return bad(),
                    _ => {}
                }
                state[c] = 1;
                chain.push(c);
                let p = nodes[c].parent;
                if p == super::NONE || c as u64 == root {
                    break;
                }
                c = p as usize;
            }
            for x in chain {
                state[x] = 2;
            }
        }
        let tree = Tree { nodes, names, children, exts, root: root as u32, stats, links, link_of };
        Ok((tree, saved_at))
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

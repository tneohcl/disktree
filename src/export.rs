//! Saving a scan, or search results, as CSV (UTF-8 with a byte-order mark,
//! so Excel reads non-English names correctly).
//!
//! Columns: Path, Type (File / Folder), Size, On disk (bytes), Files,
//! Folders (folders only), Modified (local time).

use crate::model::{Tree, flags};
use std::io::{self, Write};

const HEADER: &str = "Path,Type,Size,On disk,Files,Folders,Modified\r\n";

/// The whole tree, folders before their contents, largest first.
/// Returns how many rows were written.
pub fn write_tree(t: &Tree, out: impl Write) -> io::Result<u64> {
    let mut w = io::BufWriter::with_capacity(1 << 20, out);
    w.write_all(b"\xEF\xBB\xBF")?;
    w.write_all(HEADER.as_bytes())?;
    let mut rows = 0;
    // Paths are built as the walk goes down, not from each node upwards.
    let mut stack: Vec<(u32, usize)> = vec![(t.root, 0)];
    let mut path = String::new();
    while let Some((n, depth_len)) = stack.pop() {
        path.truncate(depth_len);
        if n != t.root && !path.is_empty() && !path.ends_with(crate::SEP) {
            path.push(crate::SEP);
        }
        path.push_str(t.name(n));
        let nd = t.node(n);
        if nd.has(flags::DELETED) {
            continue;
        }
        if !nd.has(flags::SYNTHETIC) {
            row(&mut w, t, n, &path)?;
            rows += 1;
        }
        let here = path.len();
        for &c in t.children(n).iter().rev() {
            stack.push((c, here));
        }
    }
    w.flush()?;
    Ok(rows)
}

/// The given items in the given order (search results).
pub fn write_items(t: &Tree, items: &[u32], out: impl Write) -> io::Result<u64> {
    let mut w = io::BufWriter::with_capacity(1 << 20, out);
    w.write_all(b"\xEF\xBB\xBF")?;
    w.write_all(HEADER.as_bytes())?;
    for &n in items {
        row(&mut w, t, n, &t.path(n))?;
    }
    w.flush()?;
    Ok(items.len() as u64)
}

fn row(w: &mut impl Write, t: &Tree, n: u32, path: &str) -> io::Result<()> {
    let nd = t.node(n);
    let dir = nd.is_dir();
    field(w, path)?;
    let mtime = crate::win::filetime_local(if dir { nd.t_mtime } else { nd.mtime });
    if dir {
        write!(w, ",Folder,{},{},{},{},{}\r\n", nd.t_size, nd.t_alloc, nd.t_files, nd.t_dirs, mtime)
    } else {
        write!(w, ",File,{},{},1,,{}\r\n", nd.t_size, nd.t_alloc, mtime)
    }
}

/// A CSV field, quoted when it holds a comma, quote or line break.
fn field(w: &mut impl Write, s: &str) -> io::Result<()> {
    if s.contains([',', '"', '\r', '\n']) {
        write!(w, "\"{}\"", s.replace('"', "\"\""))
    } else {
        w.write_all(s.as_bytes())
    }
}

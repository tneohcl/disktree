//! The in-memory folder tree and its aggregation.
//!
//! Scanners add raw entries through [`TreeBuilder`]; [`TreeBuilder::finish`]
//! links children, attaches orphans and computes subtree totals. The tree is
//! an arena (`Vec<Node>` indexed by `u32`) so a multi-million entry volume
//! stays compact and cache friendly.

use std::collections::HashMap;
use std::time::Duration;

mod saved;
pub use saved::Saved;

/// "No node" marker for parent / index fields.
pub const NONE: u32 = u32::MAX;

/// Name of the filler row for space the volume reports as used but the scan could not see.
#[cfg(windows)]
pub const UNSCANNED_NAME: &str = "[not scanned: system & unreadable]";
#[cfg(not(windows))]
pub const UNSCANNED_NAME: &str = "[not scanned: file system overhead & unreadable]";

/// Bit flags on a [`Node`].
pub mod flags {
    /// Entry is a directory.
    pub const DIR: u8 = 1;
    /// Entry is a reparse point (junction, symlink, mount point, cloud placeholder...).
    /// Directory reparse points are never followed.
    pub const REPARSE: u8 = 2;
    /// Extra hard link to a file already counted elsewhere: listed, but its bytes
    /// are not added to any total.
    pub const LINK_DUP: u8 = 4;
    /// Sparse file.
    pub const SPARSE: u8 = 8;
    /// NTFS-compressed file.
    pub const COMPRESSED: u8 = 16;
    /// Directory could not be read (access denied, etc.).
    pub const ERROR: u8 = 32;
    /// Synthetic node made by the scanner (orphans bucket, unscanned space...).
    pub const SYNTHETIC: u8 = 64;
    /// Removed after the scan (sent to the Recycle Bin); kept in the arena
    /// but detached from its parent and left out of every summary.
    pub const DELETED: u8 = 128;
}

/// One file or directory.
#[derive(Clone, Debug, Default)]
pub struct Node {
    name_off: u32,
    name_len: u32,
    pub parent: u32,
    children_start: u32,
    children_len: u32,
    pub flags: u8,
    /// Index into [`Tree::exts`] (0 = no extension / directory).
    pub ext: u32,
    /// Own logical size (main data stream for files, 0 for directories).
    pub size: u64,
    /// Own size on disk (all streams for files; index blocks for directories).
    pub alloc: u64,
    /// Last-modified time of this entry, as a Windows FILETIME (100 ns since 1601).
    pub mtime: u64,
    /// Subtree totals, filled by [`TreeBuilder::finish`].
    pub t_size: u64,
    pub t_alloc: u64,
    pub t_files: u64,
    pub t_dirs: u64,
    /// Newest mtime anywhere in the subtree.
    pub t_mtime: u64,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.flags & flags::DIR != 0
    }
    pub fn has(&self, f: u8) -> bool {
        self.flags & f != 0
    }
}

/// How a tree was produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScanMode {
    /// Read the NTFS master file table directly (needs admin).
    #[default]
    Mft,
    /// Enumerated directories one by one.
    Walk,
    /// Built in memory (tests).
    Synthetic,
}

impl ScanMode {
    pub fn label(self) -> &'static str {
        match self {
            ScanMode::Mft => "MFT",
            ScanMode::Walk => "directory walk",
            ScanMode::Synthetic => "synthetic",
        }
    }
}

/// Facts about the scan itself.
#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    pub mode: ScanMode,
    pub elapsed: Duration,
    /// Directories that could not be read.
    pub errors: u64,
    /// Files whose streams could not be queried (walk only): their size on
    /// disk is the directory entry's, which misses alternate data streams.
    pub stream_errors: u64,
    /// Entries whose parent could not be found (MFT only).
    pub orphans: u64,
    /// Why the scanner fell back from MFT to a walk, if it did.
    pub note: Option<String>,
    /// Capacity of the scanned volume, when a whole drive was scanned.
    pub volume: Option<VolumeInfo>,
    /// Stopped before the end: the tree holds what was read by then.
    pub stopped: bool,
}

/// Capacity numbers as Windows reports them (drive Properties).
#[derive(Clone, Debug, Default)]
pub struct VolumeInfo {
    pub total: u64,
    pub free: u64,
    pub cluster: u64,
    pub fs: String,
}

impl VolumeInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
}

/// What a scanner knows about one entry before it is linked into the tree.
#[derive(Clone, Copy, Debug, Default)]
pub struct Entry {
    pub is_dir: bool,
    pub size: u64,
    pub alloc: u64,
    pub mtime: u64,
    /// Extra [`flags`] (DIR is set from `is_dir`).
    pub flags: u8,
}

impl Entry {
    pub fn file(size: u64, alloc: u64) -> Self {
        Entry { size, alloc, ..Default::default() }
    }
    pub fn dir() -> Self {
        Entry { is_dir: true, ..Default::default() }
    }
}

/// Finished, aggregated tree.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    names: String,
    children: Vec<u32>,
    /// Extension table; index 0 is "" (no extension).
    pub exts: Vec<String>,
    pub root: u32,
    pub stats: ScanStats,
    /// Hard-link groups: every name of a file that has more than one, by a
    /// file identity (file ID or MFT record). Only the counted name carries
    /// the bytes; the others are [`flags::LINK_DUP`].
    links: HashMap<u64, Vec<u32>>,
    link_of: HashMap<u32, u64>,
}

/// What [`Tree::remove_item`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Removed {
    /// Hard links elsewhere in the tree that took over the bytes of a
    /// removed counted name (that data is still on disk).
    pub promoted: u32,
}

/// Per-extension totals.
#[derive(Clone, Debug, Default)]
pub struct ExtStat {
    pub ext: u32,
    pub size: u64,
    pub alloc: u64,
    pub files: u64,
}

impl Tree {
    pub fn node(&self, i: u32) -> &Node {
        &self.nodes[i as usize]
    }

    pub fn name(&self, i: u32) -> &str {
        let n = &self.nodes[i as usize];
        &self.names[n.name_off as usize..(n.name_off + n.name_len) as usize]
    }

    /// Children of `i`, sorted by subtree size (largest first).
    pub fn children(&self, i: u32) -> &[u32] {
        let n = &self.nodes[i as usize];
        &self.children[n.children_start as usize..(n.children_start + n.children_len) as usize]
    }

    /// Take `n` and everything under it out of the tree after it was deleted
    /// on disk: detach it from its parent and subtract its totals from every
    /// ancestor. The root cannot be removed.
    pub fn remove(&mut self, n: u32) -> bool {
        self.remove_item(n).is_some()
    }

    /// [`Tree::remove`], and when a removed name was the counted link of a
    /// hard-linked file whose other names remain, one of those takes over
    /// its bytes, so totals match a fresh scan.
    pub fn remove_item(&mut self, n: u32) -> Option<Removed> {
        if !self.detach(n) {
            return None;
        }
        // Mark the subtree, then hand counted bytes to surviving aliases.
        let mut gone = Vec::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            self.nodes[x as usize].flags |= flags::DELETED;
            gone.push(x);
            stack.extend_from_slice(self.children(x));
        }
        let mut out = Removed::default();
        for x in gone {
            let nd = &self.nodes[x as usize];
            if nd.is_dir() || nd.has(flags::LINK_DUP) || nd.has(flags::SYNTHETIC) {
                continue;
            }
            let Some(g) = self.link_of.get(&x) else { continue };
            let Some(&heir) = self.links[g].iter().find(|&&a| !self.nodes[a as usize].has(flags::DELETED)) else { continue };
            let h = &mut self.nodes[heir as usize];
            if !h.has(flags::LINK_DUP) {
                continue; // already counted (should not happen)
            }
            h.flags &= !flags::LINK_DUP;
            h.t_size = h.size;
            h.t_alloc = h.alloc;
            let (ds, da) = (h.size, h.alloc);
            let mut cur = h.parent;
            while cur != NONE {
                let a = &mut self.nodes[cur as usize];
                a.t_size += ds;
                a.t_alloc += da;
                if cur == self.root {
                    break;
                }
                cur = a.parent;
            }
            out.promoted += 1;
        }
        Some(out)
    }

    /// Detach `n` from its parent and subtract its totals from every ancestor.
    fn detach(&mut self, n: u32) -> bool {
        if n == self.root || n as usize >= self.nodes.len() || self.nodes[n as usize].has(flags::DELETED) {
            return false;
        }
        let parent = self.nodes[n as usize].parent;
        if parent == NONE {
            return false;
        }
        // Detach from the parent's (sorted) child slice.
        let (start, len) = {
            let p = &self.nodes[parent as usize];
            (p.children_start as usize, p.children_len as usize)
        };
        let slice = &mut self.children[start..start + len];
        let Some(pos) = slice.iter().position(|&c| c == n) else { return false };
        slice[pos..].rotate_left(1);
        self.nodes[parent as usize].children_len -= 1;
        // Subtract from every ancestor.
        let nd = self.nodes[n as usize].clone();
        let dirs = nd.t_dirs + u64::from(nd.is_dir() && !nd.has(flags::SYNTHETIC));
        let mut cur = parent;
        while cur != NONE {
            let a = &mut self.nodes[cur as usize];
            // Saturating: totals read from a damaged saved scan need not add up.
            a.t_size = a.t_size.saturating_sub(nd.t_size);
            a.t_alloc = a.t_alloc.saturating_sub(nd.t_alloc);
            a.t_files = a.t_files.saturating_sub(nd.t_files);
            a.t_dirs = a.t_dirs.saturating_sub(dirs);
            if cur == self.root {
                break;
            }
            cur = a.parent;
        }
        // The newest date of each ancestor may have left with `n`.
        let mut cur = parent;
        while cur != NONE {
            let newest = self.children(cur).iter().map(|&c| self.nodes[c as usize].t_mtime).fold(self.nodes[cur as usize].mtime, u64::max);
            self.nodes[cur as usize].t_mtime = newest;
            if cur == self.root {
                break;
            }
            cur = self.nodes[cur as usize].parent;
        }
        true
    }

    /// This tree with folder `at`'s contents replaced by `sub`, a fresh
    /// walk of that folder made with file IDs ([`crate::walk::scan_walk_opts`]):
    /// a new tree, built and totalled as a scan builds one, so its ids are
    /// new. Hard links are matched by file identity, so a name in `sub` of
    /// a file whose other names lie outside `at` is counted once, as a full
    /// scan counts it, and every name takes the sizes the walk saw. When the
    /// tree was read from the MFT, folders keep the index size it gave them
    /// (a walk cannot see it). `volume`: the drive's space now, for the
    /// tree's figures and, after a whole-drive walk, to size the "not
    /// scanned" filler again. Not for the root, a deleted or made-up item,
    /// or a file.
    pub fn with_folder(&self, at: u32, sub: &Tree, volume: Option<VolumeInfo>) -> Result<Tree, &'static str> {
        let ok = (at as usize) < self.nodes.len() && at != self.root && {
            let nd = &self.nodes[at as usize];
            nd.is_dir() && !nd.has(flags::DELETED)
        } && !self.is_synthetic(at);
        if !ok {
            return Err("only a folder inside the scan can be scanned again on its own");
        }
        let mft = self.stats.mode == ScanMode::Mft;
        // MFT trees group links by record number, walks by file ID (whose
        // low 48 bits are the record number on NTFS).
        let key = |k: u64| if mft { k & 0xFFFF_FFFF_FFFF } else { k };
        let filler = |t: &Tree, c: u32| {
            let nd = t.node(c);
            nd.has(flags::SYNTHETIC) && !nd.is_dir() && nd.parent == t.root
        };
        // A whole-drive walk shows the space it could not read as a filler
        // item, sized from the drive (see `scan`): sized again here.
        let refill = volume.is_some() && self.stats.mode == ScanMode::Walk && self.stats.volume.is_some() && !self.stats.stopped;

        let mut b = TreeBuilder::with_capacity(self.name(self.root), self.nodes.len() + sub.nodes.len());
        let r = &self.nodes[self.root as usize];
        b.set_root_entry(Entry { is_dir: true, size: r.size, alloc: r.alloc, mtime: r.mtime, flags: r.flags });
        let entry = |nd: &Node| Entry { is_dir: nd.is_dir(), size: nd.size, alloc: nd.alloc, mtime: nd.mtime, flags: nd.flags };
        let mut map = vec![NONE; self.nodes.len()];
        map[self.root as usize] = TreeBuilder::ROOT;
        // Old folders inside `at` by their place below it (MFT index sizes),
        // and the folder errors that leave with them.
        let mut old_dirs: HashMap<String, u64> = HashMap::new();
        let mut old_errors = 0u64;
        let mut new_at = NONE;
        let mut queue = std::collections::VecDeque::from([self.root]);
        while let Some(p) = queue.pop_front() {
            for &c in self.children(p) {
                let nd = &self.nodes[c as usize];
                if nd.has(flags::DELETED) || (refill && filler(self, c)) {
                    continue;
                }
                let idx = if c == at {
                    let s = &sub.nodes[sub.root as usize];
                    let alloc = if mft { nd.alloc.max(s.alloc) } else { s.alloc };
                    let fl = (nd.flags & !flags::ERROR) | (s.flags & flags::ERROR);
                    new_at = b.add(map[p as usize], self.name(c), Entry { is_dir: true, size: s.size, alloc, mtime: s.mtime, flags: fl });
                    new_at
                } else {
                    b.add(map[p as usize], self.name(c), entry(nd))
                };
                map[c as usize] = idx;
                if c != at {
                    queue.push_back(c);
                }
            }
        }
        let mut stack = vec![(at, String::new())];
        while let Some((x, rel)) = stack.pop() {
            let nd = &self.nodes[x as usize];
            if nd.has(flags::DELETED) {
                continue;
            }
            old_errors += u64::from(nd.has(flags::ERROR));
            if nd.is_dir() {
                old_dirs.insert(rel.clone(), nd.alloc);
            }
            for &c in self.children(x) {
                stack.push((
                    c,
                    format!("{rel}{}{}", crate::SEP, crate::name_key(self.name(c))),
                ));
            }
        }
        // The new contents, parents first.
        let mut smap = vec![NONE; sub.nodes.len()];
        smap[sub.root as usize] = new_at;
        let mut queue = std::collections::VecDeque::from([(sub.root, String::new())]);
        while let Some((p, rel)) = queue.pop_front() {
            for &c in sub.children(p) {
                let nd = &sub.nodes[c as usize];
                if nd.has(flags::DELETED) {
                    continue;
                }
                let crel = format!("{rel}{}{}", crate::SEP, crate::name_key(sub.name(c)));
                let mut e = entry(nd);
                // The walk sees a folder's streams, not its index.
                if mft && nd.is_dir() && let Some(&a) = old_dirs.get(&crel) {
                    e.alloc = e.alloc.max(a);
                }
                smap[c as usize] = b.add(smap[p as usize], sub.name(c), e);
                queue.push_back((c, crel));
            }
        }

        // Link groups by identity: the old tree's names outside `at`, and
        // every file of `sub`. Groups of one are kept too, so a later scan
        // of another folder still knows the file. One name per group
        // counts: the one that counted before when it is outside `at`, the
        // first new name when it was inside, else the first met. Every name
        // takes the sizes the walk just saw (they are one file).
        let mut groups: HashMap<u64, Vec<u32>> = HashMap::new();
        let mut counted = std::collections::HashSet::new();
        let mut counted_inside = std::collections::HashSet::new();
        for (&g, members) in &self.links {
            for &m in members {
                let nd = &self.nodes[m as usize];
                let n = map[m as usize];
                if n != NONE {
                    groups.entry(key(g)).or_default().push(n);
                    if !nd.has(flags::LINK_DUP) {
                        counted.insert(n);
                    }
                } else if !nd.has(flags::DELETED) && !nd.has(flags::LINK_DUP) {
                    counted_inside.insert(key(g));
                }
            }
        }
        let mut fresh: HashMap<u64, u32> = HashMap::new();
        let mut sub_groups: Vec<(&u64, &Vec<u32>)> = sub.links.iter().collect();
        sub_groups.sort_unstable_by_key(|(g, _)| **g);
        for (&g, members) in sub_groups {
            for &m in members {
                let n = smap[m as usize];
                if n != NONE {
                    groups.entry(key(g)).or_default().push(n);
                    fresh.entry(key(g)).or_insert(n);
                }
            }
        }
        for (_, &n) in smap.iter().enumerate().filter(|(_, n)| **n != NONE && **n != new_at) {
            // A file of `sub` with no identity counts.
            b.nodes[n as usize].flags &= !flags::LINK_DUP;
        }
        let mut groups: Vec<(u64, Vec<u32>)> = groups.into_iter().collect();
        groups.sort_unstable_by_key(|g| g.0);
        for (g, members) in groups {
            if let Some(&f) = fresh.get(&g) {
                let (size, alloc, mtime) = {
                    let nd = &b.nodes[f as usize];
                    (nd.size, nd.alloc, nd.mtime)
                };
                for &n in &members {
                    let nd = &mut b.nodes[n as usize];
                    (nd.size, nd.alloc, nd.mtime) = (size, alloc, mtime);
                }
            }
            let keep = if counted_inside.contains(&g) && let Some(&f) = fresh.get(&g) {
                f
            } else {
                members.iter().copied().find(|n| counted.contains(n)).unwrap_or(members[0])
            };
            for &n in &members {
                if n == keep {
                    b.nodes[n as usize].flags &= !flags::LINK_DUP;
                } else {
                    b.nodes[n as usize].flags |= flags::LINK_DUP;
                }
                b.add_link(g, n);
            }
        }

        let mut stats = self.stats.clone();
        stats.errors = stats.errors.saturating_sub(old_errors) + sub.stats.errors;
        // Not added up: a file that failed before and again would count twice.
        stats.stream_errors = stats.stream_errors.max(sub.stats.stream_errors);
        if volume.is_some() {
            stats.volume = volume.clone();
        }
        let mut t = b.finish(stats.clone());
        if let Some(v) = volume.filter(|_| refill) {
            let used = v.used();
            let total = t.node(t.root).t_alloc;
            if used > total {
                let (mut b, _) = TreeBuilder::reopen(t);
                b.add(TreeBuilder::ROOT, UNSCANNED_NAME, Entry { is_dir: false, size: used - total, alloc: used - total, mtime: 0, flags: flags::SYNTHETIC });
                t = b.finish(stats.clone());
            }
        }
        Ok(t)
    }

    /// Whether `i` is made up by the scanner or lies inside something made
    /// up (the `[orphaned]` folder): its path is not a real place, so
    /// nothing may be done to it on disk.
    pub fn is_synthetic(&self, i: u32) -> bool {
        let mut cur = i;
        while cur != NONE && (cur as usize) < self.nodes.len() {
            if self.nodes[cur as usize].has(flags::SYNTHETIC) {
                return true;
            }
            if cur == self.root {
                break;
            }
            cur = self.nodes[cur as usize].parent;
        }
        false
    }

    /// Whether `i` is one name of a file with several hard links in the
    /// tree (a folder rescan also keeps groups of one, which do not count).
    pub fn in_link_group(&self, i: u32) -> bool {
        self.link_of.get(&i).and_then(|g| self.links.get(g)).is_some_and(|names| names.len() > 1)
    }

    /// Whether a name from `i` up to the root cannot be trusted to lead back
    /// to the item on disk: not valid text on disk (read with U+FFFD, so it
    /// may spell a sibling), or not a single path component (empty, `.`,
    /// `..`, or holding a separator or NUL), as a damaged MFT record can say.
    /// (`\` is a separator on Windows only: a Linux name may hold one.)
    pub fn has_untrusted_name(&self, i: u32) -> bool {
        self.ancestry(i).into_iter().filter(|&a| a != self.root).any(|a| {
            let s = self.name(a);
            s.is_empty() || s == "." || s == ".." || s.contains(['\u{FFFD}', '/', '\0']) || (cfg!(windows) && s.contains('\\'))
        })
    }

    pub fn ext_name(&self, i: u32) -> &str {
        &self.exts[self.nodes[i as usize].ext as usize]
    }

    /// Full path, e.g. `C:\Users\me\file.txt` (`/home/me/file.txt` on Linux).
    pub fn path(&self, i: u32) -> String {
        let mut parts = Vec::new();
        let mut cur = i;
        while cur != NONE {
            parts.push(self.name(cur));
            if cur == self.root {
                break;
            }
            cur = self.nodes[cur as usize].parent;
        }
        parts.reverse();
        let mut out = String::new();
        for p in parts {
            if !out.is_empty() && !out.ends_with(crate::SEP) {
                out.push(crate::SEP);
            }
            out.push_str(p);
        }
        out
    }

    /// Ancestors of `i` from the root down to `i` itself.
    pub fn ancestry(&self, i: u32) -> Vec<u32> {
        let mut v = vec![i];
        let mut cur = i;
        while cur != self.root {
            cur = self.nodes[cur as usize].parent;
            if cur == NONE {
                break;
            }
            v.push(cur);
        }
        v.reverse();
        v
    }

    /// Names from below the root down to `i` (empty for the root): a way to
    /// find the same item again in a later scan of the same place.
    pub fn names_below_root(&self, i: u32) -> Vec<String> {
        self.ancestry(i).iter().skip(1).map(|&n| self.name(n).to_string()).collect()
    }

    /// The item reached from the root through `names` (as
    /// [`Tree::names_below_root`] gave them), if it is still there. Names
    /// compare as the file system does ([`crate::name_key`]): ignoring case
    /// on Windows, exactly on Linux.
    pub fn find_below_root(&self, names: &[String]) -> Option<u32> {
        let mut cur = self.root;
        for want in names {
            let want = crate::name_key(want);
            cur = *self.children(cur).iter().find(|&&c| {
                !self.nodes[c as usize].has(flags::DELETED) && crate::name_key(self.name(c)) == want
            })?;
        }
        Some(cur)
    }

    /// `items` without those inside another of them (deleting a folder
    /// takes its contents too), in their given order, each once.
    pub fn without_nested(&self, items: &[u32]) -> Vec<u32> {
        let set: std::collections::HashSet<u32> = items.iter().copied().collect();
        let mut out = Vec::new();
        for &n in items {
            let inside = self.ancestry(n).iter().rev().skip(1).any(|a| set.contains(a));
            if !inside && !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    /// The `n` largest files (counted links only), largest first.
    pub fn largest_files(&self, n: usize, by_alloc: bool) -> Vec<u32> {
        let key = |i: &u32| {
            let nd = &self.nodes[*i as usize];
            if by_alloc { nd.t_alloc } else { nd.t_size }
        };
        let mut files: Vec<u32> = (0..self.nodes.len() as u32)
            .filter(|&i| {
                let nd = &self.nodes[i as usize];
                !nd.is_dir() && !nd.has(flags::LINK_DUP) && !nd.has(flags::SYNTHETIC) && !nd.has(flags::DELETED)
            })
            .collect();
        if files.len() > n {
            files.select_nth_unstable_by(n, |a, b| key(b).cmp(&key(a)));
            files.truncate(n);
        }
        files.sort_by_key(|f| std::cmp::Reverse(key(f)));
        files
    }

    /// Totals per extension, largest (by size on disk) first.
    pub fn ext_summary(&self) -> Vec<ExtStat> {
        let mut stats: Vec<ExtStat> =
            (0..self.exts.len() as u32).map(|e| ExtStat { ext: e, ..Default::default() }).collect();
        for nd in &self.nodes {
            if nd.is_dir() || nd.has(flags::SYNTHETIC) || nd.has(flags::DELETED) {
                continue;
            }
            let s = &mut stats[nd.ext as usize];
            s.size += nd.t_size;
            s.alloc += nd.t_alloc;
            s.files += 1;
        }
        stats.retain(|s| s.files > 0);
        stats.sort_by(|a, b| b.alloc.cmp(&a.alloc).then(b.size.cmp(&a.size)));
        stats
    }

    /// Re-sort every child list with `cmp` (used by the UI's column sort).
    pub fn sort_children_by<F>(&mut self, mut cmp: F)
    where
        F: FnMut(&Tree, u32, u32) -> std::cmp::Ordering,
    {
        let mut children = std::mem::take(&mut self.children);
        for i in 0..self.nodes.len() {
            let n = &self.nodes[i];
            let s = n.children_start as usize;
            let e = s + n.children_len as usize;
            children[s..e].sort_by(|&a, &b| cmp(self, a, b));
        }
        self.children = children;
    }
}

/// File extension (lower case, without the dot) or "" when there is none.
pub fn extension_of(name: &str) -> String {
    match name.rfind('.') {
        Some(p) if p > 0 && p + 1 < name.len() && name.len() - p - 1 <= 16 => {
            name[p + 1..].to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// Collects entries from a scanner and turns them into a [`Tree`].
pub struct TreeBuilder {
    nodes: Vec<Node>,
    names: String,
    exts: Vec<String>,
    ext_map: HashMap<String, u32>,
    links: Vec<(u64, u32)>,
}

impl TreeBuilder {
    /// New builder whose root (index 0) is a directory called `root_name`
    /// (e.g. `C:\`).
    pub fn new(root_name: &str) -> Self {
        let mut b = TreeBuilder {
            nodes: Vec::new(),
            names: String::new(),
            exts: vec![String::new()],
            ext_map: HashMap::new(),
            links: Vec::new(),
        };
        b.push(NONE, root_name, Entry::dir());
        b
    }

    pub fn with_capacity(root_name: &str, n: usize) -> Self {
        let mut b = Self::new(root_name);
        b.nodes.reserve(n);
        b.names.reserve(n * 12);
        b
    }

    pub const ROOT: u32 = 0;

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Set the root's own values (e.g. its mtime or index size).
    /// Add bytes to a node's own allocation (a folder's named streams).
    pub fn add_alloc(&mut self, n: u32, alloc: u64) {
        self.nodes[n as usize].alloc += alloc;
    }

    pub fn set_root_entry(&mut self, e: Entry) {
        let r = &mut self.nodes[0];
        r.size = e.size;
        r.alloc = e.alloc;
        r.mtime = e.mtime;
        r.flags |= e.flags & !flags::DIR;
    }

    /// Add an entry under `parent` (may be [`NONE`] and set later with
    /// [`TreeBuilder::set_parent`]). Returns its index.
    pub fn add(&mut self, parent: u32, name: &str, e: Entry) -> u32 {
        self.push(parent, name, e)
    }

    pub fn set_parent(&mut self, node: u32, parent: u32) {
        self.nodes[node as usize].parent = parent;
    }

    /// Record `node` as one name of hard-linked file `group` (any identity
    /// that is the same for every name: file ID, MFT record). Call it for
    /// every name, the counted one included, only for files with 2+ names.
    pub fn add_link(&mut self, group: u64, node: u32) {
        self.links.push((group, node));
    }

    /// Add flag bits to an existing node.
    pub fn mark(&mut self, node: u32, f: u8) {
        self.nodes[node as usize].flags |= f;
    }

    /// Reopen a finished tree to add entries (totals are recomputed by `finish`).
    pub fn reopen(tree: Tree) -> (Self, ScanStats) {
        let mut ext_map = HashMap::new();
        for (i, e) in tree.exts.iter().enumerate().skip(1) {
            ext_map.insert(e.clone(), i as u32);
        }
        let mut links: Vec<(u64, u32)> = tree.links.iter().flat_map(|(g, v)| v.iter().map(move |&n| (*g, n))).collect();
        links.sort_unstable();
        (TreeBuilder { nodes: tree.nodes, names: tree.names, exts: tree.exts, ext_map, links }, tree.stats)
    }

    fn push(&mut self, parent: u32, name: &str, e: Entry) -> u32 {
        let idx = self.nodes.len() as u32;
        let ext = if e.is_dir { 0 } else { self.ext_id(name) };
        let name_off = self.names.len() as u32;
        self.names.push_str(name);
        let mut fl = e.flags;
        if e.is_dir {
            fl |= flags::DIR;
        } else {
            fl &= !flags::DIR;
        }
        self.nodes.push(Node {
            name_off,
            name_len: name.len() as u32,
            parent,
            flags: fl,
            ext,
            size: e.size,
            alloc: e.alloc,
            mtime: e.mtime,
            ..Default::default()
        });
        idx
    }

    fn ext_id(&mut self, name: &str) -> u32 {
        let e = extension_of(name);
        if e.is_empty() {
            return 0;
        }
        if let Some(&id) = self.ext_map.get(&e) {
            return id;
        }
        let id = self.exts.len() as u32;
        self.exts.push(e.clone());
        self.ext_map.insert(e, id);
        id
    }

    /// Link children, attach anything unreachable to an `[orphaned]` folder
    /// under the root, aggregate totals and sort children by size.
    pub fn finish(mut self, stats: ScanStats) -> Tree {
        let mut stats = stats;
        let links = std::mem::take(&mut self.links);
        let n = self.nodes.len();
        // Anything with no valid parent goes to the orphans bucket.
        let mut orphan_dir = NONE;
        for i in 1..n {
            let p = self.nodes[i].parent;
            let bad = p == NONE
                || p as usize >= n
                || p as usize == i
                || self.nodes[p as usize].flags & flags::DIR == 0;
            if bad {
                if orphan_dir == NONE {
                    orphan_dir = self.push(0, "[orphaned]", Entry { flags: flags::SYNTHETIC, ..Entry::dir() });
                }
                self.nodes[i].parent = orphan_dir;
                stats.orphans += 1;
            }
        }

        let mut tree = self.link();
        // Cycles (corrupt metadata) leave nodes unreachable from the root.
        let order = tree.dfs_order();
        if order.len() < tree.nodes.len() {
            let mut seen = vec![false; tree.nodes.len()];
            for &i in &order {
                seen[i as usize] = true;
            }
            let mut b = TreeBuilder {
                nodes: std::mem::take(&mut tree.nodes),
                names: std::mem::take(&mut tree.names),
                exts: std::mem::take(&mut tree.exts),
                ext_map: HashMap::new(),
                links: Vec::new(),
            };
            let mut od = if orphan_dir != NONE && seen[orphan_dir as usize] { orphan_dir } else { NONE };
            if od == NONE {
                od = b.push(0, "[orphaned]", Entry { flags: flags::SYNTHETIC, ..Entry::dir() });
                seen.push(true);
            }
            for (i, s) in seen.iter().enumerate() {
                if !s {
                    b.nodes[i].parent = od;
                    stats.orphans += 1;
                }
            }
            tree = b.link();
        }

        for (g, n) in links {
            tree.links.entry(g).or_default().push(n);
            tree.link_of.insert(n, g);
        }
        tree.aggregate();
        tree.sort_children_by(|t, a, b| {
            let (na, nb) = (t.node(a), t.node(b));
            nb.t_size.cmp(&na.t_size).then(nb.t_alloc.cmp(&na.t_alloc))
        });
        tree.stats = stats;
        tree
    }

    fn link(self) -> Tree {
        let n = self.nodes.len();
        let mut nodes = self.nodes;
        let mut counts = vec![0u32; n];
        for nd in nodes.iter().skip(1) {
            counts[nd.parent as usize] += 1;
        }
        let mut start = 0u32;
        for (i, nd) in nodes.iter_mut().enumerate() {
            nd.children_start = start;
            nd.children_len = 0;
            start += counts[i];
        }
        let mut children = vec![0u32; start as usize];
        for i in 1..n {
            let p = nodes[i].parent as usize;
            let slot = nodes[p].children_start + nodes[p].children_len;
            children[slot as usize] = i as u32;
            nodes[p].children_len += 1;
        }
        Tree {
            nodes,
            names: self.names,
            children,
            exts: self.exts,
            root: 0,
            stats: ScanStats::default(),
            links: HashMap::new(),
            link_of: HashMap::new(),
        }
    }
}

impl Tree {
    /// Pre-order indices of every node reachable from the root.
    fn dfs_order(&self) -> Vec<u32> {
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = vec![self.root];
        seen[self.root as usize] = true;
        while let Some(i) = stack.pop() {
            order.push(i);
            for &c in self.children(i) {
                if !seen[c as usize] {
                    seen[c as usize] = true;
                    stack.push(c);
                }
            }
        }
        order
    }

    fn aggregate(&mut self) {
        let order = self.dfs_order();
        for &i in &order {
            let nd = &mut self.nodes[i as usize];
            if nd.flags & flags::DIR != 0 {
                nd.t_size = nd.size;
                nd.t_alloc = nd.alloc;
                nd.t_files = 0;
                nd.t_dirs = 0;
            } else if nd.flags & flags::LINK_DUP != 0 {
                nd.t_size = 0;
                nd.t_alloc = 0;
                nd.t_files = 1;
                nd.t_dirs = 0;
            } else {
                nd.t_size = nd.size;
                nd.t_alloc = nd.alloc;
                nd.t_files = if nd.flags & flags::SYNTHETIC != 0 { 0 } else { 1 };
                nd.t_dirs = 0;
            }
            nd.t_mtime = nd.mtime;
        }
        for &i in order.iter().rev() {
            if i == self.root {
                continue;
            }
            let c = self.nodes[i as usize].clone();
            let p = &mut self.nodes[c.parent as usize];
            p.t_size += c.t_size;
            p.t_alloc += c.t_alloc;
            p.t_files += c.t_files;
            p.t_dirs += c.t_dirs + if c.flags & flags::DIR != 0 && c.flags & flags::SYNTHETIC == 0 { 1 } else { 0 };
            p.t_mtime = p.t_mtime.max(c.t_mtime);
        }
    }
}

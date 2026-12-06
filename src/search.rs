//! Finding items in a scanned tree, the way you would ask for them:
//!
//! ```text
//! *.mov              files whose name matches (wildcards * and ?)
//! render             files whose name contains "render"
//! *.mov;*.mp4        either pattern
//! \cache\            files whose full path contains "\cache\"
//! >1GB  <500MB       size on disk (KB = 1024 bytes, like Explorer)
//! after:2025-06-01   modified on or after that day (local time)
//! before:2024-01-01  modified before that day
//! type:video         a kind from the legend (video, images, AI models, ...)
//! type:folder        folders instead of files
//! is:unreadable      folders that could not be listed (no permission)
//! ```
//!
//! Terms are combined with AND (`type:video;audio` inside one term is OR).
//! Matching ignores case. Without `type:folder` only files are found.

use crate::kind::{Kind, kind_of};
use crate::model::{NONE, Tree, flags};
use rayon::prelude::*;

/// One name or path pattern: any of its alternatives (`a;b`) may match.
#[derive(Clone, Debug, PartialEq)]
struct Pattern {
    alts: Vec<Vec<char>>,
    /// Matched against the full path instead of the name.
    path: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Query {
    patterns: Vec<Pattern>,
    /// Inclusive size bounds (`>1GB` is stored as 1 GiB + 1).
    min: Option<u64>,
    max: Option<u64>,
    /// FILETIME bounds (100 ns since 1601, UTC).
    after: Option<u64>,
    before: Option<u64>,
    /// One group per `type:` term; a file must be in every group.
    kinds: Vec<Vec<Kind>>,
    folders: bool,
    /// Only folders that could not be listed.
    unreadable: bool,
}

/// What a search found.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// Every match, largest on disk first.
    pub items: Vec<u32>,
    /// Size on disk of all matches, each byte counted once (a folder found
    /// inside another found folder is not added again).
    pub alloc: u64,
    pub size: u64,
}

impl Query {
    /// Parse what the user typed. An empty query is an error, so "find
    /// everything" is never run by accident.
    pub fn parse(text: &str) -> Result<Query, String> {
        Query::parse_with(text, &crate::win::local_midnight)
    }

    /// [`Query::parse`] with the day-to-FILETIME conversion given (tests).
    pub fn parse_with(text: &str, day: &dyn Fn(i32, u32, u32) -> Option<u64>) -> Result<Query, String> {
        let mut q = Query::default();
        for tok in text.split_whitespace() {
            let lower = tok.to_lowercase();
            // Repeated bounds narrow each other: `>20GB >1GB` is `>20GB`.
            // Fractions of a byte round toward the stated meaning.
            if let Some(rest) = lower.strip_prefix(">=") {
                let v = parse_size(rest)?.ceil() as u64;
                q.min = Some(q.min.map_or(v, |m| m.max(v)));
            } else if let Some(rest) = lower.strip_prefix('>') {
                let v = (parse_size(rest)?.floor() as u64).saturating_add(1);
                q.min = Some(q.min.map_or(v, |m| m.max(v)));
            } else if let Some(rest) = lower.strip_prefix("<=") {
                let v = parse_size(rest)?.floor() as u64;
                q.max = Some(q.max.map_or(v, |m| m.min(v)));
            } else if let Some(rest) = lower.strip_prefix('<') {
                let v = (parse_size(rest)?.ceil() as u64).checked_sub(1).ok_or("Nothing is smaller than 0 bytes.")?;
                q.max = Some(q.max.map_or(v, |m| m.min(v)));
            } else if let Some(rest) = lower.strip_prefix("after:") {
                let v = parse_day(rest, day)?;
                q.after = Some(q.after.map_or(v, |a| a.max(v)));
            } else if let Some(rest) = lower.strip_prefix("before:") {
                let v = parse_day(rest, day)?;
                q.before = Some(q.before.map_or(v, |b| b.min(v)));
            } else if let Some(rest) = lower.strip_prefix("type:") {
                let mut group = Vec::new();
                for name in rest.split([',', ';']).filter(|s| !s.is_empty()) {
                    if matches!(name, "folder" | "folders" | "dir" | "dirs") {
                        q.folders = true;
                    } else {
                        group.push(parse_kind(name)?);
                    }
                }
                if !group.is_empty() {
                    q.kinds.push(group);
                }
            } else if let Some(rest) = lower.strip_prefix("is:") {
                if !matches!(rest, "unreadable" | "error" | "denied") {
                    return Err(format!("\"{tok}\" is not a filter. Try is:unreadable"));
                }
                q.unreadable = true;
                q.folders = true;
            } else {
                // Lowered one character at a time, the same way as the
                // names it is compared with.
                let alts: Vec<Vec<char>> = tok
                    .split(';')
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        // Either slash stands for the path separator.
                        let mut p: Vec<char> = s
                            .chars()
                            .map(|c| {
                                if c == '/' || c == '\\' {
                                    crate::SEP
                                } else {
                                    self::lower(c)
                                }
                            })
                            .collect();
                        // A plain word matches anywhere in the name.
                        if !p.contains(&'*') && !p.contains(&'?') {
                            p.insert(0, '*');
                            p.push('*');
                        }
                        p
                    })
                    .collect();
                if !alts.is_empty() {
                    let path = tok.contains(['\\', '/']);
                    q.patterns.push(Pattern { alts, path });
                }
            }
        }
        if q == Query::default() {
            return Err("Type what to find, for example *.mov or >1GB".into());
        }
        if let (Some(a), Some(b)) = (q.min, q.max)
            && a > b
        {
            return Err("The smallest size is larger than the largest size.".into());
        }
        Ok(q)
    }

    /// Whether node `n` matches. `kinds` is the kind of every node.
    pub fn matches(&self, t: &Tree, kinds: &[Kind], n: u32) -> bool {
        let nd = t.node(n);
        if n == t.root || nd.has(flags::DELETED) || nd.has(flags::SYNTHETIC) || nd.is_dir() != self.folders {
            return false;
        }
        if self.unreadable && !nd.has(flags::ERROR) {
            return false;
        }
        let alloc = size_of(nd);
        if self.min.is_some_and(|m| alloc < m) || self.max.is_some_and(|m| alloc > m) {
            return false;
        }
        let mtime = if nd.is_dir() { nd.t_mtime } else { nd.mtime };
        if self.after.is_some_and(|a| mtime < a) || self.before.is_some_and(|b| mtime >= b) {
            return false;
        }
        if !self.kinds.is_empty() {
            let k = kinds.get(n as usize).copied().unwrap_or_else(|| kind_of(&t.exts[nd.ext as usize]));
            if !self.kinds.iter().all(|g| g.contains(&k)) {
                return false;
            }
        }
        let name = t.name(n);
        let mut path = None;
        self.patterns.iter().all(|p| {
            let hay = if p.path { path.get_or_insert_with(|| t.path(n)).as_str() } else { name };
            p.alts.iter().any(|a| glob(a, hay))
        })
    }

    /// Every match in `t`, largest on disk first.
    pub fn run(&self, t: &Tree, kinds: &[Kind]) -> Found {
        let mut items: Vec<u32> = (0..t.nodes.len() as u32).into_par_iter().filter(|&n| self.matches(t, kinds, n)).collect();
        items.par_sort_unstable_by(|&a, &b| size_of(t.node(b)).cmp(&size_of(t.node(a))).then(a.cmp(&b)));
        let mut found = Found::default();
        if self.folders {
            // Count a folder only when no folder above it was found too.
            let mut hit = vec![false; t.nodes.len()];
            for &n in &items {
                hit[n as usize] = true;
            }
            for &n in &items {
                let mut p = t.node(n).parent;
                let mut inside = false;
                while p != NONE && p != t.root {
                    if hit[p as usize] {
                        inside = true;
                        break;
                    }
                    p = t.node(p).parent;
                }
                if !inside {
                    found.alloc += t.node(n).t_alloc;
                    found.size += t.node(n).t_size;
                }
            }
        } else {
            for &n in &items {
                found.alloc += t.node(n).t_alloc;
                found.size += t.node(n).t_size;
            }
        }
        found.items = items;
        found
    }
}

/// Size on disk a search compares: a folder's total, a file's own bytes
/// (a hard link's second name counts 0 in totals but is as big as the first).
pub fn size_of(nd: &crate::model::Node) -> u64 {
    if nd.is_dir() { nd.t_alloc } else { nd.alloc }
}

/// `1GB`, `1.5 tb`, `500m`, `100` (bytes).
fn parse_size(s: &str) -> Result<f64, String> {
    let s = s.trim();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let v: f64 = num.parse().map_err(|_| format!("\"{s}\" is not a size: write it like 500MB or 1.5GB"))?;
    let mult: u64 = match unit.trim() {
        "" | "b" | "bytes" => 1,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        "t" | "tb" => 1 << 40,
        u => return Err(format!("\"{u}\" is not a size unit: use KB, MB, GB or TB")),
    };
    Ok(v * mult as f64)
}

fn parse_day(s: &str, day: &dyn Fn(i32, u32, u32) -> Option<u64>) -> Result<u64, String> {
    let bad = || format!("\"{s}\" is not a date: write it like 2025-06-01");
    let mut it = s.split('-');
    let (y, m, d) = (it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?);
    if it.next().is_some() {
        return Err(bad());
    }
    let (y, m, d) = (y.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?, d.parse().map_err(|_| bad())?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    day(y, m, d).ok_or_else(bad)
}

fn parse_kind(name: &str) -> Result<Kind, String> {
    let all = Kind::LEGEND;
    all.iter()
        .find(|k| {
            let l = k.label().to_lowercase();
            l == name || l.starts_with(name) || l.replace(' ', "") == name || l.trim_end_matches('s') == name
        })
        .copied()
        .ok_or_else(|| {
            let names: Vec<String> = all.iter().map(|k| k.label().replace(' ', "")).collect();
            format!("\"{name}\" is not a type. Types: folder, {}", names.join(", "))
        })
}

/// Case-insensitive wildcard match; `pat` is already lower case.
fn glob(pat: &[char], text: &str) -> bool {
    let txt: Vec<char> = text.chars().map(lower).collect();
    let (mut p, mut t) = (0, 0);
    let (mut star, mut mark) = (usize::MAX, 0);
    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star = p;
            mark = t;
            p += 1;
        } else if star != usize::MAX {
            p = star + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|&c| c == '*')
}

fn lower(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

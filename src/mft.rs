//! NTFS master file table parsing.
//!
//! The record parser is pure (byte slices in, facts out) so it is unit tested
//! with hand-built records. [`crate::volume`] does the Windows I/O: it reads
//! the raw `$MFT` stream from the volume and feeds chunks to [`parse_record`].

use crate::model::{Entry, NONE, ScanStats, Tree, TreeBuilder, flags};

pub const ATTR_STANDARD_INFORMATION: u32 = 0x10;
pub const ATTR_ATTRIBUTE_LIST: u32 = 0x20;
pub const ATTR_FILE_NAME: u32 = 0x30;
pub const ATTR_DATA: u32 = 0x80;
pub const ATTR_END: u32 = 0xFFFF_FFFF;

pub const REC_IN_USE: u16 = 0x0001;
pub const REC_DIRECTORY: u16 = 0x0002;

const ATTRF_COMPRESSED: u16 = 0x0001;
const ATTRF_SPARSE: u16 = 0x8000;

pub const FILE_ATTRIBUTE_SPARSE: u32 = 0x200;
pub const FILE_ATTRIBUTE_REPARSE: u32 = 0x400;
pub const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x800;

/// Record number of the root directory.
pub const ROOT_RECORD: u64 = 5;
/// `$BadClus`: its `$Bad` stream spans the whole volume by design (mostly
/// holes), so its "allocated" size is not space in use.
pub const BADCLUS_RECORD: u64 = 8;

pub const NS_POSIX: u8 = 0;
pub const NS_WIN32: u8 = 1;
pub const NS_DOS: u8 = 2;
pub const NS_WIN32_DOS: u8 = 3;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

/// Undo the NTFS "update sequence" protection on one record: the last two
/// bytes of every 512-byte stride were replaced on disk by a check value, and
/// the originals live in the update sequence array. Returns false when the
/// record is torn or not a FILE record.
pub fn apply_fixup(rec: &mut [u8]) -> bool {
    if rec.len() < 48 || &rec[0..4] != b"FILE" {
        return false;
    }
    let usa_off = u16_at(rec, 4).unwrap() as usize;
    let usa_cnt = u16_at(rec, 6).unwrap() as usize;
    if usa_cnt < 1 || usa_off + usa_cnt * 2 > rec.len() || (usa_cnt - 1) * 512 > rec.len() {
        return false;
    }
    let check = [rec[usa_off], rec[usa_off + 1]];
    for i in 1..usa_cnt {
        let end = i * 512 - 2;
        if rec[end] != check[0] || rec[end + 1] != check[1] {
            return false;
        }
        rec[end] = rec[usa_off + 2 * i];
        rec[end + 1] = rec[usa_off + 2 * i + 1];
    }
    true
}

/// One extent of a non-resident attribute. `lcn` is `None` for a sparse run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub lcn: Option<u64>,
    pub clusters: u64,
}

/// Decode a mapping-pairs (data runs) array.
pub fn decode_runs(b: &[u8]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut p = 0;
    let mut lcn: i64 = 0;
    while p < b.len() {
        let h = b[p];
        if h == 0 {
            break;
        }
        let len_sz = (h & 0x0F) as usize;
        let off_sz = (h >> 4) as usize;
        p += 1;
        if len_sz == 0 || len_sz > 8 || off_sz > 8 || p + len_sz + off_sz > b.len() {
            break;
        }
        let mut len: u64 = 0;
        for k in 0..len_sz {
            len |= (b[p + k] as u64) << (8 * k);
        }
        p += len_sz;
        if off_sz == 0 {
            out.push(Run { lcn: None, clusters: len });
        } else {
            let mut off: i64 = 0;
            for k in 0..off_sz {
                off |= (b[p + k] as i64) << (8 * k);
            }
            // Sign-extend.
            let shift = 64 - 8 * off_sz as u32;
            off = (off << shift) >> shift;
            lcn += off;
            out.push(Run { lcn: Some(lcn as u64), clusters: len });
        }
        p += off_sz;
    }
    out
}

/// A name of a file: `$FILE_NAME` attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileName {
    pub parent: u64,
    pub parent_seq: u16,
    pub namespace: u8,
    pub name: String,
}

/// What one record contributes to its base file.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    /// Record number of the file this record belongs to (itself for base records).
    pub base: u64,
    pub is_base: bool,
    pub is_dir: bool,
    pub seq: u16,
    pub names: Vec<FileName>,
    /// Main (unnamed) `$DATA`: logical size and size on disk, if this record
    /// holds its first segment.
    pub data: Option<(u64, u64)>,
    /// Size on disk of every other non-resident attribute here (named
    /// streams, directory index blocks, ...).
    pub extra_alloc: u64,
    /// From `$STANDARD_INFORMATION`.
    pub mtime: Option<u64>,
    pub file_attrs: Option<u32>,
    pub sparse: bool,
    pub compressed: bool,
    /// Runs of the main `$DATA` (only collected when asked; used for `$MFT`
    /// itself), with the segment's starting VCN.
    pub data_runs: Vec<(u64, Vec<Run>)>,
}

/// Parse one fixed-up FILE record. Returns `None` for free or damaged records.
pub fn parse_record(rec: &[u8], want_runs: bool) -> Option<Parsed> {
    if rec.len() < 48 || &rec[0..4] != b"FILE" {
        return None;
    }
    let rflags = u16_at(rec, 22)?;
    if rflags & REC_IN_USE == 0 {
        return None;
    }
    let seq = u16_at(rec, 16)?;
    let attr_off = u16_at(rec, 20)? as usize;
    let used = (u32_at(rec, 24)? as usize).min(rec.len());
    // The base reference is record number (48 bits) + sequence (16 bits).
    // Only an all-zero reference marks a base record: an extension of $MFT
    // itself points at record 0 with a nonzero sequence, so the zero test
    // must use the raw value and only the record number is masked out.
    let base_raw = u64_at(rec, 32)?;

    let mut p = Parsed {
        base: base_raw & 0x0000_FFFF_FFFF_FFFF,
        is_base: base_raw == 0,
        is_dir: rflags & REC_DIRECTORY != 0,
        seq,
        ..Default::default()
    };

    let mut off = attr_off;
    while off + 16 <= used {
        let ty = u32_at(rec, off)?;
        if ty == ATTR_END {
            break;
        }
        let len = u32_at(rec, off + 4)? as usize;
        if len < 16 || off + len > used {
            break;
        }
        let a = &rec[off..off + len];
        let non_resident = a[8] != 0;
        let name_len = a[9] as usize;
        let aflags = u16_at(a, 12)?;
        let named = name_len > 0;

        if !non_resident {
            let vlen = u32_at(a, 16)? as usize;
            let voff = u16_at(a, 20)? as usize;
            let val = a.get(voff..voff + vlen).unwrap_or(&[]);
            match ty {
                ATTR_STANDARD_INFORMATION if val.len() >= 36 => {
                    p.mtime = u64_at(val, 8);
                    p.file_attrs = u32_at(val, 32);
                }
                ATTR_FILE_NAME if val.len() >= 66 => {
                    let pref = u64_at(val, 0)?;
                    let nlen = val[64] as usize;
                    let ns = val[65];
                    if let Some(raw) = val.get(66..66 + nlen * 2) {
                        let units: Vec<u16> =
                            raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
                        p.names.push(FileName {
                            parent: pref & 0x0000_FFFF_FFFF_FFFF,
                            parent_seq: (pref >> 48) as u16,
                            namespace: ns,
                            name: String::from_utf16_lossy(&units),
                        });
                    }
                }
                ATTR_DATA if !named => {
                    // Resident data lives inside the MFT record: no clusters.
                    p.data = Some((vlen as u64, 0));
                }
                _ => {}
            }
        } else {
            if len < 64 {
                off += len;
                continue;
            }
            let start_vcn = u64_at(a, 16)?;
            let runs_off = u16_at(a, 32)? as usize;
            let allocated = u64_at(a, 40)?;
            let data_size = u64_at(a, 48)?;
            let packed = aflags & (ATTRF_COMPRESSED | ATTRF_SPARSE) != 0;
            // Compressed/sparse attributes carry the real cluster count at 64.
            let on_disk = if packed && len >= 72 { u64_at(a, 64)? } else { allocated };
            if ty == ATTR_DATA && !named {
                if start_vcn == 0 {
                    p.data = Some((data_size, on_disk));
                    p.sparse |= aflags & ATTRF_SPARSE != 0;
                    p.compressed |= aflags & ATTRF_COMPRESSED != 0;
                }
                if want_runs && runs_off < len {
                    p.data_runs.push((start_vcn, decode_runs(&a[runs_off..])));
                }
            } else if start_vcn == 0 && ty != ATTR_ATTRIBUTE_LIST {
                p.extra_alloc += on_disk;
            }
        }
        off += len;
    }
    Some(p)
}

/// Everything known about one file once all its records are merged.
#[derive(Clone, Debug, Default)]
pub struct FileRec {
    pub in_use: bool,
    pub is_dir: bool,
    pub seq: u16,
    pub names: Vec<FileName>,
    pub size: u64,
    pub alloc: u64,
    pub mtime: u64,
    pub file_attrs: u32,
    pub sparse: bool,
    pub compressed: bool,
}

/// Merge a parsed record (base or extension) into the table indexed by
/// record number.
/// Run-list segments that an extension record of `$MFT` (record 0) adds to
/// the MFT's own data stream; empty for any other record.
pub fn mft_extension_segments(p: &Parsed) -> Vec<(u64, Vec<Run>)> {
    if p.is_base || p.base != 0 {
        return Vec::new();
    }
    p.data_runs.iter().filter(|s| s.0 != 0).cloned().collect()
}

/// Fold record `recno` into `table`, which the caller sizes to the MFT's
/// record count. A record whose number, or whose base record, lies outside
/// the table is damaged (an extension can name any 48-bit base) and is
/// dropped: growing the table to fit it could ask for terabytes.
pub fn merge(table: &mut [FileRec], recno: u64, p: Parsed) {
    let idx = if p.is_base { recno } else { p.base };
    let Some(idx) = usize::try_from(idx).ok().filter(|&i| i < table.len()) else { return };
    let f = &mut table[idx];
    if p.is_base {
        f.in_use = true;
        f.is_dir = p.is_dir;
        f.seq = p.seq;
    }
    if let Some(m) = p.mtime {
        f.mtime = m;
    }
    if let Some(a) = p.file_attrs {
        f.file_attrs = a;
    }
    if let Some((s, a)) = p.data {
        f.size = s;
        f.alloc += a;
    }
    if idx as u64 != BADCLUS_RECORD {
        f.alloc += p.extra_alloc;
    }
    f.sparse |= p.sparse;
    f.compressed |= p.compressed;
    f.names.extend(p.names);
}

/// The names to list for a file: long names first; DOS 8.3 aliases only when
/// there is nothing else.
pub fn visible_names(names: &[FileName]) -> Vec<&FileName> {
    let long: Vec<&FileName> = names.iter().filter(|n| n.namespace != NS_DOS).collect();
    if !long.is_empty() { long } else { names.iter().collect() }
}

/// Turn the merged record table into a tree. `root_name` is e.g. `C:\`.
pub fn build_tree(table: &[FileRec], root_name: &str, stats: ScanStats) -> Tree {
    let mut b = TreeBuilder::with_capacity(root_name, table.len());
    let mut dir_node = vec![NONE; table.len()];
    let mut pending: Vec<(u32, u64, u16)> = Vec::with_capacity(table.len());

    if let Some(r) = table.get(ROOT_RECORD as usize) {
        b.set_root_entry(Entry { alloc: r.alloc, mtime: r.mtime, ..Entry::dir() });
        dir_node[ROOT_RECORD as usize] = TreeBuilder::ROOT;
    }

    for (recno, f) in table.iter().enumerate() {
        if !f.in_use || recno as u64 == ROOT_RECORD || f.names.is_empty() {
            continue;
        }
        let mut fl = 0u8;
        if f.file_attrs & FILE_ATTRIBUTE_REPARSE != 0 {
            fl |= flags::REPARSE;
        }
        if f.sparse || f.file_attrs & FILE_ATTRIBUTE_SPARSE != 0 {
            fl |= flags::SPARSE;
        }
        if f.compressed || f.file_attrs & FILE_ATTRIBUTE_COMPRESSED != 0 {
            fl |= flags::COMPRESSED;
        }
        let entry = if f.is_dir {
            Entry { is_dir: true, size: 0, alloc: f.alloc, mtime: f.mtime, flags: fl }
        } else {
            Entry { is_dir: false, size: f.size, alloc: f.alloc, mtime: f.mtime, flags: fl }
        };
        let names = visible_names(&f.names);
        let linked = !f.is_dir && names.len() > 1;
        for (k, n) in names.into_iter().enumerate() {
            let mut e = entry;
            if k > 0 {
                // Extra hard link: listed, bytes counted only once.
                e.flags |= flags::LINK_DUP;
            }
            let idx = b.add(NONE, &n.name, e);
            if linked {
                b.add_link(recno as u64, idx);
            }
            if f.is_dir && k == 0 {
                dir_node[recno] = idx;
            }
            pending.push((idx, n.parent, n.parent_seq));
        }
    }
    for (idx, parent, pseq) in pending {
        let p = parent as usize;
        let ok = p < table.len() && table[p].in_use && table[p].is_dir && (pseq == 0 || table[p].seq == pseq);
        b.set_parent(idx, if ok { dir_node[p] } else { NONE });
    }
    b.finish(stats)
}

//! NTFS FILE record parsing on hand-built records (no volume access needed).

#![cfg(windows)]

use disktree::mft::{self, FileRec, NS_DOS, NS_WIN32, NS_WIN32_DOS, Run, apply_fixup, decode_runs, parse_record};
use disktree::model::{ScanStats, flags};

const RS: usize = 1024;

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

fn resident(ty: u32, value: &[u8]) -> Vec<u8> {
    let voff = 24;
    let len = align8(voff + value.len());
    let mut a = vec![0u8; len];
    a[0..4].copy_from_slice(&ty.to_le_bytes());
    a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    a[8] = 0;
    a[16..20].copy_from_slice(&(value.len() as u32).to_le_bytes());
    a[20..22].copy_from_slice(&(voff as u16).to_le_bytes());
    a[voff..voff + value.len()].copy_from_slice(value);
    a
}

#[allow(clippy::too_many_arguments)]
fn non_resident(ty: u32, name: &str, aflags: u16, start_vcn: u64, runs: &[u8], alloc: u64, size: u64, total_alloc: Option<u64>) -> Vec<u8> {
    let hdr = if total_alloc.is_some() { 72 } else { 64 };
    let name16: Vec<u16> = name.encode_utf16().collect();
    let name_off = hdr;
    let runs_off = align8(name_off + name16.len() * 2);
    let len = align8(runs_off + runs.len() + 1);
    let mut a = vec![0u8; len];
    a[0..4].copy_from_slice(&ty.to_le_bytes());
    a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    a[8] = 1;
    a[9] = name16.len() as u8;
    a[10..12].copy_from_slice(&(name_off as u16).to_le_bytes());
    a[12..14].copy_from_slice(&aflags.to_le_bytes());
    a[16..24].copy_from_slice(&start_vcn.to_le_bytes());
    a[32..34].copy_from_slice(&(runs_off as u16).to_le_bytes());
    a[40..48].copy_from_slice(&alloc.to_le_bytes());
    a[48..56].copy_from_slice(&size.to_le_bytes());
    a[56..64].copy_from_slice(&size.to_le_bytes());
    if let Some(t) = total_alloc {
        a[64..72].copy_from_slice(&t.to_le_bytes());
    }
    for (k, u) in name16.iter().enumerate() {
        a[name_off + 2 * k..name_off + 2 * k + 2].copy_from_slice(&u.to_le_bytes());
    }
    a[runs_off..runs_off + runs.len()].copy_from_slice(runs);
    a
}

fn std_info(mtime: u64, attrs: u32) -> Vec<u8> {
    let mut v = vec![0u8; 72];
    v[8..16].copy_from_slice(&mtime.to_le_bytes());
    v[32..36].copy_from_slice(&attrs.to_le_bytes());
    resident(mft::ATTR_STANDARD_INFORMATION, &v)
}

fn file_name(parent: u64, parent_seq: u16, ns: u8, name: &str) -> Vec<u8> {
    let n16: Vec<u16> = name.encode_utf16().collect();
    let mut v = vec![0u8; 66 + n16.len() * 2];
    let pref = parent | ((parent_seq as u64) << 48);
    v[0..8].copy_from_slice(&pref.to_le_bytes());
    v[64] = n16.len() as u8;
    v[65] = ns;
    for (k, u) in n16.iter().enumerate() {
        v[66 + 2 * k..68 + 2 * k].copy_from_slice(&u.to_le_bytes());
    }
    resident(mft::ATTR_FILE_NAME, &v)
}

/// Build a 1 KB FILE record and protect it with an update sequence, as on disk.
fn record(rflags: u16, seq: u16, base: u64, attrs: &[Vec<u8>]) -> Vec<u8> {
    let mut r = vec![0u8; RS];
    r[0..4].copy_from_slice(b"FILE");
    r[4..6].copy_from_slice(&48u16.to_le_bytes()); // USA offset
    r[6..8].copy_from_slice(&3u16.to_le_bytes()); // 1 + 2 sectors
    r[16..18].copy_from_slice(&seq.to_le_bytes());
    r[20..22].copy_from_slice(&56u16.to_le_bytes());
    r[22..24].copy_from_slice(&rflags.to_le_bytes());
    r[28..32].copy_from_slice(&(RS as u32).to_le_bytes());
    r[32..40].copy_from_slice(&base.to_le_bytes());
    let mut off = 56;
    for a in attrs {
        r[off..off + a.len()].copy_from_slice(a);
        off += a.len();
    }
    r[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    r[24..28].copy_from_slice(&((off + 8) as u32).to_le_bytes());
    // Update sequence: check value 0x0007, originals saved in the array.
    let usn = [0x07u8, 0x00];
    r[48..50].copy_from_slice(&usn);
    for i in 1..3 {
        let end = i * 512 - 2;
        let (o0, o1) = (r[end], r[end + 1]);
        r[48 + 2 * i] = o0;
        r[48 + 2 * i + 1] = o1;
        r[end] = usn[0];
        r[end + 1] = usn[1];
    }
    r
}

fn parsed(mut r: Vec<u8>) -> mft::Parsed {
    assert!(apply_fixup(&mut r));
    parse_record(&r, true).expect("record parses")
}

#[test]
fn fixup_restores_sector_tails_and_rejects_torn_records() {
    // Put recognisable bytes where the check value will go.
    let mut a = vec![0u8; 400];
    a[400 - 8..].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    let mut r = record(mft::REC_IN_USE, 1, 0, &[resident(0x99, &a)]);
    assert_eq!(&r[510..512], &[0x07, 0x00]);
    let saved = [r[50], r[51]];
    let mut torn = r.clone();
    assert!(apply_fixup(&mut r));
    assert_eq!([r[510], r[511]], saved);
    torn[1022] = 0x55; // second sector written by a different update
    assert!(!apply_fixup(&mut torn));
    let mut bad = vec![0u8; RS];
    assert!(!apply_fixup(&mut bad));
}

#[test]
fn data_runs_decode() {
    // 0x21: 1-byte length, 2-byte offset. Second run goes backwards (negative).
    let runs = [0x21, 0x10, 0x00, 0x01, 0x21, 0x08, 0x00, 0xFF, 0x01, 0x05, 0x00];
    assert_eq!(
        decode_runs(&runs),
        vec![
            Run { lcn: Some(0x100), clusters: 0x10 },
            Run { lcn: Some(0x100 - 0x100), clusters: 0x08 },
            Run { lcn: None, clusters: 5 }, // sparse
        ]
    );
    // Garbage stops cleanly.
    assert!(decode_runs(&[0x99]).is_empty());
}

#[test]
fn plain_file_with_resident_and_nonresident_data() {
    let small = parsed(record(
        mft::REC_IN_USE,
        3,
        0,
        &[std_info(1234, 0x20), file_name(5, 5, NS_WIN32_DOS, "tiny.txt"), resident(mft::ATTR_DATA, b"hello")],
    ));
    assert!(small.is_base && !small.is_dir);
    assert_eq!(small.data, Some((5, 0)), "resident data uses no clusters");
    assert_eq!(small.mtime, Some(1234));
    assert_eq!(small.names[0].name, "tiny.txt");
    assert_eq!(small.names[0].parent, 5);

    let big = parsed(record(
        mft::REC_IN_USE,
        1,
        0,
        &[
            std_info(1, 0),
            file_name(5, 5, NS_WIN32, "movie.mov"),
            file_name(5, 5, NS_DOS, "MOVIE~1.MOV"),
            non_resident(mft::ATTR_DATA, "", 0, 0, &[0x11, 0x03, 0x20], 3 * 4096, 10_000, None),
            non_resident(mft::ATTR_DATA, "Zone.Identifier", 0, 0, &[0x11, 0x01, 0x40], 4096, 26, None),
        ],
    ));
    assert_eq!(big.data, Some((10_000, 12_288)));
    assert_eq!(big.extra_alloc, 4096, "named stream counts toward size on disk");
    assert_eq!(big.names.len(), 2);
    assert_eq!(mft::visible_names(&big.names).len(), 1, "DOS alias hidden");
    assert_eq!(big.data_runs[0].1, vec![Run { lcn: Some(0x20), clusters: 3 }]);
}

#[test]
fn sparse_and_compressed_use_real_cluster_count() {
    let sparse = parsed(record(
        mft::REC_IN_USE,
        1,
        0,
        &[
            std_info(0, mft::FILE_ATTRIBUTE_SPARSE),
            file_name(5, 5, NS_WIN32, "sparse.vhdx"),
            // 1 GiB logical, 1 GiB "allocated" range, but only 8 KiB really on disk.
            non_resident(mft::ATTR_DATA, "", 0x8000, 0, &[0x11, 0x02, 0x10], 1 << 30, 1 << 30, Some(8192)),
        ],
    ));
    assert_eq!(sparse.data, Some((1 << 30, 8192)));
    assert!(sparse.sparse);

    let comp = parsed(record(
        mft::REC_IN_USE,
        1,
        0,
        &[
            std_info(0, mft::FILE_ATTRIBUTE_COMPRESSED),
            file_name(5, 5, NS_WIN32, "log.txt"),
            non_resident(mft::ATTR_DATA, "", 0x0001, 0, &[0x11, 0x10, 0x10], 65536, 60_000, Some(16384)),
        ],
    ));
    assert_eq!(comp.data, Some((60_000, 16384)));
    assert!(comp.compressed);
}

#[test]
fn badclus_volume_sized_stream_is_not_counted() {
    // Real volumes: $BadClus:$Bad claims the whole volume (here 1 TB) without the
    // sparse flag. Only the unnamed $DATA (empty) is real.
    let mut table = mft_table(400);
    let p = parsed(record(
        mft::REC_IN_USE,
        8,
        0,
        &[
            file_name(5, 5, NS_WIN32_DOS, "$BadClus"),
            resident(mft::ATTR_DATA, b""),
            non_resident(mft::ATTR_DATA, "$Bad", 0, 0, &[0x04, 0x00, 0x00, 0x00, 0x10], 1 << 40, 1 << 40, None),
        ],
    ));
    assert_eq!(p.extra_alloc, 1 << 40, "parser reports what the record says");
    mft::merge(&mut table, mft::BADCLUS_RECORD, p);
    assert_eq!(table[8].alloc, 0, "but it is not counted as used space");
}

#[test]
fn free_records_are_skipped() {
    let mut r = record(0, 1, 0, &[file_name(5, 5, NS_WIN32, "deleted.bin")]);
    assert!(apply_fixup(&mut r));
    assert!(parse_record(&r, false).is_none());
}

#[test]
fn extension_records_merge_into_their_base() {
    let mut table = mft_table(400);
    // Base record 40: has the first $DATA segment and one name.
    let base = parsed(record(
        mft::REC_IN_USE,
        2,
        0,
        &[
            std_info(9, 0),
            file_name(5, 5, NS_WIN32, "frag.bin"),
            non_resident(mft::ATTR_DATA, "", 0, 0, &[0x11, 0x04, 0x10], 8 * 4096, 30_000, None),
        ],
    ));
    // Extension record 41 (base = 40): a later $DATA segment and a second hard link.
    let ext = parsed(record(
        mft::REC_IN_USE,
        1,
        40,
        &[
            file_name(5, 5, NS_WIN32, "frag-link.bin"),
            non_resident(mft::ATTR_DATA, "", 0, 4, &[0x11, 0x04, 0x30], 0, 0, None),
        ],
    ));
    assert!(!ext.is_base);
    assert_eq!(ext.data, None, "only the first segment carries the size");
    // Extension seen first, as can happen with parallel parsing.
    mft::merge(&mut table, 41, ext);
    mft::merge(&mut table, 40, base);
    let f = &table[40];
    assert!(f.in_use);
    assert_eq!((f.size, f.alloc), (30_000, 32_768));
    assert_eq!(f.names.len(), 2);
    assert!(table.get(41).is_none_or(|f| !f.in_use), "extension records are not files of their own");
}

#[test]
fn extension_of_record_zero_is_not_a_base_record() {
    // An extension record of $MFT: base reference = record 0, sequence 1.
    // Masking before the zero test used to make this look like a base record,
    // so a fragmented MFT's later run list was never found.
    let raw = 0x0001_0000_0000_0000u64;
    let ext = parsed(record(
        mft::REC_IN_USE,
        1,
        raw,
        &[non_resident(mft::ATTR_DATA, "", 0, 64, &[0x11, 0x20, 0x40], 0, 0, None)],
    ));
    assert!(!ext.is_base, "a nonzero raw base reference is an extension");
    assert_eq!(ext.base, 0, "the masked record number is 0 ($MFT)");
    let segs = mft::mft_extension_segments(&ext);
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].0, 64);
    assert_eq!(segs[0].1, vec![Run { lcn: Some(0x40), clusters: 0x20 }]);

    // A real base record (raw reference 0) and an extension of another
    // record contribute nothing.
    let base = parsed(record(mft::REC_IN_USE, 1, 0, &[non_resident(mft::ATTR_DATA, "", 0, 0, &[0x11, 0x20, 0x40], 0x20 * 4096, 1000, None)]));
    assert!(base.is_base);
    assert!(mft::mft_extension_segments(&base).is_empty());
    let other = parsed(record(mft::REC_IN_USE, 1, 0x0003_0000_0000_0029, &[non_resident(mft::ATTR_DATA, "", 0, 64, &[0x11, 0x20, 0x40], 0, 0, None)]));
    assert!(!other.is_base);
    assert_eq!(other.base, 41);
    assert!(mft::mft_extension_segments(&other).is_empty());

    // Merged, the extension lands on record 0, not on a file of its own.
    let mut table = mft_table(400);
    mft::merge(&mut table, 300, ext);
    assert!(table.get(300).is_none_or(|f| !f.in_use));
}

/// A table sized to the MFT's record count, as the reader makes it.
fn mft_table(records: usize) -> Vec<FileRec> {
    std::iter::repeat_with(FileRec::default).take(records).collect()
}

#[test]
fn records_outside_the_table_are_dropped() {
    // A damaged extension record naming a base far past the end of the MFT
    // used to grow the table to that size (terabytes); it is dropped now,
    // and so is a record numbered past the end.
    let mut table = mft_table(64);
    let ext = parsed(record(mft::REC_IN_USE, 1, 0x0001_7FFF_FFFF_FFF0, &[file_name(5, 5, NS_WIN32, "x.bin")]));
    assert!(!ext.is_base);
    mft::merge(&mut table, 10, ext);
    let base = parsed(record(mft::REC_IN_USE, 1, 0, &[file_name(5, 5, NS_WIN32, "y.bin")]));
    mft::merge(&mut table, 64, base);
    assert_eq!(table.len(), 64, "the table never grows");
    assert!(table.iter().all(|f| !f.in_use && f.names.is_empty()));
}

#[test]
fn tree_from_records_links_parents_and_counts_links_once() {
    let mut table = mft_table(400);
    let dir = mft::REC_IN_USE | mft::REC_DIRECTORY;
    let recs: Vec<(u64, Vec<u8>)> = vec![
        // Root directory: record 5, its own parent.
        (5, record(dir, 5, 0, &[std_info(100, 0x16), file_name(5, 5, NS_WIN32_DOS, ".")])),
        // $MFT itself, listed under the root.
        (0, record(mft::REC_IN_USE, 1, 0, &[file_name(5, 5, NS_WIN32_DOS, "$MFT"), non_resident(mft::ATTR_DATA, "", 0, 0, &[0x11, 0x40, 0x10], 0x40 * 4096, 0x40 * 4096, None)])),
        // \Users (record 30) with an index allocation of 8 KB.
        (30, record(dir, 1, 0, &[std_info(200, 0x10), file_name(5, 5, NS_WIN32_DOS, "Users"), non_resident(0xA0, "$I30", 0, 0, &[0x11, 0x02, 0x50], 8192, 8192, None)])),
        // A file hard-linked into the root and into \Users.
        (31, record(mft::REC_IN_USE, 1, 0, &[std_info(300, 0x20), file_name(5, 5, NS_WIN32, "shared.dat"), file_name(30, 1, NS_WIN32, "shared.dat"), non_resident(mft::ATTR_DATA, "", 0, 0, &[0x11, 0x01, 0x60], 4096, 4000, None)])),
        // A junction: a directory reparse point with no children of its own.
        (32, record(dir, 1, 0, &[std_info(0, 0x410), file_name(30, 1, NS_WIN32_DOS, "Link")])),
        // Parent reference with a stale sequence number: orphan.
        (33, record(mft::REC_IN_USE, 1, 0, &[file_name(30, 9, NS_WIN32, "stale.tmp"), resident(mft::ATTR_DATA, b"x")])),
    ];
    for (n, r) in recs {
        let p = parsed(r);
        mft::merge(&mut table, n, p);
    }
    let t = mft::build_tree(&table, "Q:\\", ScanStats::default());
    let root = t.node(t.root);
    assert_eq!(t.path(t.root), "Q:\\");
    assert_eq!(root.t_size, 0x40 * 4096 + 4000 + 1);
    assert_eq!(root.t_alloc, 0x40 * 4096 + 8192 + 4096, "index blocks counted, link counted once");
    assert_eq!(t.stats.orphans, 1);

    let by_name = |n: &str| -> Vec<u32> { (0..t.nodes.len() as u32).filter(|&i| t.name(i) == n).collect() };
    let shared = by_name("shared.dat");
    assert_eq!(shared.len(), 2);
    let dups = shared.iter().filter(|&&i| t.node(i).has(flags::LINK_DUP)).count();
    assert_eq!(dups, 1);
    let users = by_name("Users")[0];
    assert_eq!(t.path(by_name("Link")[0]), "Q:\\Users\\Link");
    assert!(t.node(by_name("Link")[0]).has(flags::REPARSE));
    assert_eq!(t.node(users).t_files, 1);
    assert_eq!(t.node(users).t_mtime, 300);

    // Removing the counted name hands the bytes to the other one, which
    // stays listed as a largest file (MFT link groups are by record).
    let mut t2 = t.clone();
    let counted = *shared.iter().find(|&&i| !t.node(i).has(flags::LINK_DUP)).unwrap();
    let other = *shared.iter().find(|&&i| i != counted).unwrap();
    assert_eq!(t2.remove_item(counted).unwrap().promoted, 1);
    assert_eq!(t2.node(t2.root).t_alloc, root.t_alloc, "the data is still on disk");
    assert!(t2.largest_files(10, true).contains(&other));
}

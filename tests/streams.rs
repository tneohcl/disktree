//! Size on disk in the folder walk: alternate data streams, hard links,
//! sparse and compressed files, on a real NTFS scratch folder.
//!
//! The expected numbers come from Windows itself (`GetCompressedFileSizeW`
//! for the main stream) and from what the test wrote, never from the code
//! under test. If the scratch folder is not on NTFS the tests say so and
//! stop; they never report a pass they did not check.

#![cfg(windows)]

use disktree::model::{Tree, flags};
use disktree::scan::Progress;
use disktree::walk::{parse_stream_info, scan_walk, scan_walk_with, stream_alloc};
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::GetCompressedFileSizeW;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE};
use windows::core::PCWSTR;

const MIB: u64 = 1 << 20;

/// A scratch folder on NTFS, or `None` (with a note) when %TEMP% is not NTFS.
fn ntfs_scratch() -> Option<tempfile::TempDir> {
    let d = tempfile::tempdir().expect("temp dir");
    let root = format!("{}\\", &d.path().to_str().unwrap()[..2]);
    let fs = disktree::win::volume_info(&root).map(|v| v.fs).unwrap_or_default();
    if !fs.eq_ignore_ascii_case("NTFS") {
        eprintln!("SKIPPED: scratch folder {} is on {fs:?}, not NTFS", d.path().display());
        return None;
    }
    Some(d)
}

fn wide(p: &Path) -> Vec<u16> {
    p.to_str().unwrap().encode_utf16().chain([0]).collect()
}

/// Windows' own figure for the main stream's allocation.
fn compressed_size(p: &Path) -> u64 {
    let w = wide(p);
    let mut hi = 0u32;
    let lo = unsafe { GetCompressedFileSizeW(PCWSTR(w.as_ptr()), Some(&mut hi)) };
    assert_ne!(lo, u32::MAX, "GetCompressedFileSizeW failed for {}", p.display());
    ((hi as u64) << 32) | lo as u64
}

fn node_by_name(t: &Tree, name: &str) -> u32 {
    (0..t.nodes.len() as u32).find(|&n| t.name(n) == name).unwrap_or_else(|| panic!("{name} not in tree"))
}

#[test]
fn stream_info_parser() {
    // Two FILE_STREAM_INFO records: "::$DATA" (alloc 16) and ":ads:$DATA" (alloc 1 MiB).
    fn rec(name: &str, size: u64, alloc: u64, last: bool) -> Vec<u8> {
        let n: Vec<u8> = name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let len = (24 + n.len()).div_ceil(8) * 8;
        let mut r = vec![0u8; len];
        r[0..4].copy_from_slice(&(if last { 0 } else { len as u32 }).to_le_bytes());
        r[4..8].copy_from_slice(&(n.len() as u32).to_le_bytes());
        r[8..16].copy_from_slice(&size.to_le_bytes());
        r[16..24].copy_from_slice(&alloc.to_le_bytes());
        r[24..24 + n.len()].copy_from_slice(&n);
        r
    }
    let mut buf = rec("::$DATA", 10, 16, false);
    buf.extend(rec(":ads:$DATA", MIB, MIB, false));
    buf.extend(rec(":b:$DATA", 5, 8, true));
    let s = parse_stream_info(&buf);
    assert_eq!((s.main, s.named, s.named_count), (16, MIB + 8, 2));
    assert_eq!(s.total(), 16 + MIB + 8);
}

#[test]
fn alternate_stream_is_counted_once_with_a_hard_link() {
    let Some(d) = ntfs_scratch() else { return };
    let dir = d.path().join("ads");
    fs::create_dir(&dir).unwrap();
    let f = dir.join("small.txt");
    fs::write(&f, b"0123456789").unwrap(); // 10-byte main stream
    // A 1 MiB alternate stream of incompressible-looking bytes (non-resident).
    let ads: Vec<u8> = (0..MIB as usize).map(|i| ((i * 2654435761usize) >> 13) as u8).collect();
    fs::write(format!("{}:extra", f.display()), &ads).expect("could not write an alternate data stream");
    fs::hard_link(&f, dir.join("small-link.txt")).expect("could not make a hard link");

    let main = compressed_size(&f);
    assert!(main < 4096, "10-byte main stream should be tiny on disk, got {main}");
    let sa = stream_alloc(f.to_str().unwrap()).expect("stream query");
    assert_eq!(sa.named_count, 1);
    assert!(sa.named >= MIB && sa.named < MIB + 64 * 1024, "ADS allocation {}", sa.named);

    let t = scan_walk(d.path().to_str().unwrap(), &Progress::default()).unwrap();
    assert_eq!(t.stats.stream_errors, 0);
    let folder = t.node(node_by_name(&t, "ads"));
    // Counted once: the second link adds nothing.
    assert_eq!(folder.t_files, 2);
    assert_eq!(folder.t_alloc, sa.total(), "folder on-disk = one copy of all streams");
    assert!(folder.t_alloc >= MIB, "ADS missing from the walk: {}", folder.t_alloc);
    // Logical size stays the main stream's length.
    assert_eq!(folder.t_size, 10);
    let dups = t.children(node_by_name(&t, "ads")).iter().filter(|&&c| t.node(c).has(flags::LINK_DUP)).count();
    assert_eq!(dups, 1);

    // The quick walk skips the query and so misses the stream (documented).
    let q = scan_walk_with(d.path().to_str().unwrap(), &Progress::default(), false).unwrap();
    assert!(q.node(node_by_name(&q, "ads")).t_alloc < MIB);
}

#[test]
fn folder_alternate_stream_is_counted() {
    let Some(d) = ntfs_scratch() else { return };
    let dir = d.path().join("tagged");
    fs::create_dir(&dir).unwrap();
    let ads: Vec<u8> = (0..(256 * 1024usize)).map(|i| ((i * 40503) >> 7) as u8).collect();
    fs::write(format!("{}:note", dir.display()), &ads).expect("could not write a folder stream");
    let t = scan_walk(d.path().to_str().unwrap(), &Progress::default()).unwrap();
    let n = t.node(node_by_name(&t, "tagged"));
    assert!(n.t_alloc >= 256 * 1024, "folder stream missing: {}", n.t_alloc);
}

fn fsctl(file: &fs::File, code: u32, input: Option<&[u8]>) {
    let h = HANDLE(file.as_raw_handle());
    let mut ret = 0u32;
    let (ptr, len) = match input {
        Some(b) => (Some(b.as_ptr() as *const _), b.len() as u32),
        None => (None, 0),
    };
    unsafe { DeviceIoControl(h, code, ptr, len, None, 0, Some(&mut ret), None) }.expect("FSCTL failed");
}

#[test]
fn sparse_file_counts_allocated_clusters_only() {
    let Some(d) = ntfs_scratch() else { return };
    let p = d.path().join("sparse.bin");
    {
        let f = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p).unwrap();
        fsctl(&f, FSCTL_SET_SPARSE, None);
        f.set_len(64 * MIB).unwrap();
        use std::io::{Seek, SeekFrom, Write};
        let mut f = f;
        f.seek(SeekFrom::Start(64 * MIB - 4096)).unwrap();
        f.write_all(&[7u8; 4096]).unwrap();
    }
    let want = compressed_size(&p);
    assert!(want < MIB, "Windows says the sparse file uses {want} bytes");
    let t = scan_walk(d.path().to_str().unwrap(), &Progress::default()).unwrap();
    let n = t.node(node_by_name(&t, "sparse.bin"));
    assert_eq!(n.size, 64 * MIB);
    assert_eq!(n.alloc, want, "walk on-disk should match GetCompressedFileSizeW");
    assert!(n.has(flags::SPARSE));
}

#[test]
fn compressed_file_counts_compressed_clusters() {
    let Some(d) = ntfs_scratch() else { return };
    let p = d.path().join("packed.bin");
    {
        let f = fs::OpenOptions::new().read(true).write(true).create_new(true).custom_flags(0).open(&p).unwrap();
        fsctl(&f, FSCTL_SET_COMPRESSION, Some(&1u16.to_le_bytes())); // COMPRESSION_FORMAT_DEFAULT
        use std::io::Write;
        let mut f = f;
        f.write_all(&vec![0u8; 4 * MIB as usize]).unwrap();
        f.sync_all().unwrap();
    }
    let want = compressed_size(&p);
    assert!(want < 4 * MIB, "Windows says the compressed file uses {want} bytes");
    let t = scan_walk(d.path().to_str().unwrap(), &Progress::default()).unwrap();
    let n = t.node(node_by_name(&t, "packed.bin"));
    assert_eq!(n.size, 4 * MIB);
    assert_eq!(n.alloc, want, "walk on-disk should match GetCompressedFileSizeW");
    assert!(n.has(flags::COMPRESSED));
}

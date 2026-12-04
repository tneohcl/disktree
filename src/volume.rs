//! Read the NTFS master file table straight from the volume (needs admin).
//!
//! 1. Open `\\.\C:` read-only and ask NTFS for its geometry
//!    (`FSCTL_GET_NTFS_VOLUME_DATA`).
//! 2. Read record 0 (`$MFT` itself) and decode where the MFT lives on disk.
//! 3. Stream those extents in large sequential reads; worker threads fix up
//!    and parse the records while the next chunk is read.
//! 4. Merge base and extension records and link names to parents.
//!
//! Nothing is ever written: the volume is opened with `GENERIC_READ` only.

use crate::mft::{self, FileRec, Run};
use crate::model::{ScanMode, ScanStats, Tree};
use crate::scan::Progress;
use crate::win::{Handle, wide};
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING, ReadFile,
};
use windows::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};
use windows::core::PCWSTR;

/// Size of one sequential read.
const CHUNK: usize = 16 << 20;

#[derive(Clone, Copy, Debug)]
pub struct NtfsGeometry {
    pub bytes_per_sector: u64,
    pub bytes_per_cluster: u64,
    pub record_size: u64,
    pub mft_start_lcn: u64,
    pub mft_valid_len: u64,
    pub total_clusters: u64,
    pub free_clusters: u64,
}

fn open_volume(letter: char) -> Result<Handle, String> {
    let path = wide(&format!("\\\\.\\{}:", letter));
    let h = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN,
            None,
        )
    }
    .map_err(|e| format!("cannot open volume {letter}: ({e})"))?;
    Ok(Handle(h))
}

fn geometry(h: &Handle) -> Result<NtfsGeometry, String> {
    let mut vd = NTFS_VOLUME_DATA_BUFFER::default();
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some(&mut vd as *mut _ as *mut _),
            std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            Some(&mut ret),
            None,
        )
    }
    .map_err(|e| format!("not an NTFS volume ({e})"))?;
    Ok(NtfsGeometry {
        bytes_per_sector: vd.BytesPerSector as u64,
        bytes_per_cluster: vd.BytesPerCluster as u64,
        record_size: vd.BytesPerFileRecordSegment as u64,
        mft_start_lcn: vd.MftStartLcn as u64,
        mft_valid_len: vd.MftValidDataLength as u64,
        total_clusters: vd.TotalClusters as u64,
        free_clusters: vd.FreeClusters as u64,
    })
}

/// Read `buf.len()` bytes at byte `offset` of the volume.
fn read_at(h: &Handle, offset: u64, buf: &mut [u8]) -> Result<(), String> {
    let mut done = 0usize;
    while done < buf.len() {
        let pos = offset + done as u64;
        let mut ov = OVERLAPPED::default();
        ov.Anonymous.Anonymous.Offset = pos as u32;
        ov.Anonymous.Anonymous.OffsetHigh = (pos >> 32) as u32;
        let mut got = 0u32;
        let want = (buf.len() - done).min(64 << 20);
        unsafe { ReadFile(h.0, Some(&mut buf[done..done + want]), Some(&mut got), Some(&mut ov)) }
            .map_err(|e| format!("read failed at {pos}: {e}"))?;
        if got == 0 {
            return Err(format!("short read at {pos}"));
        }
        done += got as usize;
    }
    Ok(())
}

fn round_up(v: u64, m: u64) -> u64 {
    v.div_ceil(m) * m
}

/// Where the `$MFT` stream lives: its runs in VCN order.
fn mft_extents(h: &Handle, g: &NtfsGeometry) -> Result<Vec<Run>, String> {
    let unit = g.bytes_per_cluster.max(g.bytes_per_sector);
    let rec0_len = round_up(g.record_size, unit);
    let mut buf = vec![0u8; rec0_len as usize];
    read_at(h, g.mft_start_lcn * g.bytes_per_cluster, &mut buf)?;
    let rec = &mut buf[..g.record_size as usize];
    if !mft::apply_fixup(rec) {
        return Err("MFT record 0 is damaged".into());
    }
    let p = mft::parse_record(rec, true).ok_or("MFT record 0 unreadable")?;
    let mut segments = p.data_runs;
    let need = g.mft_valid_len.div_ceil(g.bytes_per_cluster);
    let have = |segs: &Vec<(u64, Vec<Run>)>| segs.iter().flat_map(|s| s.1.iter()).map(|r| r.clusters).sum::<u64>();

    // A very fragmented MFT keeps more of its run list in extension records;
    // those sit near the start of the MFT, inside the extents we already know.
    if have(&segments) < need {
        let first: Vec<Run> = segments.iter().filter(|s| s.0 == 0).flat_map(|s| s.1.clone()).collect();
        let mut readable = 0u64;
        for r in &first {
            readable += r.clusters;
        }
        let max_rec = (readable * g.bytes_per_cluster / g.record_size).min(4096);
        let mut rb = vec![0u8; g.record_size as usize];
        for n in 1..max_rec {
            if let Some(off) = stream_to_volume(&first, n * g.record_size, g.bytes_per_cluster) {
                // Records are sector aligned; read the enclosing cluster.
                let base = off / unit * unit;
                let mut cb = vec![0u8; round_up(off - base + g.record_size, unit) as usize];
                if read_at(h, base, &mut cb).is_err() {
                    continue;
                }
                rb.copy_from_slice(&cb[(off - base) as usize..(off - base + g.record_size) as usize]);
                if !mft::apply_fixup(&mut rb) {
                    continue;
                }
                if let Some(px) = mft::parse_record(&rb, true) {
                    if !px.is_base && px.base == 0 {
                        segments.extend(px.data_runs.into_iter().filter(|s| s.0 != 0));
                    }
                }
            }
        }
    }
    segments.sort_by_key(|s| s.0);
    segments.dedup_by_key(|s| s.0);
    let runs: Vec<Run> = segments.into_iter().flat_map(|s| s.1).collect();
    if have(&vec![(0, runs.clone())]) < need {
        return Err("could not locate the whole MFT".into());
    }
    Ok(runs)
}

/// Map a byte offset in a stream to a byte offset on the volume.
fn stream_to_volume(runs: &[Run], off: u64, bpc: u64) -> Option<u64> {
    let mut vcn_start = 0u64;
    let vcn = off / bpc;
    for r in runs {
        if vcn < vcn_start + r.clusters {
            return r.lcn.map(|l| (l + vcn - vcn_start) * bpc + off % bpc);
        }
        vcn_start += r.clusters;
    }
    None
}

/// Scan a whole NTFS drive through its MFT. `root` is like `C:\`.
pub fn scan_mft(root: &str, progress: &Progress) -> Result<Tree, String> {
    let letter = root.chars().next().ok_or("empty drive")?.to_ascii_uppercase();
    let h = open_volume(letter)?;
    let g = geometry(&h)?;
    if g.record_size == 0 || g.bytes_per_cluster == 0 || g.record_size > 65536 {
        return Err("unexpected NTFS geometry".into());
    }
    let runs = mft_extents(&h, &g)?;
    let rs = g.record_size as usize;
    let total_records = (g.mft_valid_len / g.record_size) as usize;
    progress.total.store(total_records as u64, Ordering::Relaxed);

    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 16);
    let (chunk_tx, chunk_rx) = crossbeam_channel::bounded::<(u64, Vec<u8>)>(workers * 2);
    let (out_tx, out_rx) = crossbeam_channel::bounded::<Vec<(u64, mft::Parsed)>>(workers * 2);
    let bpc = g.bytes_per_cluster;
    let valid = g.mft_valid_len;

    let table = std::thread::scope(|s| -> Result<Vec<FileRec>, String> {
        // Reader: stream the MFT extents into CHUNK-sized buffers.
        let runs = &runs;
        let h = &h;
        let reader = s.spawn(move || -> Result<(), String> {
            let chunk_clusters = (CHUNK as u64 / bpc).max(1);
            let mut stream_pos = 0u64; // bytes of the $MFT stream already handed out
            let mut buf: Vec<u8> = Vec::with_capacity((chunk_clusters * bpc) as usize);
            let mut buf_start = 0u64;
            for r in runs {
                let mut left = r.clusters;
                let mut lcn = r.lcn;
                while left > 0 && stream_pos < valid {
                    if progress.cancel.load(Ordering::Relaxed) {
                        return Err("cancelled".into());
                    }
                    let room = chunk_clusters - (buf.len() as u64 / bpc);
                    let n = left.min(room);
                    let len = (n * bpc) as usize;
                    let at = buf.len();
                    buf.resize(at + len, 0);
                    if let Some(l) = lcn {
                        read_at(h, l * bpc, &mut buf[at..])?;
                        lcn = Some(l + n);
                    }
                    stream_pos += n * bpc;
                    left -= n;
                    if buf.len() as u64 >= chunk_clusters * bpc || stream_pos >= valid {
                        let full = std::mem::replace(&mut buf, Vec::with_capacity((chunk_clusters * bpc) as usize));
                        let first_rec = buf_start / rs as u64;
                        buf_start = stream_pos;
                        if chunk_tx.send((first_rec, full)).is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            if !buf.is_empty() {
                let _ = chunk_tx.send((buf_start / rs as u64, buf));
            }
            drop(chunk_tx);
            Ok(())
        });

        // Parsers.
        for _ in 0..workers {
            let rx = chunk_rx.clone();
            let tx = out_tx.clone();
            s.spawn(move || {
                for (first, mut data) in rx.iter() {
                    let mut out = Vec::with_capacity(data.len() / rs);
                    for (k, rec) in data.chunks_exact_mut(rs).enumerate() {
                        let recno = first + k as u64;
                        if recno * rs as u64 >= valid {
                            break;
                        }
                        if !mft::apply_fixup(rec) {
                            continue;
                        }
                        if let Some(p) = mft::parse_record(rec, false) {
                            out.push((recno, p));
                        }
                    }
                    progress.files.fetch_add((data.len() / rs) as u64, Ordering::Relaxed);
                    if tx.send(out).is_err() {
                        return;
                    }
                }
            });
        }
        drop(chunk_rx);
        drop(out_tx);

        let mut table: Vec<FileRec> = Vec::with_capacity(total_records);
        table.resize_with(total_records, FileRec::default);
        for batch in out_rx.iter() {
            for (recno, p) in batch {
                mft::merge(&mut table, recno, p);
            }
        }
        reader.join().map_err(|_| "reader thread panicked".to_string())??;
        Ok(table)
    })?;

    if progress.cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    progress.set_phase("building tree");
    let stats = ScanStats { mode: ScanMode::Mft, ..Default::default() };
    Ok(mft::build_tree(&table, &format!("{letter}:\\"), stats))
}

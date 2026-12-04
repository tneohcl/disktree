# disktree

A fast, **read-only** disk space analyser for Windows, written in Rust.
Point it at a drive and see within seconds what takes up the space.

- **Folder tree:** sortable by name, size, size on disk, file count and last modified, with "% of parent" bars.
- **Treemap:** squarified, coloured by kind of file (video, images, AI models, archives, programs, ...).
  Click a tile to select it, double-click to zoom in, use the breadcrumb or **Up** to zoom out.
- **Largest files** and **By file type** lists.
- **Show in Explorer** and **Copy path** on every item: right-click it, or press Ctrl+C for the selection.

disktree never deletes, moves or changes anything.

## Speed: two scanners

| | When | How |
|---|---|---|
| **MFT reader** | elevated, NTFS drive root | Opens `\\.\C:` read-only, finds `$MFT` from record 0, streams it in 16 MB sequential reads, and parses FILE records on all cores. No directory walk. |
| **Directory walk** | not elevated, a sub-folder, or not NTFS | Parallel (rayon) enumeration with `GetFileInformationByHandleEx(FileIdBothDirectoryInfo)` in 256 KB batches. This is the same batched listing as `FindFirstFileEx` + `FIND_FIRST_EX_LARGE_FETCH`, but each entry also carries its size on disk and file ID. |

The **Restart as administrator** button relaunches disktree elevated. Windows shows its UAC prompt and you decide.
Without admin rights a full-drive scan still works. Space it cannot see (system folders, `$MFT`, shadow copies)
is shown as one `[not scanned: system & unreadable]` item, so the total still matches the drive.

## How sizes are counted

- **Size** is the main data stream's logical length.
- **Size on disk** is the clusters actually allocated. It includes:
  - alternate data streams;
  - directory index blocks (MFT mode);
  - the real cluster count of sparse and NTFS-compressed files.

  Small files stored inside their MFT record use 0 bytes on disk.
- **Hard links** are listed under every name, but their bytes are counted once.
  - MFT mode counts the file's first name.
  - The walk counts the first name met breadth-first. It spots repeats by file ID.

  The other names are marked "hard link, counted elsewhere".
- **Junctions, symlinks and mount points** are listed (↪) but never entered, so nothing is counted twice and loops are impossible.
- **NTFS metadata** (`$MFT`, `$LogFile`, `$Secure`, ...) appears under the root in MFT mode, as part of the used space.

## Build and run

```powershell
cargo build --release
.\target\release\disktree.exe C:          # window, scans C: at start
.\target\release\disktree-cli.exe C:      # console summary
.\target\release\disktree-cli.exe D:\_DEV --walk --top 20
```

Needs the Rust MSVC toolchain (VS Build Tools with the C++ workload). The binaries have no runtime dependencies.

## Tests

```powershell
cargo test --release
```

| File | What it covers |
|---|---|
| `tests/aggregate.rs` | Totals rolled up to every ancestor, directory index bytes, sort order, orphans and parent cycles, per-extension summary, largest files, paths, formatting. |
| `tests/links.rs` | Hard links counted once (builder and real walk on a scratch folder). Junctions and directory symlinks are listed but not followed, including a junction loop. Known sizes and counts. |
| `tests/treemap.rs` | Squarify against the paper's example. Areas are proportional, everything stays in bounds with no overlaps, aspect ratios stay reasonable, zero values are handled. In nested layouts children stay inside their parents. Also hit testing and the tile cap. |
| `tests/mft.rs` | Hand-built FILE records: update-sequence fix-up and torn records, data-run decoding (negative and sparse runs), resident and non-resident data, named streams, sparse and compressed sizes, free records. Also extension records merged into their base, and the tree built from records (links, junction, stale parent → orphan). |

`verify.ps1` compares real scans of C:, D: and E: with the used space Windows reports. Run it elevated. It only reads.

## Layout

```
src/model.rs     arena tree, TreeBuilder, aggregation, summaries
src/treemap.rs   squarified layout, nested layout, hit testing
src/mft.rs       FILE record parsing (pure), record merge, tree build
src/volume.rs    raw $MFT reader (Windows I/O)
src/walk.rs      parallel directory enumeration
src/scan.rs      picks the scanner, progress, "not scanned" filler
src/win.rs       elevation, drives, volume info, Explorer, time
src/ui/          egui window (app.rs) and colours
src/bin/disktree-cli.rs
```

## Not in v1

- Network and USB drives.
- Delete. If it is added later it will send items to the Recycle Bin, and only after you confirm.

# disktree

A fast disk space analyser for Windows, written in Rust, with a Linux build too (see [Linux](#linux)). Scanning only reads.
Point it at a drive and see within seconds what takes up the space.

![disktree, dark appearance: folder tree, largest files and treemap of a made-up 4 TB drive](docs/screenshots/dark.png)

| Light appearance | Search |
|---|---|
| ![disktree, light appearance](docs/screenshots/light.png) | ![disktree, searching for video files over 5 GB](docs/screenshots/search.png) |

The screenshots show a made-up drive (`examples/demo_scan.rs`), not a real one.

**Download** from [Releases](https://github.com/tneohcl/disktree/releases):

- **Windows:** `disktree-<version>-setup.exe` installs it with a Start menu entry and an uninstaller (Settings > Apps), for your user only, with no admin rights needed; or take `disktree.exe`, one file that runs without installing. Windows 10 or 11, 64-bit.
- **Linux:** `disktree-<version>-linux-x86_64.tar.gz`; unpack it and run `./disktree`. It needs 64-bit x86 with glibc 2.30 or newer (most distributions from about 2020 on). To build it yourself, see [Linux](#linux).

- **Start screen:** one card per drive (local, then network) with how full it is; click one to scan. While the first scan runs, a progress card shows the phase, the count so far and a Stop button.
- **Look:** Windows' own Segoe UI font and Segoe Fluent icons (folder and file icons, chevron expanders), loaded from `C:\Windows\Fonts`; nothing is bundled. If the fonts are missing, egui's font and plain-text markers are used. Light or dark follows Windows' app mode (Settings > Personalisation > Colours), also while the window is open; both palettes keep text at 4.5:1 contrast or better. Scan options (walk folders, quick walk) are in the gear menu.
- **Folder tree:** sortable by name, size, size on disk, file count and last modified, with "% of parent" bars.
- **Treemap:** squarified, grouped by folder. Folders are neutral frames with a title strip, and gaps between groups get narrower with depth.
  Files have flat, muted colours by kind (video, images, AI models, archives, programs, ...), with a legend.
  Items too small to draw are combined into hatched "smaller items" blocks. These exist only on screen and add up to the folder's total.
  Hover brightens a tile and outlines its folder; the selection has a cyan outline.
  Click a tile to select it, double-click to zoom in, use the breadcrumb or **Up** to zoom out.
- **Largest files** and **By file type** lists. Click a file type to list its files on the Search tab.
- **Search** (side pane, Ctrl+F): find files by name, path, size, date or type across the whole scan, largest first, with their count and total on disk. Click a result to show it in the tree and the map. Results follow deletes and rescans. Syntax (all terms must match, case ignored):

  | Term | Finds |
  |---|---|
  | `*.mov`, `render`, `shot_??.exr` | name (a plain word matches anywhere in the name) |
  | `*.mov;*.mp4` | either pattern |
  | `\cache\` | anywhere in the full path (`/` works too) |
  | `>1GB`, `<500MB`, `>=1GB` | size on disk (KB = 1024 bytes, like Explorer); `>` is strictly larger, `>=` includes the size. A hard link's second name counts at its full size |
  | `after:2025-06-01`, `before:2024-01-01` | modified on or after / before that day (local time) |
  | `type:video`, `type:video;audio` | a kind from the legend; `;` inside one term means either |
  | `type:folder` | folders instead of files; a folder inside another found folder is not counted twice |
  | `is:unreadable` | folders that could not be read (no permission); also the "N folders unreadable" link in the status bar |

  Terms are combined with AND: `>20GB >1GB` finds files over 20 GB.

- **Save as CSV:** the toolbar button saves every file and folder of the scan; the one on the Search tab saves just the results. Columns: Path, Type, Size, On disk (bytes), Files, Folders, Modified (local). UTF-8 with a byte-order mark, so Excel shows non-English names. The text is made on the window's thread (C:, 886k rows: 0.7 s) and the file is written on a worker, so a slow share does not hold up the window.
- **Saved scans:** Options > Save this scan... keeps the scan in a `.dtree` file; Open a saved scan... (or `disktree.exe file.dtree`) shows it again without scanning, for example after an hour-long share scan. The status bar says it is a saved scan and from when; F5 scans that place again. Deletes from a saved scan are checked against the disk like any other, so an item that changed since is refused. A damaged file is refused with a message.
- **Stop:** a folder walk (local or a share) keeps what it read so far; folders it did not reach are marked unreadable (`is:unreadable` lists them) and the status bar says the results are partial. If a slow drive keeps the scanner busy, the window lets go of it after 2 seconds and keeps the last scan.
- **Remembers its layout and settings:** window place and size (or maximized), the map and side-pane shares, the sort column and order, the map's Size / On disk choice, the side tab, the last search (run again on the next scan) and the two walk options are kept in `%APPDATA%\disktree\layout.txt` (plain text; delete it to start fresh). A window saved on a monitor that is no longer there opens at the default place.
- **Explorer's right-click menu (optional):** Options (gear) > "Scan with disktree" in the right-click menu adds the entry for folders, drives and the empty space inside a folder; untick to remove it. It is written for your user account only (`HKEY_CURRENT_USER\Software\Classes\Directory\shell`, `Directory\Background\shell` and `Drive\shell`, key `disktree`), so it needs no admin rights, and it starts the exe you ticked it from. On Windows 11 it is under "Show more options" (Shift+F10).
- **Drive picker:** local and mapped network drives, each with its label, the share it points at, how full it is and the free space. You can also type a folder or a `\server\share` path.
- **Right-click** opens the Windows Explorer menu for the item (Open with, Send to, Properties, ...), plus "open file location" (Explorer at the item's folder, with the item selected, like Ctrl+E), "show in treemap", "copy path" and, on a folder, "scan this folder again" (as Ctrl+F5). For anything disktree itself would refuse to delete (the scanned root, system files, placeholders, or while a scan or delete runs), the menu has no Delete, Cut or Rename. After a Windows command, an item leaves the tree only if the command was Delete and Windows then reports it not found; after a rename or move, or if the path can't be checked (access denied, a share that dropped), the status bar asks for F5 instead.
- **Delete:** <kbd>Delete</kbd> moves the selection to the Recycle Bin and <kbd>Shift</kbd>+<kbd>Delete</kbd> deletes it permanently, each after a confirmation dialog. Network drives have no Recycle Bin, so deletes there are always permanent, and the dialog says so. The scanned root, Windows system files and "not scanned" placeholders cannot be deleted. Deleted items leave the tree and the totals at once. If the deleted name was the counted link of a hard-linked file with other names in the scan, another name takes over its bytes (the data is still on disk). No new scan starts until a delete finishes.

### Keyboard

| Key | Does |
|---|---|
| Up / Down, Page Up / Page Down, Home / End | Move through the folder tree; after a click in Largest files or Search results, through that list |
| Right | Expand a folder, then step into it |
| Left | Collapse a folder, then go to its parent |
| Space | Expand or collapse |
| Enter | Zoom the treemap into the folder (a file: its folder) |
| Backspace, Alt+Up | Zoom the treemap out one level |
| Delete / Shift+Delete | Recycle Bin / permanent, after confirming |
| Ctrl+click (tree, Largest files, Search) | Mark or unmark items; Delete / Shift+Delete then asks once for all of them, Esc unmarks. They are deleted one after another, each checked again just before (protected or changed items are skipped and named); the batch stops at the first error or a cancelled Windows dialog |
| Shift+F10 | Windows menu for the selection |
| Ctrl+C / Ctrl+E | Copy path / show in Explorer |
| Ctrl+F | Search |
| Ctrl+L | Edit the path box |
| F5 | Scan again, keeping open folders and the selection where they still exist |
| Ctrl+F5 | Scan only the selected folder (a file: its folder) again, with a directory walk, and put what it finds in place of its old contents. The rest of the scan is kept as it was, and the window keeps open folders and the selection. Hard links between the folder and the rest are matched by file ID, so they still count once; only a link made since the scan to a file outside the folder, or one into a folder the scan could not read, counts twice until F5. After an MFT scan, folders keep the index size the MFT gave them by path, so a folder renamed since loses its few KB of index blocks until F5. If the folder itself can't be read to the end it keeps its old contents; folders inside it that can't be read are marked unreadable, as in a scan. Stop leaves the tree unchanged. On the scanned drive or folder itself (or a file directly in it), Ctrl+F5 is F5 |

Windows sends Shift+Delete and Ctrl+C to the app as "cut" and "copy" commands, not as keys; disktree handles both forms.

## Speed: two scanners

| | When | How |
|---|---|---|
| **MFT reader** | elevated, NTFS drive root | Opens `\\.\C:` read-only, finds `$MFT` from record 0, streams it in 16 MB sequential reads, and parses FILE records on all cores. No directory walk. |
| **Directory walk** | not elevated, a sub-folder, or not NTFS | Parallel enumeration (at most 8 threads) with `GetFileInformationByHandleEx(FileIdBothDirectoryInfo)` in 256 KB batches. This is the same batched listing as `FindFirstFileEx` + `FIND_FIRST_EX_LARGE_FETCH`, but each entry also carries its size on disk and file ID. Each file is then opened for attributes only and asked for its streams (`FileStreamInfo`), so size on disk includes alternate data streams. **Quick walk** (`--quick`) skips that step. |

Cost of the per-file stream query, measured on this PC (release build, directory walk):

| Drive | Quick walk | With streams | Found |
|---|---|---|---|
| C: (NVMe, 728k files) | 2.9–3.1 s | 10.4–10.9 s | +51 MB |
| E: (SSD, 569k files) | 3.3 s | 11.1 s | +2 MB |
| D: (HDD, 183k files) | 0.5 s | 67 s cold, 1.7 s warm | +6 MB |

If a stream query fails, the folder listing's figure is kept, and the status bar shows "N items: streams unreadable". The MFT reader counts streams at no extra cost.

The **Run as administrator** button relaunches disktree elevated with the same target. Windows shows its UAC prompt and you decide; if you decline, the window keeps running. To go back, click the **Administrator** badge and choose **Restart without administrator rights**: Explorer starts a normal copy with the same target (an elevated program cannot drop its own rights), and the admin window closes.
Without admin rights a full-drive scan still works (C: 9 s instead of 0.9 s, E: 2.7 s instead of 1.1 s on this PC). Space it cannot see is shown as one `[not scanned: system & unreadable]` item, so the total still matches the drive (C: 26 GB or 12 % of used space, E: 35 GB or 3 %). A bar under the toolbar says how much that is, what it usually holds (restore points and shadow copies in System Volume Information, the NTFS file table, other users' folders) and offers **Run as administrator** and **Show N unreadable folders** (a search for `is:unreadable`). Hovering the item explains it too. The bar can be closed until the next scan.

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
- **Junctions, symlinks and mount points** are listed ("link, not followed") but never entered, so nothing is counted twice and loops are impossible.
- **NTFS metadata** (`$MFT`, `$LogFile`, `$Secure`, ...) appears under the root in MFT mode, as part of the used space.

## Build and run

```powershell
cargo build --release
.\target\release\disktree.exe C:          # window, scans C: at start
.\target\release\disktree-cli.exe C:      # console summary
.\target\release\disktree-cli.exe D:\Projects --walk --top 20
.\target\release\disktree-cli.exe C: --quick       # walk without stream queries
.\target\release\disktree-cli.exe H: --find "*.mov >10GB"            # search, largest first
.\target\release\disktree-cli.exe H: --csv H.csv                       # every file and folder as CSV
.\target\release\disktree-cli.exe H: --find "type:video" --csv v.csv   # only the matches
```

Needs the Rust MSVC toolchain (VS Build Tools with the C++ workload). The binaries have no runtime dependencies.

`release.ps1` builds the exes for a GitHub release into `target\dist`. Rust embeds source paths, which include your user folder; the script rewrites them to neutral names and stops if any local path is left.

`packaging\windows\build-installer.ps1` then packs those exes into `target\dist\disktree-<version>-setup.exe` with [Inno Setup](https://jrsoftware.org/isinfo.php) 6.3 or newer (`-Build` runs `release.ps1` first). It checks the exes against the `release-info.txt` that `release.ps1` writes next to them, so it refuses exes from another version. The installer script is `packaging\windows\disktree.iss`.

## Tests

```powershell
cargo test --release
```

| File | What it covers |
|---|---|
| `tests/aggregate.rs` | Totals rolled up to every ancestor, directory index bytes, sort order, orphans and parent cycles, per-extension summary, largest files, paths, formatting. |
| `tests/links.rs` | Hard links counted once (builder and real walk on a scratch folder). Junctions and directory symlinks are listed but not followed, including a junction loop. Known sizes and counts. |
| `tests/treemap.rs` | Squarify against the paper's example. Areas are proportional, everything stays in bounds with no overlaps, aspect ratios stay reasonable, zero values are handled. In nested layouts children stay inside their parents. Gaps and title strips, "smaller items" and folder-own-bytes blocks that add up to the parent, single-child folder chains, hit testing and the tile cap. |
| `tests/streams.rs` | On a real NTFS scratch folder: a 10-byte file with a 1 MiB alternate stream and a hard link (counted once), a folder stream, and sparse and compressed files. Expected values come from `GetCompressedFileSizeW`. If the scratch folder is not NTFS, it prints SKIPPED instead of passing. |
| `tests/ui_keys.rs` | The real window, off-screen: arrow keys through the tree, a click and then arrows, the delete dialog (blocked for the root, Esc cancels), Shift+Delete of a scratch folder (gone on disk and from the totals), Shift+Delete and Ctrl+C as Windows sends them, F5 and Enter refused during a delete, Ctrl+F search with a click on a result and a bad query's message, and the map pane keeping its height (frame after frame, at 100–200% scaling, and with the pointer moving over it). |
| `tests/search.rs` | Search on a hand-built tree: wildcards and case, either-or patterns, path terms, size, date and type filters together, folders counted once, error messages for bad queries, real local-midnight dates. CSV of the whole tree (byte-order mark, header, folders before their contents, quoting of commas and quotes) and of search results. |
| `tests/session.rs` | Scanning and deleting without a window: a delete leaves disk and tree, no scan during a delete, what can be deleted, and after a Windows menu command (deleted, renamed, access denied, a share that drops for a moment, an answer that arrives after a rescan). |
| `tests/layout.rs` | The layout file reads back the same, a missing or damaged file gives the defaults, and the window restores a layout and writes changes. |
| `tests/theme.rs` | Light and dark follow the system theme; text, warnings and the accent meet WCAG contrast in both palettes. |
| `tests/relaunch.rs` | Argument quoting for the admin restart, without UAC. `C:\`, paths with spaces, trailing backslashes and quotes go through `CommandLineToArgvW` and through a real child process and come back unchanged. Explorer's "Scan with disktree" command, with a clicked drive (`"C:\"` arrives as `C:"`) or folder filled in, reaches the scan as that drive or folder. |
| `tests/linux.rs` | Linux only, on a scratch folder: symlink loops (to the root, to `.`, dangling) listed but not followed, size on disk equal to `st_blocks` × 512, a sparse file counted by its blocks, hard links counted once. `/proc/self/mounts` lines parsed and unescaped (` `), and which mounts count as drives (an odd byte or a no-break space in one does not break the rest). Deletes refused across a mounted drive and for names that are not valid text; a folder whose items cannot be looked at is unreadable, not empty; quotes kept in names; a hard-linked symlink counted once. |
| `tests/mft.rs` | Hand-built FILE records: update-sequence fix-up and torn records, data-run decoding (negative and sparse runs), resident and non-resident data, named streams, sparse and compressed sizes, free records. Also extension records merged into their base, extension records of `$MFT` itself (raw base reference ≠ 0), and the tree built from records (links, junction, stale parent → orphan). |

`examples/shot.rs` renders the real window off-screen (egui_kittest + wgpu) to a PNG. It can also replay maximize, splitter drag and restore, or open the drive picker. A path of `-` shows the start screen; `THEME=light` renders the light appearance; `SEARCH="*.mov"` shows the Search tab with that query run. Its screenshots show real file names, so keep them local. The README screenshots come from a made-up scan instead:

```powershell
cargo run --release --example demo_scan -- demo.dtree
$env:DEMO = 1; cargo run --release --example shot -- demo.dtree docs\screenshots\dark.png 1360 860 1.25 4
```

`DEMO=1` hides the "saved scan" mark. Set `APPDATA` to an empty folder for the run, so your own remembered layout and search are not used.

`verify.ps1` compares real scans of C:, D: and E: with the used space Windows reports. Run it elevated. It only reads.

Whole-drive scans on one PC (2026-12-05, elevated MFT read, median of 3 runs, program start included; "gap" is the total minus Windows' used space):

| Drive | Time | Gap |
|---|---|---|
| C: (762k files) | 0.89 s | −0.090 % |
| D: (224k files) | 3.15 s | −0.057 % |
| E: (223k files) | 1.09 s | −0.002 % |

Memory (2026-12-05, `disktree-cli --walk --quick`, peak working set): C: (886k items) 228 MB, E: (378k items) 121 MB, so about 250 bytes per file or folder at the peak, and a 10-million-item drive would need about 2.5 GB. The MFT read was not measured (it needs an elevated run). A rescan holds the old tree until the new one is ready, so the window briefly needs both.

## Icon

`assets/disktree.ico` (16–256 px) and `assets/icon_256.png` are drawn by `assets/make_icon.py` (Python + Pillow); rerun it after changing the design. `build.rs` puts the icon and version details into the exe with `rc.exe` from the Windows SDK; without the SDK the build still works, with a warning and no file icon. The window and taskbar icon is the PNG, set in `src/main.rs`.

## Layout

```
src/model.rs     arena tree, TreeBuilder, aggregation, summaries
src/treemap.rs   squarified layout, nested layout, hit testing
src/mft.rs       FILE record parsing (pure), record merge, tree build
src/volume.rs    raw $MFT reader (Windows I/O)
src/walk.rs      parallel directory enumeration
src/scan.rs      picks the scanner, progress, "not scanned" filler
src/session.rs   the scanned tree and the work on it: scan, delete, watch after a Windows command
src/kind.rs      kinds of file (by extension, and Windows' own files by place)
src/search.rs    search queries (wildcards, path, size, date, type)
src/export.rs    CSV of a scan or of search results
src/win.rs       elevation, drives, volume info, Explorer, time, Save As dialog
src/unix.rs      the same for Linux (built as `win` there): mounts, statvfs, xdg-open, Trash, zenity
src/ui/          egui window (app.rs), light and dark palettes, remembered layout, Windows fonts and icons
src/shellmenu.rs the Windows Explorer right-click menu
src/bin/disktree-cli.rs
```

## Network drives

Mapped drives and `\server\share` paths are scanned with the directory walk, using 64 threads, because each folder is a network round trip. A share with 43k items took 44 s, one with 180k items about 3 min, and a 110 TB share with 6.3 million files and 460k folders 72 min. The per-file stream query is skipped there. The share's free space belongs to the whole server volume, so it is not compared with what was found. An elevated disktree does not see drives that were mapped without elevation.

## Linux

The same window and CLI build on Linux. The port is generic: nothing in it is tied to one distribution, and no distribution package is made here. Windows-only code sits behind `#[cfg(windows)]`; `src/unix.rs` gives Linux the same functions. Tested in WSL (Ubuntu 26.04, window through WSLg).

To build, install Rust (rustup) and, from your distribution's packages:

- a C toolchain and linker (the C library's development files included) and `pkg-config`;
- the libraries the egui window loads: xkbcommon (with its X11 part), Wayland client, X11 with Xcursor, Xrandr and Xi, and OpenGL/EGL (Mesa). Package names differ per distribution; the `-dev`/`-devel` ones are needed for xkbcommon, Wayland and X11.

Optional at run time: `xdg-open` (Open folder), `zenity` or `kdialog` (Save dialogs).

```sh
cargo build --release
./target/release/disktree ~/Projects
./target/release/disktree-cli / --top 20
cargo test --release
```

What is different:

- **One scanner:** the parallel directory walk (`symlink_metadata`, never following symlinks). There is no MFT reader, no stream query and no admin mode: no Run as administrator button or badge, and the Options menu has only the scan-file items.
- **Sizes:** size on disk is `st_blocks` × 512, so sparse files count only their written blocks. Hard links are counted once by device and inode. The walk stays on the file system it started on: a mount point inside the scanned folder is listed as a link, not entered.
- **Drives:** the start screen lists mounts from `/proc/self/mountinfo` with `statvfs` sizes, `/` first, then your **Home** folder. A device mounted more than once (bind mounts) is one entry. Kernel and memory file systems (proc, sysfs, tmpfs, squashfs, overlay, ...) and places like `/proc`, `/run/user`, `/snap` and `/boot/efi` are left out. NFS, SMB, sshfs and 9p mounts are shown as network drives; mounts under `/media` and `/run/media` as removable.
- **Delete** moves items to the freedesktop Trash (`~/.local/share/Trash`, or the drive's own `.Trash-<uid>`), network mounts included, with the same confirmation dialogs; Shift+Delete deletes permanently. A permanent delete is refused for a mounted drive or a folder with a drive mounted inside it (the scan never looked there), and any delete is refused for an item whose name, or a folder's above it, is not valid text on disk (it is shown with the replacement character U+FFFD, so the path could name another item).
- **Unreadable folders:** a folder that can be listed but whose items cannot be looked at (no `x` permission) is marked unreadable, not shown as empty.
- **Open folder** (instead of Show in Explorer) runs `xdg-open` on the item's folder. There is no shell right-click menu; right-click shows disktree's own menu.
- **Save dialogs** use `zenity` or `kdialog` when one is installed; otherwise the file goes to `~/Downloads`.
- **Fonts:** egui's built-in fonts, with plain-text markers instead of icons.
- **Settings** are kept in `~/.config/disktree/layout.txt` (or under `$XDG_CONFIG_HOME`), and a crash log goes to `~/.config/disktree/crash.log`.
- **Names** are case-sensitive, as on the file system.

### Flatpak

The repository has a Flatpak manifest, `packaging/flatpak/io.github.tneohcl.Disktree.yml`. It is not on Flathub; build and install it yourself (Freedesktop runtime 26.08 and its Rust extension are fetched from Flathub):

```sh
flatpak run org.flatpak.Builder --user --install --force-clean --install-deps-from=flathub --state-dir=.flatpak-builder build-flatpak packaging/flatpak/io.github.tneohcl.Disktree.yml
flatpak run io.github.tneohcl.Disktree
```

The crates are built offline from `packaging/flatpak/cargo-sources.json`. After any change to `Cargo.lock`, regenerate it with [flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo): `python flatpak-cargo-generator.py Cargo.lock -o packaging/flatpak/cargo-sources.json`.

In the sandbox:

- **Read-only.** The app gets `--filesystem=host:ro` and no network, so scanning works but Delete does not.
- **Your system** is the **System** entry, `/run/host/root`; its folders appear under that path. Drives under `/mnt`, `/media` and your home folder appear as usual.
- **Not visible by default:** other Flatpak apps' data (`~/.var/app`) and the user Flatpak repository (`~/.local/share/flatpak`). To scan them, add `~/.var/app:ro` and `xdg-data/flatpak:ro` under Filesystem in Flatseal (or `flatpak override --user --filesystem='~/.var/app:ro' --filesystem=xdg-data/flatpak:ro io.github.tneohcl.Disktree`).

## License

MIT, see [LICENSE](LICENSE).

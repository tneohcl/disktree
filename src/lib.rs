//! disktree: a fast, read-only disk space analyser for Windows and Linux.
//!
//! * [`model`]   arena tree, aggregation, largest files, per-extension totals
//! * [`treemap`] squarified treemap layout
//! * [`mft`]     NTFS FILE record parsing (pure)
//! * `volume`    raw `$MFT` reader (Windows, admin)
//! * [`walk`]    parallel directory enumeration fallback
//! * [`scan`]    picks the scanner
//! * [`search`]  finding items (wildcards, size, date, type)
//! * [`export`]  CSV of a scan or of search results
//!
//! The scanners only read. Deleting happens only from the window, after
//! the user confirms ([`win::delete_path`], or on Windows a command from
//! Explorer's right-click menu, `shellmenu`).
//!
//! [`win`] is the platform layer: Windows' own calls in `win.rs`, and the
//! same functions for Linux in `unix.rs`, so the rest of the code calls one
//! set of names on both.

pub mod export;
pub mod format;
pub mod kind;
pub mod mft;
pub mod model;
pub mod scan;
pub mod search;
pub mod session;
#[cfg(windows)]
pub mod shellmenu;
pub mod treemap;
pub mod ui;
#[cfg(windows)]
pub mod volume;
pub mod walk;

/// The path separator in the paths disktree shows: `\` on Windows, `/` elsewhere.
pub const SEP: char = if cfg!(windows) { '\\' } else { '/' };

/// A name as the file system compares it: Windows (NTFS) ignores case, Linux
/// file systems do not.
pub fn name_key(name: &str) -> String {
    if cfg!(windows) {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}

#[cfg_attr(unix, path = "unix.rs")]
pub mod win;

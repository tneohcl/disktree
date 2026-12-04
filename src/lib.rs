//! disktree: a fast, read-only disk space analyser for Windows.
//!
//! * [`model`]   arena tree, aggregation, largest files, per-extension totals
//! * [`treemap`] squarified treemap layout
//! * [`mft`]     NTFS FILE record parsing (pure)
//! * [`volume`]  raw `$MFT` reader (admin)
//! * [`walk`]    parallel directory enumeration fallback
//! * [`scan`]    picks the scanner
//! * [`search`]  finding items (wildcards, size, date, type)
//! * [`export`]  CSV of a scan or of search results
//!
//! The scanners only read. Deleting happens only from the window, after
//! the user confirms ([`win::delete_path`], or a command from the Windows
//! right-click menu, [`shellmenu`]).

pub mod export;
pub mod format;
pub mod kind;
pub mod mft;
pub mod model;
pub mod scan;
pub mod search;
pub mod session;
pub mod shellmenu;
pub mod treemap;
pub mod ui;
pub mod volume;
pub mod walk;
pub mod win;

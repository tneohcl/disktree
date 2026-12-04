//! disktree: a fast, read-only disk space analyser for Windows.
//!
//! * [`model`]   arena tree, aggregation, largest files, per-extension totals
//! * [`treemap`] squarified treemap layout
//! * [`mft`]     NTFS FILE record parsing (pure)
//! * [`volume`]  raw `$MFT` reader (admin)
//! * [`walk`]    parallel directory enumeration fallback
//! * [`scan`]    picks the scanner
//!
//! Nothing in this crate deletes, moves or writes user files.

pub mod format;
pub mod mft;
pub mod model;
pub mod scan;
pub mod treemap;
pub mod ui;
pub mod volume;
pub mod walk;
pub mod win;

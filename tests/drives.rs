//! The drive list arrives drive by drive (a slow network drive holds up only
//! itself), and in the end holds the same drives as the one-shot list.

use std::time::{Duration, Instant};

#[test]
fn streamed_drives_are_the_same_drives() {
    let all: Vec<String> = disktree::win::list_drives(true).into_iter().map(|d| d.root).collect();
    let rx = disktree::win::stream_drives(true, || {});
    let mut got = Vec::new();
    let t0 = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(d) => got.push(d.root),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(e) => panic!("{e:?} after {:?}", t0.elapsed()),
        }
    }
    let mut all = all;
    got.sort();
    all.sort();
    assert_eq!(got, all);
    let system = if cfg!(windows) { "C:\\" } else { "/" };
    assert!(all.iter().any(|r| r == system));
}

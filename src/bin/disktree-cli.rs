//! Console front end: scan a drive or folder and print totals, the largest
//! folders and files, and how the result compares with Windows' used space.
//!
//!   disktree-cli C:            (MFT when elevated, walk otherwise)
//!   disktree-cli C: --walk     (force the directory walk)
//!   disktree-cli D:\_DEV --top 20

use disktree::format::{bytes, count, percent};
use disktree::model::flags;
use disktree::scan::{Progress, ScanRequest, counted_alloc, scan};

fn main() {
    // Hidden, for tests: echo the arguments exactly as received, one per line.
    if std::env::args().nth(1).as_deref() == Some("--print-args") {
        for a in std::env::args().skip(2) {
            println!("[{a}]");
        }
        return;
    }
    let mut args = std::env::args().skip(1);
    let mut req = ScanRequest::default();
    let mut top = 10usize;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--walk" => req.force_walk = true,
            "--quick" => req.skip_streams = true,
            "--top" => top = args.next().and_then(|v| v.parse().ok()).unwrap_or(10),
            "-h" | "--help" => {
                println!("usage: disktree-cli <drive or folder> [--walk] [--quick] [--top N]
  --quick  walk without querying each file's streams (faster; misses alternate data streams)");
                return;
            }
            p => req.path = p.to_string(),
        }
    }
    if req.path.is_empty() {
        req.path = "C:\\".into();
    }
    let progress = Progress::default();
    let t = match scan(&req, &progress) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("scan failed: {e}");
            std::process::exit(1);
        }
    };
    let root = t.node(t.root);
    println!("path        {}", t.path(t.root));
    println!("mode        {}  (elevated: {})", t.stats.mode.label(), disktree::win::is_elevated());
    if let Some(n) = &t.stats.note {
        println!("note        {n}");
    }
    println!("time        {:.2} s", t.stats.elapsed.as_secs_f64());
    println!("entries     {} files, {} folders", count(root.t_files), count(root.t_dirs));
    println!("size        {} ({} bytes)", bytes(root.t_size), count(root.t_size));
    let counted = counted_alloc(&t);
    println!("on disk     {} ({} bytes)", bytes(counted), count(counted));
    if t.stats.errors > 0 || t.stats.orphans > 0 {
        println!("unreadable  {} folders, orphans {}", t.stats.errors, t.stats.orphans);
    }
    if t.stats.stream_errors > 0 {
        println!("streams     {} items unreadable (size on disk misses their alternate streams)", t.stats.stream_errors);
    }
    if let Some(v) = &t.stats.volume {
        let used = v.used();
        let diff = counted as f64 - used as f64;
        println!(
            "windows     used {} of {} ({}), cluster {}",
            bytes(used),
            bytes(v.total),
            v.fs,
            v.cluster
        );
        println!("difference  {:+.3}% of used space ({} bytes)", diff * 100.0 / used.max(1) as f64, diff as i64);
    }
    println!("\nlargest folders under the root:");
    for &c in t.children(t.root).iter().take(top) {
        let n = t.node(c);
        println!(
            "  {:>10}  {:5.1}%  {}{}",
            bytes(n.t_alloc),
            percent(n.t_alloc, root.t_alloc),
            t.name(c),
            if n.is_dir() { "\\" } else { "" }
        );
    }
    println!("\nlargest files:");
    for f in t.largest_files(top, true) {
        let n = t.node(f);
        let mut tags = String::new();
        if n.has(flags::SPARSE) {
            tags.push_str(" [sparse]");
        }
        if n.has(flags::COMPRESSED) {
            tags.push_str(" [compressed]");
        }
        println!("  {:>10}  {}{}", bytes(n.t_alloc), t.path(f), tags);
    }
    println!("\nby extension:");
    for e in t.ext_summary().iter().take(top) {
        let name = if e.ext == 0 { "(none)" } else { &t.exts[e.ext as usize] };
        println!("  {:>10}  {:>9} files  .{}", bytes(e.alloc), count(e.files), name);
    }
}

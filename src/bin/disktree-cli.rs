//! Console front end: scan a drive or folder and print totals, the largest
//! folders and files, and how the result compares with Windows' used space.
//!
//!   disktree-cli C:            (MFT when elevated, walk otherwise)
//!   disktree-cli C: --walk     (force the directory walk)
//!   disktree-cli D:\Projects --top 20
//!   disktree-cli H: --find "*.mov >10GB"          (search; see `disktree::search`)
//!   disktree-cli H: --csv H.csv                     (every file and folder as CSV)
//!   disktree-cli H: --find "*.mov" --csv movs.csv   (only the matches)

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
    let mut find: Option<String> = None;
    let mut csv: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--walk" => req.force_walk = true,
            "--quick" => req.skip_streams = true,
            "--top" => top = args.next().and_then(|v| v.parse().ok()).unwrap_or(10),
            "--find" => find = args.next(),
            "--csv" => csv = args.next(),
            "-V" | "--version" => {
                println!("disktree-cli {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "-h" | "--help" => {
                println!("usage: disktree-cli <drive or folder> [--walk] [--quick] [--top N] [--find QUERY] [--csv FILE]
       disktree-cli --version
  --quick       walk without querying each file's streams (faster; misses alternate data streams)
  --find QUERY  list matches, largest first. QUERY terms (all must match):
                  *.mov  render  *.mov;*.mp4  \\cache\\  >1GB  <500MB
                  after:2025-06-01  before:2024-01-01  type:video  type:folder
  --csv FILE    save every file and folder (or, with --find, the matches) as CSV");
                return;
            }
            p => req.path = p.to_string(),
        }
    }
    if req.path.is_empty() {
        req.path = "C:\\".into();
    }
    // Check the query before a scan that can take an hour.
    let query = match find.as_deref().map(disktree::search::Query::parse) {
        Some(Err(e)) => {
            eprintln!("--find: {e}");
            std::process::exit(2);
        }
        Some(Ok(q)) => Some(q),
        None => None,
    };
    let progress = Progress::default();
    let t = match scan(&req, &progress) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("scan failed: {e}");
            std::process::exit(1);
        }
    };
    if let Some(q) = &query {
        let start = std::time::Instant::now();
        let found = q.run(&t, &disktree::kind::node_kinds(&t));
        println!(
            "found       {} items, {} on disk ({} size), searched in {:.2} s",
            count(found.items.len() as u64),
            bytes(found.alloc),
            bytes(found.size),
            start.elapsed().as_secs_f64()
        );
        for &n in found.items.iter().take(top) {
            println!("  {:>10}  {}", bytes(disktree::search::size_of(t.node(n))), t.path(n));
        }
        if let Some(f) = &csv {
            save_csv(f, |w| disktree::export::write_items(&t, &found.items, w));
        }
        return;
    }
    if let Some(f) = &csv {
        save_csv(f, |w| disktree::export::write_tree(&t, w));
    }
    let root = t.node(t.root);
    println!("path        {}", t.path(t.root));
    #[cfg(windows)]
    println!("mode        {}  (elevated: {})", t.stats.mode.label(), disktree::win::is_elevated());
    #[cfg(not(windows))]
    println!("mode        {}", t.stats.mode.label());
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
        let vol_label = if cfg!(windows) { "windows" } else { "volume" };
        println!(
            "{:<11} used {} of {} ({}), cluster {}",
            vol_label,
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
            if n.is_dir() {
                std::path::MAIN_SEPARATOR_STR
            } else {
                ""
            }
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

fn save_csv(file: &str, write: impl FnOnce(std::fs::File) -> std::io::Result<u64>) {
    let r = std::fs::File::create(file).and_then(write);
    match r {
        Ok(rows) => eprintln!("saved       {} rows to {file}", count(rows)),
        Err(e) => {
            eprintln!("could not save {file}: {e}");
            std::process::exit(1);
        }
    }
}

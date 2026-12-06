//! Write a made-up scan to a `.dtree` file, for screenshots that show no
//! real folders. Nothing is read from or written to any disk but `out`.
//!
//!   cargo run --release --example demo_scan -- demo.dtree
//!   cargo run --release --example shot -- demo.dtree shot.png
//!
//! The tree is a 4 TB "Q:\" (a letter few PCs use, so the drive picker
//! shows no real drive) of a creative workstation: projects with
//! footage and renders, games, AI models, photos, music, backups, VMs.

use disktree::model::{Entry, ScanMode, ScanStats, TreeBuilder, VolumeInfo};
use std::time::Duration;

const KB: u64 = 1 << 10;
const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// Small deterministic generator, so every run gives the same tree.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in lo..hi.
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo).max(1)
    }
    /// Spread between lo and hi on a log scale (many small, few large).
    fn size(&mut self, lo: u64, hi: u64) -> u64 {
        let t = (self.next() % 10_000) as f64 / 10_000.0;
        ((lo as f64).ln() + t * t * ((hi as f64).ln() - (lo as f64).ln())).exp() as u64
    }
}

struct Demo {
    b: TreeBuilder,
    r: Rng,
    used: u64,
}

impl Demo {
    fn dir(&mut self, parent: u32, name: &str) -> u32 {
        let mtime = self.mtime();
        self.b.add(parent, name, Entry { is_dir: true, mtime, ..Default::default() })
    }
    fn file(&mut self, parent: u32, name: &str, size: u64) {
        let alloc = size.div_ceil(4096) * 4096;
        self.used += alloc;
        let mtime = self.mtime();
        self.b.add(parent, name, Entry { size, alloc, mtime, ..Default::default() });
    }
    /// `n` files named `stem_0001.ext` .. with sizes in lo..hi.
    fn files(&mut self, parent: u32, stem: &str, ext: &str, n: u32, lo: u64, hi: u64) {
        for i in 1..=n {
            let s = self.r.size(lo, hi);
            self.file(parent, &format!("{stem}_{i:04}.{ext}"), s);
        }
    }
    /// A FILETIME in 2025-2026.
    fn mtime(&mut self) -> u64 {
        let unix = 1_735_689_600 + self.r.range(0, 700 * 86_400);
        (unix + 11_644_473_600) * 10_000_000
    }
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "demo.dtree".into());
    let mut d = Demo { b: TreeBuilder::new("Q:\\"), r: Rng(0x5eed_d15c_0042), used: 0 };
    let root = 0;

    // Projects: footage, renders, caches and scene files.
    let projects = d.dir(root, "Projects");
    for (name, shots) in [("Harbour Lights", 24), ("Night Market", 16), ("Paper Birds", 10), ("Glass Garden", 6)] {
        let p = d.dir(projects, name);
        let footage = d.dir(p, "Footage");
        for day in 1..=shots / 4 + 1 {
            let f = d.dir(footage, &format!("Day{day:02}"));
            d.files(f, &format!("A{day:03}_C"), "braw", 12, GB, 9 * GB);
        }
        let renders = d.dir(p, "Renders");
        for s in 1..=shots {
            let sh = d.dir(renders, &format!("sh{:03}0", s));
            d.files(sh, "beauty", "exr", 96, 24 * MB, 64 * MB);
        }
        let cache = d.dir(p, "Cache");
        d.files(cache, "sim", "vdb", 40, 200 * MB, 2 * GB);
        let scenes = d.dir(p, "Scenes");
        d.files(scenes, "layout", "blend", 12, 40 * MB, 600 * MB);
        d.files(scenes, "char", "fbx", 8, 20 * MB, 300 * MB);
        let edit = d.dir(p, "Edit");
        d.files(edit, "cut", "prproj", 6, 5 * MB, 60 * MB);
        d.files(edit, "review", "mp4", 10, 300 * MB, 4 * GB);
        let audio = d.dir(p, "Audio");
        d.files(audio, "mix", "wav", 20, 40 * MB, 900 * MB);
    }

    // Games.
    let games = d.dir(root, "Games");
    for (name, gb) in [("Starfall Odyssey", 140), ("Iron Tide", 95), ("Pixel Farm", 6), ("Dune Racer", 62), ("Echoes of Ash", 78), ("Lantern Keep", 45)] {
        let g = d.dir(games, name);
        let content = d.dir(g, "Content");
        let paks = (gb / 4).max(2) as u32;
        d.files(content, "pakchunk", "pak", paks, GB, 10 * GB);
        let bin = d.dir(g, "Binaries");
        d.files(bin, "module", "dll", 30, 200 * KB, 90 * MB);
        let exe = d.r.size(40 * MB, 300 * MB);
        d.file(bin, &format!("{}.exe", name.replace(' ', "")), exe);
        let shaders = d.dir(g, "ShaderCache");
        d.files(shaders, "shaders", "bin", 40, 4 * MB, 120 * MB);
    }

    // AI models.
    let ai = d.dir(root, "AI");
    let models = d.dir(ai, "models");
    for (dir, ext, n, lo, hi) in [
        ("checkpoints", "safetensors", 14, 2 * GB, 24 * GB),
        ("loras", "safetensors", 60, 20 * MB, 900 * MB),
        ("llm", "gguf", 9, 4 * GB, 42 * GB),
        ("vae", "safetensors", 6, 160 * MB, 900 * MB),
        ("controlnet", "pth", 10, 700 * MB, 3 * GB),
    ] {
        let m = d.dir(models, dir);
        d.files(m, dir.trim_end_matches('s'), ext, n, lo, hi);
    }
    let outputs = d.dir(ai, "outputs");
    for m in 1..=12 {
        let o = d.dir(outputs, &format!("2026-{m:02}"));
        d.files(o, "image", "png", 120, MB, 9 * MB);
    }

    // Photos.
    let photos = d.dir(root, "Photos");
    for year in [2023, 2024, 2025, 2026] {
        let y = d.dir(photos, &year.to_string());
        for trip in ["Coast", "Mountains", "City", "Family"] {
            let t = d.dir(y, trip);
            d.files(t, "IMG", "cr3", 180, 20 * MB, 45 * MB);
            d.files(t, "IMG", "jpg", 120, 3 * MB, 12 * MB);
        }
    }

    // Music.
    let music = d.dir(root, "Music");
    for album in 1..=36 {
        let a = d.dir(music, &format!("Album {album:02}"));
        d.files(a, "track", "flac", 12, 18 * MB, 70 * MB);
    }

    // Backups and virtual machines.
    let backups = d.dir(root, "Backups");
    d.files(backups, "laptop", "7z", 6, 12 * GB, 40 * GB);
    d.files(backups, "projects", "zip", 10, 2 * GB, 20 * GB);
    let vms = d.dir(root, "VMs");
    for vm in ["Linux build", "Windows test"] {
        let v = d.dir(vms, vm);
        let s = d.r.size(40 * GB, 110 * GB);
        d.file(v, "disk.vhdx", s);
    }

    // Installers, documents and code.
    let installers = d.dir(root, "Installers");
    d.files(installers, "setup", "exe", 40, 30 * MB, 4 * GB);
    d.files(installers, "tools", "msi", 20, 10 * MB, 800 * MB);
    d.files(installers, "os", "iso", 3, 4 * GB, 7 * GB);
    let docs = d.dir(root, "Documents");
    d.files(docs, "report", "pdf", 200, 200 * KB, 40 * MB);
    d.files(docs, "budget", "xlsx", 60, 50 * KB, 8 * MB);
    d.files(docs, "pitch", "pptx", 30, 5 * MB, 300 * MB);
    let code = d.dir(root, "Code");
    for repo in ["renderer", "pipeline-tools", "website", "asset-browser"] {
        let r = d.dir(code, repo);
        let src = d.dir(r, "src");
        d.files(src, "module", "rs", 120, 2 * KB, 80 * KB);
        let target = d.dir(r, "target");
        d.files(target, "artifact", "rlib", 200, MB, 60 * MB);
    }

    let used = d.used + 6 * GB; // Windows counts some space no folder shows.
    let total: u64 = 4_000_768_323_584;
    let stats = ScanStats {
        mode: ScanMode::Mft,
        elapsed: Duration::from_millis(2_350),
        volume: Some(VolumeInfo { total, free: total.saturating_sub(used), cluster: 4096, fs: "NTFS".into() }),
        ..Default::default()
    };
    let tree = d.b.finish(stats);
    let file = std::fs::File::create(&out).expect("create output file");
    // Saved "now" as a FILETIME.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    tree.save(file, (now + 11_644_473_600) * 10_000_000, false).expect("write scan");
    let t = tree.node(tree.root);
    println!("wrote {out}: {} items, {:.1} GB on disk", tree.nodes.len(), t.t_alloc as f64 / GB as f64);
}

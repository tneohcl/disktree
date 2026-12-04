//! Treemap colours: one hue per kind of file, small lightness changes per
//! extension so neighbouring types stay distinguishable.

use eframe::egui::{Color32, ecolor::Hsva};

/// Broad file kinds used for colouring and the legend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Image,
    Audio,
    Archive,
    Model,
    DiskImage,
    Text,
    Binary,
    Scene,
    Document,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 11] = [
        Kind::Video,
        Kind::Image,
        Kind::Audio,
        Kind::Archive,
        Kind::Model,
        Kind::DiskImage,
        Kind::Text,
        Kind::Binary,
        Kind::Scene,
        Kind::Document,
        Kind::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Image => "image",
            Kind::Audio => "audio",
            Kind::Archive => "archive",
            Kind::Model => "AI model",
            Kind::DiskImage => "disk / VM image",
            Kind::Text => "code & text",
            Kind::Binary => "program",
            Kind::Scene => "3D / scene",
            Kind::Document => "document",
            Kind::Other => "other",
        }
    }

    /// (hue 0..1, saturation, value)
    fn base(self) -> (f32, f32, f32) {
        match self {
            Kind::Video => (0.98, 0.62, 0.86),
            Kind::Image => (0.08, 0.66, 0.92),
            Kind::Audio => (0.14, 0.62, 0.90),
            Kind::Archive => (0.76, 0.45, 0.82),
            Kind::Model => (0.90, 0.55, 0.88),
            Kind::DiskImage => (0.83, 0.35, 0.70),
            Kind::Text => (0.33, 0.50, 0.78),
            Kind::Binary => (0.58, 0.55, 0.88),
            Kind::Scene => (0.47, 0.55, 0.80),
            Kind::Document => (0.24, 0.45, 0.82),
            Kind::Other => (0.60, 0.08, 0.62),
        }
    }

    pub fn color(self) -> Color32 {
        let (h, s, v) = self.base();
        Hsva::new(h, vivid(s), v, 1.0).into()
    }
}

pub fn kind_of(ext: &str) -> Kind {
    match ext {
        "mp4" | "mov" | "mkv" | "avi" | "wmv" | "webm" | "m4v" | "mxf" | "r3d" | "braw" | "mts" | "m2ts" | "mpg"
        | "mpeg" | "prproj" => Kind::Video,
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "exr" | "psd" | "psb" | "webp" | "heic" | "dds"
        | "tga" | "hdr" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "ico" | "svg" | "kra" => Kind::Image,
        "wav" | "mp3" | "flac" | "aac" | "ogg" | "m4a" | "aiff" | "aif" | "wma" | "opus" => Kind::Audio,
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "zst" | "xz" | "bz2" | "cab" | "lz4" | "whl" | "nupkg" | "pak"
        | "ucas" | "utoc" => Kind::Archive,
        "safetensors" | "ckpt" | "pt" | "pth" | "gguf" | "onnx" | "bin" | "pb" | "h5" | "tflite" | "engine" | "npz"
        | "npy" => Kind::Model,
        "vhd" | "vhdx" | "vmdk" | "img" | "iso" | "qcow2" | "wim" | "esd" | "edb" => Kind::DiskImage,
        "rs" | "py" | "js" | "mjs" | "ts" | "tsx" | "c" | "cpp" | "h" | "hpp" | "cs" | "java" | "go" | "json"
        | "jsonl" | "xml" | "yaml" | "yml" | "toml" | "md" | "txt" | "log" | "csv" | "html" | "css" | "ini"
        | "ps1" | "psm1" | "bat" | "cmd" | "sql" | "db" | "sqlite" | "etl" | "evtx" => Kind::Text,
        "exe" | "dll" | "sys" | "msi" | "drv" | "ocx" | "node" | "pyd" | "so" | "lib" | "pdb" | "obj" | "a"
        | "mui" | "cat" | "msp" | "appx" | "msix" | "pyc" | "jar" => Kind::Binary,
        "blend" | "fbx" | "abc" | "usd" | "usda" | "usdc" | "usdz" | "uasset" | "umap" | "hip" | "hipnc" | "bgeo"
        | "vdb" | "ma" | "mb" | "max" | "c4d" | "glb" | "gltf" | "ply" | "stl" | "ztl" | "spp" | "sbsar" | "ddc" => {
            Kind::Scene
        }
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "rtf" | "epub" => Kind::Document,
        _ => Kind::Other,
    }
}

/// Stronger saturation so files stand out from the dark folder frames.
fn vivid(s: f32) -> f32 {
    (s * 1.25).min(0.9)
}

fn hash(s: &str) -> u32 {
    // FNV-1a
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Colour for a file extension.
pub fn ext_color(ext: &str) -> Color32 {
    let (h, s, v) = kind_of(ext).base();
    let k = hash(ext);
    let dv = ((k & 0xFF) as f32 / 255.0 - 0.5) * 0.22;
    let dh = (((k >> 8) & 0xFF) as f32 / 255.0 - 0.5) * 0.05;
    Hsva::new((h + dh).rem_euclid(1.0), vivid(s), (v + dv).clamp(0.45, 1.0), 1.0).into()
}

/// Background for folder frames, darker as they nest deeper.
pub fn dir_color(depth: u16) -> Color32 {
    let v = (0.24 - depth as f32 * 0.025).max(0.10);
    Hsva::new(0.55, 0.18, v, 1.0).into()
}

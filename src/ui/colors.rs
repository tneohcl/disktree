//! Colours: semantic tokens for the window and treemap ("Clear groups" look),
//! and one stable colour per kind of file, shared by the map, lists and legend.

use crate::model::{Tree, flags};
use eframe::egui::Color32;

/// Semantic colour tokens (dark appearance).
pub mod token {
    use eframe::egui::Color32;
    /// Map background, and the 1 px separators between files.
    pub const MAP_BG: Color32 = Color32::from_rgb(0x14, 0x18, 0x1F);
    /// Folder frames and title strips.
    pub const FOLDER: Color32 = Color32::from_rgb(0x22, 0x2A, 0x35);
    pub const TEXT: Color32 = Color32::from_rgb(0xED, 0xF2, 0xF8);
    pub const TEXT_DIM: Color32 = Color32::from_rgb(0xAC, 0xB9, 0xCA);
    /// Quiet folder outline (hovered file's folder).
    pub const OUTLINE: Color32 = Color32::from_rgb(0x71, 0x84, 0x9D);
    /// Selection and keyboard focus.
    pub const SELECT: Color32 = Color32::from_rgb(0x56, 0xE1, 0xCE);
    /// Labels on file tiles.
    pub const FILE_TEXT: Color32 = Color32::from_rgb(0xF5, 0xF7, 0xFB);
}

/// Share of the category colour in a file tile (the rest is folder surface).
pub const FILL_MIX: f32 = 0.54;

/// Kinds of file, for colour and the legend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Program,
    Video,
    Image,
    Audio,
    Archive,
    Model,
    DiskImage,
    Text,
    Scene,
    Document,
    System,
    Other,
    /// Space the directory walk could not see (synthetic).
    Unscanned,
}

impl Kind {
    pub const LEGEND: [Kind; 12] = [
        Kind::Program,
        Kind::Video,
        Kind::Image,
        Kind::Audio,
        Kind::Archive,
        Kind::Model,
        Kind::DiskImage,
        Kind::Text,
        Kind::Scene,
        Kind::Document,
        Kind::System,
        Kind::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Program => "programs",
            Kind::Video => "video",
            Kind::Image => "images",
            Kind::Audio => "audio",
            Kind::Archive => "archives",
            Kind::Model => "AI models",
            Kind::DiskImage => "disk/VM images",
            Kind::Text => "code & text",
            Kind::Scene => "3D & scenes",
            Kind::Document => "documents",
            Kind::System => "system",
            Kind::Other => "other",
            Kind::Unscanned => "not scanned",
        }
    }

    /// Base colour: legend swatches and list markers.
    pub fn color(self) -> Color32 {
        let (r, g, b) = match self {
            Kind::Program => (0x55, 0x9A, 0xE8),
            Kind::Video => (0xE4, 0xA1, 0x4E),
            Kind::Image => (0xD8, 0xC2, 0x5A),
            Kind::Audio => (0xE0, 0x7F, 0x6A),
            Kind::Archive => (0xAB, 0x87, 0xDC),
            Kind::Model => (0xD5, 0x7B, 0xB8),
            Kind::DiskImage => (0xB9, 0x8E, 0x6E),
            Kind::Text => (0x6C, 0xC2, 0x87),
            Kind::Scene => (0x4F, 0xB0, 0xC6),
            Kind::Document => (0xA9, 0xB8, 0x5A),
            Kind::System => (0x7D, 0x94, 0xAE),
            Kind::Other => (0x87, 0x96, 0xA8),
            Kind::Unscanned => (0x8A, 0x76, 0x4A),
        };
        Color32::from_rgb(r, g, b)
    }

    /// Flat file-tile fill: the base colour mixed once with the folder surface.
    pub fn fill(self) -> Color32 {
        token::FOLDER.lerp_to_gamma(self.color(), FILL_MIX)
    }
}

/// Kind from the extension alone.
pub fn kind_of(ext: &str) -> Kind {
    match ext {
        "exe" | "dll" | "sys" | "msi" | "drv" | "ocx" | "node" | "pyd" | "so" | "lib" | "pdb" | "obj" | "a"
        | "mui" | "cat" | "msp" | "appx" | "msix" | "pyc" | "jar" => Kind::Program,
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
        "blend" | "fbx" | "abc" | "usd" | "usda" | "usdc" | "usdz" | "uasset" | "umap" | "hip" | "hipnc" | "bgeo"
        | "vdb" | "ma" | "mb" | "max" | "c4d" | "glb" | "gltf" | "ply" | "stl" | "ztl" | "spp" | "sbsar" | "ddc" => {
            Kind::Scene
        }
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "rtf" | "epub" => Kind::Document,
        _ => Kind::Other,
    }
}

/// Files at the volume root that are positively Windows' own.
const ROOT_SYSTEM_FILES: [&str; 4] = ["pagefile.sys", "hiberfil.sys", "swapfile.sys", "dumpstack.log.tmp"];

/// Kind of every node, computed once per scan (O(n), not per frame).
///
/// "System" is only given to files identified by place, never by extension:
/// the paging/hibernation files and NTFS metadata (`$...`) at the root of a
/// drive scan, and anything under `System Volume Information` or `$Extend`.
pub fn node_kinds(t: &Tree) -> Vec<Kind> {
    let drive_root = t.name(t.root).ends_with(":\\");
    let mut kinds = vec![Kind::Other; t.nodes.len()];
    let mut ext_kind: Vec<Kind> = t.exts.iter().map(|e| kind_of(e)).collect();
    if ext_kind.is_empty() {
        ext_kind.push(Kind::Other);
    }
    let mut stack: Vec<(u32, bool)> = vec![(t.root, false)];
    while let Some((i, sys)) = stack.pop() {
        let nd = t.node(i);
        let name = t.name(i);
        let at_root = nd.parent == t.root && i != t.root;
        let is_sys = sys
            || (drive_root
                && at_root
                && (name.starts_with('$')
                    || name.eq_ignore_ascii_case("System Volume Information")
                    || (!nd.is_dir() && ROOT_SYSTEM_FILES.iter().any(|s| name.eq_ignore_ascii_case(s)))));
        kinds[i as usize] = if nd.has(flags::SYNTHETIC) && !nd.is_dir() {
            Kind::Unscanned
        } else if is_sys {
            Kind::System
        } else {
            ext_kind[nd.ext as usize]
        };
        if nd.is_dir() {
            for &c in t.children(i) {
                stack.push((c, is_sys));
            }
        }
    }
    kinds
}

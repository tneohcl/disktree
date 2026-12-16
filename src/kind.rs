//! Kinds of file (programs, video, AI models, system, ...): what a file is,
//! from its extension or, for Windows' own files, from where it is. The
//! window colours them (`ui::colors`); the session protects system items.

use crate::model::{Tree, flags};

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
/// drive scan, and anything under `System Volume Information` or `$Extend`,
/// also when the scan starts inside one of them.
pub fn node_kinds(t: &Tree) -> Vec<Kind> {
    node_kinds_at(t, real_root(t).as_deref())
}

/// [`node_kinds`] with the scanned folder's real location ([`real_root`])
/// already looked up.
pub fn node_kinds_at(t: &Tree, real: Option<&str>) -> Vec<Kind> {
    // Go by where the scanned folder really is, not by how it was typed: a
    // junction (or a junction on the way) can lead into a system area, or
    // to a drive's root, under another name.
    let drive_root = t.name(t.root).ends_with(":\\") || real.is_some_and(|r| r.ends_with(":\\"));
    let root_sys = inside_system_folder(t.name(t.root)) || real.is_some_and(inside_system_folder);
    let mut kinds = vec![Kind::Other; t.nodes.len()];
    let mut ext_kind: Vec<Kind> = t.exts.iter().map(|e| kind_of(e)).collect();
    if ext_kind.is_empty() {
        ext_kind.push(Kind::Other);
    }
    let mut stack: Vec<(u32, bool)> = vec![(t.root, root_sys)];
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

/// The scanned folder's final path with every link on the way resolved
/// (Windows only; Linux has no system items), when it is on disk. Not
/// looked up for a network path: a share that does not answer would hold
/// up the window.
pub fn real_root(t: &Tree) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let typed = t.path(t.root);
    if crate::win::is_remote(&typed) {
        return None;
    }
    if let Ok(p) = std::fs::canonicalize(&typed) {
        return Some(p.to_string_lossy().into_owned());
    }
    // Canonicalising opens the folder, which a system folder refuses (access
    // denied): follow the links on the way by reading them instead.
    let mut path = std::path::PathBuf::from(&typed);
    'again: for _ in 0..32 {
        let parts: Vec<_> = path.components().collect();
        let mut prefix = std::path::PathBuf::new();
        for (i, c) in parts.iter().enumerate() {
            prefix.push(c);
            if std::fs::symlink_metadata(&prefix).is_ok_and(|m| m.file_type().is_symlink()) {
                let target = std::fs::read_link(&prefix).ok()?;
                let mut next = if target.is_absolute() { target } else { prefix.parent()?.join(target) };
                next.extend(&parts[i + 1..]);
                path = next;
                continue 'again;
            }
        }
        return Some(path.to_string_lossy().into_owned());
    }
    None
}

/// Whether a scanned folder path lies inside a drive's own system area
/// (`C:\System Volume Information\...`, `C:\$Extend\...`, `C:\$Recycle.Bin\...`).
pub fn inside_system_folder(path: &str) -> bool {
    let p = path.strip_prefix(r"\\?\").unwrap_or(path);
    let b = p.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return false;
    }
    let first = p[3..].split('\\').next().unwrap_or("");
    !first.is_empty() && (first.starts_with('$') || first.eq_ignore_ascii_case("System Volume Information"))
}

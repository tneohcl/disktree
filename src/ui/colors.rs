//! Colours: semantic tokens for the window and treemap ("Clear groups" look),
//! and one stable colour per kind of file, shared by the map, lists and legend.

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

pub use crate::kind::{Kind, kind_of, node_kinds};

impl Kind {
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

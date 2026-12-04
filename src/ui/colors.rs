//! Colours: a dark and a light palette of roles for the window and treemap,
//! and one stable colour per kind of file, shared by the map, lists and legend.

use eframe::egui::Color32;
use std::sync::atomic::{AtomicBool, Ordering};

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Every colour the window uses, by role. Two of them: [`DARK`] and
/// [`LIGHT`]; [`pal`] gives the one in use (Windows' app mode decides).
pub struct Palette {
    pub dark: bool,
    /// Map background, and the 1 px separators between files.
    pub map_bg: Color32,
    /// Folder frames and title strips on the map.
    pub folder: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    /// Names of folders the scan could not fully read.
    pub text_quiet: Color32,
    /// Quiet folder outline (hovered file's folder).
    pub outline: Color32,
    /// The accent: selection, keyboard focus, primary button, progress.
    pub accent: Color32,
    /// Text on an accent fill.
    pub on_accent: Color32,
    /// Labels on file tiles.
    pub file_text: Color32,
    /// Errors, nearly-full drives, permanent deletes.
    pub bad: Color32,
    /// Warnings (scan notes, system folders).
    pub warn: Color32,
    /// Fill of the "Delete permanently" button.
    pub danger_fill: Color32,
    pub folder_icon: Color32,
    /// Network drives.
    pub network: Color32,
    pub panel: Color32,
    /// Dialogs and menus.
    pub window: Color32,
    pub window_stroke: Color32,
    /// Text boxes and the segmented control's track.
    pub well: Color32,
    pub faint: Color32,
    pub separator: Color32,
    pub control: Color32,
    pub control_hover: Color32,
    pub control_hover_stroke: Color32,
    pub control_active: Color32,
    /// Cards on the start screen and the scan card.
    pub card: Color32,
    pub card_hot: Color32,
    pub card_stroke: Color32,
    /// Empty part of the "% of parent" bars.
    pub track: Color32,
    /// Shadow strength under dialogs (alpha).
    pub shadow: u8,
}

pub const DARK: Palette = Palette {
    dark: true,
    map_bg: rgb(0x14181F),
    folder: rgb(0x222A35),
    text: rgb(0xEDF2F8),
    text_dim: rgb(0xACB9CA),
    text_quiet: rgb(0xC9D3DF),
    outline: rgb(0x71849D),
    accent: rgb(0x56E1CE),
    on_accent: rgb(0x0B1F1C),
    file_text: rgb(0xF5F7FB),
    bad: rgb(0xFF806E),
    warn: rgb(0xE8C060),
    danger_fill: rgb(0xA8322A),
    folder_icon: rgb(0xE3B95C),
    network: rgb(0x9FC4F0),
    panel: rgb(0x1A1E24),
    window: rgb(0x22272F),
    window_stroke: rgb(0x343B46),
    well: rgb(0x13161B),
    faint: rgb(0x1E232A),
    separator: rgb(0x2C323B),
    control: rgb(0x2A3039),
    control_hover: rgb(0x343B46),
    control_hover_stroke: rgb(0x485260),
    control_active: rgb(0x3C4450),
    card: rgb(0x1F242B),
    card_hot: rgb(0x262C35),
    card_stroke: rgb(0x2E353F),
    track: rgb(0x2D2D2D),
    shadow: 110,
};

/// Light appearance: the same roles; text and accents dark enough for
/// 4.5:1 contrast on the light surfaces.
pub const LIGHT: Palette = Palette {
    dark: false,
    map_bg: rgb(0xC9CFD8),
    folder: rgb(0xEEF1F5),
    text: rgb(0x1B2028),
    text_dim: rgb(0x55606E),
    text_quiet: rgb(0x46505D),
    outline: rgb(0x6B7787),
    accent: rgb(0x0A7F72),
    on_accent: rgb(0xFFFFFF),
    file_text: rgb(0x10151C),
    bad: rgb(0xB3261E),
    warn: rgb(0x8A5D00),
    danger_fill: rgb(0xB3261E),
    folder_icon: rgb(0xC48A1C),
    network: rgb(0x2D67A8),
    panel: rgb(0xF3F4F6),
    window: rgb(0xFFFFFF),
    window_stroke: rgb(0xCDD3DB),
    well: rgb(0xFFFFFF),
    faint: rgb(0xEAEDF1),
    separator: rgb(0xD5DAE1),
    control: rgb(0xE4E8ED),
    control_hover: rgb(0xD9DEE5),
    control_hover_stroke: rgb(0xAFB8C4),
    control_active: rgb(0xCBD2DB),
    card: rgb(0xFFFFFF),
    card_hot: rgb(0xF1F8F7),
    card_stroke: rgb(0xD5DAE1),
    track: rgb(0xDDE2E8),
    shadow: 40,
};

static LIGHT_ON: AtomicBool = AtomicBool::new(false);

/// The palette in use.
pub fn pal() -> &'static Palette {
    if LIGHT_ON.load(Ordering::Relaxed) { &LIGHT } else { &DARK }
}

/// Switch palettes (the window does this when Windows' app mode changes).
pub fn use_light(light: bool) {
    LIGHT_ON.store(light, Ordering::Relaxed);
}

impl Palette {
    /// A faint wash over a surface: light on dark, dark on light.
    pub fn wash(&self, alpha: u8) -> Color32 {
        if self.dark { Color32::from_white_alpha(alpha) } else { Color32::from_black_alpha(alpha / 2 * 3 / 2) }
    }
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
        pal().folder.lerp_to_gamma(self.color(), FILL_MIX)
    }
}

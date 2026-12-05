//! Windows' own UI font (Segoe UI) and icon font (Segoe Fluent Icons, or
//! Segoe MDL2 Assets on older Windows), loaded from `C:\Windows\Fonts` at
//! start. Nothing is bundled: if a file is missing, egui's built-in font is
//! used and icons fall back to plain text.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, RichText};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const CHEVRON_RIGHT: char = '\u{E76C}';
pub const CHEVRON_DOWN: char = '\u{E70D}';
pub const CHEVRON_UP: char = '\u{E70E}';
pub const FOLDER: char = '\u{E8B7}';
pub const PAGE: char = '\u{E7C3}';
pub const LINK: char = '\u{E71B}';
pub const DRIVE: char = '\u{EDA2}';
pub const NETWORK: char = '\u{E8CE}';
pub const PLAY: char = '\u{E768}';
pub const STOP: char = '\u{E71A}';
pub const UP: char = '\u{E74A}';
pub const SETTINGS: char = '\u{E713}';
pub const SHIELD: char = '\u{EA18}';
pub const WARNING: char = '\u{E7BA}';
pub const DELETE: char = '\u{E74D}';
pub const REFRESH: char = '\u{E72C}';
pub const SEARCH: char = '\u{E721}';
pub const SAVE: char = '\u{E74E}';
pub const CLOSE: char = '\u{E711}';

static HAVE_ICONS: AtomicBool = AtomicBool::new(false);

/// The icon font family.
pub fn family() -> FontFamily {
    FontFamily::Name("icons".into())
}

/// The semibold UI family (headings, column titles, folder names).
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// An icon as text, or `fallback` when the icon font is missing.
pub fn icon(ch: char, size: f32, color: Color32, fallback: &str) -> RichText {
    if HAVE_ICONS.load(Ordering::Relaxed) {
        RichText::new(ch.to_string()).font(FontId::new(size, family())).color(color)
    } else {
        RichText::new(fallback).size(size).color(color)
    }
}

/// Paint an icon centred at `pos`.
pub fn paint(p: &egui::Painter, pos: egui::Pos2, ch: char, size: f32, color: Color32, fallback: &str) {
    let (text, font) = if HAVE_ICONS.load(Ordering::Relaxed) {
        (ch.to_string(), FontId::new(size, family()))
    } else {
        (fallback.to_string(), FontId::proportional(size))
    };
    p.text(pos, egui::Align2::CENTER_CENTER, text, font, color);
}

fn read(dir: &str, names: &[&str]) -> Option<Vec<u8>> {
    names.iter().find_map(|n| std::fs::read(format!("{dir}\\{n}")).ok())
}

/// Install Segoe UI, Segoe UI Semibold and the icon font.
pub fn install(ctx: &egui::Context) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let dir = format!("{windir}\\Fonts");
    let mut fonts = FontDefinitions::default();
    let mut add = |key: &str, data: Vec<u8>| {
        fonts.font_data.insert(key.to_string(), Arc::new(FontData::from_owned(data)));
    };
    let ui = read(&dir, &["segoeui.ttf"]);
    let sb = read(&dir, &["seguisb.ttf", "segoeuib.ttf"]);
    let ic = read(&dir, &["SegoeIcons.ttf", "segmdl2.ttf"]);
    let have_ui = ui.is_some();
    if let Some(d) = ui {
        add("segoe", d);
    }
    if let Some(d) = sb {
        add("segoe_sb", d);
    }
    let have_icons = ic.is_some();
    if let Some(d) = ic {
        add("icons", d);
    }
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    if have_ui {
        prop.insert(0, "segoe".into());
    }
    let base = prop.clone();
    let mut semi: Vec<String> = Vec::new();
    if fonts.font_data.contains_key("segoe_sb") {
        semi.push("segoe_sb".into());
    }
    semi.extend(base.iter().cloned());
    fonts.families.insert(semibold(), semi);
    let mut icons: Vec<String> = Vec::new();
    if have_icons {
        icons.push("icons".into());
    }
    icons.extend(base);
    fonts.families.insert(family(), icons);
    HAVE_ICONS.store(have_icons, Ordering::Relaxed);
    ctx.set_fonts(fonts);
}

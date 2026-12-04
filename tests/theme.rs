//! The window follows Windows' app mode. (Its own test binary: the palette
//! in use is process-wide.)

use disktree::ui::DiskTreeApp;
use disktree::ui::colors::{DARK, LIGHT, pal};
use eframe::egui;
use egui_kittest::Harness;

#[test]
fn light_and_dark_follow_the_system() {
    let mut h = Harness::builder().with_size([1000.0, 700.0]).build_eframe(|cc| DiskTreeApp::new(cc, None));
    // The harness pins a theme after the app starts; the real window keeps
    // the app's own choice, which is to follow Windows.
    h.ctx.set_theme(egui::ThemePreference::System);
    h.run_steps(2);
    assert!(pal().dark, "dark when Windows does not say");
    assert_eq!(h.ctx.global_style().visuals.panel_fill, DARK.panel);
    h.input_mut().system_theme = Some(egui::Theme::Light);
    h.run_steps(2);
    assert!(!pal().dark);
    assert_eq!(h.ctx.global_style().visuals.panel_fill, LIGHT.panel);
    h.input_mut().system_theme = Some(egui::Theme::Dark);
    h.run_steps(2);
    assert!(pal().dark);
}

/// Text on the light surfaces is readable: WCAG 4.5:1 for text, 3:1 for
/// the accent used on lines and the selection.
#[test]
fn light_palette_contrast() {
    fn lum(c: egui::Color32) -> f64 {
        let f = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }
    fn ratio(a: egui::Color32, b: egui::Color32) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }
    for p in [&DARK, &LIGHT] {
        for (name, fg, min) in [("text", p.text, 4.5), ("dim text", p.text_dim, 4.5), ("errors", p.bad, 4.5), ("warnings", p.warn, 4.5), ("accent", p.accent, 3.0)] {
            for (bg_name, bg) in [("panel", p.panel), ("card", p.card)] {
                let r = ratio(fg, bg);
                assert!(r >= min, "{} {name} on {bg_name}: {r:.2}:1", if p.dark { "dark" } else { "light" });
            }
        }
        assert!(ratio(p.on_accent, p.accent) >= 4.5, "button text on the accent");
    }
}

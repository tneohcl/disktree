//! The window icon embedded in main.rs decodes (a bad file would silently
//! give an empty icon).

#[test]
fn window_icon_decodes() {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon_256.png")).expect("png");
    assert_eq!((icon.width, icon.height), (256, 256));
    assert!(icon.rgba.chunks(4).any(|p| p[3] == 255), "not blank");
}

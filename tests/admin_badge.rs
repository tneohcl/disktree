//! Running as administrator, the badge is also the way back: a click opens
//! one item, "Restart without administrator rights". Nothing else is added
//! to the top bar. (The item itself is not clicked: it would close the test.)

#![cfg(windows)]

use disktree::ui::DiskTreeApp;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn the_administrator_badge_offers_a_restart_without() {
    let mut h = Harness::builder().with_size([1200.0, 700.0]).build_eframe(|cc| DiskTreeApp::new(cc, None).showing_admin());
    h.run_steps(2);
    assert!(h.query_by_label("Restart without administrator rights").is_none(), "hidden until asked");
    h.get_by_label("Administrator").click();
    h.run_steps(2);
    h.get_by_label("Restart without administrator rights");
    if let Ok(dir) = std::env::var("DISKTREE_SHOTS") {
        let img = h.render().unwrap();
        img.save(format!("{dir}/admin_badge_menu.png")).unwrap();
    }
}

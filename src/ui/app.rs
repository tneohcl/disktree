use super::colors::{Kind, ext_color};
use crate::format::{bytes, count, percent};
use crate::model::{ExtStat, NONE, Tree, flags};
use crate::scan::{Progress, ScanRequest, counted_alloc, normalise, scan};
use crate::treemap::{self, LayoutOpts, Rect as TRect, Tile, Weight};
use crate::win;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use egui_extras::{Column, TableBuilder};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

const ACCENT: Color32 = Color32::from_rgb(0x4f, 0xd1, 0xc5);
const ROW_H: f32 = 20.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortCol {
    Name,
    Size,
    Alloc,
    Files,
    Modified,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SideTab {
    Largest,
    Types,
}

struct Running {
    progress: Arc<Progress>,
    rx: crossbeam_channel::Receiver<Result<Tree, String>>,
    started: Instant,
    path: String,
}

pub struct DiskTreeApp {
    drives: Vec<String>,
    target: String,
    force_walk: bool,
    elevated: bool,
    running: Option<Running>,
    tree: Option<Tree>,
    error: Option<String>,

    expanded: HashSet<u32>,
    rows: Vec<(u32, u16)>,
    rows_dirty: bool,
    sort: SortCol,
    sort_desc: bool,
    selected: u32,
    scroll_to_selected: bool,

    focus: u32,
    weight: Weight,
    tiles: Vec<Tile>,
    tiles_key: (u32, i32, i32, bool),
    hover: u32,

    largest: Vec<u32>,
    types: Vec<ExtStat>,
    ext_colors: Vec<Color32>,
    avg_colors: Vec<Color32>,
    side: SideTab,
}

impl DiskTreeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<String>) -> Self {
        style(&cc.egui_ctx);
        let drives = win::fixed_drives();
        let target = initial
            .clone()
            .map(|p| normalise(&p))
            .unwrap_or_else(|| drives.first().cloned().unwrap_or_else(|| "C:\\".into()));
        let mut app = DiskTreeApp {
            drives,
            target,
            force_walk: false,
            elevated: win::is_elevated(),
            running: None,
            tree: None,
            error: None,
            expanded: HashSet::new(),
            rows: Vec::new(),
            rows_dirty: true,
            sort: SortCol::Alloc,
            sort_desc: true,
            selected: NONE,
            scroll_to_selected: false,
            focus: NONE,
            weight: Weight::Alloc,
            tiles: Vec::new(),
            tiles_key: (NONE, 0, 0, false),
            hover: NONE,
            largest: Vec::new(),
            types: Vec::new(),
            ext_colors: Vec::new(),
            avg_colors: Vec::new(),
            side: SideTab::Largest,
        };
        if initial.is_some() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.running.is_some() {
            return;
        }
        let progress = Arc::new(Progress::default());
        let (tx, rx) = crossbeam_channel::bounded(1);
        let req = ScanRequest { path: self.target.clone(), force_walk: self.force_walk };
        let p2 = progress.clone();
        let ctx2 = ctx.clone();
        std::thread::Builder::new()
            .name("scan".into())
            .spawn(move || {
                let r = scan(&req, &p2);
                let _ = tx.send(r);
                ctx2.request_repaint();
            })
            .expect("spawn scan thread");
        self.error = None;
        self.running = Some(Running { progress, rx, started: Instant::now(), path: self.target.clone() });
    }

    fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(r) = &self.running else { return };
        match r.rx.try_recv() {
            Ok(Ok(tree)) => {
                self.running = None;
                self.install(tree);
            }
            Ok(Err(e)) => {
                self.running = None;
                self.error = Some(e);
            }
            Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        }
    }

    fn install(&mut self, tree: Tree) {
        self.ext_colors = tree.exts.iter().map(|e| ext_color(e)).collect();
        self.avg_colors = average_colors(&tree, &self.ext_colors);
        self.largest = tree.largest_files(1000, self.weight == Weight::Alloc);
        self.types = tree.ext_summary();
        self.expanded.clear();
        self.expanded.insert(tree.root);
        self.selected = tree.root;
        self.focus = tree.root;
        self.tiles.clear();
        self.tiles_key = (NONE, 0, 0, false);
        self.tree = Some(tree);
        self.apply_sort();
    }

    fn apply_sort(&mut self) {
        let Some(t) = &mut self.tree else { return };
        let (col, desc) = (self.sort, self.sort_desc);
        t.sort_children_by(|t, a, b| {
            let (na, nb) = (t.node(a), t.node(b));
            let o = match col {
                SortCol::Name => t.name(a).to_lowercase().cmp(&t.name(b).to_lowercase()),
                SortCol::Size => na.t_size.cmp(&nb.t_size),
                SortCol::Alloc => na.t_alloc.cmp(&nb.t_alloc),
                SortCol::Files => na.t_files.cmp(&nb.t_files),
                SortCol::Modified => na.t_mtime.cmp(&nb.t_mtime),
            };
            if desc { o.reverse() } else { o }
        });
        self.rows_dirty = true;
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let Some(t) = &self.tree else { return };
        let mut stack = vec![(t.root, 0u16)];
        while let Some((n, d)) = stack.pop() {
            self.rows.push((n, d));
            if self.expanded.contains(&n) {
                for &c in t.children(n).iter().rev() {
                    stack.push((c, d + 1));
                }
            }
        }
        self.rows_dirty = false;
    }

    /// Select a node, expanding its ancestors so it shows in the tree.
    fn select(&mut self, n: u32) {
        let Some(t) = &self.tree else { return };
        for a in t.ancestry(n) {
            if a != n {
                self.expanded.insert(a);
            }
        }
        self.selected = n;
        self.scroll_to_selected = true;
        self.rows_dirty = true;
    }

    fn set_focus(&mut self, n: u32) {
        let Some(t) = &self.tree else { return };
        let d = if t.node(n).is_dir() { n } else { t.node(n).parent };
        if d != NONE {
            self.focus = d;
        }
    }

    // ---------------------------------------------------------------- UI parts

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("disktree").strong().color(ACCENT).size(16.0));
            ui.separator();
            let busy = self.running.is_some();
            for d in self.drives.clone() {
                let label = d.trim_end_matches('\\').to_string();
                if ui.add_enabled(!busy, egui::Button::new(label).selected(self.target == d)).clicked() {
                    self.target = d;
                    self.start_scan(ui.ctx());
                }
            }
            ui.separator();
            let te = ui.add_sized(
                [260.0, 20.0],
                egui::TextEdit::singleline(&mut self.target).hint_text("drive or folder, e.g. D:\\_DEV"),
            );
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.add_enabled(!busy, egui::Button::new("Scan")).clicked() || (enter && !busy) {
                self.target = normalise(&self.target);
                self.start_scan(ui.ctx());
            }
            if busy && ui.button("Stop").clicked() {
                if let Some(r) = &self.running {
                    r.progress.cancel.store(true, Ordering::Relaxed);
                }
            }
            ui.checkbox(&mut self.force_walk, "Walk folders").on_hover_text(
                "Enumerate folders instead of reading the master file table.\nSlower, but needs no admin rights.",
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if self.elevated {
                    ui.label(RichText::new("admin: fast MFT scan").color(ACCENT));
                } else if ui
                    .button("Restart as administrator")
                    .on_hover_text(
                        "Reading the master file table needs admin rights.\nWindows will ask you to approve (UAC).",
                    )
                    .clicked()
                {
                    let arg = format!("\"{}\"", self.target);
                    if win::relaunch_as_admin(&arg) {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            });
        });
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(r) = &self.running {
                ui.spinner();
                let done = r.progress.files.load(Ordering::Relaxed);
                let total = r.progress.total.load(Ordering::Relaxed);
                let what = if total > 0 {
                    format!("{} / {} records", count(done), count(total))
                } else {
                    format!("{} entries", count(done))
                };
                ui.label(format!(
                    "Scanning {}: {} — {} — {:.1} s",
                    r.path,
                    r.progress.phase(),
                    what,
                    r.started.elapsed().as_secs_f64()
                ));
                return;
            }
            if let Some(e) = &self.error {
                ui.colored_label(Color32::from_rgb(0xff, 0x80, 0x70), format!("Scan failed: {e}"));
                return;
            }
            let Some(t) = &self.tree else {
                ui.label("Pick a drive to scan. Nothing is ever deleted or moved.");
                return;
            };
            let root = t.node(t.root);
            ui.label(format!(
                "{} via {} in {:.2} s · {} files · {} folders · {} ({} on disk)",
                t.path(t.root),
                t.stats.mode.label(),
                t.stats.elapsed.as_secs_f64(),
                count(root.t_files),
                count(root.t_dirs),
                bytes(root.t_size),
                bytes(root.t_alloc)
            ));
            if let Some(v) = &t.stats.volume {
                ui.separator();
                let c = counted_alloc(t);
                ui.label(format!(
                    "Windows: {} used of {}, {} free · scanned {:.1}% of used",
                    bytes(v.used()),
                    bytes(v.total),
                    bytes(v.free),
                    percent(c, v.used())
                ));
            }
            if t.stats.errors > 0 {
                ui.separator();
                ui.label(format!("{} folders unreadable", count(t.stats.errors)));
            }
            if let Some(n) = &t.stats.note {
                ui.separator();
                ui.colored_label(Color32::from_rgb(0xe8, 0xc0, 0x60), n);
            }
        });
    }

    fn node_menu(&mut self, ui: &mut egui::Ui, n: u32) {
        let Some(t) = &self.tree else { return };
        let path = t.path(n);
        let is_dir = t.node(n).is_dir();
        let synthetic = t.node(n).has(flags::SYNTHETIC);
        if ui.add_enabled(!synthetic, egui::Button::new("Show in Explorer")).clicked() {
            win::show_in_explorer(&path);
            ui.close();
        }
        if ui.button("Copy path").clicked() {
            ui.ctx().copy_text(path);
            ui.close();
        }
        if is_dir && ui.button("Show in treemap").clicked() {
            self.focus = n;
            ui.close();
        }
    }

    fn tree_table(&mut self, ui: &mut egui::Ui) {
        if self.rows_dirty {
            self.rebuild_rows();
        }
        if self.tree.is_none() {
            return;
        }
        let scroll_row = if self.scroll_to_selected {
            self.scroll_to_selected = false;
            self.rows.iter().position(|r| r.0 == self.selected)
        } else {
            None
        };
        let mut clicked: Option<u32> = None;
        let mut toggle: Option<u32> = None;
        let mut focus_to: Option<u32> = None;
        let mut new_sort: Option<SortCol> = None;
        let weight = self.weight;

        let mut tb = TableBuilder::new(ui)
            .id_salt("tree")
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::initial(84.0).at_least(60.0))
            .column(Column::initial(84.0).at_least(60.0))
            .column(Column::initial(110.0).at_least(70.0))
            .column(Column::initial(80.0).at_least(50.0))
            .column(Column::initial(120.0).at_least(80.0))
            .min_scrolled_height(0.0);
        if let Some(r) = scroll_row {
            tb = tb.scroll_to_row(r, Some(Align::Center));
        }
        let (sort, desc) = (self.sort, self.sort_desc);
        let hdr = |ui: &mut egui::Ui, label: &str, col: SortCol, out: &mut Option<SortCol>| {
            let arrow = if sort == col { if desc { " ▼" } else { " ▲" } } else { "" };
            if ui.add(egui::Label::new(RichText::new(format!("{label}{arrow}")).strong()).sense(Sense::click())).clicked() {
                *out = Some(col);
            }
        };
        let tree = self.tree.as_ref().unwrap();
        let rows = &self.rows;
        let selected = self.selected;
        let expanded = &self.expanded;
        tb.header(22.0, |mut h| {
            h.col(|ui| hdr(ui, "Name", SortCol::Name, &mut new_sort));
            h.col(|ui| hdr(ui, "Size", SortCol::Size, &mut new_sort));
            h.col(|ui| hdr(ui, "On disk", SortCol::Alloc, &mut new_sort));
            h.col(|ui| {
                ui.label(RichText::new("% of parent").strong());
            });
            h.col(|ui| hdr(ui, "Files", SortCol::Files, &mut new_sort));
            h.col(|ui| hdr(ui, "Modified", SortCol::Modified, &mut new_sort));
        })
        .body(|body| {
            body.rows(ROW_H, rows.len(), |mut row| {
                let (n, depth) = rows[row.index()];
                let nd = tree.node(n);
                row.set_selected(n == selected);
                let has_kids = !tree.children(n).is_empty();
                row.col(|ui| {
                    ui.add_space(depth as f32 * 14.0);
                    if has_kids {
                        let sym = if expanded.contains(&n) { "▾" } else { "▸" };
                        if ui.add(egui::Label::new(RichText::new(sym).monospace()).sense(Sense::click())).clicked() {
                            toggle = Some(n);
                        }
                    } else {
                        ui.add_space(12.0);
                    }
                    let mut name = RichText::new(tree.name(n));
                    if nd.is_dir() {
                        name = name.color(Color32::from_rgb(0xdd, 0xe6, 0xee));
                    } else {
                        let c = tree_ext_color(tree, n);
                        ui.painter().rect_filled(
                            Rect::from_center_size(ui.cursor().min + Vec2::new(4.0, ROW_H / 2.0), Vec2::splat(8.0)),
                            CornerRadius::same(2),
                            c,
                        );
                        ui.add_space(12.0);
                    }
                    if nd.has(flags::SYNTHETIC) {
                        name = name.italics().color(Color32::from_rgb(0xe8, 0xc0, 0x60));
                    }
                    ui.label(name);
                    if nd.has(flags::REPARSE) && nd.is_dir() {
                        ui.label(RichText::new("↪ link, not followed").small().weak());
                    }
                    if nd.has(flags::LINK_DUP) {
                        ui.label(RichText::new("hard link, counted elsewhere").small().weak());
                    }
                    if nd.has(flags::ERROR) {
                        ui.label(RichText::new("partly unreadable").small().color(Color32::from_rgb(0xff, 0x90, 0x70)));
                    }
                });
                let (sz, al) =
                    if nd.has(flags::LINK_DUP) { (nd.size, nd.alloc) } else { (nd.t_size, nd.t_alloc) };
                row.col(|ui| right(ui, &bytes(sz)));
                row.col(|ui| right(ui, &bytes(al)));
                row.col(|ui| {
                    let p = if nd.parent == NONE || n == tree.root {
                        100.0
                    } else {
                        let pn = tree.node(nd.parent);
                        match weight {
                            Weight::Alloc => percent(nd.t_alloc, pn.t_alloc),
                            Weight::Size => percent(nd.t_size, pn.t_size),
                        }
                    };
                    // Paint inside the cell's current rect and allocate nothing, so
                    // the content can never ask the column to grow.
                    let r = ui.max_rect();
                    const TEXT_W: f32 = 46.0;
                    let bar = Rect::from_min_size(
                        Pos2::new(r.min.x, r.center().y - 6.0),
                        Vec2::new((r.width() - TEXT_W).max(0.0), 12.0),
                    );
                    let painter = ui.painter_at(r);
                    if bar.width() >= 8.0 {
                        painter.rect_filled(bar, CornerRadius::same(2), Color32::from_gray(45));
                        let mut fill = bar;
                        fill.set_width(bar.width() * (p as f32 / 100.0).clamp(0.0, 1.0));
                        painter.rect_filled(fill, CornerRadius::same(2), ACCENT.gamma_multiply(0.75));
                    }
                    painter.text(
                        Pos2::new(r.max.x - 2.0, r.center().y),
                        egui::Align2::RIGHT_CENTER,
                        format!("{p:.1}%"),
                        egui::TextStyle::Body.resolve(ui.style()),
                        ui.visuals().text_color(),
                    );
                });
                row.col(|ui| right(ui, &if nd.is_dir() { count(nd.t_files) } else { String::new() }));
                row.col(|ui| {
                    ui.label(win::filetime_local(if nd.is_dir() { nd.t_mtime } else { nd.mtime }));
                });
                let resp = row.response();
                if resp.clicked() {
                    clicked = Some(n);
                }
                if resp.double_clicked() && has_kids {
                    toggle = Some(n);
                }
                if resp.secondary_clicked() {
                    clicked = Some(n);
                }
                resp.context_menu(|ui| {
                    let synthetic = nd.has(flags::SYNTHETIC);
                    if ui.add_enabled(!synthetic, egui::Button::new("Show in Explorer")).clicked() {
                        win::show_in_explorer(&tree.path(n));
                        ui.close();
                    }
                    if ui.button("Copy path").clicked() {
                        ui.ctx().copy_text(tree.path(n));
                        ui.close();
                    }
                    if nd.is_dir() && ui.button("Show in treemap").clicked() {
                        focus_to = Some(n);
                        ui.close();
                    }
                });
            });
        });
        if let Some(f) = focus_to {
            self.focus = f;
        }
        if let Some(c) = new_sort {
            if self.sort == c {
                self.sort_desc = !self.sort_desc;
            } else {
                self.sort = c;
                self.sort_desc = c != SortCol::Name;
            }
            self.apply_sort();
        }
        if let Some(n) = toggle {
            if !self.expanded.remove(&n) {
                self.expanded.insert(n);
            }
            self.rows_dirty = true;
        }
        if let Some(n) = clicked {
            self.selected = n;
            self.set_focus_if_outside(n);
        }
    }

    /// Keep the treemap showing the selection: move focus up when the
    /// selected node is outside the current focus.
    fn set_focus_if_outside(&mut self, n: u32) {
        let Some(t) = &self.tree else { return };
        if !t.ancestry(n).contains(&self.focus) {
            self.set_focus(n);
        }
    }

    fn treemap(&mut self, ui: &mut egui::Ui) {
        let Some(t) = &self.tree else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("No scan yet").weak()));
            return;
        };
        // Breadcrumb + controls.
        let mut new_focus = None;
        ui.horizontal(|ui| {
            if ui.add_enabled(self.focus != t.root, egui::Button::new("⬆ Up")).clicked() {
                new_focus = Some(t.node(self.focus).parent);
            }
            for (k, a) in t.ancestry(self.focus).into_iter().enumerate() {
                if k > 0 {
                    ui.label(RichText::new("›").weak());
                }
                if ui.link(t.name(a)).clicked() {
                    new_focus = Some(a);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let mut w = self.weight;
                ui.selectable_value(&mut w, Weight::Size, "Size");
                ui.selectable_value(&mut w, Weight::Alloc, "On disk");
                ui.label("Area:");
                if w != self.weight {
                    self.weight = w;
                    self.tiles_key.0 = NONE;
                }
            });
        });
        if let Some(f) = new_focus {
            if f != NONE {
                self.focus = f;
            }
        }

        let avail = ui.available_size();
        let (resp, painter) = ui.allocate_painter(avail, Sense::click());
        let area = resp.rect;
        let key = (self.focus, area.width() as i32, area.height() as i32, self.weight == Weight::Alloc);
        if key != self.tiles_key {
            let opts = LayoutOpts { weight: self.weight, ..Default::default() };
            self.tiles = treemap::layout(
                t,
                self.focus,
                TRect::new(area.min.x as f64, area.min.y as f64, area.width() as f64, area.height() as f64),
                opts,
            );
            self.tiles_key = key;
        }
        painter.rect_filled(area, CornerRadius::ZERO, Color32::from_gray(8));
        // One mesh for every tile, in layout order (folders under their contents):
        // far cheaper than one shape per tile.
        let mut mesh = egui::Mesh::default();
        mesh.reserve_vertices(self.tiles.len() * 5);
        mesh.reserve_triangles(self.tiles.len() * 4);
        let mut labels: Vec<(Rect, String, Color32)> = Vec::new();
        let pad = LayoutOpts::default().pad as f32;
        let show = |nd: &crate::model::Node| bytes(if self.weight == Weight::Alloc { nd.t_alloc } else { nd.t_size });
        for tile in &self.tiles {
            let r = to_rect(tile.rect);
            let nd = t.node(tile.node);
            if tile.is_dir {
                if tile.depth == 0 {
                    continue;
                }
                // Folders take a dark shade of the mix of what is inside them, so
                // areas of small files still show what they are.
                let avg = self.avg_colors.get(tile.node as usize).copied().unwrap_or(Color32::GRAY);
                mesh.add_colored_rect(r, Color32::from_gray(6));
                mesh.add_colored_rect(r.shrink(1.0), avg.lerp_to_gamma(Color32::BLACK, 0.62));
                if tile.header > 0.0 {
                    let strip = Rect::from_min_size(
                        r.min + Vec2::splat(pad),
                        Vec2::new(r.width() - 2.0 * pad, tile.header as f32 - 1.0),
                    );
                    mesh.add_colored_rect(strip, avg.lerp_to_gamma(Color32::BLACK, 0.38));
                    if strip.width() > 40.0 {
                        labels.push((strip, format!("{}  {}", t.name(tile.node), show(nd)), Color32::from_gray(235)));
                    }
                }
            } else {
                let c = tree_ext_color_cached(&self.ext_colors, t, tile.node);
                let q = r.shrink(0.5);
                if q.width() < 4.0 || q.height() < 4.0 {
                    mesh.add_colored_rect(q, c);
                } else {
                    cushion(&mut mesh, q, c);
                }
                if r.width() > 70.0 && r.height() > 18.0 {
                    labels.push((r.shrink(2.0), format!("{}  {}", t.name(tile.node), show(nd)), Color32::from_black_alpha(230)));
                }
            }
        }
        painter.add(egui::Shape::mesh(mesh));
        for (r, txt, col) in labels {
            painter.with_clip_rect(r).text(
                Pos2::new(r.min.x + 4.0, r.center().y.min(r.min.y + 8.0)),
                egui::Align2::LEFT_CENTER,
                txt,
                FontId::proportional(11.0),
                col,
            );
        }
        // Hover: outline the tile and, faintly, the folder it is in.
        let hover_pos = resp.hover_pos();
        self.hover = NONE;
        if let Some(p) = hover_pos {
            if let Some(tile) = treemap::hit_test(&self.tiles, p.x as f64, p.y as f64) {
                self.hover = tile.node;
                let parent = t.node(tile.node).parent;
                if let Some(pt) = self.tiles.iter().find(|x| x.node == parent && x.depth > 0) {
                    painter.rect_stroke(to_rect(pt.rect), CornerRadius::ZERO, Stroke::new(1.0, Color32::from_white_alpha(110)), StrokeKind::Inside);
                }
                painter.rect_stroke(to_rect(tile.rect), CornerRadius::ZERO, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
            }
        }
        if let Some(sel) = self.tiles.iter().find(|x| x.node == self.selected) {
            painter.rect_stroke(to_rect(sel.rect), CornerRadius::ZERO, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
        }
        let hover = self.hover;
        let resp = if hover != NONE {
            let nd = t.node(hover);
            let tip = format!(
                "{}\n{} on disk · {} size{}",
                t.path(hover),
                bytes(nd.t_alloc),
                bytes(nd.t_size),
                if nd.is_dir() { format!(" · {} files", count(nd.t_files)) } else { String::new() }
            );
            resp.on_hover_text_at_pointer(tip)
        } else {
            resp
        };
        if resp.clicked() && hover != NONE {
            self.select(hover);
        }
        if resp.double_clicked() && hover != NONE {
            let t = self.tree.as_ref().unwrap();
            if t.node(hover).is_dir() {
                self.focus = hover;
            } else {
                self.set_focus(t.node(hover).parent);
            }
        }
        if resp.secondary_clicked() && hover != NONE {
            self.selected = hover;
        }
        let sel = self.selected;
        resp.context_menu(|ui| {
            if sel != NONE {
                self.node_menu(ui, sel);
            }
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.side, SideTab::Largest, "Largest files");
            ui.selectable_value(&mut self.side, SideTab::Types, "By file type");
        });
        ui.separator();
        let Some(t) = &self.tree else { return };
        match self.side {
            SideTab::Largest => {
                let mut pick = None;
                let mut menu = None;
                TableBuilder::new(ui)
                    .id_salt("largest")
                    .striped(true)
                    .sense(Sense::click())
                    .column(Column::initial(80.0))
                    .column(Column::remainder().clip(true))
                    .header(20.0, |mut h| {
                        h.col(|ui| {
                            ui.strong("On disk");
                        });
                        h.col(|ui| {
                            ui.strong("File");
                        });
                    })
                    .body(|body| {
                        body.rows(ROW_H, self.largest.len(), |mut row| {
                            let n = self.largest[row.index()];
                            row.set_selected(n == self.selected);
                            row.col(|ui| right(ui, &bytes(t.node(n).t_alloc)));
                            row.col(|ui| {
                                let c = tree_ext_color_cached(&self.ext_colors, t, n);
                                ui.painter().rect_filled(
                                    Rect::from_center_size(ui.cursor().min + Vec2::new(4.0, ROW_H / 2.0), Vec2::splat(8.0)),
                                    CornerRadius::same(2),
                                    c,
                                );
                                ui.add_space(12.0);
                                ui.label(t.name(n)).on_hover_text(t.path(n));
                            });
                            let r = row.response();
                            if r.clicked() || r.secondary_clicked() {
                                pick = Some(n);
                            }
                            if r.secondary_clicked() {
                                menu = Some(n);
                            }
                            r.context_menu(|ui| {
                                if ui.button("Show in Explorer").clicked() {
                                    win::show_in_explorer(&t.path(n));
                                    ui.close();
                                }
                                if ui.button("Copy path").clicked() {
                                    ui.ctx().copy_text(t.path(n));
                                    ui.close();
                                }
                            });
                        });
                    });
                let _ = menu;
                if let Some(n) = pick {
                    self.select(n);
                    self.set_focus(n);
                }
            }
            SideTab::Types => {
                let total = t.node(t.root).t_alloc.max(1);
                TableBuilder::new(ui)
                    .id_salt("types")
                    .striped(true)
                    .column(Column::initial(90.0).clip(true))
                    .column(Column::initial(80.0))
                    .column(Column::initial(56.0))
                    .column(Column::remainder())
                    .header(20.0, |mut h| {
                        h.col(|ui| {
                            ui.strong("Type");
                        });
                        h.col(|ui| {
                            ui.strong("On disk");
                        });
                        h.col(|ui| {
                            ui.strong("%");
                        });
                        h.col(|ui| {
                            ui.strong("Files");
                        });
                    })
                    .body(|body| {
                        body.rows(ROW_H, self.types.len(), |mut row| {
                            let s = &self.types[row.index()];
                            row.col(|ui| {
                                let c = self.ext_colors.get(s.ext as usize).copied().unwrap_or(Color32::GRAY);
                                ui.painter().rect_filled(
                                    Rect::from_center_size(ui.cursor().min + Vec2::new(4.0, ROW_H / 2.0), Vec2::splat(8.0)),
                                    CornerRadius::same(2),
                                    c,
                                );
                                ui.add_space(12.0);
                                let name = if s.ext == 0 { "(none)".to_string() } else { format!(".{}", t.exts[s.ext as usize]) };
                                ui.label(name);
                            });
                            row.col(|ui| right(ui, &bytes(s.alloc)));
                            row.col(|ui| right(ui, &format!("{:.1}", percent(s.alloc, total))));
                            row.col(|ui| right(ui, &count(s.files)));
                        });
                    });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    for k in Kind::ALL {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(2), k.color());
                        ui.label(RichText::new(k.label()).small());
                    }
                });
            }
        }
    }
}

fn tree_ext_color(t: &Tree, n: u32) -> Color32 {
    ext_color(t.ext_name(n))
}

fn tree_ext_color_cached(cache: &[Color32], t: &Tree, n: u32) -> Color32 {
    let nd = t.node(n);
    if nd.has(flags::SYNTHETIC) {
        return Color32::from_rgb(0x6a, 0x5a, 0x30);
    }
    cache.get(nd.ext as usize).copied().unwrap_or(Color32::GRAY)
}

/// A "cushion": bright centre, darker edges, so every file reads as its own
/// raised block even next to files of the same colour.
fn cushion(mesh: &mut egui::Mesh, r: Rect, c: Color32) {
    let base = mesh.vertices.len() as u32;
    let hi = c.lerp_to_gamma(Color32::WHITE, 0.28);
    let lo = c.lerp_to_gamma(Color32::BLACK, 0.42);
    let lo_tl = c.lerp_to_gamma(Color32::BLACK, 0.18); // light comes from the top left
    mesh.colored_vertex(r.center(), hi);
    mesh.colored_vertex(r.left_top(), lo_tl);
    mesh.colored_vertex(r.right_top(), lo);
    mesh.colored_vertex(r.right_bottom(), lo.lerp_to_gamma(Color32::BLACK, 0.2));
    mesh.colored_vertex(r.left_bottom(), lo);
    for k in 0..4 {
        mesh.add_triangle(base, base + 1 + k, base + 1 + (k + 1) % 4);
    }
}

/// Size-weighted average colour of everything under each node.
fn average_colors(t: &Tree, ext_colors: &[Color32]) -> Vec<Color32> {
    let n = t.nodes.len();
    let mut acc = vec![[0f32; 4]; n];
    let mut order = Vec::with_capacity(n);
    let mut stack = vec![t.root];
    while let Some(i) = stack.pop() {
        order.push(i);
        stack.extend_from_slice(t.children(i));
    }
    for &i in order.iter().rev() {
        let nd = t.node(i);
        if !nd.is_dir() {
            let w = nd.t_alloc.max(1) as f32;
            let c = tree_ext_color_cached(ext_colors, t, i);
            acc[i as usize] = [c.r() as f32 * w, c.g() as f32 * w, c.b() as f32 * w, w];
        }
        if i != t.root && nd.parent != NONE {
            let a = acc[i as usize];
            let p = &mut acc[nd.parent as usize];
            for k in 0..4 {
                p[k] += a[k];
            }
        }
    }
    acc.iter()
        .map(|a| {
            if a[3] <= 0.0 {
                Color32::from_gray(90)
            } else {
                Color32::from_rgb((a[0] / a[3]) as u8, (a[1] / a[3]) as u8, (a[2] / a[3]) as u8)
            }
        })
        .collect()
}

fn to_rect(r: TRect) -> Rect {
    Rect::from_min_size(Pos2::new(r.x as f32, r.y as f32), Vec2::new(r.w as f32, r.h as f32))
}

fn right(ui: &mut egui::Ui, s: &str) {
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        ui.label(s);
    });
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|s| {
        s.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.35);
        s.visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        s.visuals.hyperlink_color = ACCENT;
        s.visuals.panel_fill = Color32::from_rgb(0x1b, 0x1f, 0x24);
        s.visuals.extreme_bg_color = Color32::from_rgb(0x14, 0x17, 0x1b);
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
    });
}

impl eframe::App for DiskTreeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_scan(&ctx);

        // Keyboard: Ctrl+C copies the selected path.
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::C)) && ctx.memory(|m| m.focused().is_none()) {
            if let Some(t) = &self.tree {
                if self.selected != NONE {
                    ctx.copy_text(t.path(self.selected));
                }
            }
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status(ui);
            ui.add_space(2.0);
        });
        let h = ui.available_height();
        egui::Panel::bottom("treemap").resizable(true).default_size(h * 0.48).min_size(120.0).show(ui, |ui| {
            self.treemap(ui);
        });
        egui::Panel::right("side").resizable(true).default_size(380.0).min_size(240.0).show(ui, |ui| {
            self.side_panel(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.tree_table(ui);
        });
    }
}

use super::colors::{DARK, Kind, LIGHT, Palette, kind_of, pal, use_light};
use super::icons;
use super::layout::{Layout, Placement, SideTab, SortCol};
use crate::SEP;
use crate::format::{bytes, count, percent};
use crate::model::{ExtStat, NONE, Tree, flags};
use crate::scan::{ScanRequest, counted_alloc, normalise, unscanned};
use crate::search::{Found, Query};
use crate::session::{Disk, Event, Session};
use crate::treemap::{self, LayoutOpts, Rect as TRect, Smaller, Tile, TileKind, Weight};
use crate::win;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use egui_extras::{Column, TableBuilder};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ROW_H: f32 = 24.0;

/// The search syntax, shown under the search box: (example, meaning).
/// What the "[not scanned]" row and the admin bar stand for.
#[cfg(windows)]
const UNSCANNED_HELP: &str = "Windows says this much of the drive is used, but disktree could not read it.\n\
Without administrator rights Windows hides some of its own data:\n\
restore points and shadow copies (System Volume Information),\n\
the NTFS file table itself, other users' folders and some system folders.\n\n\
Run as administrator to read the whole drive (much faster, too).";
#[cfg(not(windows))]
const UNSCANNED_HELP: &str = "The file system says this much is used, but disktree could not read it:\n\
folders you have no permission to open, or space the file system keeps for itself.";

/// Where a delete that can be undone goes, and the file manager's name.
const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
const SHOW_IN: &str = if cfg!(windows) { "Show in Explorer" } else { "Open folder" };

const SEARCH_HELP: [(&str, &str); 9] = [
    ("*.mov   render", "name (wildcards * and ?)"),
    ("*.mov;*.mp4", "either pattern"),
    ("\\cache\\", "anywhere in the path"),
    (">1GB   <500MB", "size on disk"),
    ("after:2025-06-01", "modified on or after"),
    ("before:2024-01-01", "modified before"),
    ("type:video", "a kind from the legend"),
    ("type:folder", "folders instead of files"),
    ("is:unreadable", "folders that could not be read"),
];

fn search_help(ui: &mut egui::Ui) {
    ui.label(RichText::new("All terms must match. Case is ignored.").color(pal().text_dim).small());
    ui.add_space(4.0);
    egui::Grid::new("search_help").num_columns(2).spacing([14.0, 3.0]).show(ui, |ui| {
        for (example, meaning) in SEARCH_HELP {
            ui.label(RichText::new(example).monospace().color(pal().text));
            ui.label(RichText::new(meaning).color(pal().text_dim).small());
            ui.end_row();
        }
    });
}

/// Which pane splitter a press started on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Splitter {
    None,
    Map,
    Side,
}

/// The Search tab: what was typed and what it found in the current tree.
#[derive(Default)]
struct Search {
    text: String,
    /// The query last run (rerun when the tree changes), and its outcome.
    ran: Option<Query>,
    found: Option<Result<Found, String>>,
    took: Duration,
    /// Put the cursor in the search box on the next frame (Ctrl+F).
    focus: bool,
}

pub struct DiskTreeApp {
    /// Drives for the picker; refreshed on a worker thread because network
    /// drives can take seconds to answer.
    drive_list: Vec<win::DriveInfo>,
    /// Drives arriving one by one while the list refreshes, and the ones
    /// that answered so far (the rest are dropped when all have answered).
    drives_rx: Option<crossbeam_channel::Receiver<win::DriveInfo>>,
    drives_seen: Vec<String>,
    /// Main window handle, for the Windows right-click menu.
    hwnd: Option<isize>,
    /// Right-click on an item: open the Windows menu for it after this frame.
    menu_req: Option<u32>,
    /// Item waiting for confirmation before it is deleted (node, permanent).
    delete_ask: Option<(u32, bool)>,
    /// Items marked with Ctrl+click, to delete together; and the batch
    /// delete dialog (permanent or not) when it is open.
    marked: Vec<u32>,
    batch_ask: Option<bool>,
    /// The scanned tree, and scans, deletes and menu commands on it.
    session: Session,
    /// Modifier keys at the end of the previous frame (see `keyboard`).
    prev_mods: egui::Modifiers,
    /// Last result of a delete or menu command, shown in the status bar.
    notice: Option<(String, bool)>,
    /// Rows that fit in the tree view (Page Up / Page Down step).
    tree_page: usize,
    /// How to scroll the selection into view: centred after a click
    /// elsewhere, minimal when moving with the keyboard.
    scroll_align: Option<Align>,
    target: String,
    force_walk: bool,
    quick_walk: bool,
    /// Folder-tree column widths as last drawn, the table width they were
    /// drawn at, and a counter that restarts the table's own width memory
    /// when the window is resized (so Name can take the new space).
    col_w: [f32; 6],
    tree_w: f32,
    tree_gen: u32,
    name_edge: Pos2,
    elevated: bool,
    /// The "could not be read without administrator rights" bar was closed
    /// for this scan.
    hide_gap: bool,
    /// The program Explorer's "Scan with disktree" entry starts, if this user
    /// has the entry.
    explorer_menu: Option<String>,
    error: Option<String>,

    expanded: HashSet<u32>,
    /// Where the user was when a rescan of the same place started (open
    /// folders, selection, map focus, by name), to put them back after it.
    keep_place: Option<Place>,
    /// The arrow keys move through the side list (Largest or Search) the
    /// user last clicked in, not the tree; and the row to scroll that list to.
    nav_list: bool,
    list_scroll: Option<usize>,
    csv_job: Option<FileJob>,
    opening: Option<crossbeam_channel::Receiver<Opened>>,
    /// The tree shown is a saved scan: which, and from when.
    saved_from: Option<String>,
    /// Sort once the folder scan running now has ended.
    sort_later: bool,
    /// The folder or saved scan given on the command line, started on the
    /// first frame (after the remembered scan options are in).
    start_with: Option<String>,
    /// For workers to wake the window when they finish.
    ctx: egui::Context,
    rows: Vec<(u32, u16)>,
    rows_dirty: bool,
    sort: SortCol,
    sort_desc: bool,
    selected: u32,
    scroll_to_selected: bool,

    focus: u32,
    weight: Weight,
    tiles: Vec<Tile>,
    /// Layout cache key: focus, the map's full rect (origin too) and weight.
    tiles_key: (u32, [i32; 4], bool),
    hover_tile: Option<usize>,
    /// Aggregate block (Smaller items / folder index) the user clicked.
    picked: Option<Tile>,

    largest: Vec<u32>,
    types: Vec<ExtStat>,
    kinds_present: [bool; 13],
    side: SideTab,
    search: Search,
    /// Map height as a share of the space under the toolbar, and the side
    /// pane's share of the width beside the tree. Kept across window resizes;
    /// a splitter drag updates them.
    map_frac: f32,
    side_frac: f32,
    last_avail: Vec2,
    map_top: f32,
    /// X of the splitter left of the side pane in the last frame.
    side_left: f32,
    /// The splitter being dragged, if the current press started on one.
    splitter: Splitter,
    /// Where the layout is remembered between runs (the real app only).
    layout_file: Option<PathBuf>,
    /// The layout as last written, and since when the window differs.
    saved_layout: Layout,
    layout_dirty_since: Option<Instant>,
    /// Window place and size while not maximized, and whether it is.
    normal_place: Option<Placement>,
    maximized: bool,
}

/// A CSV file being written.
/// A file being written on a worker (CSV export, saved scan).
struct FileJob {
    file: PathBuf,
    /// "Saved 1,234 rows to" / "Saved the scan to".
    done: String,
    start: Instant,
    rx: crossbeam_channel::Receiver<Result<(), String>>,
}

/// A saved scan being read: the tree, when it was saved, and the file.
type Opened = Result<(crate::model::Saved, PathBuf), String>;

/// Open folders, selection and map focus by name, to restore after a rescan.
struct Place {
    root: String,
    expanded: Vec<Vec<String>>,
    selected: Option<Vec<String>>,
    focus: Vec<String>,
}

impl DiskTreeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<String>) -> Self {
        Self::with_disk(cc, initial, Disk::default())
    }

    /// As [`DiskTreeApp::new`], reaching the disk through `disk`.
    pub fn with_disk(cc: &eframe::CreationContext<'_>, initial: Option<String>, disk: Disk) -> Self {
        style(&cc.egui_ctx);
        let wake_ctx = cc.egui_ctx.clone();
        let target = initial
            .clone()
            .map(|p| normalise(&p))
            .unwrap_or_else(|| win::fixed_drives().first().cloned().unwrap_or_else(|| "C:\\".into()));
        let mut app = DiskTreeApp {
            drive_list: Vec::new(),
            drives_rx: None,
            drives_seen: Vec::new(),
            hwnd: None,
            menu_req: None,
            delete_ask: None,
            marked: Vec::new(),
            batch_ask: None,
            session: Session::new(disk, move || wake_ctx.request_repaint()),
            prev_mods: egui::Modifiers::NONE,
            notice: None,
            tree_page: 20,
            scroll_align: Some(Align::Center),
            target,
            force_walk: false,
            quick_walk: false,
            col_w: [0.0; 6],
            tree_w: 0.0,
            tree_gen: 0,
            name_edge: Pos2::ZERO,
            elevated: win::is_elevated(),
            hide_gap: false,
            explorer_menu: win::explorer_menu(),
            error: None,
            expanded: HashSet::new(),
            keep_place: None,
            nav_list: false,
            list_scroll: None,
            csv_job: None,
            opening: None,
            saved_from: None,
            start_with: initial,
            sort_later: false,
            ctx: cc.egui_ctx.clone(),
            rows: Vec::new(),
            rows_dirty: true,
            sort: SortCol::Alloc,
            sort_desc: true,
            selected: NONE,
            scroll_to_selected: false,
            focus: NONE,
            weight: Weight::Alloc,
            tiles: Vec::new(),
            tiles_key: (NONE, [0; 4], false),
            hover_tile: None,
            picked: None,
            largest: Vec::new(),
            types: Vec::new(),
            kinds_present: [false; 13],
            side: SideTab::Largest,
            search: Search::default(),
            map_frac: 0.48,
            side_frac: 0.0,
            last_avail: Vec2::ZERO,
            map_top: 0.0,
            side_left: 0.0,
            splitter: Splitter::None,
            layout_file: None,
            saved_layout: Layout::default(),
            layout_dirty_since: None,
            normal_place: None,
            maximized: false,
        };
        app.refresh_drives(&cc.egui_ctx);
        app
    }

    /// Restore `layout`, and keep `file` up to date as the user changes the
    /// window (the window's own place and size are applied by the caller,
    /// before the window opens).
    pub fn remembering(mut self, file: PathBuf, layout: Layout) -> Self {
        self.map_frac = layout.map_share;
        self.side_frac = layout.side_share;
        self.sort = layout.sort;
        self.sort_desc = layout.sort_desc;
        self.weight = layout.weight;
        self.side = layout.side;
        self.force_walk = layout.force_walk;
        self.quick_walk = layout.quick_walk;
        // The last search runs again on the next scan.
        self.search.text = layout.search.clone();
        self.search.ran = Query::parse(&self.search.text).ok().filter(|_| !self.search.text.trim().is_empty());
        self.normal_place = layout.placement;
        self.maximized = layout.placement.is_some_and(|p| p.maximized);
        self.saved_layout = layout;
        self.layout_file = Some(file);
        self
    }

    /// Show the window as if it ran as administrator (for tests: the
    /// controls only, scans still use the real rights).
    #[doc(hidden)]
    pub fn showing_admin(mut self) -> Self {
        self.elevated = true;
        self
    }

    /// The layout as it stands now.
    pub fn layout(&self) -> Layout {
        Layout {
            placement: self.normal_place.map(|p| Placement { maximized: self.maximized, ..p }),
            map_share: self.map_frac,
            side_share: self.side_frac,
            sort: self.sort,
            sort_desc: self.sort_desc,
            weight: self.weight,
            side: self.side,
            search: self.search.text.clone(),
            force_walk: self.force_walk,
            quick_walk: self.quick_walk,
        }
    }

    /// Note the window's place, and write the layout a second after it
    /// last changed (at once when the window closes).
    fn remember_layout(&mut self, ctx: &egui::Context) {
        let (outer, inner, maximized, minimized, scale, closing) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.maximized, v.minimized, v.native_pixels_per_point, v.close_requested())
        });
        let maximized = maximized.unwrap_or(self.maximized);
        self.maximized = maximized;
        if let (Some(o), Some(n), Some(k)) = (outer, inner, scale)
            && !maximized
            && !minimized.unwrap_or(false)
        {
            self.normal_place = Some(Placement { x: o.min.x * k, y: o.min.y * k, w: n.width() * k, h: n.height() * k, scale: k, maximized: false });
        }
        let Some(file) = &self.layout_file else { return };
        let now = self.layout();
        if now == self.saved_layout {
            self.layout_dirty_since = None;
            return;
        }
        let since = *self.layout_dirty_since.get_or_insert_with(Instant::now);
        let dragging = ctx.input(|i| i.pointer.primary_down());
        if closing || (!dragging && since.elapsed() >= Duration::from_secs(1)) {
            // Losing the layout is not worth an error message.
            let _ = now.save(file);
            self.saved_layout = now;
            self.layout_dirty_since = None;
        } else {
            ctx.request_repaint_after(Duration::from_millis(1100));
        }
    }

    /// Map height share and side-pane width share (for layout checks).
    /// Folder-tree column widths as last drawn, and the middle of the Name
    /// header's right edge (for the off-screen resize check).
    pub fn tree_columns(&self) -> ([f32; 6], Pos2) {
        (self.col_w, self.name_edge)
    }

    /// Path of the selected item (for UI tests).
    pub fn selected_path(&self) -> Option<String> {
        let t = self.session.tree()?;
        (self.selected != NONE).then(|| t.path(self.selected))
    }

    /// True once a scan finished and nothing is running.
    pub fn is_idle_with_tree(&self) -> bool {
        self.session.tree().is_some() && !self.session.is_busy()
    }

    /// The item waiting in the delete dialog, if the dialog is open.
    pub fn delete_pending(&self) -> Option<(String, bool)> {
        let (n, p) = self.delete_ask?;
        Some((self.session.tree()?.path(n), p))
    }

    /// The batch delete dialog, if open: how many items, permanent or not.
    pub fn batch_pending(&self) -> Option<(usize, bool)> {
        Some((self.marked.len(), self.batch_ask?))
    }

    /// The status-bar notice, if any.
    pub fn notice(&self) -> Option<String> {
        self.notice.as_ref().map(|n| n.0.clone())
    }

    /// Hide the "Saved scan ... may be out of date" mark (README screenshots
    /// of the made-up demo scan, `examples/demo_scan.rs`).
    pub fn hide_saved_mark(&mut self) {
        self.saved_from = None;
    }

    /// The scanned tree and the work running on it.
    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn pane_fractions(&self) -> (f32, f32) {
        (self.map_frac, self.side_frac)
    }

    /// X of the splitter left of the side pane in the last frame (for layout
    /// checks).
    pub fn side_left_edge(&self) -> f32 {
        self.side_left
    }

    /// Y of the splitter above the map in the last frame (for layout checks).
    pub fn map_top_edge(&self) -> f32 {
        self.map_top
    }

    fn refresh_drives(&mut self, ctx: &egui::Context) {
        if self.drives_rx.is_some() {
            return;
        }
        let ctx2 = ctx.clone();
        self.drives_seen.clear();
        self.drives_rx = Some(win::stream_drives(true, move || ctx2.request_repaint()));
    }

    /// Take in the drives that answered; each shows as soon as it does, in
    /// letter order, so a slow network drive does not hide the others.
    fn poll_drives(&mut self) {
        let Some(rx) = &self.drives_rx else { return };
        loop {
            match rx.try_recv() {
                Ok(d) => {
                    self.drives_seen.push(d.root.clone());
                    match self.drive_list.binary_search_by(|x| x.root.cmp(&d.root)) {
                        Ok(i) => self.drive_list[i] = d,
                        Err(i) => self.drive_list.insert(i, d),
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    // All answered: drop drives that are gone since last time.
                    let seen = std::mem::take(&mut self.drives_seen);
                    self.drive_list.retain(|d| seen.contains(&d.root));
                    self.drives_rx = None;
                    break;
                }
            }
        }
    }

    /// Text for the drive picker's closed state.
    fn target_text(&self) -> String {
        match self.drive_list.iter().find(|d| d.root.eq_ignore_ascii_case(&self.target)) {
            Some(d) => format!("{}  {}", d.root.trim_end_matches('\\'), drive_name(d)),
            None => self.target.clone(),
        }
    }

    /// Keyboard control of the folder tree and the map. Off while a text box
    /// has the keyboard or a dialog is open.
    fn keyboard(&mut self, ctx: &egui::Context) {
        // Modifiers as they stood when this frame's events began: Windows can
        // deliver Shift down, "cut", Shift up all in one frame, so the frame's
        // final state is not what was held at the moment of the key.
        let start = self.prev_mods;
        self.prev_mods = ctx.input(|i| i.modifiers);
        self.keyboard_events(ctx, start);
    }

    fn keyboard_events(&mut self, ctx: &egui::Context, start_mods: egui::Modifiers) {
        use egui::Modifiers as M;
        if self.delete_ask.is_some() || self.batch_ask.is_some() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let k = |m: M, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        // These two work from a text box too (to jump between them).
        if k(M::COMMAND, Key::L) {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("target_path")));
            return;
        }
        if k(M::COMMAND, Key::F) {
            self.side = SideTab::Search;
            self.search.focus = true;
            return;
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if k(M::COMMAND, Key::F5) {
            if self.session.scanning().is_none() {
                self.rescan_folder(self.selected);
            }
            return;
        }
        if k(M::NONE, Key::F5) && self.session.scanning().is_none() {
            self.start_scan();
            return;
        }
        if self.session.tree().is_none() || self.session.scanning().is_some() {
            return;
        }
        if self.rows_dirty {
            self.rebuild_rows();
        }
        // On Windows the window layer turns Shift+Delete (and Ctrl+X) into
        // "cut" and Ctrl+C / Ctrl+Insert into "copy" before any key event is
        // seen. Read the modifiers held at the moment of each "cut", in event
        // order: Shift without Ctrl is Shift+Delete; Ctrl+X never deletes.
        let (shift_delete, copy) = ctx.input_mut(|i| {
            let mut mods = start_mods;
            let (mut del, mut copy) = (false, false);
            for e in &i.events {
                match e {
                    egui::Event::ModifiersChanged(m) => mods = *m,
                    egui::Event::Key { modifiers, .. } => mods = *modifiers,
                    egui::Event::Cut => del |= mods.shift && !mods.command && !mods.alt,
                    egui::Event::Copy => copy = true,
                    _ => {}
                }
            }
            i.events.retain(|e| !matches!(e, egui::Event::Cut | egui::Event::Copy));
            (del, copy)
        });
        if !self.marked.is_empty() {
            if shift_delete || k(M::SHIFT, Key::Delete) {
                self.batch_ask = Some(true);
                return;
            }
            if k(M::NONE, Key::Delete) {
                self.batch_ask = Some(false);
                return;
            }
            if k(M::NONE, Key::Escape) {
                self.marked.clear();
                return;
            }
            // Moving with the arrows drops the marks, as in Explorer.
            let moves = [Key::ArrowDown, Key::ArrowUp, Key::ArrowLeft, Key::ArrowRight, Key::PageDown, Key::PageUp, Key::Home, Key::End];
            if ctx.input(|i| i.modifiers.is_none() && moves.iter().any(|&m| i.key_pressed(m))) {
                self.marked.clear();
            }
        }
        if self.selected != NONE {
            if shift_delete {
                self.ask_delete(self.selected, true);
                return;
            }
            if copy {
                let path = self.session.tree().unwrap().path(self.selected);
                self.notice = Some((format!("Copied: {path}"), false));
                ctx.copy_text(path);
                return;
            }
        }
        // After a click in Largest or Search, the arrows walk that list in
        // its own order; the other keys still act on the selected item.
        if self.nav_list {
            let list: &[u32] = match (self.side, &self.search.found) {
                (SideTab::Largest, _) => &self.largest,
                (SideTab::Search, Some(Ok(f))) => &f.items,
                _ => &[],
            };
            match list.iter().position(|&n| n == self.selected) {
                Some(cur) => {
                    let last = list.len() - 1;
                    let page = self.tree_page;
                    let go = if k(M::NONE, Key::ArrowDown) {
                        Some((cur + 1).min(last))
                    } else if k(M::NONE, Key::ArrowUp) {
                        Some(cur.saturating_sub(1))
                    } else if k(M::NONE, Key::PageDown) {
                        Some((cur + page).min(last))
                    } else if k(M::NONE, Key::PageUp) {
                        Some(cur.saturating_sub(page))
                    } else if k(M::NONE, Key::Home) {
                        Some(0)
                    } else if k(M::NONE, Key::End) {
                        Some(last)
                    } else {
                        None
                    };
                    if let Some(i) = go {
                        let n = list[i];
                        self.select(n);
                        self.set_focus(n);
                        self.list_scroll = Some(i);
                    }
                }
                None => self.nav_list = false,
            }
        }
        let cur = self.rows.iter().position(|r| r.0 == self.selected).unwrap_or(0);
        let last = self.rows.len().saturating_sub(1);
        let mut go: Option<usize> = None;
        if k(M::NONE, Key::ArrowDown) {
            go = Some((cur + 1).min(last));
        }
        if k(M::NONE, Key::ArrowUp) {
            go = Some(cur.saturating_sub(1));
        }
        if k(M::NONE, Key::PageDown) {
            go = Some((cur + self.tree_page).min(last));
        }
        if k(M::NONE, Key::PageUp) {
            go = Some(cur.saturating_sub(self.tree_page));
        }
        if k(M::NONE, Key::Home) {
            go = Some(0);
        }
        if k(M::NONE, Key::End) {
            go = Some(last);
        }
        let n = self.selected;
        if n != NONE {
            let t = self.session.tree().unwrap();
            let nd = t.node(n);
            let has_kids = nd.is_dir() && !t.children(n).is_empty();
            let (root, parent, synth) = (t.root, nd.parent, t.is_synthetic(n));
            if k(M::NONE, Key::ArrowRight) {
                if has_kids && !self.expanded.contains(&n) {
                    self.expanded.insert(n);
                    self.rows_dirty = true;
                } else if has_kids {
                    go = Some((cur + 1).min(last));
                }
            }
            if k(M::NONE, Key::ArrowLeft) {
                if has_kids && self.expanded.contains(&n) && n != root {
                    self.expanded.remove(&n);
                    self.rows_dirty = true;
                } else if n != root && parent != NONE {
                    let p = parent;
                    self.keyboard_select(p);
                }
            }
            if k(M::NONE, Key::Space) && has_kids && n != root {
                if !self.expanded.remove(&n) {
                    self.expanded.insert(n);
                }
                self.rows_dirty = true;
            }
            if k(M::NONE, Key::Enter) {
                // Zoom the map into the folder (a file: its folder).
                self.set_focus(n);
                self.picked = None;
            }
            if k(M::COMMAND, Key::E) && !synth {
                let path = self.session.tree().unwrap().path(n);
                win::show_in_explorer(&path);
            }
            if k(M::SHIFT, Key::Delete) {
                self.ask_delete(n, true);
            } else if k(M::NONE, Key::Delete) {
                self.ask_delete(n, false);
            }
            if k(M::SHIFT, Key::F10) {
                self.menu_req = Some(n);
            }
        }
        if k(M::NONE, Key::Backspace) || k(M::ALT, Key::ArrowUp) {
            let t = self.session.tree().unwrap();
            if self.focus != t.root && t.node(self.focus).parent != NONE {
                self.focus = t.node(self.focus).parent;
                self.picked = None;
            }
        }
        if let Some(i) = go
            && let Some(&(row, _)) = self.rows.get(i)
        {
            self.keyboard_select(row);
        }
    }

    fn keyboard_select(&mut self, n: u32) {
        self.selected = n;
        self.picked = None;
        self.scroll_to_selected = true;
        self.scroll_align = None;
        self.set_focus_if_outside(n);
    }

    /// A click on `n` in the tree or a list: with Ctrl it marks or unmarks
    /// it (the item selected before joins the first time, as in Explorer);
    /// without, the marks go.
    fn mark_click(&mut self, n: u32, ctrl: bool) {
        let Some(root) = self.session.tree().map(|t| t.root) else { return };
        if !ctrl {
            self.marked.clear();
            return;
        }
        if self.marked.is_empty() && self.selected != NONE && self.selected != root && self.selected != n {
            self.marked.push(self.selected);
        }
        if let Some(i) = self.marked.iter().position(|&m| m == n) {
            self.marked.remove(i);
        } else if n != root {
            self.marked.push(n);
        }
    }

    fn ask_delete(&mut self, n: u32, permanent: bool) {
        if n == NONE {
            return;
        }
        match self.session.delete_blocked(n) {
            Some(why) => {
                let name = self.session.tree().map(|t| t.name(n).to_string()).unwrap_or_default();
                self.notice = Some((format!("Can't delete {name}: {why}."), true));
            }
            None => self.delete_ask = Some((n, permanent)),
        }
    }

    /// Confirm deleting every marked item.
    fn batch_dialog(&mut self, ctx: &egui::Context) {
        let Some(perm_key) = self.batch_ask else { return };
        let Some(t) = self.session.tree() else { return };
        let items = t.without_nested(&self.marked);
        let paths: Vec<String> = items.iter().map(|&n| t.path(n)).collect();
        // Windows has no Recycle Bin on network drives; Linux can trash there.
        let remote = cfg!(windows) && paths.iter().any(|p| win::is_remote(p));
        let permanent = perm_key || remote;
        let size: u64 = items.iter().map(|&n| t.node(n).t_alloc).sum();
        let (mut confirm, mut cancel) = (false, false);
        let red = pal().bad;
        let modal = egui::Modal::new(egui::Id::unique("batch_dialog")).show(ctx, |ui| {
            ui.set_width(560.0);
            let what = plural(items.len(), "item");
            ui.heading(if permanent { format!("Delete {what} permanently?") } else { format!("Move {what} to the {BIN}?") });
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for (&n, p) in items.iter().zip(&paths) {
                    ui.horizontal(|ui| {
                        ui.add_sized([80.0, 18.0], egui::Label::new(RichText::new(bytes(t.node(n).t_alloc)).color(pal().text_dim)));
                        ui.add(egui::Label::new(RichText::new(p).monospace()).truncate());
                    });
                }
            });
            ui.add_space(4.0);
            ui.label(format!("{} on disk in all.", bytes(size)));
            if remote {
                ui.colored_label(red, format!("Some of them are on a network drive, which has no {BIN}."));
            }
            if permanent {
                ui.colored_label(red, "They will be deleted permanently. This cannot be undone.");
            } else {
                ui.label(RichText::new(format!("You can restore them from the {BIN}.")).color(pal().text_dim));
            }
            ui.label(
                RichText::new("Each is checked again just before it is deleted; anything protected or changed since the scan is skipped.")
                    .color(pal().text_dim),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let label = if permanent { "Delete permanently".to_string() } else { format!("Move to {BIN}") };
                let btn = egui::Button::new(RichText::new(label).color(if permanent { Color32::WHITE } else { pal().text }))
                    .fill(if permanent { pal().danger_fill } else { ui.visuals().widgets.inactive.weak_bg_fill });
                confirm = ui.add(btn).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if cancel || modal.should_close() {
            self.batch_ask = None;
            return;
        }
        if confirm {
            self.batch_ask = None;
            // Unmark either way: a batch that was refused outright says why
            // in the status bar, where the marked count would hide it.
            self.marked.clear();
            if let Err(why) = self.session.delete_many(&items, permanent) {
                self.notice = Some((why, true));
            }
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        if self.batch_ask.is_some() {
            return self.batch_dialog(ctx);
        }
        let Some((n, perm_key)) = self.delete_ask else { return };
        let Some(t) = self.session.tree() else { return };
        let path = t.path(n);
        let nd = t.node(n);
        let remote = cfg!(windows) && win::is_remote(&path);
        let permanent = perm_key || remote;
        let lower = path.to_ascii_lowercase();
        let system_area = if cfg!(windows) {
            ["\\windows", "\\program files", "\\programdata"].iter().any(|p| lower.get(2..).is_some_and(|r| r.starts_with(p)))
        } else {
            ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/boot", "/opt", "/var/lib"]
                .iter()
                .any(|p| path.strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with('/')))
        };
        let mut confirm = false;
        let mut cancel = false;
        let red = pal().bad;
        let modal = egui::Modal::new(egui::Id::unique("delete_dialog")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(if permanent { "Delete permanently?".to_string() } else { format!("Move to the {BIN}?") });
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(&path).monospace()).wrap());
            ui.add_space(4.0);
            let what = if nd.is_dir() {
                format!("Folder: {} on disk, {} files, {} folders", bytes(nd.t_alloc), count(nd.t_files), count(nd.t_dirs))
            } else {
                format!("File: {} on disk ({})", bytes(nd.t_alloc), bytes(nd.t_size))
            };
            ui.label(what);
            if remote {
                ui.add_space(4.0);
                ui.colored_label(red, format!("This is on a network drive, which has no {BIN}."));
            }
            if permanent {
                ui.colored_label(red, "It will be deleted permanently. This cannot be undone.");
            } else {
                ui.label(RichText::new(format!("You can restore it from the {BIN}.")).color(pal().text_dim));
            }
            if system_area {
                let what = if cfg!(windows) { "a Windows or program" } else { "a system" };
                ui.colored_label(pal().warn, format!("This is inside {what} folder. Programs may stop working."));
            }
            if nd.has(flags::LINK_DUP) || nd.has(flags::REPARSE) {
                ui.label(RichText::new("This is a link: only the link is removed, not what it points to.").color(pal().text_dim));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let label = if permanent { "Delete permanently".to_string() } else { format!("Move to {BIN}") };
                let btn = egui::Button::new(RichText::new(label).color(if permanent { Color32::WHITE } else { pal().text }))
                    .fill(if permanent { pal().danger_fill } else { ui.visuals().widgets.inactive.weak_bg_fill });
                if ui.add(btn).clicked() {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if cancel || modal.should_close() {
            self.delete_ask = None;
            return;
        }
        if confirm {
            self.delete_ask = None;
            if let Err(why) = self.session.delete(n, permanent) {
                self.notice = Some((format!("Can't delete {path}: {why}."), true));
            }
        }
    }

    /// Apply finished scans, deletes and menu-command checks.
    fn poll_session(&mut self, ctx: &egui::Context) {
        for e in self.session.poll() {
            match e {
                Event::Scanned => {
                    self.saved_from = None;
                    self.on_scanned();
                }
                Event::Refreshed(msg) => {
                    self.on_scanned();
                    self.notice = Some((msg, false));
                }
                Event::ScanFailed(e) => self.error = Some(e),
                Event::Removed => {
                    self.marked.clear();
                    self.on_removed()
                }
                Event::Notice(msg, bad) => self.notice = Some((msg, bad)),
            }
        }
        if self.sort_later && self.session.scanning().is_none() {
            self.apply_sort();
        }
        if self.session.is_busy() || self.session.is_watching() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    /// Items left the tree: move the selection and the map off them, and
    /// refresh every view of the totals.
    fn on_removed(&mut self) {
        let Some(t) = self.session.tree() else { return };
        let gone = |x: u32| x != NONE && t.node(x).has(flags::DELETED);
        while gone(self.selected) {
            self.selected = t.node(self.selected).parent;
        }
        while gone(self.focus) {
            self.focus = t.node(self.focus).parent;
        }
        self.largest = t.largest_files(1000, true);
        self.types = t.ext_summary();
        self.picked = None;
        self.tiles_key.0 = NONE;
        self.rows_dirty = true;
        self.rerun_search();
        // Totals changed (and a hard link's other name may have taken over
        // its bytes): keep the tree in the chosen order.
        self.apply_sort();
    }

    /// No Windows menu on Linux: there `hwnd` is never set, so the window's
    /// own right-click menu is shown instead and this is not reached.
    #[cfg(not(windows))]
    fn shell_menu(&mut self, _ctx: &egui::Context, _n: u32) {}

    /// Open the Windows right-click menu for `n` at the pointer.
    #[cfg(windows)]
    fn shell_menu(&mut self, ctx: &egui::Context, n: u32) {
        let Some(t) = self.session.tree() else { return };
        let nd = t.node(n);
        let Some(hwnd) = self.hwnd else { return };
        if t.is_synthetic(n) || nd.has(flags::DELETED) {
            return;
        }
        let path = t.path(n);
        let is_dir = nd.is_dir();
        let mut extra: Vec<(u32, &str)> = vec![
            (3, "disktree: open file location"),
            (1, if is_dir { "disktree: show in treemap" } else { "disktree: show folder in treemap" }),
            (2, "disktree: copy path"),
        ];
        if is_dir && self.session.rescan_blocked(n).is_none() {
            extra.push((4, "disktree: scan this folder again"));
        }
        let extended = ctx.input(|i| i.modifiers.shift);
        let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
        // The same rules as Delete in the app: no deleting, cutting or
        // renaming of what disktree would refuse to delete.
        let blocked = self.session.action_blocked(n);
        match crate::shellmenu::show(hwnd, &path, &extra, extended, blocked.is_some()) {
            Ok(crate::shellmenu::Pick::Refused { verb }) => {
                let why = blocked.unwrap_or("it is protected");
                self.notice = Some((format!("Can't {verb} {}: {why}.", t.name(n)), true));
            }
            Ok(crate::shellmenu::Pick::Own(1)) => {
                self.set_focus(n);
                self.picked = None;
            }
            Ok(crate::shellmenu::Pick::Own(2)) => ctx.copy_text(path),
            // Explorer opened at the item's folder with the item selected.
            Ok(crate::shellmenu::Pick::Own(3)) => win::show_in_explorer(&path),
            Ok(crate::shellmenu::Pick::Own(4)) => self.rescan_folder(n),
            Ok(crate::shellmenu::Pick::Shell { verb }) => self.session.watch_after_command(n, &verb),
            Ok(_) => {}
            Err(e) => self.notice = Some((format!("Windows menu unavailable: {e}"), true)),
        }
    }

    /// Every scan starts here (button, Enter, F5, drive picker, start screen).
    fn start_scan(&mut self) {
        let req = ScanRequest { path: self.target.clone(), force_walk: self.force_walk, skip_streams: self.quick_walk };
        match self.session.scan(req) {
            Ok(()) => {
                self.error = None;
                self.notice = None;
                self.hide_gap = false;
                self.keep_place = self.place();
            }
            Err(why) => self.notice = Some((why.into(), true)),
        }
    }

    /// Open folders, selection and map focus by name (see [`Place`]).
    fn place(&self) -> Option<Place> {
        let t = self.session.tree()?;
        let live = |n: u32| n != NONE && !t.node(n).has(flags::DELETED);
        Some(Place {
            root: t.path(t.root),
            expanded: self.expanded.iter().filter(|&&n| n != t.root && live(n)).map(|&n| t.names_below_root(n)).collect(),
            selected: live(self.selected).then(|| t.names_below_root(self.selected)),
            focus: if live(self.focus) { t.names_below_root(self.focus) } else { Vec::new() },
        })
    }

    /// Scan folder `n` again (a file: its folder), keeping the rest of the
    /// tree and the user's place in it (Ctrl+F5, right-click).
    fn rescan_folder(&mut self, n: u32) {
        let Some(t) = self.session.tree() else { return };
        if n == NONE {
            return;
        }
        let dir = if t.node(n).is_dir() { n } else { t.node(n).parent };
        let name = t.name(dir).to_string();
        if dir == t.root {
            // The whole scan: what F5 does for the place shown.
            self.target = t.path(t.root);
            return self.start_scan();
        }
        match self.session.rescan_folder(dir) {
            Ok(()) => {
                self.error = None;
                self.notice = None;
                self.keep_place = self.place();
            }
            Err(why) => self.notice = Some((format!("Can't scan {name} again: {why}."), true)),
        }
    }

    /// A new tree replaced the old one: start every view afresh.
    fn on_scanned(&mut self) {
        let Some(tree) = self.session.tree() else { return };
        self.kinds_present = [false; 13];
        for (i, k) in self.session.kinds().iter().enumerate() {
            if !tree.nodes[i].is_dir() {
                self.kinds_present[*k as usize] = true;
            }
        }
        self.picked = None;
        self.marked.clear();
        self.batch_ask = None;
        self.largest = tree.largest_files(1000, true);
        self.types = tree.ext_summary();
        self.expanded.clear();
        self.expanded.insert(tree.root);
        self.selected = tree.root;
        self.focus = tree.root;
        // A rescan of the same place (F5) keeps the user where they were, as
        // far as those items still exist.
        if let Some(p) = self.keep_place.take().filter(|p| p.root.eq_ignore_ascii_case(&tree.path(tree.root))) {
            self.expanded.extend(p.expanded.iter().filter_map(|names| tree.find_below_root(names)));
            if let Some(n) = p.selected.and_then(|names| tree.find_below_root(&names)) {
                self.selected = n;
                self.scroll_to_selected = true;
            }
            self.focus = tree.find_below_root(&p.focus).filter(|&n| tree.node(n).is_dir()).unwrap_or(tree.root);
        }
        self.tiles.clear();
        self.tiles_key = (NONE, [0; 4], false);
        // Anything aimed at the old tree's nodes is void now.
        self.delete_ask = None;
        self.menu_req = None;
        self.rerun_search();
        self.apply_sort();
    }

    fn apply_sort(&mut self) {
        // A folder scan is building the next tree from this one: sorting
        // now would copy it. It is sorted when the scan ends.
        if self.session.scanning().is_some_and(|s| s.is_folder()) {
            self.sort_later = true;
            return;
        }
        self.sort_later = false;
        let Some(t) = self.session.tree_mut() else { return };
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

    /// Start again as administrator with the same target. Windows asks the
    /// user (UAC); if they decline, this window keeps running.
    fn run_as_admin(&mut self, ctx: &egui::Context) {
        // Quoted per Windows rules, so `C:\` and paths with spaces reach the
        // new process unchanged.
        if win::relaunch_as_admin(&[&self.target]) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.notice = Some(("Administrator restart was cancelled; still running without admin rights.".into(), true));
        }
    }

    /// Start again without administrator rights, same target. Explorer starts
    /// the new copy; if it can't, this window keeps running.
    fn run_as_user(&mut self, ctx: &egui::Context) {
        match win::relaunch_as_user(&[&self.target]) {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.notice = Some((format!("Couldn't restart without administrator rights: {e}"), true)),
        }
    }

    /// List the folders that could not be read on the Search tab.
    fn show_unreadable(&mut self) {
        self.search.text = "is:unreadable".into();
        self.side = SideTab::Search;
        self.run_search();
    }

    /// Without admin rights some of the drive cannot be read. Say how much,
    /// what it usually is, and how to read it, above the panes.
    fn gap_bar(&mut self, ui: &mut egui::Ui) {
        let Some(t) = self.session.tree() else { return };
        let (gap, errors) = (unscanned(t), t.stats.errors);
        let used = t.stats.volume.as_ref().map(|v| v.used()).unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label(icons::icon(icons::SHIELD, 14.0, pal().warn, ""));
            ui.label(
                RichText::new(format!(
                    "{} ({:.1}% of used space) could not be read without administrator rights.",
                    bytes(gap),
                    percent(gap, used)
                ))
                .color(pal().warn),
            )
            .on_hover_text(UNSCANNED_HELP);
            ui.label(RichText::new("Mostly Windows' own data: restore points, the file table, other users' files.").color(pal().text_dim));
            if ui.button(icon_text(icons::SHIELD, "Run as administrator")).on_hover_text("Restart and read the whole drive. Windows will ask you to approve (UAC).").clicked() {
                self.run_as_admin(ui.ctx());
            }
            if errors > 0
                && ui
                    .button(format!("Show {} unreadable folder{}", count(errors), if errors == 1 { "" } else { "s" }))
                    .on_hover_text("List them on the Search tab (is:unreadable).")
                    .clicked()
            {
                self.show_unreadable();
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(icons::icon(icons::CLOSE, 11.0, pal().text_dim, "x")).frame(false))
                    .on_hover_text("Hide until the next scan")
                    .clicked()
                {
                    self.hide_gap = true;
                }
            });
        });
    }

    /// Run what is typed in the search box.
    fn run_search(&mut self) {
        match Query::parse(&self.search.text) {
            Ok(q) => {
                self.search.ran = Some(q);
                self.rerun_search();
            }
            Err(e) => {
                self.search.ran = None;
                self.search.found = Some(Err(e));
            }
        }
    }

    /// Run the last query again on the current tree (after a scan or a
    /// delete), so the results never hold another tree's items.
    fn rerun_search(&mut self) {
        let (Some(q), Some(t)) = (&self.search.ran, self.session.tree()) else {
            if self.search.ran.is_some() {
                self.search.found = None;
            }
            return;
        };
        let start = Instant::now();
        self.search.found = Some(Ok(q.run(t, self.session.kinds())));
        self.search.took = start.elapsed();
    }

    /// Save the whole scan (`results` false) or the search results as CSV.
    fn save_csv(&mut self, results: bool) {
        if self.saving() {
            return;
        }
        let Some(t) = self.session.tree() else { return };
        let base: String = t.path(t.root).chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
        let base = base.trim_matches('_');
        let base = if base.is_empty() { "scan" } else { base };
        let suggested = if results { format!("disktree_{base}_search.csv") } else { format!("disktree_{base}.csv") };
        let Some(file) = win::save_csv_dialog(self.hwnd, &suggested) else { return };
        // The text is made here (under a second for a million rows); the
        // file is written on a worker, so a slow share does not hold up the
        // window.
        let start = Instant::now();
        let mut buf = Vec::new();
        let rows = match (&self.search.found, results) {
            (Some(Ok(found)), true) => crate::export::write_items(t, &found.items, &mut buf),
            _ => crate::export::write_tree(t, &mut buf),
        }
        .unwrap_or(0);
        self.write_in_background(file, buf, format!("Saved {} rows to", count(rows)), start);
    }

    /// Whether a file is still being written; says so if it is. One save at
    /// a time, so two cannot write the same file at once.
    fn saving(&mut self) -> bool {
        let busy = self.csv_job.is_some();
        if busy {
            self.notice = Some(("Wait for the last save to finish.".into(), true));
        }
        busy
    }

    /// Write `buf` to `file` on a worker; [`Self::poll_csv`] reports it.
    /// It goes to a temporary file first, put in place only when complete,
    /// so a failed or cut-off save never leaves a half-written file where a
    /// good one was.
    fn write_in_background(&mut self, file: PathBuf, buf: Vec<u8>, done: String, start: Instant) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = self.ctx.clone();
        let target = file.clone();
        let _ = std::thread::Builder::new().name("save".into()).spawn(move || {
            // A short name of our own (process and time) in the same
            // folder, created new, so no other file is ever overwritten or
            // removed by mistake, and a long file name still fits.
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let part = target.with_file_name(format!("~disktree-{}-{stamp}.part", std::process::id()));
            let r = match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
                Ok(mut f) => {
                    let r = std::io::Write::write_all(&mut f, &buf).and_then(|()| f.sync_all());
                    drop(f);
                    let r = r.and_then(|()| std::fs::rename(&part, &target));
                    if r.is_err() {
                        let _ = std::fs::remove_file(&part);
                    }
                    r
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(r.map_err(|e| e.to_string()));
            ctx.request_repaint();
        });
        self.notice = Some((format!("Saving {} ...", file.display()), false));
        self.csv_job = Some(FileJob { file, done, start, rx });
    }

    /// Report a file once it is written; show a saved scan once it is read.
    fn poll_csv(&mut self) {
        if let Some(job) = &self.csv_job
            && let Ok(r) = job.rx.try_recv()
        {
            let job = self.csv_job.take().unwrap();
            self.notice = Some(match r {
                Ok(()) => (format!("{} {} ({:.1} s)", job.done, job.file.display(), job.start.elapsed().as_secs_f32()), false),
                Err(e) => (format!("Could not save {}: {e}", job.file.display()), true),
            });
        }
        if let Some(rx) = &self.opening
            && let Ok(r) = rx.try_recv()
        {
            self.opening = None;
            match r {
                Ok((saved, file)) => {
                    let name = file.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                    let mark = format!("Saved scan {name} from {}: may be out of date, F5 scans again", win::filetime_local(saved.saved_at));
                    let root = saved.tree.path(saved.tree.root);
                    match self.session.open_saved(saved.tree, saved.root_link) {
                        Ok(()) => {
                            self.target = root;
                            self.keep_place = None;
                            self.error = None;
                            self.notice = None;
                            self.on_scanned();
                            self.saved_from = Some(mark);
                        }
                        Err(why) => self.notice = Some((why.into(), true)),
                    }
                }
                Err(e) => self.notice = Some((e, true)),
            }
        }
    }

    /// Save the scan as a `.dtree` file, to open again later.
    fn save_scan(&mut self) {
        if self.saving() {
            return;
        }
        let Some(t) = self.session.tree() else { return };
        let base: String = t.path(t.root).chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
        let base = base.trim_matches('_');
        let suggested = format!("disktree_{}.dtree", if base.is_empty() { "scan" } else { base });
        let Some(file) = win::file_dialog(self.hwnd, Some(&suggested), "disktree scan", "dtree") else { return };
        let start = Instant::now();
        let mut buf = Vec::new();
        if let Err(e) = t.save(&mut buf, win::now_filetime(), self.session.root_link()) {
            self.notice = Some((format!("Could not save the scan: {e}"), true));
            return;
        }
        self.write_in_background(file, buf, "Saved the scan to".into(), start);
    }

    /// Ask for a `.dtree` file and open it.
    fn open_scan(&mut self) {
        if let Some(file) = win::file_dialog(self.hwnd, None, "disktree scan", "dtree") {
            self.open_scan_file(file);
        }
    }

    /// Read a saved scan on a worker; [`Self::poll_csv`] shows it.
    fn open_scan_file(&mut self, file: PathBuf) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = self.ctx.clone();
        let _ = std::thread::Builder::new().name("open".into()).spawn(move || {
            let r = std::fs::read(&file)
                .map_err(|e| e.to_string())
                .and_then(|b| crate::model::Tree::load(&b))
                .map(|saved| (saved, file.clone()))
                .map_err(|e| format!("Could not open {}: {e}", file.display()));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.notice = Some(("Opening the saved scan ...".into(), false));
        self.opening = Some(rx);
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let Some(t) = self.session.tree() else { return };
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
        let Some(t) = self.session.tree() else { return };
        for a in t.ancestry(n) {
            if a != n {
                self.expanded.insert(a);
            }
        }
        self.selected = n;
        self.scroll_to_selected = true;
        self.scroll_align = Some(Align::Center);
        self.rows_dirty = true;
    }

    fn set_focus(&mut self, n: u32) {
        let Some(t) = self.session.tree() else { return };
        let d = if t.node(n).is_dir() { n } else { t.node(n).parent };
        if d != NONE {
            self.focus = d;
        }
    }

    // ---------------------------------------------------------------- UI parts

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        // A narrow window gets a compact toolbar: the right-hand buttons show
        // only their icons (the tooltips still say what they do) and the
        // path box takes what is left, so nothing overlaps.
        let compact = ui.available_width() < 1080.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // Wordmark.
            ui.label(RichText::new("disk").font(FontId::new(17.0, icons::semibold())).color(pal().text));
            ui.add_space(-8.0);
            ui.label(RichText::new("tree").font(FontId::new(17.0, icons::semibold())).color(pal().accent));
            ui.add_space(6.0);
            let busy = self.session.is_busy();
            let mut chosen: Option<String> = None;
            let mut refresh = false;
            ui.add_enabled_ui(!busy, |ui| {
                let picker = egui::ComboBox::from_id_salt("drive_picker")
                    .width(if compact { 170.0 } else { 250.0 })
                    .height(640.0)
                    .selected_text(self.target_text())
                    .show_ui(ui, |ui| {
                        ui.set_min_width(460.0);
                        if self.drives_rx.is_some() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Looking for drives...");
                            });
                        }
                        for d in &self.drive_list {
                            if drive_row(ui, d, d.root.eq_ignore_ascii_case(&self.target)).clicked() {
                                chosen = Some(d.root.clone());
                            }
                        }
                        ui.separator();
                        if ui.button(icon_text(icons::REFRESH, "Refresh drive list")).clicked() {
                            refresh = true;
                        }
                    });
                picker.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Drive"));
            });
            if refresh {
                self.refresh_drives(ui.ctx());
            }
            if let Some(root) = chosen {
                self.target = root;
                self.start_scan();
            }
            // Room for Scan and the right-hand buttons.
            let reserve = if compact { 230.0 } else { 460.0 };
            let te = ui.add_sized(
                [(ui.available_width() - reserve).clamp(110.0, 260.0), 26.0],
                egui::TextEdit::singleline(&mut self.target)
                    .id(egui::Id::unique("target_path"))
                    .hint_text(if cfg!(windows) { "Folder or \\\\server\\share   Ctrl+L" } else { "Folder   Ctrl+L" }),
            );
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if busy {
                if ui.add(egui::Button::new(icon_text(icons::STOP, "Stop")).min_size(Vec2::new(84.0, 26.0))).clicked()
                {
                    self.session.stop_scan();
                }
            } else {
                let scan_btn = egui::Button::new(
                    icon_text(icons::PLAY, "Scan").color(pal().on_accent),
                )
                .fill(pal().accent)
                .min_size(Vec2::new(84.0, 26.0));
                if ui.add(scan_btn).on_hover_text("Scan (F5)
Ctrl+F5: scan only the selected folder again").clicked() || enter {
                    self.target = normalise(&self.target);
                    self.start_scan();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(icons::icon(icons::SETTINGS, 14.0, pal().text_dim, "Options"), |ui| {
                    ui.set_min_width(300.0);
                    // No MFT, streams or Explorer on Linux: only the scan file.
                    if cfg!(windows) {
                        ui.label(RichText::new("Scanning").font(FontId::new(13.0, icons::semibold())));
                        ui.checkbox(&mut self.force_walk, "Walk folders instead of reading the MFT").on_hover_text(
                            "Enumerate folders instead of reading the master file table.\nSlower, but needs no admin rights.",
                        );
                        ui.checkbox(&mut self.quick_walk, "Quick walk (skip alternate data streams)").on_hover_text(
                            "When walking folders, don't ask each file for its streams.\nAbout 3x faster on a system drive, but alternate data streams\nare not counted. Network drives always skip them.",
                        );
                        ui.separator();
                        ui.label(RichText::new("Explorer").font(FontId::new(13.0, icons::semibold())));
                        let mut on = self.explorer_menu.is_some();
                        let other = self.explorer_menu.as_deref().filter(|p| {
                            std::env::current_exe().map(|e| !e.to_string_lossy().eq_ignore_ascii_case(p)).unwrap_or(false)
                        });
                        let mut hover = String::from(
                            "Adds \"Scan with disktree\" when you right-click a folder, a drive,\nor the empty space inside a folder. Only for your user account;\nno administrator rights needed. Untick to remove it again.\n\nOn Windows 11 it is under \"Show more options\" (Shift+F10).",
                        );
                        if let Some(p) = other {
                            hover.push_str(&format!("\n\nNow it starts {p}.\nUntick and tick again to use this copy."));
                        }
                        if ui.checkbox(&mut on, "\"Scan with disktree\" in the right-click menu").on_hover_text(hover).changed() {
                            self.notice = Some(match win::set_explorer_menu(on) {
                                Ok(()) if on => ("Added \"Scan with disktree\" to Explorer's right-click menu.".into(), false),
                                Ok(()) => ("Removed \"Scan with disktree\" from Explorer's right-click menu.".into(), false),
                                Err(e) => (format!("Explorer menu: {e}"), true),
                            });
                            self.explorer_menu = win::explorer_menu();
                        }
                        ui.separator();
                    }
                    ui.label(RichText::new("Scan file").font(FontId::new(13.0, icons::semibold())));
                    let idle = !self.session.is_busy();
                    if ui
                        .add_enabled(idle && self.session.tree().is_some(), egui::Button::new("Save this scan..."))
                        .on_hover_text("Keep this scan in a .dtree file, to open again later without scanning\n(useful after a long scan of a network share).")
                        .clicked()
                    {
                        ui.close();
                        self.save_scan();
                    }
                    if ui.add_enabled(idle, egui::Button::new("Open a saved scan...")).on_hover_text("Show a scan saved earlier. F5 scans that place again.").clicked() {
                        ui.close();
                        self.open_scan();
                    }
                    ui.separator();
                    ui.label(RichText::new(concat!("disktree ", env!("CARGO_PKG_VERSION"))).small().color(pal().text_dim)).on_hover_text(
                        if cfg!(windows) {
                            "Read-only disk space analyser. If it ever crashes, the details are in\n%APPDATA%\\disktree\\crash.log"
                        } else {
                            "Read-only disk space analyser. If it ever crashes, the details are in\n~/.config/disktree/crash.log"
                        },
                    );
                });
                if !cfg!(windows) {
                    // No admin relaunch on Linux.
                } else if self.elevated {
                    // The badge is also the way back: a click opens one item.
                    let badge = pill(ui, icons::SHIELD, if compact { "Admin" } else { "Administrator" }, pal().accent);
                    let badge = ui
                        .interact(badge.rect, badge.id.with("admin_menu"), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Running as administrator: whole NTFS drives are read from the MFT in seconds.\nClick for the option to restart without.");
                    badge.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Administrator"));
                    egui::Popup::menu(&badge).show(|ui| {
                        let busy = self.session.is_busy();
                        if ui
                            .add_enabled(!busy, egui::Button::new("Restart without administrator rights"))
                            .on_hover_text("Open this folder again as your normal user: deletes and the Windows menu then run without admin rights. Scans walk folders (slower).")
                            .on_disabled_hover_text("Wait for the current scan or delete to finish.")
                            .clicked()
                        {
                            self.run_as_user(ui.ctx());
                        }
                    });
                } else if toolbar_button(ui, icons::SHIELD, "Run as administrator", compact, true)
                    .on_hover_text(
                        "Reading the master file table needs admin rights and is much faster.\nWindows will ask you to approve (UAC).",
                    )
                    .clicked()
                {
                    self.run_as_admin(ui.ctx());
                }
                if self.session.tree().is_some()
                    && toolbar_button(ui, icons::SAVE, "Save as CSV", compact, !busy)
                        .on_hover_text("Save every file and folder of this scan as a CSV file (opens in Excel).")
                        .clicked()
                {
                    self.save_csv(false);
                }
            });
        });
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let mut show_unreadable = false;
        ui.horizontal(|ui| {
            if let Some(r) = self.session.scanning() {
                ui.spinner();
                let done = r.progress.files.load(Ordering::Relaxed);
                let total = r.progress.total.load(Ordering::Relaxed);
                let what = if total > 0 {
                    format!("{} / {} records", count(done), count(total))
                } else {
                    format!("{} entries", count(done))
                };
                ui.label(format!(
                    "Scanning {}  ·  {}  ·  {}  ·  {:.1} s",
                    r.path,
                    r.progress.phase(),
                    what,
                    r.started.elapsed().as_secs_f64()
                ));
                return;
            }
            if let Some(path) = self.session.deleting() {
                ui.spinner();
                ui.label(format!("Deleting {path} ..."));
                return;
            }
            if let Some(e) = &self.error {
                ui.colored_label(pal().bad, format!("Scan failed: {e}"));
                return;
            }
            if !self.marked.is_empty()
                && let Some(t) = self.session.tree()
            {
                let items = t.without_nested(&self.marked);
                let size: u64 = items.iter().map(|&n| t.node(n).t_alloc).sum();
                ui.colored_label(pal().accent, format!("{} marked ({size})", plural(self.marked.len(), "item"), size = bytes(size)))
                    .on_hover_text(format!("Delete: to the {BIN}\nShift+Delete: permanently\nCtrl+click: mark or unmark\nEsc: unmark"));
                ui.label(RichText::new("Delete to remove · Esc to unmark").color(pal().text_dim));
                return;
            }
            if let Some((msg, bad)) = &self.notice {
                let c = if *bad { pal().bad } else { pal().accent };
                ui.colored_label(c, msg);
                ui.separator();
            }
            let Some(t) = self.session.tree() else {
                ui.label("Pick a drive to scan. Scanning only reads; nothing is deleted unless you ask and confirm.");
                return;
            };
            // The caveats first, so a narrow window never cuts them off.
            if let Some(s) = &self.saved_from {
                ui.colored_label(pal().warn, s);
                ui.separator();
            }
            if let Some(n) = &t.stats.note {
                ui.colored_label(pal().warn, n);
                ui.separator();
            }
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
                    "{}: {} used of {}, {} free · scanned {:.1}% of used",
                    if cfg!(windows) { "Windows" } else { "Disk" },
                    bytes(v.used()),
                    bytes(v.total),
                    bytes(v.free),
                    percent(c, v.used())
                ));
            }
            if t.stats.errors > 0 {
                ui.separator();
                if ui
                    .link(format!("{} folders unreadable", count(t.stats.errors)))
                    .on_hover_text("List them on the Search tab (is:unreadable).")
                    .clicked()
                {
                    show_unreadable = true;
                }
            }
            if t.stats.stream_errors > 0 {
                ui.separator();
                ui.label(format!("{} items: streams unreadable", count(t.stats.stream_errors))).on_hover_text(
                    "Their size on disk is the folder listing's figure, which leaves out alternate data streams.",
                );
            }
        });
        if show_unreadable {
            self.show_unreadable();
        }
    }

    /// The start screen: one card per drive, local first, then network.
    fn welcome(&mut self, ui: &mut egui::Ui) {
        let mut chosen: Option<String> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let full = ui.available_width();
            let w = full.min(980.0);
            let pad = ((full - w) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.add_space(36.0);
                    ui.label(RichText::new("What do you want to scan?").font(FontId::new(24.0, icons::semibold())).color(pal().text));
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Scanning only reads. Nothing is deleted unless you ask and confirm.").color(pal().text_dim),
                    );
                    if let Some(e) = &self.error {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(icons::icon(icons::WARNING, 14.0, pal().bad, "!"));
                            ui.colored_label(pal().bad, e);
                        });
                    }
                    let groups = [
                        ("This PC", self.drive_list.iter().filter(|d| d.kind != win::DriveKind::Network).collect::<Vec<_>>()),
                        ("Network drives", self.drive_list.iter().filter(|d| d.kind == win::DriveKind::Network).collect()),
                    ];
                    for (title, list) in groups {
                        if list.is_empty() {
                            continue;
                        }
                        ui.add_space(22.0);
                        ui.label(RichText::new(title).font(FontId::new(13.0, icons::semibold())).color(pal().text_dim));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(12.0, 12.0);
                            for d in list {
                                if drive_card(ui, d).clicked() {
                                    chosen = Some(d.root.clone());
                                }
                            }
                        });
                    }
                    if self.drives_rx.is_some() && self.drive_list.is_empty() {
                        ui.add_space(22.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Looking for drives...").color(pal().text_dim));
                        });
                    }
                    ui.add_space(26.0);
                    ui.label(
                        RichText::new(if cfg!(windows) {
                            "Or type a folder or \\\\server\\share in the path box above (Ctrl+L) and press Enter."
                        } else {
                            "Or type a folder in the path box above (Ctrl+L) and press Enter."
                        })
                            .color(pal().text_dim),
                    );
                });
            });
        });
        if let Some(root) = chosen {
            self.target = root;
            self.start_scan();
        }
    }

    /// Progress card shown in place of the results during a first scan.
    fn scan_card(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.session.scanning() else { return };
        let done = r.progress.files.load(Ordering::Relaxed);
        let total = r.progress.total.load(Ordering::Relaxed);
        let secs = r.started.elapsed().as_secs_f32();
        let path = r.path.clone();
        let phase = if r.stopped.is_some() { "stopping, keeping what was read".to_string() } else { r.progress.phase().to_string() };
        let mut stop = false;
        let size = Vec2::new(520.0_f32.min(ui.available_width() - 20.0), 150.0);
        let rect = Rect::from_center_size(ui.max_rect().center() - Vec2::new(0.0, 40.0), size);
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            pal().card,
            Stroke::new(1.0, pal().card_stroke),
            StrokeKind::Inside,
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(22.0)), |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(18.0).color(pal().accent));
                ui.add_space(4.0);
                ui.label(RichText::new("Scanning").font(FontId::new(18.0, icons::semibold())).color(pal().text));
            });
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(&path).color(pal().text)).truncate());
            ui.add_space(12.0);
            // The bar: real progress when the MFT gives a record count,
            // otherwise a moving segment.
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(bar, CornerRadius::same(3), pal().wash(18));
            if total > 0 {
                let f = (done as f32 / total as f32).clamp(0.0, 1.0);
                p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * f, bar.height())), CornerRadius::same(3), pal().accent);
            } else {
                let seg = bar.width() * 0.25;
                let t = (secs * 0.6).fract();
                let x0 = bar.min.x - seg + (bar.width() + seg) * t;
                let r = Rect::from_min_max(Pos2::new(x0.max(bar.min.x), bar.min.y), Pos2::new((x0 + seg).min(bar.max.x), bar.max.y));
                p.rect_filled(r, CornerRadius::same(3), pal().accent);
            }
            ui.add_space(10.0);
            let what = if total > 0 {
                format!("{} of {} records", count(done), count(total))
            } else {
                format!("{} items found", count(done))
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{phase} · {what} · {secs:.1} s")).color(pal().text_dim));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(icon_text(icons::STOP, "Stop")).min_size(Vec2::new(84.0, 26.0))).clicked() {
                        stop = true;
                    }
                });
            });
        });
        if stop {
            self.session.stop_scan();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }

    fn node_menu(&mut self, ui: &mut egui::Ui, n: u32) {
        let Some(t) = self.session.tree() else { return };
        let path = t.path(n);
        let is_dir = t.node(n).is_dir();
        let synthetic = t.is_synthetic(n);
        if ui.add_enabled(!synthetic, egui::Button::new(SHOW_IN)).clicked() {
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
        if is_dir && ui.add_enabled(self.session.rescan_blocked(n).is_none(), egui::Button::new("Scan this folder again")).clicked() {
            self.rescan_folder(n);
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(self.session.delete_blocked(n).is_none(), egui::Button::new(format!("Delete ({BIN})..."))).clicked() {
            self.ask_delete(n, false);
            ui.close();
        }
        if ui.add_enabled(self.session.delete_blocked(n).is_none(), egui::Button::new("Delete permanently...")).clicked() {
            self.ask_delete(n, true);
            ui.close();
        }
    }

    fn tree_table(&mut self, ui: &mut egui::Ui) {
        if self.rows_dirty {
            self.rebuild_rows();
        }
        if self.session.tree().is_none() {
            return;
        }
        let scroll_row = if self.scroll_to_selected {
            self.scroll_to_selected = false;
            self.rows.iter().position(|r| r.0 == self.selected)
        } else {
            None
        };
        let mut clicked: Option<u32> = None;
        let mut primary = false;
        let mut toggle: Option<u32> = None;
        let mut focus_to: Option<u32> = None;
        let mut new_sort: Option<SortCol> = None;
        let weight = self.weight;

        // Every column can be dragged. When the window (and so the table)
        // changes width, Name takes the difference and the other columns keep
        // the widths you gave them; Modified fills whatever is left.
        let avail_w = ui.available_width();
        if self.col_w[0] > 0.0 && self.tree_w > 0.0 && (avail_w - self.tree_w).abs() > 0.5 {
            self.col_w[0] = (self.col_w[0] + avail_w - self.tree_w).max(220.0);
            self.tree_gen = self.tree_gen.wrapping_add(1);
        }
        self.tree_w = avail_w;
        let w = self.col_w;
        let init = |i: usize, d: f32| if w[i] > 0.0 { w[i] } else { d };
        let others: f32 = (1..5).map(|i| init(i, 90.0)).sum::<f32>() + 122.0 + 60.0;
        // First draw: Name gets everything the other columns' defaults leave.
        let name_col = Column::initial(if w[0] > 0.0 { w[0] } else { (avail_w - (84.0 + 84.0 + 110.0 + 80.0 + 120.0) - 60.0).max(220.0) });
        // Header 22 px, rows ROW_H: what one Page Up / Page Down moves.
        self.tree_page = (((ui.available_height() - 22.0) / ROW_H).floor() as usize).saturating_sub(1).max(1);
        let mut tb = TableBuilder::new(ui)
            .id_salt(("tree", self.tree_gen))
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(Align::Center))
            .column(name_col.at_least(160.0).at_most((avail_w - others).max(160.0)).clip(true).resizable(true))
            .column(Column::initial(init(1, 84.0)).at_least(60.0))
            .column(Column::initial(init(2, 84.0)).at_least(60.0))
            .column(Column::initial(init(3, 110.0)).at_least(70.0))
            .column(Column::initial(init(4, 80.0)).at_least(50.0))
            .column(Column::remainder().at_least(122.0))
            .min_scrolled_height(0.0);
        let mut drawn_w = [0.0f32; 6];
        let mut name_edge = Pos2::ZERO;
        let native = self.hwnd.is_some();
        let mut menu_to: Option<u32> = None;
        // Header 22 px, rows ROW_H: what one Page Up / Page Down moves.
        if let Some(r) = scroll_row {
            tb = tb.scroll_to_row(r, self.scroll_align);
        }
        let (sort, desc) = (self.sort, self.sort_desc);
        let hdr = |ui: &mut egui::Ui, label: &str, col: SortCol, out: &mut Option<SortCol>| {
            let on = sort == col;
            let text = RichText::new(label).font(FontId::new(12.5, icons::semibold())).color(if on { pal().text } else { pal().text_dim });
            let mut clicked = ui.add(egui::Label::new(text).sense(Sense::click())).clicked();
            if on {
                let ch = if desc { icons::CHEVRON_DOWN } else { icons::CHEVRON_UP };
                clicked |= ui.add(egui::Label::new(icons::icon(ch, 9.0, pal().accent, if desc { "v" } else { "^" })).sense(Sense::click())).clicked();
            }
            if clicked {
                *out = Some(col);
            }
        };
        let tree = self.session.tree().unwrap();
        let rows = &self.rows;
        let selected = self.selected;
        let marked = &self.marked;
        let expanded = &self.expanded;
        let kinds = self.session.kinds();
        tb.header(22.0, |mut h| {
            h.col(|ui| {
                drawn_w[0] = ui.max_rect().width();
                name_edge = ui.max_rect().right_center();
                hdr(ui, "Name", SortCol::Name, &mut new_sort)
            });
            h.col(|ui| {
                drawn_w[1] = ui.max_rect().width();
                hdr(ui, "Size", SortCol::Size, &mut new_sort)
            });
            h.col(|ui| {
                drawn_w[2] = ui.max_rect().width();
                hdr(ui, "On disk", SortCol::Alloc, &mut new_sort)
            });
            h.col(|ui| {
                drawn_w[3] = ui.max_rect().width();
                ui.label(RichText::new("% of parent").font(FontId::new(12.5, icons::semibold())).color(pal().text_dim));
            });
            h.col(|ui| {
                drawn_w[4] = ui.max_rect().width();
                hdr(ui, "Files", SortCol::Files, &mut new_sort)
            });
            h.col(|ui| {
                drawn_w[5] = ui.max_rect().width();
                hdr(ui, "Modified", SortCol::Modified, &mut new_sort)
            });
        })
        .body(|body| {
            body.rows(ROW_H, rows.len(), |mut row| {
                let (n, depth) = rows[row.index()];
                let nd = tree.node(n);
                row.set_selected(if marked.is_empty() { n == selected } else { marked.contains(&n) });
                let has_kids = !tree.children(n).is_empty();
                row.col(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_space(depth as f32 * 16.0);
                    // Expander chevron.
                    let (cr, cresp) = ui.allocate_exact_size(Vec2::new(16.0, ROW_H), Sense::click());
                    if has_kids {
                        let open = expanded.contains(&n);
                        let col = if cresp.hovered() { pal().text } else { pal().text_dim };
                        let ch = if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
                        icons::paint(ui.painter(), cr.center(), ch, 9.0, col, if open { "v" } else { ">" });
                        if cresp.clicked() {
                            toggle = Some(n);
                        }
                    }
                    // Folder or file icon (files tinted by kind).
                    let (ir, _) = ui.allocate_exact_size(Vec2::new(18.0, ROW_H), Sense::hover());
                    let (ch, col) = if nd.has(flags::REPARSE) {
                        (icons::LINK, pal().text_dim)
                    } else if nd.is_dir() {
                        (icons::FOLDER, if nd.has(flags::SYNTHETIC) { pal().text_dim } else { pal().folder_icon })
                    } else {
                        (icons::PAGE, kinds[n as usize].color())
                    };
                    icons::paint(ui.painter(), ir.center(), ch, 14.0, col, "");
                    let mut name = RichText::new(tree.name(n));
                    if nd.is_dir() {
                        name = name.color(pal().text);
                    } else {
                        name = name.color(pal().text_quiet);
                    }
                    if nd.has(flags::SYNTHETIC) {
                        name = name.italics().color(pal().warn);
                        ui.label(name).on_hover_text(UNSCANNED_HELP);
                    } else {
                        ui.label(name);
                    }
                    if nd.has(flags::REPARSE) && nd.is_dir() {
                        tag(ui, "link, not followed", pal().text_dim);
                    }
                    if nd.has(flags::LINK_DUP) {
                        tag(ui, "hard link, counted elsewhere", pal().text_dim);
                    }
                    if nd.has(flags::ERROR) {
                        tag(ui, "partly unreadable", pal().bad);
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
                        painter.rect_filled(bar, CornerRadius::same(2), pal().track);
                        let mut fill = bar;
                        fill.set_width(bar.width() * (p as f32 / 100.0).clamp(0.0, 1.0));
                        painter.rect_filled(fill, CornerRadius::same(2), pal().accent.gamma_multiply(0.75));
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
                    primary = true;
                }
                if resp.double_clicked() && has_kids {
                    toggle = Some(n);
                }
                if resp.secondary_clicked() {
                    clicked = Some(n);
                    if native {
                        menu_to = Some(n);
                    }
                }
                if !native {
                resp.context_menu(|ui| {
                    let synthetic = tree.is_synthetic(n);
                    if ui.add_enabled(!synthetic, egui::Button::new(SHOW_IN)).clicked() {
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
                }
            });
        });
        if let Some(f) = focus_to {
            self.focus = f;
        }
        if menu_to.is_some() {
            self.menu_req = menu_to;
        }
        if drawn_w[0] > 0.0 {
            self.col_w = drawn_w;
            self.name_edge = name_edge;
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
            self.nav_list = false;
            if primary {
                let ctrl = ui.input(|i| i.modifiers.command);
                self.mark_click(n, ctrl);
            }
            self.selected = n;
            self.set_focus_if_outside(n);
        }
    }

    /// Keep the treemap showing the selection: move focus up when the
    /// selected node is outside the current focus.
    fn set_focus_if_outside(&mut self, n: u32) {
        let Some(t) = self.session.tree() else { return };
        if !t.ancestry(n).contains(&self.focus) {
            self.set_focus(n);
        }
    }


    fn treemap(&mut self, ui: &mut egui::Ui) {
        let Some(t) = self.session.tree() else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("No scan yet").weak()));
            return;
        };
        // Breadcrumb + controls.
        let mut new_focus = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .add_enabled(self.focus != t.root, egui::Button::new(icons::icon(icons::UP, 12.0, pal().text, "Up")))
                .on_hover_text("Up one level (Backspace)")
                .clicked()
            {
                new_focus = Some(t.node(self.focus).parent);
            }
            ui.add_space(4.0);
            let chain = t.ancestry(self.focus);
            let last = chain.len().saturating_sub(1);
            for (k, a) in chain.into_iter().enumerate() {
                if k > 0 {
                    ui.label(icons::icon(icons::CHEVRON_RIGHT, 8.0, pal().text_dim, ">"));
                }
                let name = t.name(a);
                // A root keeps its `/` on Linux; `C:\` shows as `C:`.
                let text = RichText::new(if name.len() > 1 { name.trim_end_matches(SEP) } else { name });
                let text = if k == last { text.font(FontId::new(13.5, icons::semibold())).color(pal().text) } else { text.color(pal().text_dim) };
                if ui.add(egui::Button::new(text).frame(false)).clicked() {
                    new_focus = Some(a);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let mut w = self.weight;
                segmented(ui, &mut w, &[(Weight::Size, "Size"), (Weight::Alloc, "On disk")]);
                ui.label(RichText::new("Area").color(pal().text_dim));
                if w != self.weight {
                    self.weight = w;
                    self.tiles_key.0 = NONE;
                    self.picked = None;
                }
            });
        });
        // Legend: the kinds present in this scan, plus the two special blocks.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for k in Kind::LEGEND.iter().chain([Kind::Unscanned].iter()) {
                if self.kinds_present[*k as usize] {
                    swatch(ui, k.color());
                    ui.label(RichText::new(k.label()).small().color(pal().text_dim));
                    ui.add_space(6.0);
                }
            }
            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(2), pal().folder);
            hatch(ui.painter(), r, 4.0);
            ui.label(RichText::new("smaller items (zoom in)").small().color(pal().text_dim));
        });
        if let Some(f) = new_focus
            && f != NONE
        {
            self.focus = f;
            self.picked = None;
        }

        // Room for the one-line caption under the map: its row plus the
        // spacing before it, measured so the pane neither grows nor shrinks.
        let caption_h = ui.text_style_height(&egui::TextStyle::Small) + ui.spacing().item_spacing.y;
        let avail = ui.available_size() - Vec2::new(0.0, caption_h);
        let (resp, painter) = ui.allocate_painter(avail.max(Vec2::splat(10.0)), Sense::click());
        let area = resp.rect;
        let opts = LayoutOpts { weight: self.weight, ..Default::default() };
        let q = |v: f32| (v * 8.0).round() as i32;
        let key = (self.focus, [q(area.min.x), q(area.min.y), q(area.max.x), q(area.max.y)], self.weight == Weight::Alloc);
        if key != self.tiles_key {
            self.tiles = treemap::layout(
                t,
                self.focus,
                TRect::new(area.min.x as f64, area.min.y as f64, area.width() as f64, area.height() as f64),
                opts,
            );
            self.tiles_key = key;
        }

        // Snap edges to physical pixels so 1 px separators stay crisp at any scale.
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        let snap_rect = |r: Rect| Rect::from_min_max(Pos2::new(snap(r.min.x), snap(r.min.y)), Pos2::new(snap(r.max.x), snap(r.max.y)));
        let sep = (ppp.round().max(1.0)) / ppp; // one logical pixel, whole physical pixels
        let weight_text = |n: &crate::model::Node| bytes(if self.weight == Weight::Alloc { n.t_alloc } else { n.t_size });

        painter.rect_filled(area, CornerRadius::ZERO, pal().map_bg);
        // One mesh for all fills, in layout order (folders under their contents).
        let mut mesh = egui::Mesh::default();
        mesh.reserve_vertices(self.tiles.len() * 8);
        mesh.reserve_triangles(self.tiles.len() * 4);
        let mut labels: Vec<Label> = Vec::new();
        let mut hatches: Vec<Rect> = Vec::new();
        let border = opts.border as f32;
        for tile in &self.tiles {
            let nd = t.node(tile.node);
            match tile.kind {
                TileKind::Dir => {
                    if tile.depth == 0 {
                        continue;
                    }
                    let frame = snap_rect(to_rect(tile.frame));
                    if frame.width() <= 0.0 || frame.height() <= 0.0 {
                        continue;
                    }
                    // Neutral folder surface with a well for the contents: the
                    // well is map background, so file separators read as gaps.
                    mesh.add_colored_rect(frame, pal().folder);
                    if tile.depth == 1 {
                        outline(&mut mesh, frame, sep, pal().outline.gamma_multiply(0.45));
                    }
                    let well = snap_rect(to_rect(tile.inner));
                    if well.width() > 0.0 && well.height() > 0.0 {
                        mesh.add_colored_rect(well, pal().map_bg);
                    }
                    if tile.header > 0.0 {
                        let strip = Rect::from_min_size(
                            frame.min + Vec2::splat(border),
                            Vec2::new(frame.width() - 2.0 * border, tile.header as f32),
                        );
                        labels.push(Label { rect: strip, name: chain_name(t, tile), detail: weight_text(nd), color: pal().text, dim: pal().text_dim, center: true });
                    }
                }
                TileKind::File => {
                    let r = snap_rect(to_rect(tile.rect));
                    let q = Rect::from_min_max(r.min, r.max - Vec2::splat(sep));
                    if q.width() <= 0.0 || q.height() <= 0.0 {
                        continue;
                    }
                    mesh.add_colored_rect(q, self.session.kinds()[tile.node as usize].fill());
                    if q.width() > 56.0 && q.height() > 16.0 {
                        labels.push(Label { rect: q.shrink(1.0), name: t.name(tile.node).to_string(), detail: weight_text(nd), color: pal().file_text, dim: pal().file_text.gamma_multiply(0.8), center: false });
                    }
                }
                TileKind::Smaller(s) => {
                    let r = snap_rect(to_rect(tile.rect));
                    let q = Rect::from_min_max(r.min, r.max - Vec2::splat(sep));
                    if q.width() <= 0.0 || q.height() <= 0.0 {
                        continue;
                    }
                    mesh.add_colored_rect(q, pal().folder);
                    if q.width() > 10.0 && q.height() > 10.0 {
                        hatches.push(q);
                    }
                    if q.width() > 70.0 && q.height() > 16.0 {
                        labels.push(Label { rect: q.shrink(1.0), name: smaller_title(&s), detail: bytes(s.weight), color: pal().text_dim, dim: pal().text_dim, center: false });
                    }
                }
                TileKind::Own(b) => {
                    let r = snap_rect(to_rect(tile.rect));
                    let q = Rect::from_min_max(r.min, r.max - Vec2::splat(sep));
                    if q.width() <= 0.0 || q.height() <= 0.0 {
                        continue;
                    }
                    mesh.add_colored_rect(q, pal().folder.lerp_to_gamma(pal().outline, 0.22));
                    if q.width() > 70.0 && q.height() > 16.0 {
                        labels.push(Label { rect: q.shrink(1.0), name: "folder index".into(), detail: bytes(b), color: pal().text_dim, dim: pal().text_dim, center: false });
                    }
                }
            }
        }
        painter.add(egui::Shape::mesh(mesh));
        for h in &hatches {
            hatch(&painter, *h, 7.0);
        }
        let font = FontId::proportional(11.5);
        for l in labels {
            draw_label(&painter, &l, &font);
        }

        // Hover: brighten the tile a little and outline it; outline its folder quietly.
        self.hover_tile = None;
        if let Some(p) = resp.hover_pos()
            && let Some(tile) = treemap::hit_test(&self.tiles, p.x as f64, p.y as f64)
        {
            let idx = self.tiles.iter().position(|x| std::ptr::eq(x, tile));
            self.hover_tile = idx;
            let folder = match tile.kind {
                TileKind::File | TileKind::Dir => t.node(tile.node).parent,
                _ => tile.node,
            };
            if let Some(ft) = self.tiles.iter().find(|x| x.node == folder && x.is_dir() && x.depth > 0) {
                painter.rect_stroke(snap_rect(to_rect(ft.frame)), CornerRadius::ZERO, Stroke::new(1.0, pal().outline), StrokeKind::Inside);
            }
            let r = snap_rect(to_rect(if tile.is_dir() { tile.frame } else { tile.rect }));
            let r = if tile.is_dir() { r } else { Rect::from_min_max(r.min, r.max - Vec2::splat(sep)) };
            if !tile.is_dir() {
                painter.rect_filled(r, CornerRadius::ZERO, pal().wash(20));
            }
            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, pal().text.gamma_multiply(0.85)), StrokeKind::Inside);
        }
        // Selection: cyan with a dark inner line, so it stands out on any fill
        // and never looks like the hover outline.
        let sel_tile = match self.picked {
            Some(p) if p.node == self.selected => self.tiles.iter().find(|x| x.kind == p.kind && x.node == p.node),
            _ => self.tiles.iter().find(|x| x.node == self.selected && matches!(x.kind, TileKind::File | TileKind::Dir) && x.depth > 0),
        };
        if let Some(st) = sel_tile {
            let r = snap_rect(to_rect(if st.is_dir() { st.frame } else { st.rect }));
            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(2.0, pal().accent), StrokeKind::Inside);
            painter.rect_stroke(r.shrink(2.0), CornerRadius::ZERO, Stroke::new(1.0, pal().map_bg), StrokeKind::Inside);
        }

        let hover = self.hover_tile.map(|i| self.tiles[i]);
        let resp = match hover {
            Some(h) => {
                let tip = tile_description(t, &h, self.weight);
                resp.on_hover_text_at_pointer(tip)
            }
            None => resp,
        };
        if let Some(h) = hover {
            if resp.clicked() || resp.secondary_clicked() {
                match h.kind {
                    TileKind::File | TileKind::Dir => {
                        self.picked = None;
                        self.nav_list = false;
                        self.marked.clear();
                        self.select(h.node);
                    }
                    _ => {
                        // Aggregates have no path of their own: select their folder.
                        self.nav_list = false;
                        self.marked.clear();
                        self.select(h.node);
                        self.picked = Some(h);
                    }
                }
            }
            if resp.double_clicked() {
                let t = self.session.tree().unwrap();
                match h.kind {
                    TileKind::File => self.set_focus(t.node(h.node).parent),
                    _ => self.focus = h.node,
                }
                self.picked = None;
            }
        }
        let sel = self.selected;
        // Files and folders get the Windows menu; aggregate blocks, which
        // have no path of their own, get disktree's menu for their folder.
        let native_tile = self.hwnd.is_some() && hover.is_some_and(|h| matches!(h.kind, TileKind::File | TileKind::Dir) && h.depth > 0);
        if native_tile && resp.secondary_clicked() {
            self.menu_req = hover.map(|h| h.node);
        } else {
            resp.context_menu(|ui| {
                if sel != NONE {
                    self.node_menu(ui, sel);
                }
            });
        }

        // Details of the selection (path, size, folder context) under the map.
        let t = self.session.tree().unwrap();
        let detail = match self.picked {
            Some(p) if p.node == self.selected => tile_description(t, &p, self.weight).replace('\n', " · "),
            _ if self.selected != NONE => {
                let st = Tile { node: self.selected, rect: TRect::default(), depth: 0, kind: if t.node(self.selected).is_dir() { TileKind::Dir } else { TileKind::File }, frame: TRect::default(), inner: TRect::default(), header: 0.0, chain_top: NONE };
                tile_description(t, &st, self.weight).replace('\n', " · ")
            }
            _ => String::new(),
        };
        ui.add(egui::Label::new(RichText::new(detail).small().color(pal().text_dim)).truncate());
        // Fill the panel exactly: egui shrinks a panel to its content, so even
        // a fraction of a pixel left unused would make the map creep smaller
        // frame by frame. (allocate_space would add item spacing and grow it.)
        ui.expand_to_include_y(ui.max_rect().max.y);
    }

    /// A list of items, largest first (Largest files, search results).
    /// Returns the item clicked and the item right-clicked.
    fn item_table(&self, ui: &mut egui::Ui, id: &str, items: &[u32], scroll_to: Option<usize>) -> (Option<u32>, Option<u32>) {
        let Some(t) = self.session.tree() else { return (None, None) };
        let mut pick = None;
        let mut menu = None;
        let native = self.hwnd.is_some();
        let mut table = TableBuilder::new(ui);
        if let Some(i) = scroll_to {
            table = table.scroll_to_row(i, None);
        }
        table
            .id_salt(id)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(Align::Center))
            .sense(Sense::click())
            .column(Column::initial(80.0))
            .column(Column::initial(180.0).at_least(80.0).clip(true).resizable(true))
            .column(Column::remainder().clip(true))
            .header(20.0, |mut h| {
                h.col(|ui| {
                    ui.strong("On disk");
                });
                h.col(|ui| {
                    ui.strong("Name");
                });
                h.col(|ui| {
                    ui.strong("In folder");
                });
            })
            .body(|body| {
                body.rows(ROW_H, items.len(), |mut row| {
                    let n = items[row.index()];
                    row.set_selected(if self.marked.is_empty() { n == self.selected } else { self.marked.contains(&n) });
                    row.col(|ui| right(ui, &bytes(crate::search::size_of(t.node(n)))));
                    row.col(|ui| {
                        let nd = t.node(n);
                        if nd.is_dir() {
                            ui.label(icons::icon(icons::FOLDER, 13.0, pal().folder_icon, ""));
                        } else {
                            let c = self.session.kinds()[n as usize].color();
                            ui.painter().rect_filled(
                                Rect::from_center_size(ui.cursor().min + Vec2::new(4.0, ROW_H / 2.0), Vec2::splat(8.0)),
                                CornerRadius::same(2),
                                c,
                            );
                            ui.add_space(12.0);
                        }
                        ui.label(t.name(n)).on_hover_text(t.path(n));
                    });
                    row.col(|ui| {
                        let p = t.node(n).parent;
                        if p != NONE {
                            let full = t.path(p);
                            let root = t.path(t.root);
                            let rel = full.strip_prefix(root.as_str()).map(|r| r.trim_start_matches(SEP)).unwrap_or(&full);
                            let shown = if rel.is_empty() { "(top level)".to_string() } else { tail_fit(ui, rel) };
                            ui.label(RichText::new(shown).color(pal().text_dim)).on_hover_text(full.as_str());
                        }
                    });
                    let r = row.response();
                    if r.clicked() || r.secondary_clicked() {
                        pick = Some(n);
                    }
                    if r.secondary_clicked() {
                        menu = Some(n);
                    }
                    if !native {
                        r.context_menu(|ui| {
                            if ui.button(SHOW_IN).clicked() {
                                win::show_in_explorer(&t.path(n));
                                ui.close();
                            }
                            if ui.button("Copy path").clicked() {
                                ui.ctx().copy_text(t.path(n));
                                ui.close();
                            }
                        });
                    }
                });
            });
        (pick, menu)
    }

    /// Show a clicked list item in the tree and the map; open the Windows
    /// menu for a right-clicked one.
    fn after_item_click(&mut self, pick: Option<u32>, menu: Option<u32>) {
        if self.hwnd.is_some() && menu.is_some() {
            self.menu_req = menu;
        }
        if let Some(n) = pick {
            if menu.is_none() {
                let ctrl = self.ctx.input(|i| i.modifiers.command);
                self.mark_click(n, ctrl);
            }
            self.nav_list = true;
            self.select(n);
            self.set_focus(n);
        }
    }

    fn search_panel(&mut self, ui: &mut egui::Ui) {
        let has_tree = self.session.tree().is_some();
        let mut go = false;
        ui.horizontal(|ui| {
            let id = egui::Id::unique("search_box");
            let w = (ui.available_width() - 70.0).max(80.0);
            let te = ui.add_sized(
                [w, 26.0],
                egui::TextEdit::singleline(&mut self.search.text).id(id).hint_text("*.mov  >1GB  type:video   Ctrl+F"),
            );
            if std::mem::take(&mut self.search.focus) {
                te.request_focus();
            }
            go |= te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            go |= ui.add_enabled(has_tree, egui::Button::new(icon_text(icons::SEARCH, "Find")).min_size(Vec2::new(0.0, 26.0))).clicked();
        });
        if go && has_tree {
            self.run_search();
        }
        match &self.search.found {
            None => {
                ui.add_space(6.0);
                if !has_tree {
                    ui.label("Scan a drive or folder first.");
                    ui.add_space(6.0);
                }
                search_help(ui);
            }
            Some(Err(e)) => {
                ui.add_space(6.0);
                ui.label(RichText::new(e).color(pal().bad));
                ui.add_space(6.0);
                search_help(ui);
            }
            Some(Ok(found)) => {
                let mut save = false;
                ui.horizontal(|ui| {
                    let what = if found.items.len() == 1 { "item" } else { "items" };
                    ui.label(format!("{} {what} \u{b7} {} on disk", count(found.items.len() as u64), bytes(found.alloc)))
                        .on_hover_text(format!("Size {}. Searched in {:.2} s.", bytes(found.size), self.search.took.as_secs_f32()));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        save = ui
                            .add_enabled(!found.items.is_empty(), egui::Button::new(icon_text(icons::SAVE, "Save as CSV")))
                            .on_hover_text("Save these results as a CSV file")
                            .clicked();
                    });
                });
                if save {
                    self.save_csv(true);
                    return;
                }
                let scroll = self.list_scroll.take();
                let Some(Ok(found)) = &self.search.found else { return };
                let (pick, menu) = self.item_table(ui, "search_results", &found.items, scroll);
                self.after_item_click(pick, menu);
            }
        }
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.side, SideTab::Largest, "Largest files");
            ui.selectable_value(&mut self.side, SideTab::Types, "By file type");
            ui.selectable_value(&mut self.side, SideTab::Search, "Search").on_hover_text("Find files by name, size, date or type (Ctrl+F)");
        });
        ui.separator();
        if self.side == SideTab::Search {
            self.search_panel(ui);
            return;
        }
        let Some(t) = self.session.tree() else { return };
        match self.side {
            SideTab::Search => {}
            SideTab::Largest => {
                let scroll = self.list_scroll.take();
                let (pick, menu) = self.item_table(ui, "largest", &self.largest, scroll);
                self.after_item_click(pick, menu);
            }
            SideTab::Types => {
                let total = t.node(t.root).t_alloc.max(1);
                let mut open_ext: Option<String> = None;
                TableBuilder::new(ui)
                    .id_salt("types")
                    .striped(true)
                    .sense(Sense::click())
                    .cell_layout(egui::Layout::left_to_right(Align::Center))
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
                                let c = if s.ext == 0 { Kind::Other.color() } else { kind_of(&t.exts[s.ext as usize]).color() };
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
                            // An extension a search word can say exactly (no spaces or wildcards).
                            let plain = |e: &str| !e.contains(|c: char| c.is_whitespace() || matches!(c, ';' | '*' | '?'));
                            if s.ext != 0 && plain(&t.exts[s.ext as usize]) {
                                let r = row.response().on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("List these files on the Search tab.");
                                if r.clicked() {
                                    open_ext = Some(t.exts[s.ext as usize].clone());
                                }
                            }
                        });
                    });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    for k in Kind::LEGEND {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(2), k.color());
                        ui.label(RichText::new(k.label()).small());
                    }
                });
                if let Some(ext) = open_ext {
                    self.search.text = format!("*.{ext}");
                    self.side = SideTab::Search;
                    self.run_search();
                }
            }
        }
    }
}

/// "1 item", "3 items".
fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{} {what}s", count(n as u64)) }
}

/// A legend / list colour marker.
fn swatch(ui: &mut egui::Ui, c: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(2), c);
}

/// A rectangle outline added to the mesh as four thin rectangles.
fn outline(mesh: &mut egui::Mesh, r: Rect, w: f32, c: Color32) {
    mesh.add_colored_rect(Rect::from_min_max(r.min, Pos2::new(r.max.x, r.min.y + w)), c);
    mesh.add_colored_rect(Rect::from_min_max(Pos2::new(r.min.x, r.max.y - w), r.max), c);
    mesh.add_colored_rect(Rect::from_min_max(Pos2::new(r.min.x, r.min.y + w), Pos2::new(r.min.x + w, r.max.y - w)), c);
    mesh.add_colored_rect(Rect::from_min_max(Pos2::new(r.max.x - w, r.min.y + w), Pos2::new(r.max.x, r.max.y - w)), c);
}

/// Very faint diagonal hatching: marks "Smaller items" blocks as aggregates,
/// so they never read as empty or free space.
fn hatch(painter: &egui::Painter, r: Rect, spacing: f32) {
    let p = painter.with_clip_rect(r);
    let stroke = Stroke::new(1.0, pal().wash(14));
    let mut d = -r.height();
    while d < r.width() {
        p.line_segment([Pos2::new(r.min.x + d, r.max.y), Pos2::new(r.min.x + d + r.height(), r.min.y)], stroke);
        d += spacing;
    }
}

/// Title of a "Smaller items" block. "files" only when it holds files only.
/// Title-strip text: the folder's name, prefixed by any single-child wrapper
/// folders above it that gave up their own strip (`a\b\this`, `a/b/this`).
fn chain_name(t: &Tree, tile: &Tile) -> String {
    let mut parts = vec![t.name(tile.node)];
    if tile.chain_top != NONE {
        let mut n = tile.node;
        while n != tile.chain_top && n != t.root {
            n = t.node(n).parent;
            parts.push(t.name(n));
        }
    }
    parts.reverse();
    parts.join(&SEP.to_string())
}

fn smaller_title(s: &Smaller) -> String {
    if s.capped {
        "Not drawn here (zoom in)".into()
    } else if s.has_dirs {
        "Smaller items".into()
    } else {
        format!("{} smaller files", count(s.entries))
    }
}

/// Tooltip / detail text for a tile. Aggregates describe their folder; they
/// have no path of their own.
fn tile_description(t: &Tree, tile: &Tile, w: Weight) -> String {
    let measure = if w == Weight::Alloc { "on disk" } else { "size" };
    match tile.kind {
        TileKind::Smaller(s) => {
            let what = if s.has_dirs {
                format!("{} entries ({} files inside)", count(s.entries), count(s.files))
            } else {
                format!("{} files", count(s.entries))
            };
            let why = if s.capped { "not drawn to keep the map fast" } else { "each too small to draw" };
            format!("{} in {}\n{} {} · {} — {}. Double-click to zoom in.", smaller_title(&s), t.path(tile.node), bytes(s.weight), measure, what, why)
        }
        TileKind::Own(b) => format!("Folder index of {}\n{} {} (NTFS directory blocks)", t.path(tile.node), bytes(b), measure),
        _ => {
            let nd = t.node(tile.node);
            let mut s = format!("{}\n{} on disk · {} size", t.path(tile.node), bytes(nd.t_alloc), bytes(nd.t_size));
            if nd.is_dir() {
                s.push_str(&format!(" · {} files", count(nd.t_files)));
            }
            if nd.has(flags::LINK_DUP) {
                s.push_str(" · hard link, counted elsewhere");
            }
            s
        }
    }
}

struct Label {
    rect: Rect,
    name: String,
    detail: String,
    color: Color32,
    dim: Color32,
    /// Vertically centred (title strips) or top-aligned (tiles).
    center: bool,
}

/// Cut `s` with an ellipsis so it fits `max_w`.
fn elide(painter: &egui::Painter, s: &str, font: &FontId, max_w: f32) -> Option<String> {
    let width = |t: &str| painter.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x;
    if width(s) <= max_w {
        return Some(s.to_string());
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&cand) <= max_w { lo = mid } else { hi = mid - 1 }
    }
    if lo < 2 { None } else { Some(chars[..lo].iter().collect::<String>() + "…") }
}

/// Name (elided) then the size, inside the label's rect.
fn draw_label(painter: &egui::Painter, l: &Label, font: &FontId) {
    let pad = 5.0;
    let y = if l.center { l.rect.center().y } else { l.rect.min.y + 8.5 };
    let detail_w = painter.layout_no_wrap(l.detail.clone(), font.clone(), l.dim).size().x;
    let avail = l.rect.width() - 2.0 * pad;
    let clip = painter.with_clip_rect(l.rect);
    let show_detail = detail_w + 40.0 <= avail;
    let name_w = if show_detail { avail - detail_w - 8.0 } else { avail };
    let Some(name) = elide(painter, &l.name, font, name_w) else { return };
    let name_rect = clip.text(Pos2::new(l.rect.min.x + pad, y), egui::Align2::LEFT_CENTER, name, font.clone(), l.color);
    if show_detail {
        clip.text(Pos2::new(name_rect.max.x + 8.0, y), egui::Align2::LEFT_CENTER, &l.detail, font.clone(), l.dim);
    }
}
fn to_rect(r: TRect) -> Rect {
    Rect::from_min_size(Pos2::new(r.x as f32, r.y as f32), Vec2::new(r.w as f32, r.h as f32))
}

/// `path` as it fits the cell: whole, or "…\" and its last folders (the end
/// of a path is what tells results apart).
fn tail_fit(ui: &egui::Ui, path: &str) -> String {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let room = ui.available_width();
    // No cell is a thousand characters wide: longer text is never laid out
    // whole (a path can be 32,767 characters).
    let fits = |s: &str| s.len() < 1000 && ui.fonts_mut(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x) <= room;
    if fits(path) {
        return path.to_string();
    }
    // Add folders from the end while they fit: a few layouts, however deep.
    let mut out = format!("\u{2026}{SEP}{}", path.rsplit(SEP).next().unwrap_or(""));
    for part in path.rsplit(SEP).skip(1) {
        let s = format!("\u{2026}{SEP}{part}{SEP}{}", &out[out.char_indices().nth(2).map_or(out.len(), |(i, _)| i)..]);
        if !fits(&s) {
            break;
        }
        out = s;
    }
    out
}

fn right(ui: &mut egui::Ui, s: &str) {
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        ui.label(s);
    });
}

fn style(ctx: &egui::Context) {
    icons::install(ctx);
    // Follow Windows' app mode (Settings > Personalisation > Colours); dark
    // when Windows does not say.
    ctx.set_theme(egui::ThemePreference::System);
    ctx.options_mut(|o| o.fallback_theme = egui::Theme::Dark);
    for (theme, p) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |s| style_with(s, p));
    }
    follow_theme(ctx);
}

/// Use the palette for the theme egui is showing (call each frame: Windows'
/// app mode can change while the window is open).
fn follow_theme(ctx: &egui::Context) {
    use_light(ctx.theme() == egui::Theme::Light);
}

fn style_with(s: &mut egui::Style, p: &Palette) {
    use egui::TextStyle as T;
    s.text_styles.insert(T::Body, FontId::proportional(13.5));
    s.text_styles.insert(T::Button, FontId::proportional(13.5));
    s.text_styles.insert(T::Small, FontId::proportional(11.5));
    s.text_styles.insert(T::Heading, FontId::new(20.0, icons::semibold()));
    let v = &mut s.visuals;
    v.override_text_color = None;
    v.selection.bg_fill = p.accent.gamma_multiply(if p.dark { 0.26 } else { 0.18 });
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.hyperlink_color = p.accent;
    v.panel_fill = p.panel;
    v.window_fill = p.window;
    v.extreme_bg_color = p.well;
    v.faint_bg_color = p.faint;
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.window_stroke = Stroke::new(1.0, p.window_stroke);
    v.window_shadow = egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(p.shadow) };
    v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(p.shadow - p.shadow / 10) };
    let r = CornerRadius::same(4);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open, &mut v.widgets.noninteractive] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
    v.widgets.inactive.weak_bg_fill = p.control;
    v.widgets.inactive.bg_fill = p.control;
    v.widgets.hovered.weak_bg_fill = p.control_hover;
    v.widgets.hovered.bg_fill = p.control_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.control_hover_stroke);
    v.widgets.active.weak_bg_fill = p.control_active;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    s.spacing.item_spacing = Vec2::new(6.0, 4.0);
    s.spacing.button_padding = Vec2::new(10.0, 4.0);
    s.spacing.interact_size.y = 26.0;
    s.spacing.menu_margin = egui::Margin::same(6);
    // Labels are not text to select: a click on a row selects the item,
    // with the normal pointer, not a text cursor.
    s.interaction.selectable_labels = false;
}

/// Icon followed by text, for buttons.
/// A toolbar button: icon and text, or only the icon when `compact` (its
/// name stays readable to screen readers and tests).
fn toolbar_button(ui: &mut egui::Ui, ch: char, text: &str, compact: bool, enabled: bool) -> egui::Response {
    let label = if compact && !icons::icon(ch, 13.0, Color32::WHITE, "").text().is_empty() {
        RichText::new(ch.to_string()).font(FontId::new(14.0, icons::family()))
    } else {
        icon_text(ch, text)
    };
    let r = ui.add_enabled(enabled, egui::Button::new(label).min_size(Vec2::new(if compact { 30.0 } else { 0.0 }, 26.0)));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    r
}

fn icon_text(ch: char, text: &str) -> RichText {
    if icons::icon(ch, 13.0, Color32::WHITE, "").text().is_empty() {
        RichText::new(text)
    } else {
        // Icon font first, then Segoe UI for the words (same family list).
        RichText::new(format!("{ch}  {text}")).family(icons::family())
    }
}

/// A small rounded label (flags next to names).
fn tag(ui: &mut egui::Ui, text: &str, color: Color32) {
    let font = FontId::proportional(11.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (r, _) = ui.allocate_exact_size(galley.size() + Vec2::new(10.0, 4.0), Sense::hover());
    ui.painter().rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0, color.gamma_multiply(0.5)), StrokeKind::Inside);
    ui.painter().galley(r.min + Vec2::new(5.0, 2.0), galley, color);
}

/// A rounded status pill with an icon.
fn pill(ui: &mut egui::Ui, ch: char, text: &str, color: Color32) -> egui::Response {
    let font = FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (r, resp) = ui.allocate_exact_size(galley.size() + Vec2::new(34.0, 8.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(12), color.gamma_multiply(0.14));
    icons::paint(ui.painter(), Pos2::new(r.min.x + 13.0, r.center().y), ch, 12.0, color, "");
    ui.painter().galley(Pos2::new(r.min.x + 24.0, r.center().y - galley.size().y / 2.0), galley, color);
    resp
}

/// A two- or three-way segmented control.
fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) {
    let font = FontId::proportional(12.5);
    let pad = Vec2::new(12.0, 5.0);
    let sizes: Vec<Vec2> = options.iter().map(|(_, t)| ui.painter().layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size() + pad * 2.0).collect();
    let total = Vec2::new(sizes.iter().map(|s| s.x).sum(), sizes.iter().map(|s| s.y).fold(0.0, f32::max));
    let (r, _) = ui.allocate_exact_size(total, Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(5), pal().well);
    let mut x = r.min.x;
    for ((v, t), sz) in options.iter().zip(&sizes) {
        let cell = Rect::from_min_size(Pos2::new(x, r.min.y), Vec2::new(sz.x, total.y));
        let resp = ui.interact(cell, ui.scope_id().with(("seg", *t)), Sense::click());
        let on = *value == *v;
        if on {
            ui.painter().rect_filled(cell.shrink(2.0), CornerRadius::same(4), pal().accent.gamma_multiply(0.85));
        } else if resp.hovered() {
            ui.painter().rect_filled(cell.shrink(2.0), CornerRadius::same(4), pal().wash(12));
        }
        let col = if on { pal().on_accent } else { pal().text_dim };
        ui.painter().text(cell.center(), egui::Align2::CENTER_CENTER, *t, font.clone(), col);
        if resp.clicked() {
            *value = *v;
        }
        x += sz.x;
    }
}

impl eframe::App for DiskTreeApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.hwnd.is_none() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = frame.window_handle()
                && let RawWindowHandle::Win32(w) = h.as_raw()
            {
                self.hwnd = Some(w.hwnd.get());
            }
        }
        follow_theme(&ctx);
        match self.start_with.take() {
            // `disktree.exe scan.dtree`: open the saved scan.
            Some(p) if p.to_ascii_lowercase().ends_with(".dtree") => self.open_scan_file(PathBuf::from(p)),
            Some(_) => self.start_scan(),
            None => {}
        }
        self.poll_session(&ctx);
        self.poll_drives();
        self.poll_csv();
        self.keyboard(&ctx);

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
        let gap = cfg!(windows)
            && !self.elevated
            && !self.hide_gap
            && self.session.scanning().is_none()
            && self.session.tree().is_some_and(|t| unscanned(t) > 0);
        if gap {
            egui::Panel::top("gap").show(ui, |ui| {
                ui.add_space(3.0);
                self.gap_bar(ui);
                ui.add_space(3.0);
            });
        }
        if self.session.tree().is_none() {
            egui::CentralPanel::default().show(ui, |ui| {
                if self.session.scanning().is_some() {
                    self.scan_card(ui);
                } else {
                    self.welcome(ui);
                }
            });
            self.delete_dialog(&ctx);
            self.remember_layout(&ctx);
            return;
        }
        // Panes keep their proportions when the window changes size: when the
        // space changes, re-apply the saved shares for one frame; otherwise the
        // splitters work normally and a drag updates the shares.
        const MIN_TREE_H: f32 = 140.0;
        const MIN_MAP_H: f32 = 120.0;
        const MIN_TREE_W: f32 = 320.0;
        const MIN_SIDE_W: f32 = 240.0;
        let avail = ui.available_size();
        let resized = (avail - self.last_avail).length() > 0.5;
        self.last_avail = avail;
        // Learn new shares only from a splitter drag, so rounding and content
        // changes can never make a pane creep. A drag of a splitter is a press
        // that started on that splitter; any other press (a click on a row)
        // keeps the panes pinned, or a wide name in the side pane would widen
        // it a little on every click.
        // Decided when the button goes down and kept until it is released,
        // because the splitter moves away from the press point as it is dragged.
        const GRAB: f32 = 8.0;
        let (down, pressed, origin) =
            ctx.input(|i| (i.pointer.primary_down(), i.pointer.primary_pressed(), i.pointer.press_origin()));
        if !down {
            self.splitter = Splitter::None;
        } else if pressed && let Some(p) = origin {
            self.splitter = if (p.y - self.map_top).abs() <= GRAB {
                Splitter::Map
            } else if (p.x - self.side_left).abs() <= GRAB && p.y < self.map_top {
                Splitter::Side
            } else {
                Splitter::None
            };
        }
        let drag_map = self.splitter == Splitter::Map;
        let drag_side = self.splitter == Splitter::Side;
        let map_h = (avail.y * self.map_frac).clamp(MIN_MAP_H, (avail.y - MIN_TREE_H).max(MIN_MAP_H));
        let mut map_panel = egui::Panel::bottom("treemap").resizable(true).min_size(MIN_MAP_H).max_size((avail.y - MIN_TREE_H).max(MIN_MAP_H));
        // Outside a splitter drag the pane is pinned to its share every
        // frame: egui rounds panel sizes to physical pixels, and at 150%
        // scaling that rounding made the map creep a little on each repaint.
        if resized || !drag_map {
            map_panel = map_panel.exact_size(map_h);
        } else {
            map_panel = map_panel.default_size(map_h);
        }
        let mr = map_panel.show(ui, |ui| {
            self.treemap(ui);
        });
        self.map_top = mr.response.rect.min.y;
        // The panel's outer height is the space it took from the window.
        let got_h = avail.y - ui.available_height();
        if drag_map && !resized && avail.y > 0.0 && (got_h - map_h).abs() > 1.5 {
            self.map_frac = (got_h / avail.y).clamp(0.1, 0.9);
        }
        let row_w = ui.available_width();
        if self.side_frac <= 0.0 {
            self.side_frac = (380.0 / row_w.max(1.0)).clamp(0.15, 0.6);
        }
        let side_w = (row_w * self.side_frac).clamp(MIN_SIDE_W, (row_w - MIN_TREE_W).max(MIN_SIDE_W));
        let mut side_panel = egui::Panel::right("side").resizable(true).min_size(MIN_SIDE_W).max_size((row_w - MIN_TREE_W).max(MIN_SIDE_W));
        if resized || !drag_side {
            side_panel = side_panel.exact_size(side_w);
        } else {
            side_panel = side_panel.default_size(side_w);
        }
        let sr = side_panel.show(ui, |ui| {
            self.side_panel(ui);
        });
        self.side_left = sr.response.rect.min.x;
        let got_w = row_w - ui.available_width();
        if drag_side && !resized && row_w > 0.0 && (got_w - side_w).abs() > 1.5 {
            self.side_frac = (got_w / row_w).clamp(0.1, 0.8);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            self.tree_table(ui);
        });
        self.delete_dialog(&ctx);
        // The Windows menu runs its own modal loop, so open it after the
        // frame's layout is done.
        if let Some(n) = self.menu_req.take() {
            self.shell_menu(&ctx, n);
        }
        self.remember_layout(&ctx);
    }
}

/// "Local Disk", the volume label, or the share for a network drive.
fn drive_name(d: &win::DriveInfo) -> String {
    match (d.kind, d.label.is_empty()) {
        (win::DriveKind::Network, _) => {
            let share = d.remote.as_deref().unwrap_or("");
            if d.label.is_empty() { format!("network  {share}") } else { format!("{}  ({share})", d.label) }
        }
        (win::DriveKind::Removable, true) => "Removable".into(),
        (_, true) => "Local Disk".into(),
        (_, false) => d.label.clone(),
    }
}

/// One drive on the start screen.
fn drive_card(ui: &mut egui::Ui, d: &win::DriveInfo) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(300.0, 96.0), Sense::click());
    let letter = d.root.trim_end_matches('\\').to_string();
    let name = drive_name(d);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{letter} {name}")));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let hot = resp.hovered();
    p.rect(
        rect,
        CornerRadius::same(8),
        if hot { pal().card_hot } else { pal().card },
        Stroke::new(1.0, if hot { pal().accent.gamma_multiply(0.7) } else { pal().card_stroke }),
        StrokeKind::Inside,
    );
    let r = rect.shrink2(Vec2::new(14.0, 12.0));
    let net = d.kind == win::DriveKind::Network;
    let tint = if net { pal().network } else { pal().accent };
    icons::paint(p, r.left_top() + Vec2::new(14.0, 15.0), if net { icons::NETWORK } else { icons::DRIVE }, 26.0, tint, "");
    let tx = r.min.x + 44.0;
    let font = FontId::new(14.0, icons::semibold());
    // A long mount point is cut at the card's edge; the tooltip has all of it.
    let shown = elide(p, &letter, &font, r.max.x - tx).unwrap_or_default();
    let cut = shown != letter;
    p.text(Pos2::new(tx, r.min.y), egui::Align2::LEFT_TOP, shown, font.clone(), pal().text);
    let small = FontId::proportional(12.0);
    let name = elide(p, &name, &small, r.max.x - tx).unwrap_or_default();
    p.text(Pos2::new(tx, r.min.y + 20.0), egui::Align2::LEFT_TOP, name, small.clone(), pal().text_dim);
    let bar = Rect::from_min_max(Pos2::new(tx, r.max.y - 24.0), Pos2::new(r.max.x, r.max.y - 18.0));
    match &d.info {
        Some(v) if v.total > 0 => {
            let frac = (v.used() as f32 / v.total as f32).clamp(0.0, 1.0);
            p.rect_filled(bar, CornerRadius::same(3), pal().wash(20));
            let fill = if frac > 0.9 { pal().bad } else { pal().accent.gamma_multiply(0.9) };
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * frac, bar.height())), CornerRadius::same(3), fill);
            p.text(
                Pos2::new(tx, r.max.y),
                egui::Align2::LEFT_BOTTOM,
                format!("{} free of {}", bytes(v.free), bytes(v.total)),
                small.clone(),
                pal().text_dim,
            );
            p.text(r.right_bottom(), egui::Align2::RIGHT_BOTTOM, format!("{:.0}%", frac * 100.0), small, pal().text_dim);
        }
        _ => {
            p.text(Pos2::new(tx, r.max.y), egui::Align2::LEFT_BOTTOM, d.problem.as_str(), small, pal().bad);
        }
    }
    if cut { resp.on_hover_text(letter) } else { resp }
}

/// One row of the drive picker: letter, name, used/free and a usage bar.
fn drive_row(ui: &mut egui::Ui, d: &win::DriveInfo, selected: bool) -> egui::Response {
    let w = ui.available_width().max(420.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, CornerRadius::same(3), pal().accent.gamma_multiply(0.18));
    }
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(3), pal().wash(14));
    }
    let r = rect.shrink2(Vec2::new(8.0, 4.0));
    let font = FontId::proportional(13.0);
    let small = FontId::proportional(11.5);
    let letter = d.root.trim_end_matches('\\');
    // A very long mount point is cut so it stays clear of "NN% used".
    let full = letter;
    let shown = elide(p, full, &FontId::proportional(14.0), r.width() - 80.0).unwrap_or_default();
    let letter = shown.as_str();
    // The name starts after the drive letter ("C:") or mount point, which is longer on Linux.
    let letter_w = p.layout_no_wrap(letter.to_owned(), FontId::proportional(14.0), pal().text).size().x;
    let name_x = (letter_w + 10.0).max(30.0);
    p.text(r.left_top(), egui::Align2::LEFT_TOP, letter, FontId::proportional(14.0), pal().text);
    let net = d.kind == win::DriveKind::Network;
    // Leave room for "NN% used" on the right; long share paths are cut.
    let name = elide(p, &drive_name(d), &font, r.width() - name_x - 80.0).unwrap_or_default();
    p.text(
        r.left_top() + Vec2::new(name_x, 0.0),
        egui::Align2::LEFT_TOP,
        name,
        font,
        if net { pal().network } else { pal().text },
    );
    let bar = Rect::from_min_size(r.left_bottom() - Vec2::new(-30.0, 7.0), Vec2::new(r.width() - 30.0 - 170.0, 6.0));
    match &d.info {
        Some(v) if v.total > 0 => {
            let frac = (v.used() as f32 / v.total as f32).clamp(0.0, 1.0);
            p.rect_filled(bar, CornerRadius::same(2), pal().wash(22));
            let fill = if frac > 0.9 { pal().bad } else { pal().accent.gamma_multiply(0.85) };
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * frac, bar.height())), CornerRadius::same(2), fill);
            p.text(
                r.right_bottom(),
                egui::Align2::RIGHT_BOTTOM,
                format!("{} free of {}", bytes(v.free), bytes(v.total)),
                small.clone(),
                pal().text_dim,
            );
            p.text(r.right_top(), egui::Align2::RIGHT_TOP, format!("{:.0}% used", frac * 100.0), small, pal().text_dim);
        }
        _ => {
            p.text(r.right_bottom(), egui::Align2::RIGHT_BOTTOM, d.problem.as_str(), small, pal().bad);
        }
    }
    resp
}

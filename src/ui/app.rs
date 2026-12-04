use super::colors::{Kind, kind_of, node_kinds, token};
use super::icons;
use crate::format::{bytes, count, percent};
use crate::model::{ExtStat, NONE, Tree, flags};
use crate::scan::{Progress, ScanRequest, counted_alloc, normalise, scan};
use crate::treemap::{self, LayoutOpts, Rect as TRect, Smaller, Tile, TileKind, Weight};
use crate::win;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use egui_extras::{Column, TableBuilder};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const ACCENT: Color32 = token::SELECT;
const ROW_H: f32 = 24.0;
/// Folder icon tint.
const FOLDER_TINT: Color32 = Color32::from_rgb(0xE3, 0xB9, 0x5C);
/// Errors, nearly-full drives.
const BAD: Color32 = Color32::from_rgb(0xe0, 0x6a, 0x5a);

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

/// What a check of a path on disk found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Present,
    /// Windows says it does not exist (file or path not found).
    Missing,
    /// Could not tell: access denied, network down, ...
    Failed(String),
}

/// Look at `path` without following links.
pub fn probe_path(path: &str) -> Probe {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Probe::Present,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Probe::Missing,
        Err(e) => Probe::Failed(e.to_string()),
    }
}

type ProbeFn = Arc<dyn Fn(&str) -> Probe + Send + Sync>;

/// After a Windows menu command: a worker watches whether the item left
/// its path.
struct Watch {
    tree_id: u64,
    node: u32,
    path: String,
    verb: String,
    rx: crossbeam_channel::Receiver<Probe>,
}

/// A delete running on a worker thread.
struct Deleting {
    /// The tree `node` belongs to (see `DiskTreeApp::tree_id`).
    tree_id: u64,
    node: u32,
    path: String,
    permanent: bool,
    rx: crossbeam_channel::Receiver<Result<bool, String>>,
}

pub struct DiskTreeApp {
    /// Drives for the picker; refreshed on a worker thread because network
    /// drives can take seconds to answer.
    drive_list: Vec<win::DriveInfo>,
    drives_rx: Option<crossbeam_channel::Receiver<Vec<win::DriveInfo>>>,
    /// Main window handle, for the Windows right-click menu.
    hwnd: Option<isize>,
    /// Right-click on an item: open the Windows menu for it after this frame.
    menu_req: Option<u32>,
    /// Item waiting for confirmation before it is deleted (node, permanent).
    delete_ask: Option<(u32, bool)>,
    deleting: Option<Deleting>,
    /// After a Windows menu command: see whether the item left its path.
    watch: Option<Watch>,
    /// How the watcher checks a path, and for how long (tests replace these).
    probe: ProbeFn,
    watch_limit: Duration,
    /// Counts installed trees. Node ids belong to one tree, so work started
    /// on one tree (a delete, a menu command) carries its id and is not
    /// applied to a newer tree.
    tree_id: u64,
    /// Tests only: hold each delete this long before it starts.
    delete_delay: Duration,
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
    /// Layout cache key: focus, the map's full rect (origin too) and weight.
    tiles_key: (u32, [i32; 4], bool),
    hover_tile: Option<usize>,
    /// Aggregate block (Smaller items / folder index) the user clicked.
    picked: Option<Tile>,

    largest: Vec<u32>,
    types: Vec<ExtStat>,
    kinds: Vec<Kind>,
    kinds_present: [bool; 13],
    side: SideTab,
    /// Map height as a share of the space under the toolbar, and the side
    /// pane's share of the width beside the tree. Kept across window resizes;
    /// a splitter drag updates them.
    map_frac: f32,
    side_frac: f32,
    last_avail: Vec2,
    map_top: f32,
}

impl DiskTreeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<String>) -> Self {
        style(&cc.egui_ctx);
        let target = initial
            .clone()
            .map(|p| normalise(&p))
            .unwrap_or_else(|| win::fixed_drives().first().cloned().unwrap_or_else(|| "C:\\".into()));
        let mut app = DiskTreeApp {
            drive_list: Vec::new(),
            drives_rx: None,
            hwnd: None,
            menu_req: None,
            delete_ask: None,
            deleting: None,
            watch: None,
            probe: Arc::new(probe_path),
            watch_limit: Duration::from_secs(30),
            tree_id: 0,
            delete_delay: Duration::ZERO,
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
            tiles_key: (NONE, [0; 4], false),
            hover_tile: None,
            picked: None,
            largest: Vec::new(),
            types: Vec::new(),
            kinds: Vec::new(),
            kinds_present: [false; 13],
            side: SideTab::Largest,
            map_frac: 0.48,
            side_frac: 0.0,
            last_avail: Vec2::ZERO,
            map_top: 0.0,
        };
        app.refresh_drives(&cc.egui_ctx);
        if initial.is_some() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    /// Map height share and side-pane width share (for layout checks).
    /// Folder-tree column widths as last drawn, and the middle of the Name
    /// header's right edge (for the off-screen resize check).
    pub fn tree_columns(&self) -> ([f32; 6], Pos2) {
        (self.col_w, self.name_edge)
    }

    /// Path of the selected item (for UI tests).
    pub fn selected_path(&self) -> Option<String> {
        let t = self.tree.as_ref()?;
        (self.selected != NONE).then(|| t.path(self.selected))
    }

    /// True once a scan finished and nothing is running.
    pub fn is_idle_with_tree(&self) -> bool {
        self.tree.is_some() && self.running.is_none() && self.deleting.is_none()
    }

    /// The item waiting in the delete dialog, if the dialog is open.
    pub fn delete_pending(&self) -> Option<(String, bool)> {
        let (n, p) = self.delete_ask?;
        Some((self.tree.as_ref()?.path(n), p))
    }

    /// Tests only: make each delete wait before it starts.
    #[doc(hidden)]
    pub fn set_delete_delay(&mut self, d: Duration) {
        self.delete_delay = d;
    }

    /// Tests only: scan `path` now and install it, bypassing every check, as
    /// if a scan had finished at this moment.
    #[doc(hidden)]
    pub fn install_scan_now(&mut self, path: &str) {
        let req = ScanRequest { path: path.to_string(), force_walk: true, skip_streams: true };
        let tree = scan(&req, &Progress::default()).expect("scan");
        self.install(tree);
    }

    /// Tests only: for the selected item, whether its Windows menu would be
    /// guarded (no Delete / Cut / Rename), or None if no menu opens for it.
    #[doc(hidden)]
    pub fn menu_guarded(&self) -> Option<bool> {
        let t = self.tree.as_ref()?;
        let nd = t.node(self.selected);
        if nd.has(flags::SYNTHETIC) || nd.has(flags::DELETED) {
            return None;
        }
        Some(self.delete_blocked(self.selected).is_some())
    }

    /// Tests only: replace how the post-command watcher checks paths.
    #[doc(hidden)]
    pub fn set_probe(&mut self, probe: impl Fn(&str) -> Probe + Send + Sync + 'static, limit: Duration) {
        self.probe = Arc::new(probe);
        self.watch_limit = limit;
    }

    /// Tests only: act as if Windows command `verb` just ran on the selection.
    #[doc(hidden)]
    pub fn after_windows_command(&mut self, ctx: &egui::Context, verb: &str) {
        if let Some(t) = &self.tree {
            let path = t.path(self.selected);
            self.start_watch(ctx, self.selected, path, verb.to_string());
        }
    }

    pub fn is_watching(&self) -> bool {
        self.watch.is_some()
    }

    /// How many scan results have been installed (for UI tests).
    pub fn scans_installed(&self) -> u64 {
        self.tree_id
    }

    pub fn is_scanning(&self) -> bool {
        self.running.is_some()
    }

    pub fn is_deleting(&self) -> bool {
        self.deleting.is_some()
    }

    /// The status-bar notice, if any.
    pub fn notice(&self) -> Option<String> {
        self.notice.as_ref().map(|n| n.0.clone())
    }

    /// Total size on disk of the scanned root (for UI tests).
    pub fn root_files(&self) -> u64 {
        self.tree.as_ref().map(|t| t.node(t.root).t_files).unwrap_or(0)
    }

    pub fn pane_fractions(&self) -> (f32, f32) {
        (self.map_frac, self.side_frac)
    }

    /// Y of the splitter above the map in the last frame (for layout checks).
    pub fn map_top_edge(&self) -> f32 {
        self.map_top
    }

    fn refresh_drives(&mut self, ctx: &egui::Context) {
        if self.drives_rx.is_some() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx2 = ctx.clone();
        let _ = std::thread::Builder::new().name("drives".into()).spawn(move || {
            let _ = tx.send(win::list_drives(false));
            ctx2.request_repaint();
        });
        self.drives_rx = Some(rx);
    }

    fn poll_drives(&mut self) {
        if let Some(rx) = &self.drives_rx
            && let Ok(list) = rx.try_recv()
        {
            self.drive_list = list;
            self.drives_rx = None;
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
        if ctx.egui_wants_keyboard_input() || self.delete_ask.is_some() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let k = |m: M, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        if k(M::NONE, Key::F5) && self.running.is_none() {
            self.start_scan(ctx);
            return;
        }
        if k(M::COMMAND, Key::L) {
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique("target_path")));
            return;
        }
        if self.tree.is_none() || self.running.is_some() {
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
        if self.selected != NONE {
            if shift_delete {
                self.ask_delete(self.selected, true);
                return;
            }
            if copy {
                let path = self.tree.as_ref().unwrap().path(self.selected);
                self.notice = Some((format!("Copied: {path}"), false));
                ctx.copy_text(path);
                return;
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
            let t = self.tree.as_ref().unwrap();
            let nd = t.node(n);
            let has_kids = nd.is_dir() && !t.children(n).is_empty();
            let (root, parent, synth) = (t.root, nd.parent, nd.has(flags::SYNTHETIC));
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
                let path = self.tree.as_ref().unwrap().path(n);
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
            let t = self.tree.as_ref().unwrap();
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

    /// Why `n` cannot be deleted, if it cannot.
    fn delete_blocked(&self, n: u32) -> Option<&'static str> {
        let t = self.tree.as_ref()?;
        let nd = t.node(n);
        if self.running.is_some() || self.deleting.is_some() {
            Some("wait for the current scan or delete to finish")
        } else if n == t.root {
            Some("it is the scanned drive or folder itself")
        } else if nd.has(flags::SYNTHETIC) {
            Some("it is not a real file or folder")
        } else if nd.has(flags::DELETED) {
            Some("it is already deleted")
        } else if self.kinds.get(n as usize) == Some(&Kind::System) {
            Some("Windows needs it (system file)")
        } else {
            None
        }
    }

    fn ask_delete(&mut self, n: u32, permanent: bool) {
        if n == NONE {
            return;
        }
        match self.delete_blocked(n) {
            Some(why) => {
                let name = self.tree.as_ref().map(|t| t.name(n).to_string()).unwrap_or_default();
                self.notice = Some((format!("Can't delete {name}: {why}."), true));
            }
            None => self.delete_ask = Some((n, permanent)),
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some((n, perm_key)) = self.delete_ask else { return };
        let Some(t) = &self.tree else { return };
        let path = t.path(n);
        let nd = t.node(n);
        let remote = win::is_remote(&path);
        let permanent = perm_key || remote;
        let lower = path.to_ascii_lowercase();
        let system_area = ["\\windows", "\\program files", "\\programdata"]
            .iter()
            .any(|p| lower.len() > 2 && lower[2..].starts_with(p));
        let mut confirm = false;
        let mut cancel = false;
        let red = Color32::from_rgb(0xff, 0x7a, 0x6a);
        let modal = egui::Modal::new(egui::Id::unique("delete_dialog")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(if permanent { "Delete permanently?" } else { "Move to the Recycle Bin?" });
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
                ui.colored_label(red, "This is on a network drive, which has no Recycle Bin.");
            }
            if permanent {
                ui.colored_label(red, "It will be deleted permanently. This cannot be undone.");
            } else {
                ui.label(RichText::new("You can restore it from the Recycle Bin.").color(token::TEXT_DIM));
            }
            if system_area {
                ui.colored_label(Color32::from_rgb(0xe8, 0xc0, 0x60), "This is inside a Windows or program folder. Programs may stop working.");
            }
            if nd.has(flags::LINK_DUP) || nd.has(flags::REPARSE) {
                ui.label(RichText::new("This is a link: only the link is removed, not what it points to.").color(token::TEXT_DIM));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let label = if permanent { "Delete permanently" } else { "Move to Recycle Bin" };
                let btn = egui::Button::new(RichText::new(label).color(if permanent { Color32::WHITE } else { token::TEXT }))
                    .fill(if permanent { Color32::from_rgb(0xa8, 0x32, 0x2a) } else { ui.visuals().widgets.inactive.weak_bg_fill });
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
            let (tx, rx) = crossbeam_channel::bounded(1);
            let p2 = path.clone();
            let ctx2 = ctx.clone();
            let delay = self.delete_delay;
            let _ = std::thread::Builder::new().name("delete".into()).spawn(move || {
                std::thread::sleep(delay);
                let _ = tx.send(win::delete_path(&p2, permanent));
                ctx2.request_repaint();
            });
            self.deleting = Some(Deleting { tree_id: self.tree_id, node: n, path, permanent, rx });
        }
    }

    fn poll_delete(&mut self, ctx: &egui::Context) {
        let Some(d) = &self.deleting else { return };
        match d.rx.try_recv() {
            Ok(r) => {
                let d = self.deleting.take().unwrap();
                if d.tree_id != self.tree_id {
                    // A newer scan replaced the tree: its node ids mean
                    // something else, so only report.
                    let bad = r.is_err();
                    self.notice = Some((
                        match r {
                            Ok(true) => format!("Deleted {}. The view is from a newer scan: press F5 to update it.", d.path),
                            Ok(false) => "Delete cancelled.".into(),
                            Err(e) => format!("{e}. Press F5 to see what is left."),
                        },
                        bad,
                    ));
                    return;
                }
                match r {
                    Ok(true) => {
                        let size = self.tree.as_ref().map(|t| bytes(t.node(d.node).t_alloc)).unwrap_or_default();
                        let promoted = self.forget(d.node);
                        let how = if d.permanent { "Deleted" } else { "Moved to the Recycle Bin" };
                        let mut msg = format!("{how}: {} ({size})", d.path);
                        if promoted > 0 {
                            msg.push_str(". Other hard links still use some of this data, so that space was not freed");
                        } else if !d.permanent {
                            msg.push_str(". The space is freed when the Recycle Bin is emptied");
                        }
                        self.notice = Some((msg, false));
                    }
                    Ok(false) => self.notice = Some(("Delete cancelled.".into(), false)),
                    Err(e) => {
                        // Only a confirmed "not found" means it is gone; access
                        // denied or a dropped network link do not.
                        if probe_path(&d.path) == Probe::Missing {
                            self.forget(d.node);
                        }
                        self.notice = Some((format!("{e}. Part of it may be deleted: rescan to see what is left."), true));
                    }
                }
            }
            Err(_) => ctx.request_repaint_after(Duration::from_millis(150)),
        }
    }

    /// Take a deleted item out of the tree and every view of it. Returns how
    /// many hard links elsewhere took over its bytes.
    fn forget(&mut self, n: u32) -> u32 {
        let Some(t) = &mut self.tree else { return 0 };
        let parent = t.node(n).parent;
        let Some(r) = t.remove_item(n) else { return 0 };
        let gone = |t: &Tree, x: u32| x != NONE && t.node(x).has(flags::DELETED);
        if gone(t, self.selected) {
            self.selected = parent;
        }
        while gone(t, self.focus) {
            self.focus = t.node(self.focus).parent;
        }
        self.largest = t.largest_files(1000, self.weight == Weight::Alloc);
        self.types = t.ext_summary();
        self.picked = None;
        self.tiles_key.0 = NONE;
        self.rows_dirty = true;
        r.promoted
    }

    /// Open the Windows right-click menu for `n` at the pointer.
    fn shell_menu(&mut self, ctx: &egui::Context, n: u32) {
        let Some(t) = &self.tree else { return };
        let nd = t.node(n);
        let Some(hwnd) = self.hwnd else { return };
        if nd.has(flags::SYNTHETIC) || nd.has(flags::DELETED) {
            return;
        }
        let path = t.path(n);
        let is_dir = nd.is_dir();
        let extra: Vec<(u32, &str)> = vec![
            (1, if is_dir { "disktree: show in treemap" } else { "disktree: show folder in treemap" }),
            (2, "disktree: copy path"),
        ];
        let extended = ctx.input(|i| i.modifiers.shift);
        let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
        // The same rules as Delete in the app: no deleting, cutting or
        // renaming of what disktree would refuse to delete.
        let blocked = self.delete_blocked(n);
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
            Ok(crate::shellmenu::Pick::Shell { verb }) => self.start_watch(ctx, n, path, verb),
            Ok(_) => {}
            Err(e) => self.notice = Some((format!("Windows menu unavailable: {e}"), true)),
        }
    }

    /// Watch `path` (node `n`) on a worker thread after Windows command
    /// `verb` ran on it.
    fn start_watch(&mut self, ctx: &egui::Context, n: u32, path: String, verb: String) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let (probe, limit, p2, ctx2) = (self.probe.clone(), self.watch_limit, path.clone(), ctx.clone());
        let _ = std::thread::Builder::new().name("watch".into()).spawn(move || {
            let start = Instant::now();
            loop {
                // Errors are retried: a share can drop for a moment. At the
                // time limit, report what is seen then instead of guessing.
                let now = probe(&p2);
                if now == Probe::Missing || start.elapsed() >= limit {
                    let _ = tx.send(now);
                    ctx2.request_repaint();
                    return;
                }
                std::thread::sleep((limit / 4).clamp(Duration::from_millis(10), Duration::from_millis(300)));
            }
        });
        self.watch = Some(Watch { tree_id: self.tree_id, node: n, path, verb, rx });
    }

    fn poll_watch(&mut self, ctx: &egui::Context) {
        let Some(w) = &self.watch else { return };
        let Ok(found) = w.rx.try_recv() else {
            ctx.request_repaint_after(Duration::from_millis(300));
            return;
        };
        let w = self.watch.take().unwrap();
        if w.tree_id != self.tree_id {
            return; // a newer scan replaced the tree
        }
        match found {
            Probe::Missing if w.verb == "delete" => {
                self.forget(w.node);
                self.notice = Some((format!("Removed from disk: {}", w.path), false));
            }
            Probe::Missing => {
                // Renamed or moved, not deleted: the data still exists, so
                // the totals stay until a rescan shows where it went.
                self.notice = Some((format!("{} is no longer at that path (renamed or moved?). Press F5 to rescan.", w.path), false));
            }
            Probe::Failed(e) => {
                self.notice = Some((format!("Couldn't check {} after the Windows command: {e}. Press F5 to rescan.", w.path), true));
            }
            Probe::Present => {}
        }
    }

    /// Every scan starts here (button, Enter, F5, drive picker, start screen).
    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.running.is_some() {
            return;
        }
        if self.deleting.is_some() {
            self.notice = Some(("Wait for the delete to finish before scanning again.".into(), true));
            return;
        }
        let progress = Arc::new(Progress::default());
        let (tx, rx) = crossbeam_channel::bounded(1);
        let req = ScanRequest { path: self.target.clone(), force_walk: self.force_walk, skip_streams: self.quick_walk };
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
        self.notice = None;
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
        self.kinds = node_kinds(&tree);
        self.kinds_present = [false; 13];
        for (i, k) in self.kinds.iter().enumerate() {
            if !tree.nodes[i].is_dir() {
                self.kinds_present[*k as usize] = true;
            }
        }
        self.picked = None;
        self.largest = tree.largest_files(1000, self.weight == Weight::Alloc);
        self.types = tree.ext_summary();
        self.expanded.clear();
        self.expanded.insert(tree.root);
        self.selected = tree.root;
        self.focus = tree.root;
        self.tiles.clear();
        self.tiles_key = (NONE, [0; 4], false);
        self.tree = Some(tree);
        self.tree_id += 1;
        // Anything aimed at the old tree's nodes is void now.
        self.delete_ask = None;
        self.menu_req = None;
        self.watch = None;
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
        self.scroll_align = Some(Align::Center);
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
            ui.spacing_mut().item_spacing.x = 8.0;
            // Wordmark.
            ui.label(RichText::new("disk").font(FontId::new(17.0, icons::semibold())).color(token::TEXT));
            ui.add_space(-8.0);
            ui.label(RichText::new("tree").font(FontId::new(17.0, icons::semibold())).color(ACCENT));
            ui.add_space(6.0);
            let busy = self.running.is_some() || self.deleting.is_some();
            let mut chosen: Option<String> = None;
            let mut refresh = false;
            ui.add_enabled_ui(!busy, |ui| {
                let picker = egui::ComboBox::from_id_salt("drive_picker")
                    .width(250.0)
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
                self.start_scan(ui.ctx());
            }
            let te = ui.add_sized(
                [260.0, 26.0],
                egui::TextEdit::singleline(&mut self.target)
                    .id(egui::Id::unique("target_path"))
                    .hint_text("Folder or \\\\server\\share   Ctrl+L"),
            );
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if busy {
                if ui.add(egui::Button::new(icon_text(icons::STOP, "Stop")).min_size(Vec2::new(84.0, 26.0))).clicked()
                    && let Some(r) = &self.running
                {
                    r.progress.cancel.store(true, Ordering::Relaxed);
                }
            } else {
                let scan_btn = egui::Button::new(
                    icon_text(icons::PLAY, "Scan").color(Color32::from_rgb(0x0b, 0x1f, 0x1c)),
                )
                .fill(ACCENT)
                .min_size(Vec2::new(84.0, 26.0));
                if ui.add(scan_btn).on_hover_text("Scan (F5)").clicked() || enter {
                    self.target = normalise(&self.target);
                    self.start_scan(ui.ctx());
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(icons::icon(icons::SETTINGS, 14.0, token::TEXT_DIM, "Options"), |ui| {
                    ui.set_min_width(300.0);
                    ui.label(RichText::new("Scanning").font(FontId::new(13.0, icons::semibold())));
                    ui.checkbox(&mut self.force_walk, "Walk folders instead of reading the MFT").on_hover_text(
                        "Enumerate folders instead of reading the master file table.\nSlower, but needs no admin rights.",
                    );
                    ui.checkbox(&mut self.quick_walk, "Quick walk (skip alternate data streams)").on_hover_text(
                        "When walking folders, don't ask each file for its streams.\nAbout 3x faster on a system drive, but alternate data streams\nare not counted. Network drives always skip them.",
                    );
                });
                if self.elevated {
                    pill(ui, icons::SHIELD, "Administrator", ACCENT)
                        .on_hover_text("Running as administrator: whole NTFS drives are read from the MFT in seconds.");
                } else if ui
                    .add(egui::Button::new(icon_text(icons::SHIELD, "Run as administrator")).min_size(Vec2::new(0.0, 26.0)))
                    .on_hover_text(
                        "Reading the master file table needs admin rights and is much faster.\nWindows will ask you to approve (UAC).",
                    )
                    .clicked()
                {
                    // Quoted per Windows rules, so `C:\` and paths with spaces
                    // reach the new process unchanged.
                    if win::relaunch_as_admin(&[&self.target]) {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.error = Some("Administrator restart was cancelled; still running without admin rights.".into());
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
                    "Scanning {}  ·  {}  ·  {}  ·  {:.1} s",
                    r.path,
                    r.progress.phase(),
                    what,
                    r.started.elapsed().as_secs_f64()
                ));
                return;
            }
            if let Some(d) = &self.deleting {
                ui.spinner();
                ui.label(format!("Deleting {} ...", d.path));
                return;
            }
            if let Some(e) = &self.error {
                ui.colored_label(Color32::from_rgb(0xff, 0x80, 0x70), format!("Scan failed: {e}"));
                return;
            }
            if let Some((msg, bad)) = &self.notice {
                let c = if *bad { Color32::from_rgb(0xff, 0x80, 0x70) } else { ACCENT };
                ui.colored_label(c, msg);
                ui.separator();
            }
            let Some(t) = &self.tree else {
                ui.label("Pick a drive to scan. Scanning only reads; nothing is deleted unless you ask and confirm.");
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
            if t.stats.stream_errors > 0 {
                ui.separator();
                ui.label(format!("{} items: streams unreadable", count(t.stats.stream_errors))).on_hover_text(
                    "Their size on disk is the folder listing's figure, which leaves out alternate data streams.",
                );
            }
            if let Some(n) = &t.stats.note {
                ui.separator();
                ui.colored_label(Color32::from_rgb(0xe8, 0xc0, 0x60), n);
            }
        });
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
                    ui.label(RichText::new("What do you want to scan?").font(FontId::new(24.0, icons::semibold())).color(token::TEXT));
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Scanning only reads. Nothing is deleted unless you ask and confirm.").color(token::TEXT_DIM),
                    );
                    if let Some(e) = &self.error {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(icons::icon(icons::WARNING, 14.0, BAD, "!"));
                            ui.colored_label(BAD, e);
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
                        ui.label(RichText::new(title).font(FontId::new(13.0, icons::semibold())).color(token::TEXT_DIM));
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
                            ui.label(RichText::new("Looking for drives...").color(token::TEXT_DIM));
                        });
                    }
                    ui.add_space(26.0);
                    ui.label(
                        RichText::new("Or type a folder or \\\\server\\share in the path box above (Ctrl+L) and press Enter.")
                            .color(token::TEXT_DIM),
                    );
                });
            });
        });
        if let Some(root) = chosen {
            self.target = root;
            self.start_scan(ui.ctx());
        }
    }

    /// Progress card shown in place of the results during a first scan.
    fn scan_card(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.running else { return };
        let done = r.progress.files.load(Ordering::Relaxed);
        let total = r.progress.total.load(Ordering::Relaxed);
        let secs = r.started.elapsed().as_secs_f32();
        let path = r.path.clone();
        let phase = r.progress.phase().to_string();
        let mut stop = false;
        let size = Vec2::new(520.0_f32.min(ui.available_width() - 20.0), 150.0);
        let rect = Rect::from_center_size(ui.max_rect().center() - Vec2::new(0.0, 40.0), size);
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            Color32::from_rgb(0x20, 0x25, 0x2d),
            Stroke::new(1.0, Color32::from_rgb(0x30, 0x37, 0x41)),
            StrokeKind::Inside,
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(22.0)), |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
                ui.add_space(4.0);
                ui.label(RichText::new("Scanning").font(FontId::new(18.0, icons::semibold())).color(token::TEXT));
            });
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(&path).color(token::TEXT)).truncate());
            ui.add_space(12.0);
            // The bar: real progress when the MFT gives a record count,
            // otherwise a moving segment.
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(bar, CornerRadius::same(3), Color32::from_white_alpha(18));
            if total > 0 {
                let f = (done as f32 / total as f32).clamp(0.0, 1.0);
                p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * f, bar.height())), CornerRadius::same(3), ACCENT);
            } else {
                let seg = bar.width() * 0.25;
                let t = (secs * 0.6).fract();
                let x0 = bar.min.x - seg + (bar.width() + seg) * t;
                let r = Rect::from_min_max(Pos2::new(x0.max(bar.min.x), bar.min.y), Pos2::new((x0 + seg).min(bar.max.x), bar.max.y));
                p.rect_filled(r, CornerRadius::same(3), ACCENT);
            }
            ui.add_space(10.0);
            let what = if total > 0 {
                format!("{} of {} records", count(done), count(total))
            } else {
                format!("{} items found", count(done))
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{phase} · {what} · {secs:.1} s")).color(token::TEXT_DIM));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(icon_text(icons::STOP, "Stop")).min_size(Vec2::new(84.0, 26.0))).clicked() {
                        stop = true;
                    }
                });
            });
        });
        if stop && let Some(r) = &self.running {
            r.progress.cancel.store(true, Ordering::Relaxed);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(33));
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
        ui.separator();
        if ui.add_enabled(self.delete_blocked(n).is_none(), egui::Button::new("Delete (Recycle Bin)...")).clicked() {
            self.ask_delete(n, false);
            ui.close();
        }
        if ui.add_enabled(self.delete_blocked(n).is_none(), egui::Button::new("Delete permanently...")).clicked() {
            self.ask_delete(n, true);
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
            let text = RichText::new(label).font(FontId::new(12.5, icons::semibold())).color(if on { token::TEXT } else { token::TEXT_DIM });
            let mut clicked = ui.add(egui::Label::new(text).sense(Sense::click())).clicked();
            if on {
                let ch = if desc { icons::CHEVRON_DOWN } else { icons::CHEVRON_UP };
                clicked |= ui.add(egui::Label::new(icons::icon(ch, 9.0, ACCENT, if desc { "v" } else { "^" })).sense(Sense::click())).clicked();
            }
            if clicked {
                *out = Some(col);
            }
        };
        let tree = self.tree.as_ref().unwrap();
        let rows = &self.rows;
        let selected = self.selected;
        let expanded = &self.expanded;
        let kinds = &self.kinds;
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
                ui.label(RichText::new("% of parent").font(FontId::new(12.5, icons::semibold())).color(token::TEXT_DIM));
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
                row.set_selected(n == selected);
                let has_kids = !tree.children(n).is_empty();
                row.col(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_space(depth as f32 * 16.0);
                    // Expander chevron.
                    let (cr, cresp) = ui.allocate_exact_size(Vec2::new(16.0, ROW_H), Sense::click());
                    if has_kids {
                        let open = expanded.contains(&n);
                        let col = if cresp.hovered() { token::TEXT } else { token::TEXT_DIM };
                        let ch = if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
                        icons::paint(ui.painter(), cr.center(), ch, 9.0, col, if open { "v" } else { ">" });
                        if cresp.clicked() {
                            toggle = Some(n);
                        }
                    }
                    // Folder or file icon (files tinted by kind).
                    let (ir, _) = ui.allocate_exact_size(Vec2::new(18.0, ROW_H), Sense::hover());
                    let (ch, col) = if nd.has(flags::REPARSE) {
                        (icons::LINK, token::TEXT_DIM)
                    } else if nd.is_dir() {
                        (icons::FOLDER, if nd.has(flags::SYNTHETIC) { token::TEXT_DIM } else { FOLDER_TINT })
                    } else {
                        (icons::PAGE, kinds[n as usize].color())
                    };
                    icons::paint(ui.painter(), ir.center(), ch, 14.0, col, "");
                    let mut name = RichText::new(tree.name(n));
                    if nd.is_dir() {
                        name = name.color(token::TEXT);
                    } else {
                        name = name.color(Color32::from_rgb(0xC9, 0xD3, 0xDF));
                    }
                    if nd.has(flags::SYNTHETIC) {
                        name = name.italics().color(Color32::from_rgb(0xe8, 0xc0, 0x60));
                    }
                    ui.label(name);
                    if nd.has(flags::REPARSE) && nd.is_dir() {
                        tag(ui, "link, not followed", token::TEXT_DIM);
                    }
                    if nd.has(flags::LINK_DUP) {
                        tag(ui, "hard link, counted elsewhere", token::TEXT_DIM);
                    }
                    if nd.has(flags::ERROR) {
                        tag(ui, "partly unreadable", Color32::from_rgb(0xff, 0x90, 0x70));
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
                    if native {
                        menu_to = Some(n);
                    }
                }
                if !native {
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
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .add_enabled(self.focus != t.root, egui::Button::new(icons::icon(icons::UP, 12.0, token::TEXT, "Up")))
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
                    ui.label(icons::icon(icons::CHEVRON_RIGHT, 8.0, token::TEXT_DIM, ">"));
                }
                let text = RichText::new(t.name(a).trim_end_matches('\\'));
                let text = if k == last { text.font(FontId::new(13.5, icons::semibold())).color(token::TEXT) } else { text.color(token::TEXT_DIM) };
                if ui.add(egui::Button::new(text).frame(false)).clicked() {
                    new_focus = Some(a);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let mut w = self.weight;
                segmented(ui, &mut w, &[(Weight::Size, "Size"), (Weight::Alloc, "On disk")]);
                ui.label(RichText::new("Area").color(token::TEXT_DIM));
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
                    ui.label(RichText::new(k.label()).small().color(token::TEXT_DIM));
                    ui.add_space(6.0);
                }
            }
            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(2), token::FOLDER);
            hatch(ui.painter(), r, 4.0);
            ui.label(RichText::new("smaller items (zoom in)").small().color(token::TEXT_DIM));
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

        painter.rect_filled(area, CornerRadius::ZERO, token::MAP_BG);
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
                    mesh.add_colored_rect(frame, token::FOLDER);
                    if tile.depth == 1 {
                        outline(&mut mesh, frame, sep, token::OUTLINE.gamma_multiply(0.45));
                    }
                    let well = snap_rect(to_rect(tile.inner));
                    if well.width() > 0.0 && well.height() > 0.0 {
                        mesh.add_colored_rect(well, token::MAP_BG);
                    }
                    if tile.header > 0.0 {
                        let strip = Rect::from_min_size(
                            frame.min + Vec2::splat(border),
                            Vec2::new(frame.width() - 2.0 * border, tile.header as f32),
                        );
                        labels.push(Label { rect: strip, name: chain_name(t, tile), detail: weight_text(nd), color: token::TEXT, dim: token::TEXT_DIM, center: true });
                    }
                }
                TileKind::File => {
                    let r = snap_rect(to_rect(tile.rect));
                    let q = Rect::from_min_max(r.min, r.max - Vec2::splat(sep));
                    if q.width() <= 0.0 || q.height() <= 0.0 {
                        continue;
                    }
                    mesh.add_colored_rect(q, self.kinds[tile.node as usize].fill());
                    if q.width() > 56.0 && q.height() > 16.0 {
                        labels.push(Label { rect: q.shrink(1.0), name: t.name(tile.node).to_string(), detail: weight_text(nd), color: token::FILE_TEXT, dim: token::FILE_TEXT.gamma_multiply(0.8), center: false });
                    }
                }
                TileKind::Smaller(s) => {
                    let r = snap_rect(to_rect(tile.rect));
                    let q = Rect::from_min_max(r.min, r.max - Vec2::splat(sep));
                    if q.width() <= 0.0 || q.height() <= 0.0 {
                        continue;
                    }
                    mesh.add_colored_rect(q, token::FOLDER);
                    if q.width() > 10.0 && q.height() > 10.0 {
                        hatches.push(q);
                    }
                    if q.width() > 70.0 && q.height() > 16.0 {
                        labels.push(Label { rect: q.shrink(1.0), name: smaller_title(&s), detail: bytes(s.weight), color: token::TEXT_DIM, dim: token::TEXT_DIM, center: false });
                    }
                }
                TileKind::Own(b) => {
                    let r = snap_rect(to_rect(tile.rect));
                    let q = Rect::from_min_max(r.min, r.max - Vec2::splat(sep));
                    if q.width() <= 0.0 || q.height() <= 0.0 {
                        continue;
                    }
                    mesh.add_colored_rect(q, token::FOLDER.lerp_to_gamma(token::OUTLINE, 0.22));
                    if q.width() > 70.0 && q.height() > 16.0 {
                        labels.push(Label { rect: q.shrink(1.0), name: "folder index".into(), detail: bytes(b), color: token::TEXT_DIM, dim: token::TEXT_DIM, center: false });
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
                painter.rect_stroke(snap_rect(to_rect(ft.frame)), CornerRadius::ZERO, Stroke::new(1.0, token::OUTLINE), StrokeKind::Inside);
            }
            let r = snap_rect(to_rect(if tile.is_dir() { tile.frame } else { tile.rect }));
            let r = if tile.is_dir() { r } else { Rect::from_min_max(r.min, r.max - Vec2::splat(sep)) };
            if !tile.is_dir() {
                painter.rect_filled(r, CornerRadius::ZERO, Color32::from_white_alpha(20));
            }
            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, token::TEXT.gamma_multiply(0.85)), StrokeKind::Inside);
        }
        // Selection: cyan with a dark inner line, so it stands out on any fill
        // and never looks like the hover outline.
        let sel_tile = match self.picked {
            Some(p) if p.node == self.selected => self.tiles.iter().find(|x| x.kind == p.kind && x.node == p.node),
            _ => self.tiles.iter().find(|x| x.node == self.selected && matches!(x.kind, TileKind::File | TileKind::Dir) && x.depth > 0),
        };
        if let Some(st) = sel_tile {
            let r = snap_rect(to_rect(if st.is_dir() { st.frame } else { st.rect }));
            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(2.0, token::SELECT), StrokeKind::Inside);
            painter.rect_stroke(r.shrink(2.0), CornerRadius::ZERO, Stroke::new(1.0, token::MAP_BG), StrokeKind::Inside);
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
                        self.select(h.node);
                    }
                    _ => {
                        // Aggregates have no path of their own: select their folder.
                        self.select(h.node);
                        self.picked = Some(h);
                    }
                }
            }
            if resp.double_clicked() {
                let t = self.tree.as_ref().unwrap();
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
        let t = self.tree.as_ref().unwrap();
        let detail = match self.picked {
            Some(p) if p.node == self.selected => tile_description(t, &p, self.weight).replace('\n', " · "),
            _ if self.selected != NONE => {
                let st = Tile { node: self.selected, rect: TRect::default(), depth: 0, kind: if t.node(self.selected).is_dir() { TileKind::Dir } else { TileKind::File }, frame: TRect::default(), inner: TRect::default(), header: 0.0, chain_top: NONE };
                tile_description(t, &st, self.weight).replace('\n', " · ")
            }
            _ => String::new(),
        };
        ui.add(egui::Label::new(RichText::new(detail).small().color(token::TEXT_DIM)).truncate());
        // Fill the panel exactly: egui shrinks a panel to its content, so even
        // a fraction of a pixel left unused would make the map creep smaller
        // frame by frame. (allocate_space would add item spacing and grow it.)
        ui.expand_to_include_y(ui.max_rect().max.y);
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
                let native = self.hwnd.is_some();
                TableBuilder::new(ui)
                    .id_salt("largest")
                    .striped(true)
                    .cell_layout(egui::Layout::left_to_right(Align::Center))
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
                                let c = self.kinds[n as usize].color();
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
                            if !native {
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
                            }
                        });
                    });
                if native && menu.is_some() {
                    self.menu_req = menu;
                }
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
            }
        }
    }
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
    let stroke = Stroke::new(1.0, Color32::from_white_alpha(14));
    let mut d = -r.height();
    while d < r.width() {
        p.line_segment([Pos2::new(r.min.x + d, r.max.y), Pos2::new(r.min.x + d + r.height(), r.min.y)], stroke);
        d += spacing;
    }
}

/// Title of a "Smaller items" block. "files" only when it holds files only.
/// Title-strip text: the folder's name, prefixed by any single-child wrapper
/// folders above it that gave up their own strip (`a\b\this`).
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
    parts.join("\\")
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

fn right(ui: &mut egui::Ui, s: &str) {
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        ui.label(s);
    });
}

fn style(ctx: &egui::Context) {
    icons::install(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|s| {
        use egui::TextStyle as T;
        s.text_styles.insert(T::Body, FontId::proportional(13.5));
        s.text_styles.insert(T::Button, FontId::proportional(13.5));
        s.text_styles.insert(T::Small, FontId::proportional(11.5));
        s.text_styles.insert(T::Heading, FontId::new(20.0, icons::semibold()));
        let v = &mut s.visuals;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.26);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        v.panel_fill = Color32::from_rgb(0x1a, 0x1e, 0x24);
        v.window_fill = Color32::from_rgb(0x22, 0x27, 0x2f);
        v.extreme_bg_color = Color32::from_rgb(0x13, 0x16, 0x1b);
        v.faint_bg_color = Color32::from_rgb(0x1e, 0x23, 0x2a);
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        v.window_stroke = Stroke::new(1.0, Color32::from_rgb(0x34, 0x3b, 0x46));
        v.window_shadow = egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(110) };
        v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(100) };
        let r = CornerRadius::same(4);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open, &mut v.widgets.noninteractive] {
            w.corner_radius = r;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x2c, 0x32, 0x3b));
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x2a, 0x30, 0x39);
        v.widgets.inactive.bg_fill = Color32::from_rgb(0x2a, 0x30, 0x39);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x34, 0x3b, 0x46);
        v.widgets.hovered.bg_fill = Color32::from_rgb(0x34, 0x3b, 0x46);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x48, 0x52, 0x60));
        v.widgets.active.weak_bg_fill = Color32::from_rgb(0x3c, 0x44, 0x50);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, token::TEXT);
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        // Labels are not text to select: a click on a row selects the item,
        // with the normal pointer, not a text cursor.
        s.interaction.selectable_labels = false;
    });
}

/// Icon followed by text, for buttons.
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
    ui.painter().rect_filled(r, CornerRadius::same(5), Color32::from_rgb(0x13, 0x16, 0x1b));
    let mut x = r.min.x;
    for ((v, t), sz) in options.iter().zip(&sizes) {
        let cell = Rect::from_min_size(Pos2::new(x, r.min.y), Vec2::new(sz.x, total.y));
        let resp = ui.interact(cell, ui.scope_id().with(("seg", *t)), Sense::click());
        let on = *value == *v;
        if on {
            ui.painter().rect_filled(cell.shrink(2.0), CornerRadius::same(4), ACCENT.gamma_multiply(0.85));
        } else if resp.hovered() {
            ui.painter().rect_filled(cell.shrink(2.0), CornerRadius::same(4), Color32::from_white_alpha(12));
        }
        let col = if on { Color32::from_rgb(0x0b, 0x1f, 0x1c) } else { token::TEXT_DIM };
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
        self.poll_scan(&ctx);
        self.poll_drives();
        self.poll_delete(&ctx);
        self.poll_watch(&ctx);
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
        if self.tree.is_none() {
            egui::CentralPanel::default().show(ui, |ui| {
                if self.running.is_some() {
                    self.scan_card(ui);
                } else {
                    self.welcome(ui);
                }
            });
            self.delete_dialog(&ctx);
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
        // changes can never make a pane creep.
        let dragging = ctx.input(|i| i.pointer.primary_down());
        let map_h = (avail.y * self.map_frac).clamp(MIN_MAP_H, (avail.y - MIN_TREE_H).max(MIN_MAP_H));
        let mut map_panel = egui::Panel::bottom("treemap").resizable(true).min_size(MIN_MAP_H).max_size((avail.y - MIN_TREE_H).max(MIN_MAP_H));
        // Outside a splitter drag the pane is pinned to its share every
        // frame: egui rounds panel sizes to physical pixels, and at 150%
        // scaling that rounding made the map creep a little on each repaint.
        if resized || !dragging {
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
        if dragging && !resized && avail.y > 0.0 && (got_h - map_h).abs() > 1.5 {
            self.map_frac = (got_h / avail.y).clamp(0.1, 0.9);
        }
        let row_w = ui.available_width();
        if self.side_frac <= 0.0 {
            self.side_frac = (380.0 / row_w.max(1.0)).clamp(0.15, 0.6);
        }
        let side_w = (row_w * self.side_frac).clamp(MIN_SIDE_W, (row_w - MIN_TREE_W).max(MIN_SIDE_W));
        let mut side_panel = egui::Panel::right("side").resizable(true).min_size(MIN_SIDE_W).max_size((row_w - MIN_TREE_W).max(MIN_SIDE_W));
        if resized || !dragging {
            side_panel = side_panel.exact_size(side_w);
        } else {
            side_panel = side_panel.default_size(side_w);
        }
        side_panel.show(ui, |ui| {
            self.side_panel(ui);
        });
        let got_w = row_w - ui.available_width();
        if dragging && !resized && row_w > 0.0 && (got_w - side_w).abs() > 1.5 {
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
        if hot { Color32::from_rgb(0x26, 0x2c, 0x35) } else { Color32::from_rgb(0x1f, 0x24, 0x2b) },
        Stroke::new(1.0, if hot { ACCENT.gamma_multiply(0.7) } else { Color32::from_rgb(0x2e, 0x35, 0x3f) }),
        StrokeKind::Inside,
    );
    let r = rect.shrink2(Vec2::new(14.0, 12.0));
    let net = d.kind == win::DriveKind::Network;
    let tint = if net { Color32::from_rgb(0x9f, 0xc4, 0xf0) } else { ACCENT };
    icons::paint(p, r.left_top() + Vec2::new(14.0, 15.0), if net { icons::NETWORK } else { icons::DRIVE }, 26.0, tint, "");
    let tx = r.min.x + 44.0;
    let font = FontId::new(14.0, icons::semibold());
    p.text(Pos2::new(tx, r.min.y), egui::Align2::LEFT_TOP, &letter, font.clone(), token::TEXT);
    let small = FontId::proportional(12.0);
    let name = elide(p, &name, &small, r.max.x - tx).unwrap_or_default();
    p.text(Pos2::new(tx, r.min.y + 20.0), egui::Align2::LEFT_TOP, name, small.clone(), token::TEXT_DIM);
    let bar = Rect::from_min_max(Pos2::new(tx, r.max.y - 24.0), Pos2::new(r.max.x, r.max.y - 18.0));
    match &d.info {
        Some(v) if v.total > 0 => {
            let frac = (v.used() as f32 / v.total as f32).clamp(0.0, 1.0);
            p.rect_filled(bar, CornerRadius::same(3), Color32::from_white_alpha(20));
            let fill = if frac > 0.9 { BAD } else { ACCENT.gamma_multiply(0.9) };
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * frac, bar.height())), CornerRadius::same(3), fill);
            p.text(
                Pos2::new(tx, r.max.y),
                egui::Align2::LEFT_BOTTOM,
                format!("{} free of {}", bytes(v.free), bytes(v.total)),
                small.clone(),
                token::TEXT_DIM,
            );
            p.text(r.right_bottom(), egui::Align2::RIGHT_BOTTOM, format!("{:.0}%", frac * 100.0), small, token::TEXT_DIM);
        }
        _ => {
            p.text(Pos2::new(tx, r.max.y), egui::Align2::LEFT_BOTTOM, "not responding", small, BAD);
        }
    }
    resp
}

/// One row of the drive picker: letter, name, used/free and a usage bar.
fn drive_row(ui: &mut egui::Ui, d: &win::DriveInfo, selected: bool) -> egui::Response {
    let w = ui.available_width().max(420.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, CornerRadius::same(3), ACCENT.gamma_multiply(0.18));
    }
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(3), Color32::from_white_alpha(14));
    }
    let r = rect.shrink2(Vec2::new(8.0, 4.0));
    let font = FontId::proportional(13.0);
    let small = FontId::proportional(11.5);
    let letter = d.root.trim_end_matches('\\');
    p.text(r.left_top(), egui::Align2::LEFT_TOP, letter, FontId::proportional(14.0), token::TEXT);
    let net = d.kind == win::DriveKind::Network;
    // Leave room for "NN% used" on the right; long share paths are cut.
    let name = elide(p, &drive_name(d), &font, r.width() - 30.0 - 80.0).unwrap_or_default();
    p.text(
        r.left_top() + Vec2::new(30.0, 0.0),
        egui::Align2::LEFT_TOP,
        name,
        font,
        if net { Color32::from_rgb(0x9f, 0xc4, 0xf0) } else { token::TEXT },
    );
    let bar = Rect::from_min_size(r.left_bottom() - Vec2::new(-30.0, 7.0), Vec2::new(r.width() - 30.0 - 170.0, 6.0));
    match &d.info {
        Some(v) if v.total > 0 => {
            let frac = (v.used() as f32 / v.total as f32).clamp(0.0, 1.0);
            p.rect_filled(bar, CornerRadius::same(2), Color32::from_white_alpha(22));
            let fill = if frac > 0.9 { Color32::from_rgb(0xe0, 0x6a, 0x5a) } else { ACCENT.gamma_multiply(0.85) };
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * frac, bar.height())), CornerRadius::same(2), fill);
            p.text(
                r.right_bottom(),
                egui::Align2::RIGHT_BOTTOM,
                format!("{} free of {}", bytes(v.free), bytes(v.total)),
                small.clone(),
                token::TEXT_DIM,
            );
            p.text(r.right_top(), egui::Align2::RIGHT_TOP, format!("{:.0}% used", frac * 100.0), small, token::TEXT_DIM);
        }
        _ => {
            p.text(r.right_bottom(), egui::Align2::RIGHT_BOTTOM, "not responding", small, Color32::from_rgb(0xe0, 0x6a, 0x5a));
        }
    }
    resp
}

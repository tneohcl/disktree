//! What the window remembers between runs: its place and size, the pane
//! shares, how the lists are sorted, the last search and the scan options.
//! Kept as `key=value` lines in
//! `%APPDATA%\disktree\layout.txt` (on Linux `~/.config/disktree/layout.txt`);
//! a missing or damaged file just means the defaults.

use crate::treemap::Weight;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortCol {
    Name,
    Size,
    Alloc,
    Files,
    Modified,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SideTab {
    Largest,
    Types,
    Search,
}

/// The window's outer rectangle, in physical pixels (so it can be checked
/// against the monitors before the window exists).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Points to pixels when it was saved.
    pub scale: f32,
    pub maximized: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Layout {
    pub placement: Option<Placement>,
    /// Map height as a share of the space under the toolbar.
    pub map_share: f32,
    /// Side pane width as a share of the row beside the tree; 0 = default.
    pub side_share: f32,
    pub sort: SortCol,
    pub sort_desc: bool,
    pub weight: Weight,
    pub side: SideTab,
    /// What was typed in the search box (run again on the next scan).
    pub search: String,
    /// Options > walk folders instead of reading the MFT; quick walk.
    pub force_walk: bool,
    pub quick_walk: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            placement: None,
            map_share: 0.48,
            side_share: 0.0,
            sort: SortCol::Alloc,
            sort_desc: true,
            weight: Weight::Alloc,
            side: SideTab::Largest,
            search: String::new(),
            force_walk: false,
            quick_walk: false,
        }
    }
}

const SORTS: [(SortCol, &str); 5] = [
    (SortCol::Name, "name"),
    (SortCol::Size, "size"),
    (SortCol::Alloc, "on-disk"),
    (SortCol::Files, "files"),
    (SortCol::Modified, "modified"),
];

impl Layout {
    /// `layout.txt` in [`config_dir`].
    pub fn default_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("layout.txt"))
    }

    pub fn load(path: &Path) -> Layout {
        std::fs::read_to_string(path).map(|s| Layout::parse(&s)).unwrap_or_default()
    }

    /// Write via a temporary file, so a crash mid-write leaves the old one.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)
    }

    pub fn parse(text: &str) -> Layout {
        let mut l = Layout::default();
        let mut p = [f32::NAN; 5];
        let mut maximized = false;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            if k.trim() == "search" {
                // Kept as typed, spaces included.
                l.search = v.chars().map(|c| if c.is_control() { ' ' } else { c }).take(1000).collect();
                continue;
            }
            let (k, v) = (k.trim(), v.trim());
            let num = v.parse::<f32>().ok().filter(|f| f.is_finite());
            match k {
                "x" | "y" | "width" | "height" | "scale" => {
                    let i = ["x", "y", "width", "height", "scale"].iter().position(|n| *n == k).unwrap();
                    p[i] = num.unwrap_or(f32::NAN);
                }
                "maximized" => maximized = v == "yes",
                "map_share" => l.map_share = num.map(|f| f.clamp(0.1, 0.9)).unwrap_or(l.map_share),
                "side_share" => l.side_share = num.map(|f| f.clamp(0.1, 0.8)).unwrap_or(l.side_share),
                "sort" => l.sort = SORTS.iter().find(|s| s.1 == v).map(|s| s.0).unwrap_or(l.sort),
                "sort_order" => l.sort_desc = v != "ascending",
                "walk" => {
                    l.force_walk = v.split(',').any(|w| w.trim() == "folders");
                    l.quick_walk = v.split(',').any(|w| w.trim() == "quick");
                }
                "map_by" => l.weight = if v == "size" { Weight::Size } else { Weight::Alloc },
                "side_tab" => {
                    l.side = match v {
                        "types" => SideTab::Types,
                        "search" => SideTab::Search,
                        _ => SideTab::Largest,
                    }
                }
                _ => {}
            }
        }
        if p.iter().all(|v| v.is_finite()) && p[2] >= 200.0 && p[3] >= 150.0 && p[4] > 0.0 {
            l.placement = Some(Placement { x: p[0], y: p[1], w: p[2], h: p[3], scale: p[4], maximized });
        }
        l
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("# disktree settings (safe to delete)\n");
        if let Some(p) = self.placement {
            s += &format!(
                "x={}\ny={}\nwidth={}\nheight={}\nscale={}\nmaximized={}\n",
                p.x.round(),
                p.y.round(),
                p.w.round(),
                p.h.round(),
                p.scale,
                if p.maximized { "yes" } else { "no" }
            );
        }
        s += &format!("map_share={:.4}\n", self.map_share);
        if self.side_share > 0.0 {
            s += &format!("side_share={:.4}\n", self.side_share);
        }
        s += &format!("sort={}\n", SORTS.iter().find(|x| x.0 == self.sort).unwrap().1);
        s += &format!("sort_order={}\n", if self.sort_desc { "descending" } else { "ascending" });
        s += &format!("map_by={}\n", if self.weight == Weight::Size { "size" } else { "on-disk" });
        let side = match self.side {
            SideTab::Largest => "largest",
            SideTab::Types => "types",
            SideTab::Search => "search",
        };
        s += &format!("side_tab={side}\n");
        let walk: Vec<&str> = [(self.force_walk, "folders"), (self.quick_walk, "quick")].iter().filter(|w| w.0).map(|w| w.1).collect();
        if !walk.is_empty() {
            s += &format!("walk={}\n", walk.join(","));
        }
        // One line: a tab or line break separates terms as a space does.
        let search: String = self.search.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        if !search.trim().is_empty() {
            s += &format!("search={search}\n");
        }
        s
    }
}

/// disktree's own settings folder: `%APPDATA%\disktree` on Windows,
/// `$XDG_CONFIG_HOME/disktree` (normally `~/.config/disktree`) on Linux.
pub fn config_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("disktree"));
    }
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| Path::new(d).is_absolute())
        .map(PathBuf::from);
    xdg.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("disktree"))
}

/// True when at least part of `p` lies on a monitor that exists now (a
/// window saved on a monitor that was unplugged would open off-screen).
#[cfg(windows)]
pub fn on_a_monitor(p: &Placement) -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    // The title bar's middle is what the user needs to reach.
    let r = RECT { left: (p.x + p.w * 0.25) as i32, top: p.y as i32, right: (p.x + p.w * 0.75) as i32, bottom: (p.y + 30.0) as i32 };
    !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_invalid()
}

/// On Linux the monitors cannot be asked before the window exists (and on
/// Wayland a window cannot place itself): a place with the title bar on
/// the positive side of the desktop is taken.
#[cfg(unix)]
pub fn on_a_monitor(p: &Placement) -> bool {
    p.x + p.w * 0.75 > 0.0 && p.y >= 0.0 && p.w > 0.0 && p.h > 0.0
}

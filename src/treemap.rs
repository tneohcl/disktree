//! Squarified treemap layout (Bruls, Huizing & van Wijk, 2000).
//!
//! Pure geometry, no UI types, so it can be unit tested.

use crate::model::{NONE, Tree, flags};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }
    pub fn area(&self) -> f64 {
        self.w * self.h
    }
    pub fn inset(&self, d: f64) -> Rect {
        let w = (self.w - 2.0 * d).max(0.0);
        let h = (self.h - 2.0 * d).max(0.0);
        Rect { x: self.x + d, y: self.y + d, w, h }
    }
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

/// Worst aspect ratio of a row whose areas are `max`..`min`, summing to `sum`,
/// laid along a side of length `side`.
fn worst(max: f64, min: f64, sum: f64, side: f64) -> f64 {
    let s2 = sum * sum;
    let w2 = side * side;
    (w2 * max / s2).max(s2 / (w2 * min))
}

/// Lay out `values` (must be sorted largest first, all >= 0) inside `rect`.
/// Returns one rectangle per value, in the same order; the areas are
/// proportional to the values and together fill `rect`. Zero values get an
/// empty rectangle.
pub fn squarify(values: &[f64], rect: Rect) -> Vec<Rect> {
    let mut out = vec![Rect::new(rect.x, rect.y, 0.0, 0.0); values.len()];
    let total: f64 = values.iter().copied().filter(|v| *v > 0.0).sum();
    if total <= 0.0 || rect.w <= 0.0 || rect.h <= 0.0 {
        return out;
    }
    let scale = rect.area() / total;
    let n = values.iter().position(|v| *v <= 0.0).unwrap_or(values.len());
    let areas: Vec<f64> = values[..n].iter().map(|v| v * scale).collect();

    let mut r = rect;
    let mut i = 0;
    while i < n {
        let side = r.w.min(r.h);
        // Grow the row while the worst aspect ratio keeps improving.
        let mut j = i;
        let mut sum = 0.0;
        let mut best = f64::INFINITY;
        while j < n {
            let s = sum + areas[j];
            let w = worst(areas[i], areas[j], s, side);
            if j > i && w > best {
                break;
            }
            best = w;
            sum = s;
            j += 1;
        }
        // The last row takes whatever is left, so rounding never leaves a gap.
        let last = j == n;
        if r.w >= r.h {
            // Vertical strip on the left.
            let w = if last { r.w } else { (sum / r.h).min(r.w) };
            let mut y = r.y;
            for k in i..j {
                let h = if k + 1 == j { r.y + r.h - y } else { areas[k] / w };
                out[k] = Rect::new(r.x, y, w, h);
                y += h;
            }
            r.x += w;
            r.w = (r.w - w).max(0.0);
        } else {
            // Horizontal strip on top.
            let h = if last { r.h } else { (sum / r.w).min(r.h) };
            let mut x = r.x;
            for k in i..j {
                let w = if k + 1 == j { r.x + r.w - x } else { areas[k] / h };
                out[k] = Rect::new(x, r.y, w, h);
                x += w;
            }
            r.y += h;
            r.h = (r.h - h).max(0.0);
        }
        i = j;
    }
    out
}

/// Which number the treemap areas follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Size,
    Alloc,
}


/// What a tile stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TileKind {
    File,
    Dir,
    /// Children of `node` too small to draw (or left out to stay within the
    /// tile budget), shown as one block. Presentation only: tree totals are
    /// untouched.
    Smaller(Smaller),
    /// Bytes the folder `node` owns itself (NTFS index blocks).
    Own(u64),
}

/// The children folded into one "Smaller items" block.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Smaller {
    /// Sum of their weights (Size or On disk, whichever the layout used).
    pub weight: u64,
    /// Direct entries folded in (files and folders).
    pub entries: u64,
    /// Files they hold, including everything inside folded folders. Extra
    /// hard-link names count, as in the Files column; links not counted for
    /// bytes are not folded in at all.
    pub files: u64,
    /// True when any folded entry is a folder.
    pub has_dirs: bool,
    /// True when the tile budget, not size, left the contents out.
    pub capped: bool,
}

/// One painted rectangle.
#[derive(Clone, Copy, Debug)]
pub struct Tile {
    /// The file or folder; for `Smaller` and `Own`, the folder they belong to.
    pub node: u32,
    /// The slot squarify gave this entry.
    pub rect: Rect,
    pub depth: u16,
    pub kind: TileKind,
    /// Folders: the visible frame (`rect` minus the gap to its siblings).
    /// Other tiles: same as `rect`.
    pub frame: Rect,
    /// Folders: the well the contents are laid out in (below the title strip).
    pub inner: Rect,
    /// Height of the title strip at the top of `frame` (0 = none).
    pub header: f64,
    /// Top of a chain of single-child folders shown in this folder's title
    /// strip ("a › b › this"), or [`NONE`] when the strip shows only this folder.
    pub chain_top: u32,
}

impl Tile {
    pub fn is_dir(&self) -> bool {
        self.kind == TileKind::Dir
    }
    fn leaf(node: u32, rect: Rect, depth: u16, kind: TileKind) -> Tile {
        Tile { node, rect, depth, kind, frame: rect, inner: rect, header: 0.0, chain_top: NONE }
    }
}

/// Layout options. Sizes are in logical pixels.
#[derive(Clone, Copy, Debug)]
pub struct LayoutOpts {
    pub weight: Weight,
    /// Children smaller than this (either side) are folded into a
    /// "Smaller items" block instead of being drawn.
    pub min_side: f64,
    /// Gap between top-level folders. Deeper folders get quieter gaps
    /// (see [`gap_for`]).
    pub pad: f64,
    /// Folder border inside the frame, around the title strip and contents.
    pub border: f64,
    /// Upper bound on tiles; folders past it are shown whole as one block.
    pub max_tiles: usize,
    /// Title strip height for folders below the root, when the frame is at
    /// least `header_min_w` wide and 3 strips tall. 0 turns strips off.
    pub header: f64,
    pub header_min_w: f64,
}

impl Default for LayoutOpts {
    fn default() -> Self {
        LayoutOpts {
            weight: Weight::Alloc,
            min_side: 3.0,
            pad: 4.0,
            border: 1.0,
            max_tiles: 250_000,
            header: 17.0,
            header_min_w: 60.0,
        }
    }
}

/// Gap between sibling folders at `depth`: full at the top level, quieter
/// further down so nesting does not eat the map.
pub fn gap_for(depth: u16, pad: f64) -> f64 {
    match depth {
        0 => 0.0,
        1 => pad,
        2 => pad * 0.75,
        _ => (pad * 0.5).max(1.0),
    }
}

fn weight_of(tree: &Tree, i: u32, w: Weight) -> u64 {
    let n = tree.node(i);
    match w {
        Weight::Size => n.t_size,
        Weight::Alloc => n.t_alloc,
    }
}

fn own_weight(tree: &Tree, i: u32, w: Weight) -> u64 {
    let n = tree.node(i);
    match w {
        Weight::Size => n.size,
        Weight::Alloc => n.alloc,
    }
}

#[derive(Clone, Copy)]
enum Item {
    Child(u32),
    Own,
    Small,
}

/// The one child of `node` with any weight, when it is a folder and the
/// folder owns no bytes itself.
fn single_dir_child(tree: &Tree, node: u32, w: Weight) -> Option<u32> {
    if own_weight(tree, node, w) > 0 {
        return None;
    }
    let mut it = tree.children(node).iter().copied().filter(|&c| weight_of(tree, c, w) > 0 && !tree.node(c).has(flags::LINK_DUP));
    let first = it.next()?;
    if it.next().is_some() || !tree.node(first).is_dir() {
        return None;
    }
    Some(first)
}

fn fold(tree: &Tree, s: &mut Smaller, c: u32, w: Weight) {
    let n = tree.node(c);
    s.weight += weight_of(tree, c, w);
    s.entries += 1;
    if n.is_dir() {
        s.has_dirs = true;
        s.files += n.t_files;
    } else {
        s.files += 1;
    }
}

/// Nested squarified layout of `root` inside `rect`. Folders come before their
/// contents, so painting in order draws parents underneath children.
///
/// Inside each folder, visible children, the folder's own bytes and the
/// "Smaller items" block share the well in proportion to their weights, so
/// together they always add up to the folder's total.
pub fn layout(tree: &Tree, root: u32, rect: Rect, opts: LayoutOpts) -> Vec<Tile> {
    let mut tiles = Vec::new();
    // (node, slot, depth, top of the single-child chain it continues)
    let mut stack = vec![(root, rect, 0u16, NONE)];
    let mut kids: Vec<u32> = Vec::new();
    let mut items: Vec<(Item, f64)> = Vec::new();
    let mut vals: Vec<f64> = Vec::new();
    while let Some((node, r, depth, chain_top)) = stack.pop() {
        if !tree.node(node).is_dir() {
            tiles.push(Tile::leaf(node, r, depth, TileKind::File));
            continue;
        }
        let frame = if depth == 0 { r } else { r.inset(gap_for(depth, opts.pad) / 2.0) };
        let mut inner = if depth == 0 { frame } else { frame.inset(opts.border) };
        // A folder holding nothing but one folder gives its title strip to that
        // child ("parent › child"), so chains of wrappers do not stack strips.
        let only_child = single_dir_child(tree, node, opts.weight);
        let mut header = 0.0;
        if depth > 0 && only_child.is_none() && opts.header > 0.0 && frame.w >= opts.header_min_w && frame.h >= opts.header * 3.0 {
            header = opts.header;
            inner.y += header;
            inner.h = (inner.h - header).max(0.0);
        }
        let chain = if header > 0.0 { chain_top } else { NONE };
        tiles.push(Tile { node, rect: r, depth, kind: TileKind::Dir, frame, inner, header, chain_top: chain });
        // Where this folder's name goes if it shows no strip of its own.
        let pass_chain = if only_child.is_some() && depth > 0 { if chain_top == NONE { node } else { chain_top } } else { NONE };
        if inner.w < opts.min_side || inner.h < opts.min_side {
            continue;
        }

        kids.clear();
        kids.extend(
            tree.children(node)
                .iter()
                .copied()
                .filter(|&c| weight_of(tree, c, opts.weight) > 0 && !tree.node(c).has(flags::LINK_DUP)),
        );
        kids.sort_by(|&a, &b| weight_of(tree, b, opts.weight).cmp(&weight_of(tree, a, opts.weight)));
        let own = own_weight(tree, node, opts.weight);
        if kids.is_empty() && own == 0 {
            continue;
        }

        // Stay inside the tile budget: every visible child costs at least one tile.
        let mut small = Smaller::default();
        let budget = opts.max_tiles.saturating_sub(tiles.len() + stack.len() + 2);
        if kids.len() > budget {
            small.capped = true;
            for &c in &kids[budget..] {
                fold(tree, &mut small, c, opts.weight);
            }
            kids.truncate(budget);
        }

        // Fold children that would be too small to draw, then lay out again:
        // the block takes their combined area, so the rest grow slightly.
        let mut rects = Vec::new();
        for pass in 0..6 {
            items.clear();
            items.extend(kids.iter().map(|&c| (Item::Child(c), weight_of(tree, c, opts.weight) as f64)));
            if own > 0 {
                items.push((Item::Own, own as f64));
            }
            if small.weight > 0 {
                items.push((Item::Small, small.weight as f64));
            }
            items.sort_by(|a, b| b.1.total_cmp(&a.1));
            vals.clear();
            vals.extend(items.iter().map(|x| x.1));
            rects = squarify(&vals, inner);
            if pass == 5 {
                break;
            }
            let mut tiny: std::collections::HashSet<u32> = std::collections::HashSet::new();
            for (it, cr) in items.iter().zip(&rects) {
                if let (Item::Child(c), _) = it
                    && (cr.w < opts.min_side || cr.h < opts.min_side)
                {
                    tiny.insert(*c);
                }
            }
            if tiny.is_empty() {
                break;
            }
            for &c in kids.iter().filter(|c| tiny.contains(c)) {
                fold(tree, &mut small, c, opts.weight);
            }
            kids.retain(|c| !tiny.contains(c));
        }

        // Push in reverse so the largest child is processed (painted) first.
        for ((it, _), cr) in items.iter().zip(&rects).rev() {
            match it {
                Item::Child(c) => stack.push((*c, *cr, depth + 1, pass_chain)),
                Item::Own => {
                    if cr.w >= opts.min_side && cr.h >= opts.min_side {
                        tiles.push(Tile::leaf(node, *cr, depth + 1, TileKind::Own(own)));
                    }
                }
                Item::Small => tiles.push(Tile::leaf(node, *cr, depth + 1, TileKind::Smaller(small))),
            }
        }
    }
    tiles
}

/// Deepest tile containing the point (tiles must come from [`layout`]).
pub fn hit_test(tiles: &[Tile], x: f64, y: f64) -> Option<&Tile> {
    tiles.iter().filter(|t| t.rect.contains(x, y)).max_by_key(|t| t.depth)
}
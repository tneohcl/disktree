//! Squarified treemap layout (Bruls, Huizing & van Wijk, 2000).
//!
//! Pure geometry, no UI types, so it can be unit tested.

use crate::model::{Tree, flags};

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

/// One painted rectangle.
#[derive(Clone, Copy, Debug)]
pub struct Tile {
    pub node: u32,
    pub rect: Rect,
    pub depth: u16,
    pub is_dir: bool,
    /// Height of the title strip reserved at the top of a folder (0 = none).
    pub header: f64,
}

/// Layout options.
#[derive(Clone, Copy, Debug)]
pub struct LayoutOpts {
    pub weight: Weight,
    /// Children smaller than this (either side, in pixels) are not drawn; their
    /// parent's fill shows through.
    pub min_side: f64,
    /// Gap between a folder's frame and its contents.
    pub pad: f64,
    /// Stop after this many tiles.
    pub max_tiles: usize,
    /// Title strip height for folders below the root, when the folder is at
    /// least header_min_w wide and 3 strips tall. 0 turns strips off.
    pub header: f64,
    pub header_min_w: f64,
}

impl Default for LayoutOpts {
    fn default() -> Self {
        LayoutOpts { weight: Weight::Alloc, min_side: 2.0, pad: 2.0, max_tiles: 250_000, header: 15.0, header_min_w: 60.0 }
    }
}

fn weight_of(tree: &Tree, i: u32, w: Weight) -> u64 {
    let n = tree.node(i);
    match w {
        Weight::Size => n.t_size,
        Weight::Alloc => n.t_alloc,
    }
}

/// Nested squarified layout of `root` inside `rect`. Folders come before their
/// contents, so painting in order draws parents underneath children.
pub fn layout(tree: &Tree, root: u32, rect: Rect, opts: LayoutOpts) -> Vec<Tile> {
    let mut tiles = Vec::new();
    let mut stack = vec![(root, rect, 0u16)];
    let mut vals = Vec::new();
    let mut kids: Vec<u32> = Vec::new();
    while let Some((node, r, depth)) = stack.pop() {
        if tiles.len() >= opts.max_tiles {
            break;
        }
        let is_dir = tree.node(node).is_dir();
        if !is_dir {
            tiles.push(Tile { node, rect: r, depth, is_dir, header: 0.0 });
            continue;
        }
        let mut inner = if depth == 0 { r } else { r.inset(opts.pad) };
        let mut header = 0.0;
        if depth > 0 && opts.header > 0.0 && inner.w >= opts.header_min_w && inner.h >= opts.header * 3.0 {
            header = opts.header;
            inner.y += header;
            inner.h -= header;
        }
        tiles.push(Tile { node, rect: r, depth, is_dir, header });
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
        // The folder's own bytes (index blocks) take a share of the area too.
        let own = match opts.weight {
            Weight::Size => tree.node(node).size,
            Weight::Alloc => tree.node(node).alloc,
        };
        vals.clear();
        vals.extend(kids.iter().map(|&c| weight_of(tree, c, opts.weight) as f64));
        let child_total: f64 = vals.iter().sum();
        if child_total <= 0.0 {
            continue;
        }
        // Shrink the area for the folder's own bytes so children stay proportional.
        let frac = child_total / (child_total + own as f64);
        let used = Rect::new(inner.x, inner.y, inner.w, inner.h * frac);
        let rects = squarify(&vals, used);
        // Push in reverse so the largest child is processed (painted) first.
        for (k, cr) in rects.iter().enumerate().rev() {
            if cr.w >= opts.min_side && cr.h >= opts.min_side {
                stack.push((kids[k], *cr, depth + 1));
            }
        }
    }
    tiles
}

/// Deepest tile containing the point (tiles must come from [`layout`]).
pub fn hit_test(tiles: &[Tile], x: f64, y: f64) -> Option<&Tile> {
    tiles.iter().filter(|t| t.rect.contains(x, y)).max_by_key(|t| t.depth)
}

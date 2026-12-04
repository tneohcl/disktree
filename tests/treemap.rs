//! Squarified treemap geometry.

use disktree::model::{Entry, ScanStats, TreeBuilder};
use disktree::treemap::{LayoutOpts, Rect, Weight, hit_test, layout, squarify};

const EPS: f64 = 1e-6;

fn overlap(a: &Rect, b: &Rect) -> f64 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

fn inside(inner: &Rect, outer: &Rect) -> bool {
    inner.x >= outer.x - EPS
        && inner.y >= outer.y - EPS
        && inner.x + inner.w <= outer.x + outer.w + EPS
        && inner.y + inner.h <= outer.y + outer.h + EPS
}

fn check(values: &[f64], r: Rect) -> Vec<Rect> {
    let out = squarify(values, r);
    assert_eq!(out.len(), values.len());
    let total: f64 = values.iter().sum();
    for (v, q) in values.iter().zip(&out) {
        assert!(inside(q, &r), "{q:?} outside {r:?}");
        let want = v / total * r.area();
        assert!((q.area() - want).abs() <= want * 1e-6 + 1e-6, "area {} want {}", q.area(), want);
    }
    for i in 0..out.len() {
        for j in i + 1..out.len() {
            assert!(overlap(&out[i], &out[j]) < 1e-6, "{i} overlaps {j}");
        }
    }
    let sum: f64 = out.iter().map(|q| q.area()).sum();
    assert!((sum - r.area()).abs() < 1e-6 * r.area());
    out
}

#[test]
fn paper_example() {
    // The example from Bruls et al.: 6,6,4,3,2,2,1 in a 6x4 rectangle.
    let out = check(&[6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0], Rect::new(0.0, 0.0, 6.0, 4.0));
    // First row: the two 6s stacked on the left, 3 wide each 2 high.
    assert!((out[0].w - 3.0).abs() < EPS && (out[0].h - 2.0).abs() < EPS);
    assert!((out[1].w - 3.0).abs() < EPS && (out[1].h - 2.0).abs() < EPS);
}

#[test]
fn areas_bounds_and_no_overlap() {
    check(&[500.0, 250.0, 120.0, 60.0, 30.0, 20.0, 10.0, 5.0, 3.0, 1.0], Rect::new(10.0, 20.0, 800.0, 300.0));
    check(&[1.0; 37], Rect::new(0.0, 0.0, 123.0, 456.0));
    check(&[1e12, 1.0], Rect::new(0.0, 0.0, 1000.0, 1000.0));
    check(&[7.0], Rect::new(5.0, 5.0, 10.0, 3.0));
}

#[test]
fn aspect_ratios_stay_reasonable() {
    let vals: Vec<f64> = (1..=40).rev().map(|v| v as f64).collect();
    let out = check(&vals, Rect::new(0.0, 0.0, 1000.0, 600.0));
    let worst = out.iter().map(|q| (q.w / q.h).max(q.h / q.w)).fold(0.0, f64::max);
    assert!(worst < 4.0, "worst aspect ratio {worst}");
}

#[test]
fn zeros_and_empty_input() {
    let out = squarify(&[5.0, 0.0, 0.0], Rect::new(0.0, 0.0, 10.0, 10.0));
    assert!((out[0].area() - 100.0).abs() < EPS);
    assert_eq!(out[1].area(), 0.0);
    assert!(squarify(&[], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
    let none = squarify(&[0.0, 0.0], Rect::new(0.0, 0.0, 10.0, 10.0));
    assert!(none.iter().all(|r| r.area() == 0.0));
    let flat = squarify(&[1.0, 2.0], Rect::new(0.0, 0.0, 0.0, 10.0));
    assert!(flat.iter().all(|r| r.area() == 0.0));
}

#[test]
fn nested_layout_keeps_children_inside_parents() {
    let mut b = TreeBuilder::new("X:\\");
    let mut dirs = vec![0u32];
    for i in 0..6 {
        let d = b.add(dirs[i / 2], &format!("d{i}"), Entry::dir());
        dirs.push(d);
        for f in 0..8 {
            b.add(d, &format!("f{f}.bin"), Entry::file(0, ((i + 1) * (f + 1) * 1000) as u64));
        }
    }
    let t = b.finish(ScanStats::default());
    let area = Rect::new(0.0, 0.0, 1200.0, 800.0);
    let tiles = layout(&t, t.root, area, LayoutOpts { weight: Weight::Alloc, min_side: 0.5, pad: 1.0, max_tiles: 100_000, header: 0.0, header_min_w: 0.0 });
    assert_eq!(tiles[0].node, t.root);
    assert_eq!(tiles.len(), t.nodes.len(), "every node is big enough to draw here");
    let rect_of = |n: u32| tiles.iter().find(|x| x.node == n).unwrap().rect;
    for tile in &tiles[1..] {
        let p = t.node(tile.node).parent;
        assert!(inside(&tile.rect, &rect_of(p)), "child outside parent");
    }
    // File areas follow size on disk.
    let files: Vec<_> = tiles.iter().filter(|x| !x.is_dir).collect();
    let (a, b2) = (files[0], files[1]);
    let ratio_area = a.rect.area() / b2.rect.area();
    let ratio_size = t.node(a.node).t_alloc as f64 / t.node(b2.node).t_alloc as f64;
    // Padding makes this approximate.
    assert!((ratio_area / ratio_size - 1.0).abs() < 0.35, "{ratio_area} vs {ratio_size}");
    // Hit testing finds the deepest tile.
    let f = files[0];
    let hit = hit_test(&tiles, f.rect.x + f.rect.w / 2.0, f.rect.y + f.rect.h / 2.0).unwrap();
    assert_eq!(hit.node, f.node);
}

#[test]
fn folder_title_strips_keep_children_below_them() {
    let mut b = TreeBuilder::new("X:\\");
    let big = b.add(0, "big", Entry::dir());
    let small = b.add(0, "small", Entry::dir());
    for f in 0..10 {
        b.add(big, &format!("f{f}"), Entry::file(0, 1000 + f));
    }
    b.add(small, "s", Entry::file(0, 1));
    let t = b.finish(ScanStats::default());
    let opts = LayoutOpts { header: 15.0, header_min_w: 60.0, min_side: 0.5, ..LayoutOpts::default() };
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 800.0, 600.0), opts);
    let tile = |n: u32| *tiles.iter().find(|x| x.node == n).unwrap();
    assert_eq!(tile(t.root).header, 0.0, "the root has no strip");
    let bt = tile(big);
    assert_eq!(bt.header, 15.0);
    for &c in t.children(big) {
        let ct = tile(c);
        assert!(ct.rect.y >= bt.rect.y + opts.pad + bt.header - 1e-6, "child overlaps the title strip");
        assert!(inside(&ct.rect, &bt.rect));
    }
    // Too small for a strip: no space is taken.
    if let Some(st) = tiles.iter().find(|x| x.node == small) {
        assert_eq!(st.header, 0.0);
    }
}

#[test]
fn layout_skips_tiny_and_respects_tile_cap() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "huge", Entry::file(0, 1_000_000_000));
    for i in 0..500 {
        b.add(0, &format!("tiny{i}"), Entry::file(0, 1));
    }
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 400.0, 300.0), LayoutOpts::default());
    // Root + the big file; slivers under 2 px are left out.
    assert_eq!(tiles.len(), 2);
    let capped = layout(&t, t.root, Rect::new(0.0, 0.0, 400.0, 300.0), LayoutOpts { min_side: 0.0, max_tiles: 10, ..LayoutOpts::default() });
    assert!(capped.len() <= 10);
}

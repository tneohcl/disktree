//! Squarified treemap geometry.

use disktree::model::{Entry, ScanStats, TreeBuilder};
use disktree::model::flags;
use disktree::treemap::{LayoutOpts, Rect, Smaller, Tile, TileKind, Weight, gap_for, hit_test, layout, squarify};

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

fn opts(min_side: f64) -> LayoutOpts {
    LayoutOpts { weight: Weight::Alloc, min_side, pad: 1.0, border: 1.0, max_tiles: 100_000, header: 0.0, header_min_w: 0.0 }
}

/// Folder that owns `tile` (File/Dir: the node's parent; Smaller/Own: the node).
fn owner(t: &disktree::model::Tree, tile: &Tile) -> u32 {
    match tile.kind {
        TileKind::File | TileKind::Dir => t.node(tile.node).parent,
        _ => tile.node,
    }
}

/// Every folder's well is shared exactly by its visible children, its own
/// bytes and its "Smaller items" block, by area and by weight.
fn assert_reconciles(t: &disktree::model::Tree, tiles: &[Tile], w: Weight) {
    let weight = |n: u32| match w {
        Weight::Alloc => t.node(n).t_alloc,
        Weight::Size => t.node(n).t_size,
    };
    for d in tiles.iter().filter(|x| x.is_dir()) {
        let parts: Vec<&Tile> = tiles.iter().filter(|x| x.depth == d.depth + 1 && owner(t, x) == d.node).collect();
        if parts.is_empty() {
            continue;
        }
        let area: f64 = parts.iter().map(|p| p.rect.area()).sum();
        assert!((area - d.inner.area()).abs() <= 1e-6 * d.inner.area().max(1.0) + 1e-6, "areas of {} do not fill its well", t.path(d.node));
        let mut sum = 0u64;
        for p in &parts {
            assert!(inside(&p.rect, &d.inner), "part outside its folder's well");
            sum += match p.kind {
                TileKind::File | TileKind::Dir => weight(p.node),
                TileKind::Smaller(s) => s.weight,
                TileKind::Own(b) => b,
            };
        }
        let own_missing = match parts.iter().any(|p| matches!(p.kind, TileKind::Own(_))) {
            true => 0,
            // Own bytes too small to draw take their area without a tile.
            false => match w {
                Weight::Alloc => t.node(d.node).alloc,
                Weight::Size => t.node(d.node).size,
            },
        };
        assert_eq!(sum + own_missing, weight(d.node), "weights of {} do not add up", t.path(d.node));
    }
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
    let tiles = layout(&t, t.root, area, opts(0.5));
    assert_eq!(tiles[0].node, t.root);
    assert_eq!(tiles.len(), t.nodes.len(), "every node is big enough to draw here");
    assert!(!tiles.iter().any(|x| matches!(x.kind, TileKind::Smaller(_))));
    let tile_of = |n: u32| *tiles.iter().find(|x| x.node == n && matches!(x.kind, TileKind::File | TileKind::Dir)).unwrap();
    for tile in &tiles[1..] {
        let p = tile_of(t.node(tile.node).parent);
        assert!(inside(&tile.rect, &p.inner), "child outside parent's well");
    }
    assert_reconciles(&t, &tiles, Weight::Alloc);
    // File areas follow size on disk exactly within one folder.
    let files: Vec<_> = tiles.iter().filter(|x| x.kind == TileKind::File && t.node(x.node).parent == dirs[1]).collect();
    let (a, b2) = (files[0], files[1]);
    let ratio_area = a.rect.area() / b2.rect.area();
    let ratio_size = t.node(a.node).t_alloc as f64 / t.node(b2.node).t_alloc as f64;
    assert!((ratio_area / ratio_size - 1.0).abs() < 1e-6, "{ratio_area} vs {ratio_size}");
    // Hit testing finds the deepest tile.
    let f = files[0];
    let hit = hit_test(&tiles, f.rect.x + f.rect.w / 2.0, f.rect.y + f.rect.h / 2.0).unwrap();
    assert_eq!(hit.node, f.node);
}

#[test]
fn folder_gaps_get_quieter_with_depth() {
    assert_eq!(gap_for(0, 4.0), 0.0);
    assert_eq!(gap_for(1, 4.0), 4.0);
    assert!(gap_for(2, 4.0) < gap_for(1, 4.0));
    assert!(gap_for(5, 4.0) <= gap_for(2, 4.0) && gap_for(5, 4.0) >= 1.0);
    let mut b = TreeBuilder::new("X:\\");
    let a = b.add(0, "a", Entry::dir());
    b.add(a, "f", Entry::file(0, 100));
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 400.0, 300.0), LayoutOpts::default());
    let at = tiles.iter().find(|x| x.node == a).unwrap();
    let half = gap_for(1, LayoutOpts::default().pad) / 2.0;
    assert!((at.frame.x - at.rect.x - half).abs() < 1e-9);
    assert!(inside(&at.inner, &at.frame) && inside(&at.frame, &at.rect));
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
    let opts = LayoutOpts { header: 17.0, header_min_w: 60.0, min_side: 0.5, ..LayoutOpts::default() };
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 800.0, 600.0), opts);
    let tile = |n: u32| *tiles.iter().find(|x| x.node == n && matches!(x.kind, TileKind::File | TileKind::Dir)).unwrap();
    assert_eq!(tile(t.root).header, 0.0, "the root has no strip");
    let bt = tile(big);
    assert_eq!(bt.header, 17.0);
    assert!((bt.inner.y - (bt.frame.y + opts.border + bt.header)).abs() < 1e-9);
    for &c in t.children(big) {
        let ct = tile(c);
        assert!(ct.rect.y >= bt.frame.y + opts.border + bt.header - 1e-6, "child overlaps the title strip");
        assert!(inside(&ct.rect, &bt.inner));
    }
    // Too small for a strip: no space is taken.
    if let Some(st) = tiles.iter().find(|x| x.node == small && x.is_dir()) {
        assert_eq!(st.header, 0.0);
    }
    assert_reconciles(&t, &tiles, Weight::Alloc);
}

#[test]
fn thousands_of_tiny_files_become_one_block() {
    let mut b = TreeBuilder::new("X:\\");
    let d = b.add(0, "cache", Entry::dir());
    b.add(d, "huge.bin", Entry::file(1_000_000_000, 1_000_000_000));
    for i in 0..5000 {
        b.add(d, &format!("tiny{i}.tmp"), Entry::file(4096, 4096));
    }
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 600.0, 400.0), LayoutOpts::default());
    let smalls: Vec<Smaller> = tiles
        .iter()
        .filter_map(|x| match x.kind {
            TileKind::Smaller(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(smalls.len(), 1);
    let s = smalls[0];
    assert_eq!((s.entries, s.files, s.weight), (5000, 5000, 5000 * 4096));
    assert!(!s.has_dirs && !s.capped);
    // Folded files get no tile of their own.
    assert!(!tiles.iter().any(|x| x.kind == TileKind::File && t.name(x.node).starts_with("tiny")));
    assert_reconciles(&t, &tiles, Weight::Alloc);
    // The aggregate is a hit target of its own, owned by the folder.
    let st = tiles.iter().find(|x| matches!(x.kind, TileKind::Smaller(_))).unwrap();
    if st.rect.w > 1.0 && st.rect.h > 1.0 {
        let hit = hit_test(&tiles, st.rect.x + st.rect.w / 2.0, st.rect.y + st.rect.h / 2.0).unwrap();
        assert!(matches!(hit.kind, TileKind::Smaller(_)));
        assert_eq!(hit.node, d);
    }
}

#[test]
fn smaller_items_with_folders_count_files_inside() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "big.bin", Entry::file(0, 10_000_000));
    for i in 0..300 {
        let d = b.add(0, &format!("sub{i}"), Entry::dir());
        b.add(d, "a", Entry::file(0, 10));
        b.add(d, "b", Entry::file(0, 10));
    }
    // An extra hard link: listed, never folded or drawn.
    b.add(0, "link.bin", Entry { flags: flags::LINK_DUP, ..Entry::file(0, 10_000_000) });
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 300.0, 200.0), LayoutOpts::default());
    let s = tiles
        .iter()
        .find_map(|x| match x.kind {
            TileKind::Smaller(s) => Some(s),
            _ => None,
        })
        .unwrap();
    assert!(s.has_dirs);
    assert_eq!(s.entries, 300);
    assert_eq!(s.files, 600);
    assert_eq!(s.weight, 6000);
    assert!(!tiles.iter().any(|x| t.name(x.node) == "link.bin"));
    assert_reconciles(&t, &tiles, Weight::Alloc);
}

#[test]
fn metadata_heavy_folder_shows_its_own_bytes() {
    let mut b = TreeBuilder::new("X:\\");
    let d = b.add(0, "index heavy", Entry { alloc: 8_000_000, ..Entry::dir() });
    b.add(d, "x", Entry::file(1000, 2_000_000));
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 500.0, 400.0), LayoutOpts::default());
    let own = tiles.iter().find(|x| matches!(x.kind, TileKind::Own(_))).expect("own-bytes tile");
    assert_eq!(own.node, d);
    assert_eq!(own.kind, TileKind::Own(8_000_000));
    assert_reconciles(&t, &tiles, Weight::Alloc);
    // In Size mode the folder owns nothing.
    let by_size = layout(&t, t.root, Rect::new(0.0, 0.0, 500.0, 400.0), LayoutOpts { weight: Weight::Size, ..LayoutOpts::default() });
    assert!(!by_size.iter().any(|x| matches!(x.kind, TileKind::Own(_))));
    assert_reconciles(&t, &by_size, Weight::Size);
}

#[test]
fn size_and_on_disk_modes_aggregate_their_own_measure() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "big", Entry::file(1_000_000_000, 1_000_000_000));
    for i in 0..1000 {
        // Small logical size, but a whole cluster on disk.
        b.add(0, &format!("s{i}"), Entry::file(10, 4096));
    }
    let t = b.finish(ScanStats::default());
    for w in [Weight::Size, Weight::Alloc] {
        let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 400.0, 300.0), LayoutOpts { weight: w, ..LayoutOpts::default() });
        let s = tiles.iter().find_map(|x| if let TileKind::Smaller(s) = x.kind { Some(s) } else { None }).unwrap();
        assert_eq!(s.weight, if w == Weight::Size { 10_000 } else { 4_096_000 });
        assert_reconciles(&t, &tiles, w);
    }
}

#[test]
fn deep_nesting_stays_contained() {
    let mut b = TreeBuilder::new("X:\\");
    let mut p = 0u32;
    for i in 0..40 {
        p = b.add(p, &format!("level{i}"), Entry::dir());
        b.add(p, "f", Entry::file(0, 1000));
    }
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 1360.0, 420.0), LayoutOpts::default());
    for tile in tiles.iter().skip(1) {
        let parent = owner(&t, tile);
        let pt = tiles.iter().find(|x| x.node == parent && x.is_dir()).unwrap();
        assert!(inside(&tile.rect, &pt.inner));
    }
    assert_reconciles(&t, &tiles, Weight::Alloc);
}

#[test]
fn tile_cap_folds_whole_folders_without_double_counting() {
    let mut b = TreeBuilder::new("X:\\");
    for d in 0..20 {
        let dir = b.add(0, &format!("d{d}"), Entry::dir());
        for f in 0..50 {
            b.add(dir, &format!("f{f}"), Entry::file(0, 1000 + f));
        }
    }
    let t = b.finish(ScanStats::default());
    let capped = layout(&t, t.root, Rect::new(0.0, 0.0, 1200.0, 800.0), LayoutOpts { max_tiles: 60, min_side: 0.0, ..LayoutOpts::default() });
    assert!(capped.len() <= 80, "{} tiles", capped.len());
    assert!(capped.iter().any(|x| matches!(x.kind, TileKind::Smaller(Smaller { capped: true, .. }))));
    // No file is both folded and drawn: every drawn file's folder has no capped block.
    for f in capped.iter().filter(|x| x.kind == TileKind::File) {
        let parent = t.node(f.node).parent;
        let folded = capped.iter().any(|x| x.node == parent && matches!(x.kind, TileKind::Smaller(Smaller { capped: true, .. })));
        if folded {
            // Allowed only for the children that were not cut by the cap.
            let s = capped.iter().find_map(|x| match x.kind { TileKind::Smaller(s) if x.node == parent => Some(s), _ => None }).unwrap();
            assert!(s.entries < t.children(parent).len() as u64);
        }
    }
    assert_reconciles(&t, &capped, Weight::Alloc);
}

#[test]
fn tiny_slivers_are_folded_not_dropped() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "huge", Entry::file(0, 1_000_000_000));
    for i in 0..500 {
        b.add(0, &format!("tiny{i}"), Entry::file(0, 1));
    }
    let t = b.finish(ScanStats::default());
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 400.0, 300.0), LayoutOpts::default());
    // Root, the big file and one block holding the 500 slivers.
    assert_eq!(tiles.len(), 3);
    let s = tiles.iter().find_map(|x| if let TileKind::Smaller(s) = x.kind { Some(s) } else { None }).unwrap();
    assert_eq!((s.entries, s.weight), (500, 500));
}

#[test]
fn single_child_folder_chains_share_one_title_strip() {
    // wrap1 > wrap2 > real (files), next to a sibling so the chain is not the root.
    let mut b = TreeBuilder::new("X:\\");
    let w1 = b.add(0, "wrap1", Entry::dir());
    let w2 = b.add(w1, "wrap2", Entry::dir());
    let real = b.add(w2, "real", Entry::dir());
    for f in 0..6 {
        b.add(real, &format!("f{f}"), Entry::file(0, 5000 + f));
    }
    let other = b.add(0, "other", Entry::dir());
    b.add(other, "o", Entry::file(0, 20000));
    let t = b.finish(ScanStats::default());
    let opts = LayoutOpts { min_side: 0.5, ..LayoutOpts::default() };
    let tiles = layout(&t, t.root, Rect::new(0.0, 0.0, 900.0, 700.0), opts);
    let tile = |n: u32| *tiles.iter().find(|x| x.node == n && x.is_dir()).unwrap();
    assert_eq!(tile(w1).header, 0.0, "wrapper gives its strip away");
    assert_eq!(tile(w2).header, 0.0, "wrapper gives its strip away");
    let rt = tile(real);
    assert!(rt.header > 0.0);
    assert_eq!(rt.chain_top, w1, "the strip names the whole chain");
    // A folder with two children keeps its own strip and starts no chain.
    assert!(tile(other).header > 0.0 || tile(other).frame.h < 3.0 * opts.header);
    assert_eq!(tile(other).chain_top, disktree::model::NONE);
    assert_reconciles(&t, &tiles, Weight::Alloc);
}

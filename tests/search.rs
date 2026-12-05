//! Search queries and CSV export, on a hand-built tree.

use disktree::export::{write_items, write_tree};
use disktree::kind::node_kinds;
use disktree::model::{Entry, ScanStats, Tree, TreeBuilder};
use disktree::search::Query;

const GB: u64 = 1 << 30;
const MB: u64 = 1 << 20;

fn file(alloc: u64, mtime: u64) -> Entry {
    Entry { size: alloc, alloc, mtime, ..Default::default() }
}

/// Day `y-m-d` as a fake FILETIME that keeps the order of days.
fn day(y: i32, m: u32, d: u32) -> Option<u64> {
    Some((y as u64 * 10_000 + m as u64 * 100 + d as u64) * 1_000)
}

fn q(text: &str) -> Query {
    Query::parse_with(text, &day).unwrap()
}

fn tree() -> Tree {
    let mut b = TreeBuilder::new("X:\\");
    let shots = b.add(0, "shots", Entry::dir());
    let sc010 = b.add(shots, "sc010", Entry::dir());
    b.add(sc010, "render_v001.MOV", file(30 * GB, day(2024, 3, 1).unwrap()));
    b.add(sc010, "render_v002.mov", file(12 * GB, day(2025, 7, 1).unwrap()));
    b.add(sc010, "notes.txt", file(4096, day(2025, 7, 2).unwrap()));
    let cache = b.add(0, "cache", Entry::dir());
    let inner = b.add(cache, "cache", Entry::dir());
    b.add(inner, "model.safetensors", file(6 * GB, day(2025, 1, 1).unwrap()));
    b.add(cache, "clip, \"final\".mp4", file(200 * MB, day(2025, 9, 9).unwrap()));
    b.finish(ScanStats::default())
}

fn names(t: &Tree, query: &str) -> Vec<String> {
    let found = q(query).run(t, &node_kinds(t));
    found.items.iter().map(|&n| t.name(n).to_string()).collect()
}

#[test]
fn wildcards_ignore_case_and_list_largest_first() {
    let t = tree();
    assert_eq!(names(&t, "*.mov"), ["render_v001.MOV", "render_v002.mov"]);
    assert_eq!(names(&t, "RENDER"), ["render_v001.MOV", "render_v002.mov"], "a plain word matches inside the name");
    assert_eq!(names(&t, "render_v00?.mov"), ["render_v001.MOV", "render_v002.mov"]);
    assert_eq!(names(&t, "*.mov;*.mp4").len(), 3, "either pattern");
    assert!(names(&t, "*.exr").is_empty());
}

#[test]
fn size_date_and_type_filters_combine() {
    let t = tree();
    assert_eq!(names(&t, ">10GB"), ["render_v001.MOV", "render_v002.mov"]);
    assert_eq!(names(&t, ">1GB <20GB"), ["render_v002.mov", "model.safetensors"]);
    assert_eq!(names(&t, "*.mov after:2025-01-01"), ["render_v002.mov"]);
    assert_eq!(names(&t, "before:2025-01-01"), ["render_v001.MOV"]);
    assert_eq!(names(&t, "after:2025-01-01 before:2025-01-02"), ["model.safetensors"], "after: includes the day itself");
    assert_eq!(names(&t, "type:video"), ["render_v001.MOV", "render_v002.mov", "clip, \"final\".mp4"]);
    assert_eq!(names(&t, "type:aimodels"), ["model.safetensors"]);
    assert_eq!(names(&t, "type:video >100GB"), Vec::<String>::new());
}

#[test]
fn path_terms_match_the_whole_path() {
    let t = tree();
    assert_eq!(names(&t, "\\sc010\\"), ["render_v001.MOV", "render_v002.mov", "notes.txt"]);
    assert_eq!(names(&t, "/cache/ *.safetensors"), ["model.safetensors"], "forward slashes work too");
}

#[test]
fn folders_only_when_asked_and_counted_once() {
    let t = tree();
    assert_eq!(names(&t, "cache"), Vec::<String>::new(), "files only by default");
    let found = q("type:folder cache").run(&t, &node_kinds(&t));
    assert_eq!(found.items.len(), 2, "both cache folders are listed");
    assert_eq!(found.alloc, 6 * GB + 200 * MB, "the inner one is not added twice");
}

#[test]
fn is_unreadable_lists_the_folders_that_could_not_be_listed() {
    let mut b = TreeBuilder::new("X:\\");
    let open = b.add(0, "open", Entry::dir());
    b.add(open, "a.bin", file(GB, 0));
    let locked = b.add(0, "locked", Entry::dir());
    let deep = b.add(open, "deep", Entry::dir());
    b.mark(locked, disktree::model::flags::ERROR);
    b.mark(deep, disktree::model::flags::ERROR);
    let t = b.finish(ScanStats::default());
    let mut got = names(&t, "is:unreadable");
    got.sort();
    assert_eq!(got, ["deep", "locked"], "folders only, never the readable ones");
    assert_eq!(names(&t, "is:unreadable lock"), ["locked"], "combines with a name");
    assert!(Query::parse_with("is:big", &day).unwrap_err().contains("not a filter"));
}

#[test]
fn bad_queries_say_why() {
    let bad = |s: &str| Query::parse_with(s, &day).unwrap_err();
    assert!(bad("").contains("Type what to find"));
    assert!(bad("   ").contains("Type what to find"));
    assert!(bad(">1XB").contains("not a size unit"));
    assert!(bad(">lots").contains("not a size"));
    assert!(bad("after:2025-13-01").contains("not a date"));
    assert!(bad("after:yesterday").contains("not a date"));
    assert!(bad("type:spreadsheets").contains("not a type"));
    assert!(bad(">2GB <1GB").contains("larger than"));
    assert_eq!(q(">1.5gb"), q(">1536MB"));
}

#[test]
fn real_dates_use_local_midnight() {
    let a = Query::parse("after:2025-06-01").unwrap();
    let b = Query::parse("after:2025-06-02").unwrap();
    assert_ne!(a, b);
}

#[test]
fn csv_of_the_whole_tree() {
    let t = tree();
    let mut out = Vec::new();
    let rows = write_tree(&t, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("\u{feff}Path,Type,Size,On disk,Files,Folders,Modified\r\n"), "BOM and header for Excel");
    assert_eq!(rows, 10, "root, 4 folders, 5 files");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[1].starts_with("X:\\,Folder,"));
    // Folders come before their contents, largest first.
    assert!(lines[2].starts_with("X:\\shots,Folder,"), "{}", lines[2]);
    assert!(lines[3].starts_with("X:\\shots\\sc010,Folder,"), "{}", lines[3]);
    assert!(lines[4].starts_with(&format!("X:\\shots\\sc010\\render_v001.MOV,File,{0},{0},1,,", 30 * GB)), "{}", lines[4]);
    // A name with a comma and quotes is quoted, quotes doubled.
    assert!(text.contains("\"X:\\cache\\clip, \"\"final\"\".mp4\",File,"), "{text}");
}

#[test]
fn csv_of_search_results() {
    let t = tree();
    let found = q("*.mov").run(&t, &node_kinds(&t));
    let mut out = Vec::new();
    assert_eq!(write_items(&t, &found.items, &mut out).unwrap(), 2);
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 3);
    assert!(text.lines().nth(2).unwrap().starts_with("X:\\shots\\sc010\\render_v002.mov,File,"));
}

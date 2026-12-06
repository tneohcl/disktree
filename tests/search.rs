//! Search queries and CSV export, on a hand-built tree.

#[cfg(windows)]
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

#[cfg(windows)]
#[test]
fn real_dates_use_local_midnight() {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // Back to local time by the reverse route, with that day's own summer or
    // winter offset: it must read 00:00:00.000 on the day asked for.
    for (y, m, d) in [(2025, 1, 15), (2025, 6, 1), (2024, 2, 29)] {
        let ft = disktree::win::local_midnight(y, m, d).unwrap();
        let utc = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let (mut utc_st, mut st) = (SYSTEMTIME::default(), SYSTEMTIME::default());
        unsafe {
            FileTimeToSystemTime(&utc, &mut utc_st).unwrap();
            SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut st).unwrap();
        }
        assert_eq!(
            (st.wYear as i32, st.wMonth as u32, st.wDay as u32, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds),
            (y, m, d, 0, 0, 0, 0)
        );
    }
    // And the query uses that value: a file one second before midnight is
    // "before", one at midnight is "after".
    let mid = disktree::win::local_midnight(2025, 6, 1).unwrap();
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "late.txt", file(1, mid - 10_000_000));
    b.add(0, "on_time.txt", file(1, mid));
    let t = b.finish(ScanStats::default());
    let run = |s: &str| {
        let f = Query::parse(s).unwrap().run(&t, &node_kinds(&t));
        f.items.iter().map(|&n| t.name(n).to_string()).collect::<Vec<_>>()
    };
    assert_eq!(run("after:2025-06-01"), ["on_time.txt"]);
    assert_eq!(run("before:2025-06-01"), ["late.txt"]);
}

#[test]
fn repeated_terms_narrow_and_strict_operators_are_strict() {
    let t = tree();
    assert_eq!(names(&t, ">20GB >1GB"), ["render_v001.MOV"], "the tighter bound wins, whatever the order");
    assert_eq!(names(&t, ">1GB >20GB"), ["render_v001.MOV"]);
    assert_eq!(names(&t, "<20GB <1GB *.mp4"), ["clip, \"final\".mp4"]);
    assert_eq!(names(&t, "after:2025-01-01 after:2025-07-02"), ["clip, \"final\".mp4", "notes.txt"]);
    assert!(names(&t, "type:video type:aimodels").is_empty(), "two type terms: both must hold");
    assert_eq!(names(&t, "type:video;aimodels").len(), 4, "alternatives inside one term");
    // Exactly 12 GiB: > excludes it, >= includes it.
    assert_eq!(names(&t, ">12GB *.mov"), ["render_v001.MOV"]);
    assert_eq!(names(&t, ">=12GB *.mov"), ["render_v001.MOV", "render_v002.mov"]);
    assert_eq!(names(&t, "<12GB *.mov"), Vec::<String>::new());
    assert_eq!(names(&t, "<=12GB *.mov"), ["render_v002.mov"]);
    assert!(Query::parse_with("<0", &day).is_err());
    // A fraction of a byte rounds toward what the operator means.
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "four.bin", file(4096, 0));
    let t4 = b.finish(ScanStats::default());
    let hit = |s: &str| !q(s).run(&t4, &node_kinds(&t4)).items.is_empty();
    assert!(hit("<4.0001KB") && !hit("<4KB") && hit("<=4KB"));
    assert!(hit(">3.9999KB") && !hit(">4KB") && hit(">=4KB") && !hit(">=4.0001KB"));
}

#[test]
fn a_hard_links_second_name_has_its_real_size_in_searches() {
    use disktree::model::flags;
    let mut b = TreeBuilder::new("X:\\");
    let orig = b.add(0, "original", Entry::dir());
    let cache = b.add(0, "cache", Entry::dir());
    let first = b.add(orig, "big.bin", file(10 * GB, 0));
    let second = b.add(cache, "big.bin", Entry { flags: flags::LINK_DUP, ..file(10 * GB, 0) });
    b.add_link(7, first);
    b.add_link(7, second);
    let t = b.finish(ScanStats::default());
    let dup = (0..t.nodes.len() as u32).find(|&n| t.node(n).has(flags::LINK_DUP)).expect("one name is the duplicate");
    assert_eq!(t.node(dup).t_alloc, 0, "counted once in the totals");
    assert_eq!(names(&t, ">1GB").len(), 2, "both names are 10 GB files");
}

#[test]
fn names_match_their_own_spelling_whatever_the_letters() {
    let mut b = TreeBuilder::new("X:\\");
    b.add(0, "\u{130}stanbul.txt", file(1, 0)); // İ: lower case is two characters
    b.add(0, "ÄRGER.txt", file(1, 0));
    let t = b.finish(ScanStats::default());
    assert_eq!(names(&t, "\u{130}stanbul.txt"), ["\u{130}stanbul.txt"]);
    assert_eq!(names(&t, "ärger"), ["ÄRGER.txt"]);
}

#[cfg(windows)]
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

#[cfg(windows)]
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

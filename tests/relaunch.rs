//! Argument quoting for the administrator restart. No UAC here: the quoted
//! command line is checked with Windows' own parser (CommandLineToArgvW) and
//! by starting the non-elevated `disktree-cli --print-args` helper, which
//! parses its command line with the same Rust runtime as `disktree.exe`.

#![cfg(windows)]

use disktree::win::{command_line, quote_arg};
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::UI::Shell::CommandLineToArgvW;
use windows::core::PCWSTR;

const CASES: &[&str] = &[
    "C:\\",
    "D:\\",
    "C:\\Program Files",
    "C:\\Program Files\\",
    "D:\\My Stuff\\with \"quotes\"\\",
    "E:\\a\\\\b\\\\",
    "C:\\plain",
    "\\\\?\\C:\\long path\\",
    "",
    "trailing space ",
];

/// Split a command line the way Windows does. A dummy program name goes
/// first because CommandLineToArgvW treats the first token specially.
fn windows_split(args_line: &str) -> Vec<String> {
    let line = format!("prog.exe {args_line}");
    let w: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut n = 0i32;
    let argv = unsafe { CommandLineToArgvW(PCWSTR(w.as_ptr()), &mut n) };
    assert!(!argv.is_null(), "CommandLineToArgvW failed");
    let out = (1..n as usize).map(|i| unsafe { (*argv.add(i)).to_string().unwrap() }).collect();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(argv as *mut _)));
    }
    out
}

#[test]
fn quoting_examples() {
    assert_eq!(quote_arg("C:\\"), "C:\\", "no spaces: passed as is");
    assert_eq!(quote_arg("C:\\Program Files\\"), "\"C:\\Program Files\\\\\"");
    assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
    assert_eq!(quote_arg(""), "\"\"");
    // The old code: format!("\"{}\"", "C:\\") -> "C:\" swallows its closing quote.
    assert_eq!(windows_split("\"C:\\\""), vec!["C:\""], "the bug this fixes");
}

#[test]
fn round_trip_through_command_line_to_argv() {
    for &c in CASES {
        assert_eq!(windows_split(&quote_arg(c)), vec![c.to_string()], "single arg {c:?}");
    }
    let line = command_line(CASES);
    assert_eq!(windows_split(&line), CASES.iter().map(|s| s.to_string()).collect::<Vec<_>>());
}

/// Explorer's "Scan with disktree" fills the placeholder in the command it
/// was given and starts it. Whatever it hands over must reach the scan as the
/// folder that was clicked, including a drive root (`"C:\"` -> `C:"`).
#[test]
fn explorer_menu_command_reaches_the_scan_as_the_clicked_folder() {
    use disktree::scan::normalise;
    use disktree::win::explorer_menu_command;
    let cmd = explorer_menu_command("C:\\Program Files\\disktree\\disktree.exe", "%1");
    assert_eq!(cmd, "\"C:\\Program Files\\disktree\\disktree.exe\" \"%1\"");
    for (clicked, want) in [
        ("C:\\", "C:\\"),
        ("H:\\", "H:\\"),
        ("D:\\Projects", "D:\\Projects"),
        ("D:\\My Stuff", "D:\\My Stuff"),
        ("E:\\a b\\c", "E:\\a b\\c"),
    ] {
        let line = cmd.replace("%1", clicked);
        // CommandLineToArgvW wants the program first; windows_split adds a
        // dummy one, so drop the real exe name from the line.
        let args = line.split_once("\" ").unwrap().1;
        let got = windows_split(args);
        assert_eq!(got.len(), 1, "one argument for {clicked:?}: {got:?}");
        assert_eq!(normalise(&got[0]), want, "clicked {clicked:?}, got {:?}", got[0]);
    }
}

#[test]
fn round_trip_through_a_real_process() {
    let exe = env!("CARGO_BIN_EXE_disktree-cli");
    for &c in CASES {
        let out = Command::new(exe).raw_arg("--print-args").raw_arg(quote_arg(c)).output().expect("start helper");
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.trim_end_matches(['\r', '\n']), format!("[{c}]"), "arg {c:?}");
    }
    // All at once, as the relaunch passes them.
    let out = Command::new(exe).raw_arg("--print-args").raw_arg(command_line(CASES)).output().unwrap();
    let got: Vec<String> = String::from_utf8(out.stdout).unwrap().lines().map(|l| l.to_string()).collect();
    let want: Vec<String> = CASES.iter().map(|c| format!("[{c}]")).collect();
    assert_eq!(got, want);
}

//! Puts the app icon and version details into the Windows executables, so
//! Explorer, the taskbar and Task Manager show them.
//!
//! Uses `rc.exe` from the Windows SDK (found through the `RC` environment
//! variable, or under `Windows Kits\10\bin`). Without it the build still
//! works; the exe just has no icon, and a warning says so.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest.join("assets").join("disktree.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RC");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe (Windows SDK) not found: building without the app icon");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let nums: Vec<u32> = version.split(['.', '-']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let (a, b, c) = (nums[0], *nums.get(1).unwrap_or(&0), *nums.get(2).unwrap_or(&0));
    // Resource paths use forward slashes, which rc.exe accepts and which need
    // no escaping inside the quoted string.
    let ico_rc = ico.display().to_string().replace('\\', "/");
    let script = format!(
        r#"1 ICON "{ico_rc}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "disktree disk space analyser"
      VALUE "ProductName", "disktree"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "disktree.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let rc_file = out.join("disktree.rc");
    let res_file = out.join("disktree.res");
    std::fs::write(&rc_file, script).unwrap();
    // FILEOS 0x40004 = VOS_NT_WINDOWS32, FILETYPE 0x1 = VFT_APP (written as
    // numbers so no SDK headers are needed).
    let mut cmd = Command::new(&rc);
    cmd.arg("/nologo").arg("/fo").arg(&res_file).arg(&rc_file);
    match cmd.output() {
        Ok(o) if o.status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
        Ok(o) => println!(
            "cargo:warning=rc.exe failed, building without the app icon: {}{}",
            String::from_utf8_lossy(&o.stdout).trim(),
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => println!("cargo:warning=could not run rc.exe ({e}): building without the app icon"),
    }
}

/// `rc.exe` from `RC`, else the newest Windows 10/11 SDK for this machine.
fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RC")
        && Path::new(&p).is_file()
    {
        return Some(p.into());
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    let roots = [
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".into()),
        std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into()),
    ];
    for root in roots {
        let bin = Path::new(&root).join("Windows Kits").join("10").join("bin");
        let Ok(dirs) = std::fs::read_dir(&bin) else { continue };
        let mut versions: Vec<PathBuf> = dirs.flatten().map(|d| d.path()).filter(|p| p.join(arch).join("rc.exe").is_file()).collect();
        versions.sort();
        if let Some(v) = versions.pop() {
            return Some(v.join(arch).join("rc.exe"));
        }
    }
    None
}

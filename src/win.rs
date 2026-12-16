//! Thin Windows helpers: elevation, drives, volume info, Explorer (and its
//! right-click menu entry), time, Save As dialog.

use crate::model::VolumeInfo;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetDriveTypeW, GetLogicalDrives,
    GetVolumeInformationW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;

/// Owned handle closed on drop.
pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// HANDLE is a plain kernel handle value; it is safe to use from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

/// UTF-16, NUL-terminated.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// True when this process runs elevated (needed to read the MFT).
pub fn is_elevated() -> bool {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let tok = Handle(tok);
        let mut el = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            tok.0,
            TokenElevation,
            Some(&mut el as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        );
        ok.is_ok() && el.TokenIsElevated != 0
    }
}

/// What kind of drive a letter is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Network,
    Removable,
}

/// One drive for the drive picker.
#[derive(Clone, Debug)]
pub struct DriveInfo {
    /// `C:\` style root.
    pub root: String,
    pub kind: DriveKind,
    /// Volume label ("Local Disk" style name), may be empty.
    pub label: String,
    /// `\\server\share` for a mapped network drive.
    pub remote: Option<String>,
    /// Capacity and free space; `None` when the drive did not answer
    /// (for example a disconnected network share).
    pub info: Option<VolumeInfo>,
    /// Why `info` is missing, in a few words ("locked by BitLocker").
    pub problem: String,
}

/// A few words for why a drive did not answer, from the Windows error.
pub fn drive_problem(e: &windows::core::Error) -> String {
    let code = e.code().0 as u32;
    // Win32 errors arrive as 0x8007xxxx; BitLocker's own as 0x8031xxxx.
    let win32 = if code & 0xFFFF_0000 == 0x8007_0000 { code & 0xFFFF } else { code };
    match win32 {
        0x8031_0000 => "locked by BitLocker".into(),
        5 => "access denied".into(),
        21 => "not ready (no disk?)".into(),
        53 | 64 | 67 | 1201 | 1222 | 1231 | 1232 => "not connected".into(),
        _ => "not responding".into(),
    }
}

/// Fixed and network drives (removable ones too when `removable`), with
/// label, share name and space. Network drives can take a few seconds to
/// answer, so call this off the UI thread. An elevated process does not see
/// the drives the user mapped without elevation.
pub fn list_drives(removable: bool) -> Vec<DriveInfo> {
    drive_letters(removable).into_iter().filter_map(|(root, kind)| probe_drive(root, kind)).collect()
}

/// The drive letters and their kinds, without asking the drives anything
/// (fast, even with a dead network drive mapped).
pub fn drive_letters(removable: bool) -> Vec<(String, DriveKind)> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = wide(&root);
        let kind = match unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } {
            DRIVE_FIXED => DriveKind::Fixed,
            DRIVE_REMOTE => DriveKind::Network,
            DRIVE_REMOVABLE if removable => DriveKind::Removable,
            _ => continue,
        };
        out.push((root, kind));
    }
    out
}

/// Ask one drive for its label, share and space. Can take seconds for a
/// network drive. `None` for an empty card reader or USB slot (a locked or
/// unreadable stick still shows, with why).
pub fn probe_drive(root: String, kind: DriveKind) -> Option<DriveInfo> {
    const NOT_READY: i32 = 0x8007_0015u32 as i32;
    let remote = if kind == DriveKind::Network { unc_of(&root) } else { None };
    let (info, problem) = match volume_status(&root) {
        Ok(v) => (Some(v), String::new()),
        Err(e) if kind == DriveKind::Removable && e.code().0 == NOT_READY => return None,
        Err(e) => (None, drive_problem(&e)),
    };
    Some(DriveInfo { label: volume_label(&root), root, kind, remote, info, problem })
}

/// Every drive (as [`list_drives`]), each asked on its own thread and sent
/// as soon as it answers, so a slow network drive holds up only itself.
/// The channel closes when the last one has answered.
pub fn stream_drives(removable: bool, done: impl Fn() + Send + Sync + 'static) -> crossbeam_channel::Receiver<DriveInfo> {
    let (tx, rx) = crossbeam_channel::unbounded();
    let done = std::sync::Arc::new(done);
    for (root, kind) in drive_letters(removable) {
        let (tx, done) = (tx.clone(), done.clone());
        let _ = std::thread::Builder::new().name("drive".into()).spawn(move || {
            if let Some(d) = probe_drive(root, kind) {
                let _ = tx.send(d);
            }
            drop(tx);
            done();
        });
    }
    rx
}

/// The `\\server\share` a mapped drive letter points at.
pub fn unc_of(root: &str) -> Option<String> {
    use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    let local = wide(&root[..2]);
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let r = unsafe { WNetGetConnectionW(PCWSTR(local.as_ptr()), Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len) };
    if r.0 != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

fn volume_label(root: &str) -> String {
    let w = wide(root);
    let mut name = [0u16; 261];
    if unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut name), None, None, None, None) }.is_err() {
        return String::new();
    }
    let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..n])
}

/// True for a UNC path (`\\server\share\...`) or a path on a mapped
/// network drive, also in the extended forms `\\?\UNC\server\share` and
/// `\\?\H:\`.
pub fn is_remote(path: &str) -> bool {
    // Bytes, not str: byte 8 may fall inside a character (C:\资料).
    if path.as_bytes().get(..8).is_some_and(|p| p.eq_ignore_ascii_case(br"\\?\UNC\")) {
        return true;
    }
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if path.starts_with(r"\\") && !path.starts_with(r"\\.\") {
        return true;
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let w = wide(&format!("{}:\\", b[0] as char));
        return unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } == DRIVE_REMOTE;
    }
    false
}

/// Local fixed drives, as `C:\` style roots.
pub fn fixed_drives() -> Vec<String> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = wide(&root);
        let t = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
        if t == DRIVE_FIXED {
            out.push(root);
        }
    }
    out
}

/// Capacity, free space, cluster size and file system of the volume at `root`
/// (e.g. `C:\`).
pub fn volume_info(root: &str) -> Option<VolumeInfo> {
    volume_status(root).ok()
}

/// [`volume_info`], with the Windows error when the volume did not answer.
pub fn volume_status(root: &str) -> windows::core::Result<VolumeInfo> {
    let w = wide(root);
    let p = PCWSTR(w.as_ptr());
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(p, Some(&mut avail), Some(&mut total), Some(&mut free)) }?;
    let (mut spc, mut bps, mut fc, mut tc) = (0u32, 0u32, 0u32, 0u32);
    let cluster = if unsafe { GetDiskFreeSpaceW(p, Some(&mut spc), Some(&mut bps), Some(&mut fc), Some(&mut tc)) }
        .is_ok()
    {
        spc as u64 * bps as u64
    } else {
        4096
    };
    let mut fsbuf = [0u16; 64];
    let fs = if unsafe { GetVolumeInformationW(p, None, None, None, None, Some(&mut fsbuf)) }.is_ok() {
        let n = fsbuf.iter().position(|&c| c == 0).unwrap_or(fsbuf.len());
        String::from_utf16_lossy(&fsbuf[..n])
    } else {
        String::new()
    };
    Ok(VolumeInfo { total, free, cluster, fs })
}

/// Show `path` selected in an Explorer window. Read-only: Explorer just opens.
pub fn show_in_explorer(path: &str) {
    let args = format!("/select,\"{}\"", path);
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from("explorer.exe"), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Quote one argument so that Windows' command-line parsing
/// (`CommandLineToArgvW`, and the MSVC / Rust runtime rules) gives it back
/// unchanged. Backslashes are literal except before a quote, so a run of
/// backslashes is doubled only where a quote follows it, including the
/// closing quote: `C:\` becomes `"C:\\"` when quoting is needed.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{0B}', '"']) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// A command line (arguments only) for `args`, each quoted with [`quote_arg`].
pub fn command_line(args: &[&str]) -> String {
    args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

/// Start this program again elevated with `args`. Windows shows its UAC
/// prompt; the user decides. Returns false if the prompt was declined or
/// failed, and the caller keeps running.
pub fn relaunch_as_admin(args: &[&str]) -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let r = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("runas"),
            &HSTRING::from(exe.as_os_str()),
            &HSTRING::from(command_line(args)),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    r.0 as isize > 32
}

/// Start this program again WITHOUT administrator rights, with `args`.
/// An elevated process cannot drop its rights, so the desktop's own Explorer
/// (which runs as the signed-in user, not elevated) is asked to start it.
/// Returns the reason if that failed; the caller keeps running.
pub fn relaunch_as_user(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    shell_execute_as_user(&exe.to_string_lossy(), &command_line(args), true).map_err(|e| e.message().to_string())
}

/// Ask the desktop Explorer to run `file` with `args`, so it starts with
/// Explorer's rights (normally not elevated). `show` false starts it hidden.
pub fn shell_execute_as_user(file: &str, args: &str, show: bool) -> windows::core::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch,
        IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::core::{BSTR, Interface};
    unsafe {
        // The UI thread may already be in COM; then this is a no-op.
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let r = (|| {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let (loc, root) = (VARIANT::from(0i32), VARIANT::default()); // CSIDL_DESKTOP
            let mut hwnd = 0i32;
            let desktop = windows.FindWindowSW(&loc, &root, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
            let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
            let view: IShellView = browser.QueryActiveShellView()?;
            let folder: IShellFolderViewDual = view.GetItemObject::<IDispatch>(SVGIO_BACKGROUND)?.cast()?;
            let shell: IShellDispatch2 = folder.Application()?.cast()?;
            let none = VARIANT::default();
            shell.ShellExecute(
                &BSTR::from(file),
                &VARIANT::from(BSTR::from(args)),
                &none,
                &none,
                &VARIANT::from(if show { 1i32 } else { 0i32 }), // SW_SHOWNORMAL / SW_HIDE
            )
        })();
        if init {
            CoUninitialize();
        }
        r
    }
}

/// Explorer's "Scan with disktree" entries, for this user only (no admin
/// needed): right-click a folder, the empty space inside a folder, or a drive.
/// Each is (key under HKEY_CURRENT_USER, the placeholder Explorer fills in).
const MENU_KEYS: [(&str, &str); 3] = [
    ("Software\\Classes\\Directory\\shell\\disktree", "%1"),
    ("Software\\Classes\\Directory\\Background\\shell\\disktree", "%V"),
    ("Software\\Classes\\Drive\\shell\\disktree", "%1"),
];

/// The command Explorer runs: `"exe" "%1"`. For a drive Explorer gives
/// `C:\`, which arrives as `C:"` (the backslash escapes the quote);
/// [`crate::scan::normalise`] turns that back into `C:\`.
pub fn explorer_menu_command(exe: &str, placeholder: &str) -> String {
    format!("\"{exe}\" \"{placeholder}\"")
}

/// Whether this user has the entry, and the program it starts.
pub fn explorer_menu() -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let key = HSTRING::from(format!("{}\\command", MENU_KEYS[0].0));
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &key, PCWSTR::null(), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
    };
    if r.is_err() {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
    // `"exe" "%1"` -> exe
    Some(s.trim_start_matches('"').split('"').next().unwrap_or("").to_string())
}

/// Add (for this program's exe) or remove the entries. Only this user's
/// settings change; removing deletes only disktree's own keys.
pub fn set_explorer_menu(on: bool) -> Result<(), String> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegDeleteTreeW, RegSetValueExW,
    };
    if !on {
        for (key, _) in MENU_KEYS {
            let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
            if r.is_err() && r != ERROR_FILE_NOT_FOUND {
                return Err(format!("could not remove {key}: {}", r.to_hresult().message()));
            }
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy().to_string();
    let set = |key: &str, name: Option<&str>, value: &str| -> Result<(), String> {
        let mut h = HKEY::default();
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut h,
                None,
            )
        };
        if r.is_err() {
            return Err(format!("could not write {key}: {}", r.to_hresult().message()));
        }
        let data: Vec<u8> = wide(value).iter().flat_map(|u| u.to_le_bytes()).collect();
        let name = name.map(HSTRING::from);
        let r = unsafe {
            let r = RegSetValueExW(h, name.as_ref().map(|n| PCWSTR(n.as_ptr())).unwrap_or(PCWSTR::null()), None, REG_SZ, Some(&data));
            let _ = RegCloseKey(h);
            r
        };
        if r.is_err() {
            return Err(format!("could not write {key}: {}", r.to_hresult().message()));
        }
        Ok(())
    };
    for (key, placeholder) in MENU_KEYS {
        set(key, None, "Scan with disktree")?;
        set(key, Some("Icon"), &format!("\"{exe}\",0"))?;
        set(&format!("{key}\\command"), None, &explorer_menu_command(&exe, placeholder))?;
    }
    Ok(())
}

/// Now, as a FILETIME (100 ns ticks since 1601 UTC).
pub fn now_filetime() -> u64 {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    unix.as_nanos() as u64 / 100 + 116_444_736_000_000_000
}

/// FILETIME (100 ns ticks since 1601 UTC) to a local "YYYY-MM-DD HH:MM" string.
pub fn filetime_local(ft: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    if ft == 0 {
        return String::new();
    }
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut loc = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&f, &mut utc).is_err() {
            return String::new();
        }
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_err() {
            loc = utc;
        }
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", loc.wYear, loc.wMonth, loc.wDay, loc.wHour, loc.wMinute)
}

/// Local midnight at the start of the day `y-m-d`, as a FILETIME.
pub fn local_midnight(y: i32, m: u32, d: u32) -> Option<u64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
    let local = SYSTEMTIME { wYear: u16::try_from(y).ok()?, wMonth: m as u16, wDay: d as u16, ..Default::default() };
    let mut utc = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut ft).ok()?;
    }
    Some(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64)
}

/// Windows' Save As dialog for a CSV file. `None` when cancelled.
pub fn save_csv_dialog(owner: Option<isize>, suggested: &str) -> Option<std::path::PathBuf> {
    file_dialog(owner, Some(suggested), "CSV (comma separated)", "csv")
}

/// Windows' Save As (`suggested` given) or Open dialog for one kind of
/// file. `None` when cancelled.
pub fn file_dialog(owner: Option<isize>, suggested: Option<&str>, kind: &str, ext: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FileOpenDialog, FileSaveDialog, IFileDialog, SIGDN_FILESYSPATH,
    };
    unsafe {
        // Already initialised on the window's thread: the result is ignored.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileDialog = match suggested {
            Some(_) => CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?,
            None => CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?,
        };
        let (name, spec) = (HSTRING::from(kind), HSTRING::from(format!("*.{ext}")));
        let filters = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }];
        dlg.SetFileTypes(&filters).ok()?;
        dlg.SetDefaultExtension(&HSTRING::from(ext)).ok()?;
        let opts = dlg.GetOptions().ok()?;
        match suggested {
            Some(s) => {
                dlg.SetFileName(&HSTRING::from(s)).ok()?;
                dlg.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST).ok()?;
            }
            None => dlg.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST).ok()?,
        }
        dlg.Show(owner.map(|h| HWND(h as *mut _))).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        path.map(Into::into)
    }
}

/// Delete `path` (a file, or a folder with everything in it). The caller
/// has already asked the user. With `permanent` false it goes to the Recycle
/// Bin, and Windows itself warns before anything would be destroyed instead
/// (too big for the bin, or a drive without one); with `permanent` true it
/// is deleted outright (Shift+Delete). Returns `Ok(true)` when the item is
/// gone, `Ok(false)` when it was cancelled.
pub fn delete_path(path: &str, permanent: bool) -> Result<bool, String> {
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_NOCONFIRMATION, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    // A name that is not valid text on disk was read with a replacement
    // character, so the path may name another item (or none): refuse.
    if path.contains('\u{FFFD}') {
        return Err(crate::session::LOSSY_NAME.into());
    }
    // Double-NUL terminated list with one entry.
    let mut from: Vec<u16> = path.encode_utf16().collect();
    from.extend([0, 0]);
    // FOF_NO_CONNECTED_ELEMENTS: without it Windows also deletes "connected"
    // files, such as `page_files` next to `page.html`, which the user never
    // selected or saw in the dialog.
    let base = FOF_NOCONFIRMATION | FOF_NO_CONNECTED_ELEMENTS;
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: if permanent { base.0 as u16 } else { (base | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING).0 as u16 },
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted.as_bool() {
        return Ok(false);
    }
    if r != 0 {
        return Err(format!("Windows could not delete it (error 0x{r:X})"));
    }
    Ok(!std::path::Path::new(path).exists() && std::fs::symlink_metadata(path).is_err())
}

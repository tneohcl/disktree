//! Thin Windows helpers: elevation, drives, volume info, Explorer, time.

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

const DRIVE_FIXED: u32 = 3;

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
    let w = wide(root);
    let p = PCWSTR(w.as_ptr());
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(p, Some(&mut avail), Some(&mut total), Some(&mut free)) }.ok()?;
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
    Some(VolumeInfo { total, free, cluster, fs })
}

/// Show `path` selected in an Explorer window. Read-only: Explorer just opens.
pub fn show_in_explorer(path: &str) {
    let args = format!("/select,\"{}\"", path);
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from("explorer.exe"), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Start this program again elevated. Windows shows its UAC prompt; the
/// user decides. Returns false if the prompt was declined or failed.
pub fn relaunch_as_admin(args: &str) -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let r = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("runas"),
            &HSTRING::from(exe.as_os_str()),
            &HSTRING::from(args),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    r.0 as isize > 32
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

//! The Windows Explorer right-click menu for one file or folder (Open with,
//! Send to, Properties, ...), with a few disktree items added at the end.
//!
//! The menu runs modally on the calling (UI) thread. Submenus such as
//! "Send to" and "Open with" are filled through IContextMenu2/3, so a small
//! hidden window owns the menu and forwards the menu messages to them.

use crate::win::wide;
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX,
    GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, SHBindToParent, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetCursorPos,
    MF_SEPARATOR, MF_STRING, RegisterClassW, SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WINDOW_EX_STYLE, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WNDCLASSW,
    WS_POPUP,
};
use windows::core::{Interface, PCSTR, PCWSTR, PWSTR};

/// What the user picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Closed the menu.
    Nothing,
    /// A Windows command ran; `verb` is its canonical name when it has one
    /// ("delete", "properties", "open", ...).
    Shell { verb: String },
    /// One of the extra items, by the id it was given.
    Own(u32),
}

/// First id used for extra items (shell commands use 1..OWN_BASE).
const OWN_BASE: u32 = 0x7000;
const CMIC_MASK_UNICODE: u32 = 0x4000;

thread_local! {
    static MENU3: RefCell<Option<IContextMenu3>> = const { RefCell::new(None) };
    static MENU2: RefCell<Option<IContextMenu2>> = const { RefCell::new(None) };
}

unsafe extern "system" fn owner_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        let mut res = LRESULT(0);
        let done = MENU3.with(|m| {
            m.borrow().as_ref().is_some_and(|c| unsafe { c.HandleMenuMsg2(msg, wp, lp, Some(&mut res)) }.is_ok())
        }) || MENU2.with(|m| m.borrow().as_ref().is_some_and(|c| unsafe { c.HandleMenuMsg(msg, wp, lp) }.is_ok()));
        if done {
            return res;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn owner_window(parent: HWND) -> Option<HWND> {
    let class = wide("disktree_shell_menu_owner");
    let hinst = unsafe { GetModuleHandleW(None) }.ok()?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(owner_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(class.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) }; // fails harmlessly when already registered
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            Some(parent),
            None,
            Some(hinst.into()),
            None,
        )
    }
    .ok()
}

/// Show the Explorer menu for `path` at the mouse pointer, owned by `owner`
/// (the app window). `extra` items are added after a separator. `extended`
/// asks for the Shift+right-click verbs. Blocks until the menu closes and
/// any chosen Windows command has been started.
pub fn show(owner: HWND, path: &str, extra: &[(u32, &str)], extended: bool) -> Result<Pick, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wpath = wide(path);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(wpath.as_ptr()), None, &mut pidl, 0, None).map_err(|e| e.message())?;
        let result = show_pidl(owner, pidl, extra, extended);
        CoTaskMemFree(Some(pidl as *const _));
        result
    }
}

unsafe fn show_pidl(owner: HWND, pidl: *mut ITEMIDLIST, extra: &[(u32, &str)], extended: bool) -> Result<Pick, String> {
    unsafe {
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        let folder: IShellFolder = SHBindToParent(pidl, Some(&mut child)).map_err(|e| e.message())?;
        let menu: IContextMenu = folder.GetUIObjectOf(owner, &[child as *const _], None).map_err(|e| e.message())?;
        let hmenu = CreatePopupMenu().map_err(|e| e.message())?;
        let flags = CMF_NORMAL | if extended { CMF_EXTENDEDVERBS } else { 0 };
        let hr = menu.QueryContextMenu(hmenu, 0, 1, OWN_BASE - 1, flags);
        if hr.is_err() {
            let _ = DestroyMenu(hmenu);
            return Err(hr.message());
        }
        if !extra.is_empty() {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            for (id, text) in extra {
                let w = wide(text);
                let _ = AppendMenuW(hmenu, MF_STRING, (OWN_BASE + id) as usize, PCWSTR(w.as_ptr()));
            }
        }
        MENU3.with(|m| *m.borrow_mut() = menu.cast::<IContextMenu3>().ok());
        MENU2.with(|m| *m.borrow_mut() = menu.cast::<IContextMenu2>().ok());
        let host = owner_window(owner).unwrap_or(owner);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(host);
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, host, None).0 as u32;
        MENU3.with(|m| *m.borrow_mut() = None);
        MENU2.with(|m| *m.borrow_mut() = None);
        let pick = if cmd == 0 {
            Pick::Nothing
        } else if cmd >= OWN_BASE {
            Pick::Own(cmd - OWN_BASE)
        } else {
            let offset = (cmd - 1) as usize;
            let mut buf = [0u16; 128];
            let verb = if menu.GetCommandString(offset, GCS_VERBW, None, windows::core::PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32).is_ok() {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase()
            } else {
                String::new()
            };
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                hwnd: owner,
                lpVerb: PCSTR(offset as *const u8),
                lpVerbW: PCWSTR(offset as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: pt,
                ..Default::default()
            };
            let r = menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO);
            if let Err(e) = r {
                // Cancelling a Windows confirmation also lands here.
                if e.code().0 as u32 != 0x800704C7 {
                    let _ = DestroyMenu(hmenu);
                    if host != owner {
                        let _ = DestroyWindow(host);
                    }
                    return Err(e.message());
                }
            }
            Pick::Shell { verb }
        };
        let _ = DestroyMenu(hmenu);
        if host != owner {
            let _ = DestroyWindow(host);
        }
        let _ = PWSTR::null();
        Ok(pick)
    }
}

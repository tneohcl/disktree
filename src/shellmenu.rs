//! The Windows Explorer right-click menu for one file or folder (Open with,
//! Send to, Properties, ...), with a few disktree items added at the end.
//!
//! When disktree would refuse to delete the item (the scanned root, a system
//! file, while busy), the menu is built with `guard` set: Delete, Cut and
//! Rename are taken out, and a picked command is checked again before it
//! runs, so the menu cannot get round those rules.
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
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyMenu, DestroyWindow,
    GetCursorPos, GetMenuItemCount, GetMenuItemID, HMENU, MF_BYPOSITION, MF_SEPARATOR, MF_STRING, RegisterClassW,
    SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WINDOW_EX_STYLE,
    WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WNDCLASSW, WS_POPUP,
};
use windows::core::{Interface, PCSTR, PCWSTR};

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
    /// A command the guard forbids was picked; it did not run.
    Refused { verb: String },
}

/// Windows commands that remove or move the item away. A guarded menu
/// leaves these out.
pub fn is_destructive(verb: &str) -> bool {
    matches!(verb, "delete" | "cut" | "rename" | "move" | "moveto")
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
/// asks for the Shift+right-click verbs; `guard` takes out the commands that
/// delete or move the item. Blocks until the menu closes and any chosen
/// Windows command has been started.
pub fn show(owner: HWND, path: &str, extra: &[(u32, &str)], extended: bool, guard: bool) -> Result<Pick, String> {
    with_pidl(path, |pidl| unsafe { show_pidl(owner, pidl, extra, extended, guard) })
}

/// The canonical verbs a menu for `path` would offer, without showing it
/// (for checks and tests). Items without a canonical name are left out.
pub fn verbs(path: &str, extended: bool, guard: bool) -> Result<Vec<String>, String> {
    with_pidl(path, |pidl| unsafe {
        let (menu, hmenu) = build(HWND::default(), pidl, extended, guard)?;
        let mut out = Vec::new();
        for pos in 0..GetMenuItemCount(Some(hmenu)).max(0) {
            let id = GetMenuItemID(hmenu, pos);
            if id != u32::MAX && (1..OWN_BASE).contains(&id) {
                let v = verb_of(&menu, id);
                if !v.is_empty() {
                    out.push(v);
                }
            }
        }
        let _ = DestroyMenu(hmenu);
        Ok(out)
    })
}

fn with_pidl<T>(path: &str, f: impl FnOnce(*mut ITEMIDLIST) -> Result<T, String>) -> Result<T, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wpath = wide(path);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(wpath.as_ptr()), None, &mut pidl, 0, None).map_err(|e| e.message())?;
        let result = f(pidl);
        CoTaskMemFree(Some(pidl as *const _));
        result
    }
}

/// Canonical verb of the shell command with menu id `id` ("" if none).
unsafe fn verb_of(menu: &IContextMenu, id: u32) -> String {
    let mut buf = [0u16; 128];
    let ok = unsafe {
        menu.GetCommandString((id - 1) as usize, GCS_VERBW, None, windows::core::PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
    }
    .is_ok();
    if !ok {
        return String::new();
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase()
}

/// The item's shell menu, filled, with destructive commands removed when
/// `guard` is set.
unsafe fn build(owner: HWND, pidl: *mut ITEMIDLIST, extended: bool, guard: bool) -> Result<(IContextMenu, HMENU), String> {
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
        if guard {
            // Walk backwards so positions stay valid while removing.
            for pos in (0..GetMenuItemCount(Some(hmenu)).max(0)).rev() {
                let id = GetMenuItemID(hmenu, pos);
                if id != u32::MAX && (1..OWN_BASE).contains(&id) && is_destructive(&verb_of(&menu, id)) {
                    let _ = DeleteMenu(hmenu, pos as u32, MF_BYPOSITION);
                }
            }
        }
        Ok((menu, hmenu))
    }
}

unsafe fn show_pidl(owner: HWND, pidl: *mut ITEMIDLIST, extra: &[(u32, &str)], extended: bool, guard: bool) -> Result<Pick, String> {
    unsafe {
        let (menu, hmenu) = build(owner, pidl, extended, guard)?;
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
        let done = |r| {
            let _ = DestroyMenu(hmenu);
            if host != owner {
                let _ = DestroyWindow(host);
            }
            r
        };
        if cmd == 0 {
            return done(Ok(Pick::Nothing));
        }
        if cmd >= OWN_BASE {
            return done(Ok(Pick::Own(cmd - OWN_BASE)));
        }
        let verb = verb_of(&menu, cmd);
        // Checked again here: a submenu or a handler could still offer one.
        if guard && is_destructive(&verb) {
            return done(Ok(Pick::Refused { verb }));
        }
        let offset = (cmd - 1) as usize;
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
                return done(Err(e.message()));
            }
        }
        done(Ok(Pick::Shell { verb }))
    }
}

//! Route Explorer's file drops from the native file table to its owning panel.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{
            DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, RemoveWindowSubclass,
            SetWindowSubclass, HDROP,
        },
        WindowsAndMessaging::{
            GetParent, WM_CONTEXTMENU, WM_DROPFILES, WM_MBUTTONUP, WM_NCDESTROY, WM_SETTINGCHANGE,
        },
    },
};

unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_CONTEXTMENU => {
            super::menu::context(GetParent(hwnd), hwnd, super::message_point(lp));
            return 0;
        }
        WM_MBUTTONUP => {
            super::menu::middle_click(GetParent(hwnd), hwnd, super::message_point(lp));
            return 0;
        }
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let mut paths = Vec::new();
            let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            for index in 0..count {
                let len = DragQueryFileW(drop, index, null_mut(), 0);
                if len == 0 || len > 32767 {
                    continue;
                }
                let mut name = vec![0u16; len as usize + 1];
                let written = DragQueryFileW(drop, index, name.as_mut_ptr(), len + 1);
                let path = PathBuf::from(OsString::from_wide(&name[..written as usize]));
                if path.is_absolute() {
                    paths.push(path);
                }
            }
            DragFinish(drop);
            super::drop_paths(GetParent(hwnd), paths);
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(proc), 0);
            DragAcceptFiles(hwnd, 0);
        }
        WM_SETTINGCHANGE => crate::services_table::apply_colors(hwnd),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

pub(super) unsafe fn attach(list: HWND) -> Result<(), &'static str> {
    if SetWindowSubclass(list, Some(proc), 0, 0) == 0 {
        return Err("SetWindowSubclass failed");
    }
    DragAcceptFiles(list, 1);
    Ok(())
}

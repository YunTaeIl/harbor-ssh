//! Native LISTBOX HWND subclass: click tracking + real Explorer DROPFILES.
//!
//! Safety precondition (all pub(super) fns): `list` must be a live, valid
//! LISTBOX HWND owned by the UI thread; `parent` must be its parent window.
//! All Win32 calls occur on the owning thread and no TLS borrow is held
//! across any callback or blocking call.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, SetFocus,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, RemoveWindowSubclass,
    SetWindowSubclass, HDROP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetDlgCtrlID, GetParent, GetSystemMetrics, LB_GETITEMHEIGHT, LB_GETITEMRECT, LB_GETTOPINDEX,
    LB_SETCURSEL, SM_CXDRAG, SM_CYDRAG, WM_CANCELMODE, WM_CAPTURECHANGED, WM_DROPFILES,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY,
};

const SUBCLASS_ID: usize = 0xD2A6;
const MK_LBUTTON: usize = 1;

#[derive(Clone, Copy)]
struct Press {
    x: i32,
    y: i32,
    row: usize,
}

thread_local! {
    static PRESSES: RefCell<HashMap<usize, Press>> = RefCell::new(HashMap::new());
}

/// Signed extraction of X/Y from an LPARAM mouse coordinate pair.
pub(super) fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let v = lp as u32;
    ((v as u16 as i16) as i32, ((v >> 16) as u16 as i16) as i32)
}

/// True when a point is inside the item rectangle returned by LB_GETITEMRECT.
fn rect_contains(r: &windows_sys::Win32::Foundation::RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Pure: compute row under a point from top index + item height geometry.
/// Returns None when point is outside the client band (blank below last row
/// is caller-verified against LB_GETITEMRECT).
pub(super) fn row_from_geometry(
    top: usize,
    item_h: i32,
    count: usize,
    x: i32,
    y: i32,
    client_h: i32,
) -> Option<usize> {
    if item_h <= 0 || count == 0 || y < 0 || y >= client_h || x < 0 {
        return None;
    }
    let idx = top.checked_add((y / item_h) as usize)?;
    if idx < count {
        Some(idx)
    } else {
        None
    }
}

unsafe fn hit_row(list: HWND, x: i32, y: i32) -> Option<usize> {
    let top = windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(list, LB_GETTOPINDEX, 0, 0)
        as usize;
    let ih = windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(list, LB_GETITEMHEIGHT, 0, 0)
        as i32;
    let count = windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
        list,
        windows_sys::Win32::UI::WindowsAndMessaging::LB_GETCOUNT,
        0,
        0,
    ) as usize;
    let mut rc = windows_sys::Win32::Foundation::RECT::default();
    windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(list, &mut rc);
    let idx = row_from_geometry(top, ih, count, x, y, rc.bottom)?;
    // verify rect too
    let mut ir = windows_sys::Win32::Foundation::RECT::default();
    let ok = windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
        list,
        LB_GETITEMRECT,
        idx as WPARAM,
        &mut ir as *mut _ as LPARAM,
    );
    if ok >= 0 && rect_contains(&ir, x, y) {
        Some(idx)
    } else {
        None
    }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _ref: usize,
) -> LRESULT {
    let key = hwnd as usize;
    match msg {
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            if let Some(row) = hit_row(hwnd, x, y) {
                windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                    hwnd,
                    LB_SETCURSEL,
                    row as WPARAM,
                    0,
                );
                SetFocus(hwnd);
                SetCapture(hwnd);
                PRESSES.with(|p| p.borrow_mut().insert(key, Press { x, y, row }));
                return 0; // suppress listbox nested tracking loop
            }
        }
        WM_MOUSEMOVE => {
            let captured = GetCapture() == hwnd;
            let left = (wp & MK_LBUTTON) != 0;
            if captured && left {
                let take = PRESSES.with(|p| p.borrow().get(&key).copied());
                if let Some(pr) = take {
                    let (x, y) = lparam_xy(lp);
                    let dx = (x - pr.x).abs();
                    let dy = (y - pr.y).abs();
                    let thx = GetSystemMetrics(SM_CXDRAG);
                    let thy = GetSystemMetrics(SM_CYDRAG);
                    if dx >= thx || dy >= thy {
                        PRESSES.with(|p| {
                            p.borrow_mut().remove(&key);
                        });
                        ReleaseCapture();
                        crate::services_ui::drag_selected(GetParent(hwnd), pr.row);
                        return 0;
                    }
                }
            } else {
                cancel(hwnd);
            }
        }
        WM_LBUTTONUP => {
            let owned = GetCapture() == hwnd && PRESSES.with(|p| p.borrow().contains_key(&key));
            if owned {
                PRESSES.with(|p| {
                    p.borrow_mut().remove(&key);
                });
                ReleaseCapture();
                return 0; // suppress list tracking for our click
            }
            PRESSES.with(|p| {
                p.borrow_mut().remove(&key);
            });
        }
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            PRESSES.with(|p| {
                p.borrow_mut().remove(&key);
            });
        }
        WM_DROPFILES => {
            let hd = wp as HDROP;
            let mut paths: Vec<PathBuf> = Vec::new();
            let n = DragQueryFileW(hd, u32::MAX, std::ptr::null_mut(), 0);
            for i in 0..n {
                let len = DragQueryFileW(hd, i, std::ptr::null_mut(), 0);
                if len == 0 || len > 32767 {
                    continue;
                }
                let mut buf = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(hd, i, buf.as_mut_ptr(), len + 1);
                if got == 0 {
                    continue;
                }
                buf.truncate(got as usize);
                let os = OsString::from_wide(&buf);
                let p = PathBuf::from(os);
                if p.is_absolute() && !p.as_os_str().is_empty() {
                    paths.push(p);
                }
            }
            DragFinish(hd);
            let parent = windows_sys::Win32::UI::WindowsAndMessaging::GetParent(hwnd);
            crate::services_ui::drop_paths(parent, paths);
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lp);
            if let Some(row) = hit_row(hwnd, x, y) {
                windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                    hwnd,
                    LB_SETCURSEL,
                    row as WPARAM,
                    0,
                );
                let parent = windows_sys::Win32::UI::WindowsAndMessaging::GetParent(hwnd);
                windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                    parent,
                    windows_sys::Win32::UI::WindowsAndMessaging::WM_COMMAND,
                    (windows_sys::Win32::UI::WindowsAndMessaging::LBN_DBLCLK as WPARAM) << 16
                        | GetDlgCtrlID(hwnd) as u16 as WPARAM,
                    hwnd as LPARAM,
                );
            }
            return 0;
        }
        WM_NCDESTROY => {
            PRESSES.with(|p| {
                p.borrow_mut().remove(&key);
            });
            RemoveWindowSubclass(hwnd, Some(proc), SUBCLASS_ID);
            DragAcceptFiles(hwnd, 0);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

pub(super) unsafe fn cancel(list: HWND) {
    let armed = PRESSES.with(|p| p.borrow_mut().remove(&(list as usize)).is_some());
    if armed && GetCapture() == list {
        ReleaseCapture();
    }
}

/// Attach subclass to a LISTBOX; idempotent (re-install returns TRUE).
pub(super) unsafe fn attach(list: HWND) -> Result<(), String> {
    let ok = SetWindowSubclass(list, Some(proc), SUBCLASS_ID, 0);
    if ok == 0 {
        return Err("SetWindowSubclass failed".into());
    }
    DragAcceptFiles(list, 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_coords_negative() {
        let lp: LPARAM = ((-5i16 as u16 as u32) | ((-7i16 as u16 as u32) << 16)) as LPARAM;
        assert_eq!(lparam_xy(lp), (-5, -7));
    }

    #[test]
    fn row_geometry_threshold() {
        // top=10, height=20, 70000 rows, client 400 tall.
        assert_eq!(row_from_geometry(10, 20, 70_000, 5, 0, 400), Some(10));
        assert_eq!(row_from_geometry(10, 20, 70_000, 5, 19, 400), Some(10));
        assert_eq!(row_from_geometry(10, 20, 70_000, 5, 20, 400), Some(11));
        assert_eq!(row_from_geometry(10, 20, 70_000, 5, 399, 400), Some(29));
    }

    #[test]
    fn blank_below_last_row() {
        // Only 3 rows visible from top 0; y=200 is blank below last.
        assert_eq!(row_from_geometry(0, 20, 3, 5, 200, 400), None);
        assert_eq!(row_from_geometry(0, 20, 0, 5, 10, 400), None);
        // Negative coords rejected.
        assert_eq!(row_from_geometry(0, 20, 10, 5, -1, 400), None);
    }
}

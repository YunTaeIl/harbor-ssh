//! The visible rails are sibling windows. Win32 clips the native drawing to
//! the control's own visible region, including while its native thumb is held.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ptr::{null, null_mut},
};

use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

use crate::theme;

#[derive(Clone, Copy)]
enum Kind {
    Vertical,
    Horizontal,
    Corner,
}

#[derive(Clone, Copy)]
struct Rail {
    owner: HWND,
    kind: Kind,
    thumb: Option<(i32, i32)>,
    bounds: [i32; 4],
}

thread_local! {
    static OWNERS: RefCell<HashMap<usize, [HWND; 3]>> = RefCell::new(HashMap::new());
    static RAILS: RefCell<HashMap<usize, Rail>> = RefCell::new(HashMap::new());
    static SYNCING: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

pub unsafe fn attach(owner: HWND) {
    let style = GetWindowLongW(owner, GWL_STYLE) as u32;
    if style & WS_CHILD == 0 || GetParent(owner).is_null() {
        return;
    }
    if style & WS_CLIPSIBLINGS == 0 {
        SetWindowLongW(owner, GWL_STYLE, (style | WS_CLIPSIBLINGS) as i32);
    }
    SetWindowSubclass(owner, Some(control_proc), 0, 0);
    sync(owner);
}

unsafe extern "system" fn control_proc(
    owner: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(owner, Some(control_proc), 0);
        if let Some(rails) = OWNERS.with(|all| all.borrow_mut().remove(&(owner as usize))) {
            for rail in rails {
                if IsWindow(rail) != 0 {
                    DestroyWindow(rail);
                }
            }
        }
        return DefSubclassProc(owner, msg, wp, lp);
    }
    if msg == WM_NCPAINT {
        sync(owner);
    }
    let result = DefSubclassProc(owner, msg, wp, lp);
    if matches!(
        msg,
        WM_NCPAINT
            | WM_PAINT
            | WM_WINDOWPOSCHANGED
            | WM_SHOWWINDOW
            | WM_VSCROLL
            | WM_HSCROLL
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_KEYDOWN
            | WM_THEMECHANGED
    ) {
        sync(owner);
    }
    result
}

unsafe fn bar(hwnd: HWND, object: i32) -> Option<SCROLLBARINFO> {
    let mut info = SCROLLBARINFO {
        cbSize: size_of::<SCROLLBARINFO>() as u32,
        ..Default::default()
    };
    if GetScrollBarInfo(hwnd, object, &mut info) == 0 || info.rgstate[0] & (0x8000 | 0x10000) != 0 {
        return None;
    }
    let bounds = info.rcScrollBar;
    (bounds.right > bounds.left && bounds.bottom > bounds.top).then_some(info)
}

unsafe fn sync(owner: HWND) {
    let id = owner as usize;
    if SYNCING.with(|active| active.borrow_mut().insert(id)) {
        sync_rails(owner);
        SYNCING.with(|active| active.borrow_mut().remove(&id));
    }
}

unsafe fn sync_rails(owner: HWND) {
    let parent = GetParent(owner);
    if parent.is_null() {
        return;
    }
    let style = GetWindowLongW(owner, GWL_STYLE) as u32;
    let visible = theme::enabled() && style & WS_VISIBLE != 0;
    let vertical = (visible && style & WS_VSCROLL != 0)
        .then(|| bar(owner, OBJID_VSCROLL))
        .flatten();
    let horizontal = (visible && style & WS_HSCROLL != 0)
        .then(|| bar(owner, OBJID_HSCROLL))
        .flatten();
    let corner = vertical.zip(horizontal).map(|(v, h)| {
        (
            Kind::Corner,
            RECT {
                top: h.rcScrollBar.top,
                bottom: h.rcScrollBar.bottom,
                ..v.rcScrollBar
            },
            None,
        )
    });
    let describe = |kind, info: SCROLLBARINFO| {
        let thumb = (info.rgstate[0] & 1 == 0 && info.xyThumbTop < info.xyThumbBottom)
            .then_some((info.xyThumbTop, info.xyThumbBottom));
        (kind, info.rcScrollBar, thumb)
    };
    let rails = [
        vertical.map(|info| describe(Kind::Vertical, info)),
        horizontal.map(|info| describe(Kind::Horizontal, info)),
        corner,
    ];
    let existing = OWNERS.with(|all| all.borrow().get(&(owner as usize)).copied());
    if existing.is_none() && rails.iter().all(Option::is_none) {
        return;
    }
    let mut windows = existing.unwrap_or([null_mut(); 3]);
    for (slot, desired) in windows.iter_mut().zip(rails) {
        let Some((kind, rect, thumb)) = desired else {
            if !slot.is_null() && GetWindowLongW(*slot, GWL_STYLE) as u32 & WS_VISIBLE != 0 {
                ShowWindow(*slot, SW_HIDE);
            }
            continue;
        };
        let mut origin = POINT {
            x: rect.left,
            y: rect.top,
        };
        ScreenToClient(parent, &mut origin);
        let bounds = [
            origin.x,
            origin.y,
            rect.right - rect.left,
            rect.bottom - rect.top,
        ];
        if slot.is_null() {
            *slot = rail_window(parent);
        }
        if slot.is_null() {
            continue;
        }
        let previous = RAILS.with(|all| {
            all.borrow_mut().insert(
                *slot as usize,
                Rail {
                    owner,
                    kind,
                    thumb,
                    bounds,
                },
            )
        });
        let showing = GetWindowLongW(*slot, GWL_STYLE) as u32 & WS_VISIBLE != 0;
        if !showing || previous.is_none_or(|rail| rail.bounds != bounds) {
            SetWindowPos(
                *slot,
                HWND_TOP,
                bounds[0],
                bounds[1],
                bounds[2],
                bounds[3],
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else if previous.is_none_or(|rail| rail.thumb != thumb) {
            InvalidateRect(*slot, null(), 0);
        }
    }
    OWNERS.with(|all| all.borrow_mut().insert(owner as usize, windows));
}

unsafe fn rail_window(parent: HWND) -> HWND {
    let instance = GetModuleHandleW(null());
    let class = w!("HarborScrollbarRail");
    RegisterClassW(&WNDCLASSW {
        lpszClassName: class,
        hInstance: instance,
        lpfnWndProc: Some(rail_proc),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    });
    CreateWindowExW(
        WS_EX_NOACTIVATE,
        class,
        null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        0,
        0,
        parent,
        null_mut(),
        instance,
        null(),
    )
}

unsafe extern "system" fn rail_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        RAILS.with(|all| all.borrow_mut().remove(&(hwnd as usize)));
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let rail = RAILS.with(|all| all.borrow().get(&(hwnd as usize)).copied());
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            draw(hwnd, dc, rail);
            EndPaint(hwnd, &paint);
            0
        }
        WM_PRINTCLIENT => {
            draw(hwnd, wp as HDC, rail);
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_LBUTTONDOWN => {
            if let Some(rail) = rail {
                let code = match rail.kind {
                    Kind::Vertical => HTVSCROLL,
                    Kind::Horizontal => HTHSCROLL,
                    Kind::Corner => return 0,
                };
                let mut point = POINT {
                    x: lp as i16 as i32,
                    y: (lp >> 16) as i16 as i32,
                };
                ClientToScreen(hwnd, &mut point);
                let screen = (point.x as u16 as LPARAM) | ((point.y as u16 as LPARAM) << 16);
                SendMessageW(rail.owner, WM_NCLBUTTONDOWN, code as usize, screen);
                sync(rail.owner);
            }
            0
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            rail.map_or(0, |rail| SendMessageW(rail.owner, msg, wp, lp))
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn draw(hwnd: HWND, dc: HDC, rail: Option<Rail>) {
    let mut rect = RECT::default();
    if dc.is_null() || GetClientRect(hwnd, &mut rect) == 0 {
        return;
    }
    FillRect(dc, &rect, theme::brush(theme::TABLE_BACKGROUND));
    if let Some(Rail {
        kind,
        thumb: Some((start, end)),
        ..
    }) = rail
    {
        let thumb = match kind {
            Kind::Vertical => {
                let half = (rect.right / 4).max(1);
                RECT {
                    left: rect.right / 2 - half,
                    right: rect.right / 2 + half,
                    top: start.max(0),
                    bottom: end.min(rect.bottom),
                }
            }
            Kind::Horizontal => {
                let half = (rect.bottom / 4).max(1);
                RECT {
                    top: rect.bottom / 2 - half,
                    bottom: rect.bottom / 2 + half,
                    left: start.max(0),
                    right: end.min(rect.right),
                }
            }
            Kind::Corner => return,
        };
        FillRect(dc, &thumb, theme::brush(theme::terminal_selection()));
    }
}

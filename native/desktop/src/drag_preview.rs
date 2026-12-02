use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
};

const CLASS: PCWSTR = w!("HarborSessionDragPreview");
const GROUP_WIDTH: i32 = 244;
const ROW_HEIGHT: i32 = 29;
const INSET: i32 = 2;

pub(super) struct Source {
    pub(super) window: HWND,
    pub(super) bounds: RECT,
    pub(super) pressed: POINT,
}

pub(super) struct Preview {
    window: HWND,
    anchor: POINT,
    position: Cell<POINT>,
}

impl Preview {
    pub(super) unsafe fn new(
        owner: HWND,
        source: Source,
        cursor: POINT,
        labels: &[Vec<u16>],
    ) -> Option<Self> {
        let mut client = RECT::default();
        let mut bounds = RECT::default();
        GetClientRect(source.window, &mut client);
        if IntersectRect(&mut bounds, &client, &source.bounds) == 0 {
            return None;
        }
        let mut pressed = source.pressed;
        ScreenToClient(source.window, &mut pressed);
        let anchor = POINT {
            x: pressed.x.clamp(bounds.left, bounds.right - 1) - bounds.left + INSET,
            y: pressed.y.clamp(bounds.top, bounds.bottom - 1) - bounds.top + INSET,
        };
        let position = POINT {
            x: cursor.x - anchor.x,
            y: cursor.y - anchor.y,
        };
        let primary_height = bounds.bottom - bounds.top;
        let size = SIZE {
            cx: (bounds.right - bounds.left + INSET * 2).max(if labels.is_empty() {
                0
            } else {
                GROUP_WIDTH
            }),
            cy: primary_height + labels.len() as i32 * ROW_HEIGHT + INSET * 2,
        };
        let instance = GetModuleHandleW(null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(preview_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            CLASS,
            null(),
            WS_POPUP,
            position.x,
            position.y,
            size.cx,
            size.cy,
            owner,
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return None;
        }
        let preview = Self {
            window,
            anchor,
            position: Cell::new(position),
        };
        if !paint_preview(window, source.window, bounds, size, position, labels) {
            return None;
        }
        ShowWindow(window, SW_SHOWNOACTIVATE);
        Some(preview)
    }

    pub(super) unsafe fn follow(&self, cursor: POINT) {
        let next = POINT {
            x: cursor.x - self.anchor.x,
            y: cursor.y - self.anchor.y,
        };
        let previous = self.position.get();
        if (next.x, next.y) != (previous.x, previous.y) {
            // The layered surface survives moves, including transitions between monitors.
            if UpdateLayeredWindow(
                self.window,
                null_mut(),
                &next,
                null(),
                null_mut(),
                null(),
                0,
                null(),
                0,
            ) != 0
            {
                self.position.set(next);
            }
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.window) };
    }
}

unsafe extern "system" fn preview_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as isize,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint_preview(
    window: HWND,
    source: HWND,
    crop: RECT,
    size: SIZE,
    position: POINT,
    labels: &[Vec<u16>],
) -> bool {
    let display = GetDC(null_mut());
    if display.is_null() {
        return false;
    }
    let dc = CreateCompatibleDC(display);
    let bitmap = CreateCompatibleBitmap(display, size.cx, size.cy);
    ReleaseDC(null_mut(), display);
    if dc.is_null() || bitmap.is_null() {
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        return false;
    }
    let previous = SelectObject(dc, bitmap);
    if previous.is_null() || previous as isize == -1 {
        DeleteObject(bitmap);
        DeleteDC(dc);
        return false;
    }
    let bounds = RECT {
        right: size.cx,
        bottom: size.cy,
        ..Default::default()
    };
    let (background, border, text) = if crate::theme::enabled() {
        (
            crate::theme::brush(crate::theme::CANVAS),
            crate::theme::brush(crate::theme::LINE),
            crate::theme::PAPER,
        )
    } else {
        (
            GetSysColorBrush(COLOR_WINDOW),
            GetSysColorBrush(COLOR_HIGHLIGHT),
            GetSysColor(COLOR_WINDOWTEXT),
        )
    };
    FillRect(dc, &bounds, background);
    let saved = SaveDC(dc);
    if saved != 0 {
        // Capture the source control's own rendering, with the original text metrics and clipping.
        SetViewportOrgEx(dc, INSET - crop.left, INSET - crop.top, null_mut());
        IntersectClipRect(dc, crop.left, crop.top, crop.right, crop.bottom);
        SendMessageW(
            source,
            WM_PRINTCLIENT,
            dc as usize,
            (PRF_CLIENT | PRF_ERASEBKGND) as isize,
        );
        RestoreDC(dc, saved);
    }
    for (index, label) in labels.iter().enumerate() {
        let top = INSET + crop.bottom - crop.top + index as i32 * ROW_HEIGHT;
        let mut line = RECT {
            left: 12,
            top,
            right: size.cx - 12,
            bottom: top + ROW_HEIGHT,
        };
        crate::theme::label(dc, crate::fonts::ui_font(), &mut line, label, text, DT_LEFT);
    }
    FrameRect(dc, &bounds, border);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        SourceConstantAlpha: 210,
        ..Default::default()
    };
    let shown = saved != 0
        && UpdateLayeredWindow(
            window,
            null_mut(),
            &position,
            &size,
            dc,
            &POINT::default(),
            0,
            &blend,
            ULW_ALPHA,
        ) != 0;
    SelectObject(dc, previous);
    DeleteObject(bitmap);
    DeleteDC(dc);
    shown
}

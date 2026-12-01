use std::ptr::null;

use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Shell::*, WindowsAndMessaging::*},
};

use crate::{fonts, library_ui::win, theme};

pub const HEIGHT: i32 = 114;

pub unsafe fn attach(hwnd: HWND) {
    SetWindowSubclass(hwnd, Some(window_proc), 0, 0);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            draw(hwnd, dc);
            EndPaint(hwnd, &paint);
            0
        }
        WM_PRINTCLIENT => {
            draw(hwnd, wp as HDC);
            0
        }
        WM_SETTEXT => {
            let result = DefSubclassProc(hwnd, msg, wp, lp);
            InvalidateRect(hwnd, null(), 0);
            result
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(window_proc), 0);
            DefSubclassProc(hwnd, msg, wp, lp)
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

unsafe fn draw(hwnd: HWND, dc: HDC) {
    let mut bounds = RECT::default();
    GetClientRect(hwnd, &mut bounds);
    let (background, rule, text, muted) = if theme::enabled() {
        (
            theme::brush(theme::TABLE_BACKGROUND),
            theme::brush(theme::LINE),
            theme::PAPER,
            theme::MUTED,
        )
    } else {
        (
            GetSysColorBrush(COLOR_WINDOW),
            GetSysColorBrush(COLOR_WINDOWFRAME),
            GetSysColor(COLOR_WINDOWTEXT),
            GetSysColor(COLOR_WINDOWTEXT),
        )
    };
    FillRect(dc, &bounds, background);
    FrameRect(dc, &bounds, rule);
    let value = win::text(hwnd);
    let mut rows = value.lines();
    let labels = ["CPU", "메모리", "디스크", "네트워크"];
    let scale = |value| crate::services_ui::from_dip(hwnd, value);
    let header = scale(24).min(bounds.bottom);
    let mut heading = RECT {
        left: scale(8),
        right: bounds.right - scale(8),
        bottom: header,
        ..bounds
    };
    theme::label(
        dc,
        fonts::library_font(false),
        &mut heading,
        &wide("서버 상태"),
        text,
        DT_LEFT,
    );
    if !value.starts_with("CPU ") {
        heading.top = header;
        heading.bottom = (header + scale(25)).min(bounds.bottom);
        theme::label(
            dc,
            fonts::ui_font(),
            &mut heading,
            &wide(&value),
            muted,
            DT_LEFT,
        );
        return;
    }
    let compact = bounds.right < scale(248);
    let height = (bounds.bottom - header - 1) / if compact { 5 } else { 4 };
    for (index, name) in labels.into_iter().enumerate() {
        let top = header + index as i32 * height;
        let separator = RECT {
            left: 1,
            right: bounds.right - 1,
            top,
            bottom: top + 1,
        };
        FillRect(dc, &separator, rule);
        let mut key = RECT {
            left: scale(8),
            top,
            right: scale(60),
            bottom: top + height,
        };
        let mut cell = RECT {
            left: key.right,
            right: bounds.right - scale(8),
            ..key
        };
        let content = rows
            .next()
            .and_then(|row| row.strip_prefix(name))
            .unwrap_or("—")
            .trim();
        theme::label(dc, fonts::ui_font(), &mut key, &wide(name), muted, DT_LEFT);
        if compact && index == 3 {
            let (first, second) = content.split_once("  ↑ ").unwrap_or((content, ""));
            theme::label(
                dc,
                fonts::ui_font(),
                &mut cell,
                &wide(first),
                text,
                DT_RIGHT,
            );
            if !second.is_empty() {
                cell.top += height;
                cell.bottom += height;
                theme::label(
                    dc,
                    fonts::ui_font(),
                    &mut cell,
                    &wide(&format!("↑ {second}")),
                    text,
                    DT_RIGHT,
                );
            }
        } else {
            theme::label(
                dc,
                fonts::ui_font(),
                &mut cell,
                &wide(content),
                text,
                DT_RIGHT,
            );
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

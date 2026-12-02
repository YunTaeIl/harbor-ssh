//! Colors from the original Harbor workspace. Windows controls keep their native input behavior.

use std::ptr::null_mut;

use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE},
        Gdi::*,
    },
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::*,
        Input::KeyboardAndMouse::IsWindowEnabled,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

use crate::rgb;

pub const CANVAS: COLORREF = rgb(0x25, 0x26, 0x24);
const CHROME: COLORREF = rgb(0x22, 0x23, 0x20);
pub const TABLE_BACKGROUND: COLORREF = CHROME;
const SURFACE: COLORREF = rgb(0x2d, 0x2d, 0x2a);
const HOVER: COLORREF = rgb(0x3a, 0x3a, 0x35);
pub const LINE: COLORREF = rgb(0x49, 0x48, 0x44);
const DISABLED: COLORREF = rgb(0x83, 0x81, 0x77);
pub const PAPER: COLORREF = rgb(0xf0, 0xee, 0xe7);
pub const MUTED: COLORREF = rgb(0xb0, 0xad, 0xa4);
pub const ACCENT: COLORREF = rgb(0xd9, 0xc3, 0x9a);
const SELECTED: COLORREF = rgb(0x56, 0x52, 0x45);
pub const TERMINAL: COLORREF = rgb(0x1c, 0x1d, 0x1c);
pub const TERMINAL_TEXT: COLORREF = rgb(0xeb, 0xe9, 0xe1);
pub const TERMINAL_CURSOR: COLORREF = rgb(0xdb, 0xbf, 0x8b);
pub const TEXT_LIST: u32 = (LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32;
pub(crate) const NEUTRAL_BUTTONS: windows_sys::core::PCWSTR =
    windows_sys::core::w!("HarborNeutralButtons");
const PRIMARY_BUTTON: windows_sys::core::PCWSTR = windows_sys::core::w!("HarborPrimaryButton");
pub(crate) const TAILSCALE_BUTTON_ICON: windows_sys::core::PCWSTR =
    windows_sys::core::w!("HarborTailscaleButtonIcon");

thread_local! {
    static HIGH_CONTRAST: std::cell::Cell<bool> = std::cell::Cell::new(high_contrast());
    static BRUSHES: Brushes = Brushes([CANVAS, CHROME, SURFACE, HOVER, LINE, PAPER, ACCENT, SELECTED, TERMINAL, MUTED]
        .map(|color| (color, unsafe { CreateSolidBrush(color) })));
}

struct Brushes([(COLORREF, HBRUSH); 10]);

impl Drop for Brushes {
    fn drop(&mut self) {
        for (_, handle) in self.0 {
            unsafe { DeleteObject(handle) };
        }
    }
}

fn high_contrast() -> bool {
    let mut config = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            config.cbSize,
            (&mut config as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
            && config.dwFlags & HCF_HIGHCONTRASTON != 0
    }
}

pub fn enabled() -> bool {
    !HIGH_CONTRAST.with(|setting| setting.get())
}

pub fn brush(color: COLORREF) -> HBRUSH {
    BRUSHES.with(|brushes| {
        brushes
            .0
            .iter()
            .find(|(candidate, _)| *candidate == color)
            .unwrap()
            .1
    })
}

pub fn terminal_selection() -> COLORREF {
    SELECTED
}

pub unsafe fn row_background(dc: HDC, bounds: &RECT, selected: bool) -> COLORREF {
    if enabled() {
        FillRect(dc, bounds, brush(if selected { SELECTED } else { CHROME }));
        PAPER
    } else {
        let (bg, fg) = if selected {
            (COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT)
        } else {
            (COLOR_WINDOW, COLOR_WINDOWTEXT)
        };
        FillRect(dc, bounds, GetSysColorBrush(bg));
        GetSysColor(fg)
    }
}

pub unsafe fn row_focus(dc: HDC, rect: &RECT) {
    if enabled() {
        FrameRect(dc, rect, brush(ACCENT));
    } else {
        DrawFocusRect(dc, rect);
    }
}

pub unsafe fn text_list(hwnd: HWND) {
    scrollbars(hwnd);
    let dc = GetDC(hwnd);
    if dc.is_null() {
        return;
    }
    let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
    let old = SelectObject(dc, font);
    let mut metrics = TEXTMETRICW::default();
    if GetTextMetricsW(dc, &mut metrics) != 0 {
        SendMessageW(hwnd, LB_SETITEMHEIGHT, 0, (metrics.tmHeight + 5) as LPARAM);
    }
    SelectObject(dc, old);
    ReleaseDC(hwnd, dc);
}

pub unsafe fn draw_text_row(lp: LPARAM) {
    let draw = &*(lp as *const DRAWITEMSTRUCT);
    let fg = row_background(draw.hDC, &draw.rcItem, draw.itemState & ODS_SELECTED != 0);
    if draw.itemID != u32::MAX {
        let index = draw.itemID as usize;
        let len = SendMessageW(draw.hwndItem, LB_GETTEXTLEN, index, 0);
        if len >= 0 {
            let mut text = vec![0u16; len as usize + 1];
            SendMessageW(
                draw.hwndItem,
                LB_GETTEXT,
                index,
                text.as_mut_ptr() as LPARAM,
            );
            let font = SendMessageW(draw.hwndItem, WM_GETFONT, 0, 0) as HFONT;
            let mut bounds = draw.rcItem;
            bounds.left += 5;
            let scroll = GetScrollPos(draw.hwndItem, SB_HORZ);
            if bounds.left >= 0 {
                bounds.left -= scroll;
            }
            let extent = SendMessageW(draw.hwndItem, LB_GETHORIZONTALEXTENT, 0, 0);
            bounds.right = bounds.right.max(bounds.left + extent as i32);
            label(draw.hDC, font, &mut bounds, &text, fg, DT_LEFT);
        }
    }
    if draw.itemState & ODS_FOCUS != 0 && draw.itemState & ODS_NOFOCUSRECT == 0 {
        row_focus(draw.hDC, &draw.rcItem);
    }
}

pub unsafe fn window(hwnd: HWND) {
    if !hwnd.is_null() {
        SetWindowSubclass(hwnd, Some(window_proc), 0, 0);
        title(hwnd);
    }
}

pub(crate) unsafe fn register_button_style(hwnd: HWND, style: u32) {
    if style & BS_TYPEMASK as u32 == BS_DEFPUSHBUTTON as u32 && class_is(hwnd, "Button") {
        // Dialog navigation also sets BS_DEFPUSHBUTTON on focused secondary buttons.
        SetPropW(hwnd, PRIMARY_BUTTON, 1usize as HANDLE);
    }
}

unsafe fn title(hwnd: HWND) {
    if GetAncestor(hwnd, GA_ROOT) == hwnd {
        let dark = i32::from(enabled());
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
    }
}

pub unsafe fn tree(hwnd: HWND) {
    scrollbars(hwnd);
    let color = |value| if enabled() { value as LPARAM } else { -1 };
    SendMessageW(hwnd, TVM_SETBKCOLOR, 0, color(CHROME));
    SendMessageW(hwnd, TVM_SETTEXTCOLOR, 0, color(PAPER));
    SendMessageW(hwnd, TVM_SETLINECOLOR, 0, color(MUTED));
}

pub unsafe fn scrollbars(hwnd: HWND) {
    crate::scrollbar::attach(hwnd);
}

pub unsafe fn field(hwnd: HWND) {
    if !hwnd.is_null() {
        SetWindowSubclass(hwnd, Some(field_proc), 0, 0);
    }
}

pub unsafe fn center_edit(hwnd: HWND) {
    if hwnd.is_null() || !enabled() {
        return;
    }
    let dc = GetDC(hwnd);
    if dc.is_null() {
        return;
    }
    let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
    let prev = SelectObject(dc, font);
    let mut metrics = TEXTMETRICW::default();
    let measured = GetTextMetricsW(dc, &mut metrics) != 0;
    SelectObject(dc, prev);
    ReleaseDC(hwnd, dc);
    if measured {
        let padding = 7 | (7 << 16);
        SendMessageW(hwnd, EM_SETMARGINS, 3, padding);
        SetWindowSubclass(hwnd, Some(field_proc), 0, (metrics.tmHeight + 2) as usize);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

unsafe extern "system" fn field_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    text_height: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(field_proc), 0);
    }
    let result = DefSubclassProc(hwnd, msg, wp, lp);
    if enabled() {
        match msg {
            WM_NCCALCSIZE if text_height > 0 && lp != 0 => {
                // Both forms of WM_NCCALCSIZE start with the new client rectangle.
                let rect = &mut *(lp as *mut RECT);
                let extra = (rect.bottom - rect.top - text_height as i32).max(0);
                rect.top += extra / 2;
                rect.bottom -= extra - extra / 2;
                return 0;
            }
            WM_NCPAINT => {
                let dc = GetWindowDC(hwnd);
                if !dc.is_null() {
                    field_frame(hwnd, dc, text_height > 0);
                    ReleaseDC(hwnd, dc);
                }
            }
            WM_PRINT if lp & PRF_NONCLIENT as isize != 0 => {
                field_frame(hwnd, wp as HDC, text_height > 0);
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                RedrawWindow(
                    hwnd,
                    std::ptr::null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_FRAME,
                );
            }
            _ => {}
        }
    }
    result
}

unsafe fn field_frame(hwnd: HWND, dc: HDC, padded: bool) {
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect) == 0 {
        return;
    }
    let (x, y) = (rect.left, rect.top);
    OffsetRect(&mut rect, -x, -y);
    if padded {
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);
        let mut start = POINT::default();
        ClientToScreen(hwnd, &mut start);
        let top = (start.y - y).clamp(0, rect.bottom);
        let bottom = (top + client.bottom).min(rect.bottom);
        for padding in [
            RECT {
                bottom: top,
                ..rect
            },
            RECT {
                top: bottom,
                ..rect
            },
        ] {
            FillRect(dc, &padding, brush(CHROME));
        }
    }
    let focus = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == hwnd;
    FrameRect(dc, &rect, brush(if focus { ACCENT } else { LINE }));
    if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_CLIENTEDGE as isize != 0 {
        InflateRect(&mut rect, -1, -1);
        FrameRect(dc, &rect, brush(CHROME));
    }
}

pub unsafe fn tabs(hwnd: HWND) {
    SetWindowSubclass(hwnd, Some(tab_proc), 0, 0);
}

pub unsafe fn combo(hwnd: HWND) {
    if !hwnd.is_null() {
        SetWindowSubclass(hwnd, Some(combo_proc), 0, 0);
        let mut combo = COMBOBOXINFO {
            cbSize: size_of::<COMBOBOXINFO>() as u32,
            ..Default::default()
        };
        if GetComboBoxInfo(hwnd, &mut combo) != 0 {
            scrollbars(combo.hwndList);
        }
    }
}

unsafe extern "system" fn combo_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if enabled() {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                draw_combo(hwnd, dc);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                draw_combo(hwnd, wp as HDC);
                return 0;
            }
            _ => {}
        }
    }
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(combo_proc), 0);
    }
    let result = DefSubclassProc(hwnd, msg, wp, lp);
    if enabled()
        && matches!(
            msg,
            CB_SETCURSEL
                | CB_RESETCONTENT
                | CB_SHOWDROPDOWN
                | WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_ENABLE
                | WM_KEYDOWN
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
        )
    {
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
    result
}

unsafe fn draw_combo(hwnd: HWND, dc: HDC) {
    let mut box_rect = RECT::default();
    GetClientRect(hwnd, &mut box_rect);
    let open = SendMessageW(hwnd, CB_GETDROPPEDSTATE, 0, 0) != 0;
    let focused = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == hwnd;
    let foreground = if IsWindowEnabled(hwnd) != 0 {
        PAPER
    } else {
        DISABLED
    };
    FillRect(dc, &box_rect, brush(if open { SURFACE } else { CHROME }));
    FrameRect(
        dc,
        &box_rect,
        brush(if open || focused { ACCENT } else { LINE }),
    );
    let x = box_rect.right - 13;
    let middle = (box_rect.top + box_rect.bottom) / 2;
    let arrow = [
        POINT {
            x: x - 4,
            y: middle - 2,
        },
        POINT { x, y: middle + 2 },
        POINT {
            x: x + 4,
            y: middle - 2,
        },
    ];
    let pen = CreatePen(PS_SOLID, 1, foreground);
    let previous = SelectObject(dc, pen);
    Polyline(dc, arrow.as_ptr(), arrow.len() as i32);
    SelectObject(dc, previous);
    DeleteObject(pen);
    let index = SendMessageW(hwnd, CB_GETCURSEL, 0, 0);
    if index >= 0 {
        let len = SendMessageW(hwnd, CB_GETLBTEXTLEN, index as usize, 0);
        if len >= 0 {
            let mut text = vec![0; len as usize + 1];
            SendMessageW(
                hwnd,
                CB_GETLBTEXT,
                index as usize,
                text.as_mut_ptr() as LPARAM,
            );
            box_rect.left += 7;
            box_rect.right = x - 8;
            let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
            label(dc, font, &mut box_rect, &text, foreground, DT_LEFT);
        }
    }
}

unsafe fn class_is(hwnd: HWND, class: &str) -> bool {
    let mut name = [0u16; 32];
    let len = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) as usize;
    name[..len].iter().copied().eq(class.encode_utf16())
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_SETTINGCHANGE {
        HIGH_CONTRAST.with(|setting| setting.set(high_contrast()));
        title(hwnd);
        let mut child = GetWindow(hwnd, GW_CHILD);
        while !child.is_null() {
            if class_is(child, "SysTreeView32") {
                tree(child);
            }
            SendMessageW(child, msg, wp, lp);
            child = GetWindow(child, GW_HWNDNEXT);
        }
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
    if msg == WM_NOTIFY && lp != 0 {
        let hdr = &*(lp as *const NMHDR);
        if hdr.code == NM_CUSTOMDRAW {
            if class_is(hdr.hwndFrom, "Button") {
                let draw = &*(lp as *const NMCUSTOMDRAW);
                let painted = draw.dwDrawStage == CDDS_PREPAINT
                    && if enabled() {
                        draw_button(draw)
                    } else {
                        draw_high_contrast_icon_button(draw)
                    };
                if painted {
                    return CDRF_SKIPDEFAULT as LRESULT;
                }
            } else if enabled() && class_is(hdr.hwndFrom, "SysTreeView32") {
                return draw_tree_selection(&mut *(lp as *mut NMTVCUSTOMDRAW));
            }
        }
    }
    if enabled() {
        match msg {
            WM_ERASEBKGND => {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                FillRect(wp as HDC, &rect, brush(CANVAS));
                return 1;
            }
            WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let field = matches!(msg, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX);
                let bg = if field { CHROME } else { CANVAS };
                let fg = if msg == WM_CTLCOLORSTATIC && IsWindowEnabled(lp as HWND) == 0 {
                    DISABLED
                } else {
                    PAPER
                };
                SetTextColor(wp as HDC, fg);
                SetBkColor(wp as HDC, bg);
                return brush(bg) as LRESULT;
            }
            _ => {}
        }
    }
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(window_proc), 0);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe fn draw_tree_selection(draw: &mut NMTVCUSTOMDRAW) -> LRESULT {
    let item = &draw.nmcd;
    let hwnd = item.hdr.hwndFrom;
    match item.dwDrawStage {
        CDDS_PREPAINT => {
            let target = crate::library_ui::active_drop_target(hwnd);
            (CDRF_NOTIFYITEMDRAW | if target != 0 { CDRF_NOTIFYPOSTPAINT } else { 0 }) as LRESULT
        }
        CDDS_POSTPAINT => {
            let target = crate::library_ui::active_drop_target(hwnd);
            if let Some(bounds) = crate::library_ui::drag::branch_bounds(hwnd, target) {
                FillRect(
                    item.hdc,
                    &RECT {
                        right: bounds.left + 3,
                        ..bounds
                    },
                    brush(MUTED),
                );
            }
            CDRF_DODEFAULT as LRESULT
        }
        CDDS_ITEMPREPAINT => {
            let selected = crate::library_ui::tree_item_selected(hwnd, item.dwItemSpec as isize)
                .unwrap_or_else(|| {
                    SendMessageW(hwnd, TVM_GETNEXTITEM, TVGN_CARET as usize, 0)
                        == item.dwItemSpec as isize
                });
            let targeted = crate::library_ui::active_drop_target(hwnd) == item.dwItemSpec as isize;
            draw.clrText = PAPER;
            draw.clrTextBk = if selected || targeted {
                SELECTED
            } else {
                CHROME
            };
            (CDRF_NEWFONT | CDRF_SKIPPOSTPAINT) as LRESULT
        }
        _ => CDRF_DODEFAULT as LRESULT,
    }
}

unsafe fn draw_button(draw: &NMCUSTOMDRAW) -> bool {
    let button = draw.hdr.hwndFrom;
    let style = GetWindowLongPtrW(button, GWL_STYLE) as i32;
    let kind = style & BS_TYPEMASK;
    let check_box = kind == BS_AUTOCHECKBOX && style & BS_PUSHLIKE == 0;
    if !check_box && !matches!(kind, BS_PUSHBUTTON | BS_DEFPUSHBUTTON | BS_AUTOCHECKBOX) {
        return false;
    }
    let mut rect = draw.rc;
    let dc = draw.hdc;
    let active = IsWindowEnabled(button) != 0;
    let state = SendMessageW(button, BM_GETSTATE, 0, 0) as u32;
    let checked = state & BST_CHECKED != 0;
    let pressed = state & BST_PUSHED != 0;
    let hot = draw.uItemState & CDIS_HOT != 0;
    let focused = draw.uItemState & CDIS_FOCUS != 0
        && SendMessageW(button, WM_QUERYUISTATE, 0, 0) & UISF_HIDEFOCUS as isize == 0;
    let neutral = !GetPropW(GetParent(button), NEUTRAL_BUTTONS).is_null();
    let primary = active && !neutral && !GetPropW(button, PRIMARY_BUTTON).is_null();
    let fg = if !active {
        DISABLED
    } else if primary {
        CHROME
    } else {
        PAPER
    };
    if check_box {
        FillRect(dc, &rect, brush(CANVAS));
        let size = (rect.bottom - rect.top - 2).clamp(8, 14);
        let top = (rect.top + rect.bottom - size) / 2;
        let mark = RECT {
            left: rect.left + 1,
            top,
            right: rect.left + size + 1,
            bottom: top + size,
        };
        FillRect(dc, &mark, brush(if checked { ACCENT } else { CHROME }));
        FrameRect(dc, &mark, brush(if focused || hot { ACCENT } else { LINE }));
        if checked {
            let middle = top + size / 2;
            let points = [
                POINT {
                    x: mark.left + 3,
                    y: middle,
                },
                POINT {
                    x: mark.left + size / 2 - 1,
                    y: middle + 2,
                },
                POINT {
                    x: mark.right - 3,
                    y: top + 4,
                },
            ];
            let pen = CreatePen(PS_SOLID, 2, CHROME);
            let old = SelectObject(dc, pen);
            Polyline(dc, points.as_ptr(), points.len() as i32);
            SelectObject(dc, old);
            DeleteObject(pen);
        }
        rect.left = mark.right + 7;
        if focused {
            row_focus(dc, &rect);
        }
    } else {
        let bg = if primary {
            if hot || pressed {
                ACCENT
            } else {
                PAPER
            }
        } else if !active {
            CANVAS
        } else if checked || pressed {
            SELECTED
        } else if hot {
            HOVER
        } else {
            SURFACE
        };
        let border = if focused && neutral {
            MUTED
        } else if focused || checked {
            ACCENT
        } else {
            LINE
        };
        FillRect(dc, &rect, brush(CANVAS));
        let old_brush = SelectObject(dc, brush(bg));
        let pen = CreatePen(PS_SOLID, 1, border);
        let old_pen = SelectObject(dc, pen);
        RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, 7, 7);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        DeleteObject(pen);
        rect.left += 4;
        rect.right -= 4;
    }
    if !GetPropW(button, TAILSCALE_BUTTON_ICON).is_null() {
        centered_tailscale_logo(dc, &rect, fg, if active { MUTED } else { DISABLED });
        return true;
    }
    let mut text = vec![0; GetWindowTextLengthW(button).max(0) as usize + 1];
    GetWindowTextW(button, text.as_mut_ptr(), text.len() as i32);
    let font = SendMessageW(button, WM_GETFONT, 0, 0) as HFONT;
    label(
        dc,
        font,
        &mut rect,
        &text,
        fg,
        if check_box { DT_LEFT } else { DT_CENTER },
    );
    true
}

unsafe fn draw_high_contrast_icon_button(draw: &NMCUSTOMDRAW) -> bool {
    let button = draw.hdr.hwndFrom;
    if GetPropW(button, TAILSCALE_BUTTON_ICON).is_null() {
        return false;
    }
    let mut bounds = draw.rc;
    let state = SendMessageW(button, BM_GETSTATE, 0, 0) as u32;
    let disabled = IsWindowEnabled(button) == 0;
    let mut style = DFCS_BUTTONPUSH;
    if disabled {
        style |= DFCS_INACTIVE;
    }
    if state & BST_PUSHED != 0 {
        style |= DFCS_PUSHED;
    }
    DrawFrameControl(draw.hdc, &mut bounds, DFC_BUTTON, style);
    let foreground = GetSysColor(if disabled {
        COLOR_GRAYTEXT
    } else {
        COLOR_BTNTEXT
    });
    centered_tailscale_logo(draw.hdc, &bounds, foreground, GetSysColor(COLOR_GRAYTEXT));
    if draw.uItemState & CDIS_FOCUS != 0
        && SendMessageW(button, WM_QUERYUISTATE, 0, 0) & UISF_HIDEFOCUS as isize == 0
    {
        InflateRect(&mut bounds, -3, -3);
        DrawFocusRect(draw.hdc, &bounds);
    }
    true
}

unsafe fn centered_tailscale_logo(dc: HDC, rect: &RECT, bright: COLORREF, muted: COLORREF) {
    draw_tailscale_logo(
        dc,
        (rect.left + rect.right - 13) / 2,
        (rect.top + rect.bottom - 13) / 2,
        bright,
        muted,
    );
}

pub(crate) unsafe fn draw_tailscale_logo(
    dc: HDC,
    left: i32,
    top: i32,
    bright: COLORREF,
    muted: COLORREF,
) {
    let filled = CreateSolidBrush(bright);
    let dimmed = CreateSolidBrush(muted);
    for row in 0..3 {
        for column in 0..3 {
            let x = left + column * 5;
            let y = top + row * 5;
            let brush = if row == 1 || (row == 2 && column == 1) {
                filled
            } else {
                dimmed
            };
            FillRect(
                dc,
                &RECT {
                    left: x + 1,
                    top: y,
                    right: x + 2,
                    bottom: y + 3,
                },
                brush,
            );
            FillRect(
                dc,
                &RECT {
                    left: x,
                    top: y + 1,
                    right: x + 3,
                    bottom: y + 2,
                },
                brush,
            );
        }
    }
    DeleteObject(filled);
    DeleteObject(dimmed);
}

pub(super) unsafe fn label(
    dc: HDC,
    font: HFONT,
    rect: &mut RECT,
    text: &[u16],
    fg: COLORREF,
    align: u32,
) {
    let old_font = SelectObject(dc, font);
    let old_color = SetTextColor(dc, fg);
    let old_mode = SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        text.as_ptr(),
        -1,
        rect,
        align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SetBkMode(dc, old_mode);
    SetTextColor(dc, old_color);
    SelectObject(dc, old_font);
}

unsafe extern "system" fn tab_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_RBUTTONUP {
        let mut point = POINT {
            x: lp as i16 as i32,
            y: (lp >> 16) as i16 as i32,
        };
        ClientToScreen(hwnd, &mut point);
        let hit = (point.x as u16 as LPARAM) | ((point.y as u16 as LPARAM) << 16);
        return SendMessageW(GetParent(hwnd), WM_CONTEXTMENU, hwnd as usize, hit);
    }
    if enabled() {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                draw_tabs(hwnd, dc);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_PRINTCLIENT => {
                draw_tabs(hwnd, wp as HDC);
                return 0;
            }
            _ => {}
        }
    }
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(tab_proc), 0);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe fn draw_tabs(hwnd: HWND, dc: HDC) {
    let mut band = RECT::default();
    GetClientRect(hwnd, &mut band);
    FillRect(dc, &band, brush(CHROME));
    band.top = band.bottom - 1;
    FillRect(dc, &band, brush(LINE));
    let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
    let current = SendMessageW(hwnd, TCM_GETCURSEL, 0, 0);
    let count = SendMessageW(hwnd, TCM_GETITEMCOUNT, 0, 0);
    for index in 0..count {
        let mut rect = RECT::default();
        if SendMessageW(
            hwnd,
            TCM_GETITEMRECT,
            index as usize,
            &mut rect as *mut _ as LPARAM,
        ) == 0
        {
            continue;
        }
        let active = index == current;
        rect.left += 2;
        rect.right -= 2;
        rect.top += 2;
        let fill = brush(if active { SURFACE } else { CHROME });
        let border = CreatePen(PS_SOLID, 1, LINE);
        let previous_pen = SelectObject(dc, border);
        let previous_brush = SelectObject(dc, fill);
        RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom + 6, 10, 10);
        SelectObject(dc, previous_brush);
        SelectObject(dc, previous_pen);
        DeleteObject(border);
        if active {
            let rule = RECT {
                left: rect.left + 7,
                right: rect.right - 7,
                top: rect.top,
                bottom: rect.top + 2,
            };
            FillRect(dc, &rule, brush(ACCENT));
        }
        let mut text = [0; 1024];
        let mut item = TCITEMW {
            mask: TCIF_TEXT,
            pszText: text.as_mut_ptr(),
            cchTextMax: text.len() as i32,
            ..Default::default()
        };
        SendMessageW(
            hwnd,
            TCM_GETITEMW,
            index as usize,
            &mut item as *mut _ as LPARAM,
        );
        let color = if active { ACCENT } else { MUTED };
        let x = rect.left + 13;
        let y = (rect.top + rect.bottom) / 2;
        let prompt = [
            POINT { x, y: y - 4 },
            POINT { x: x + 4, y },
            POINT { x, y: y + 4 },
        ];
        let pen = CreatePen(PS_SOLID, 1, color);
        let old = SelectObject(dc, pen);
        Polyline(dc, prompt.as_ptr(), prompt.len() as i32);
        MoveToEx(dc, x + 6, y + 4, null_mut());
        LineTo(dc, x + 11, y + 4);
        SelectObject(dc, old);
        DeleteObject(pen);
        rect.left += 34;
        rect.right -= 12;
        label(
            dc,
            font,
            &mut rect,
            &text,
            if active { PAPER } else { MUTED },
            DT_LEFT,
        );
    }
}

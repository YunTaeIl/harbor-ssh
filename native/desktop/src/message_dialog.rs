use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

use crate::library_ui::win;

const WIDTH: i32 = 312;
const PAD: i32 = 15;
const CONTENT: i32 = WIDTH - PAD * 2;
const FIRST_OPTION: i32 = 100;
const NO_PREFIX: u32 = 0x0080; // SS_NOPREFIX
const ELLIPSIS: u32 = 0x4000; // SS_ENDELLIPSIS

enum Actions<'a> {
    Acknowledge,
    Confirm,
    Choose(&'a [(&'a str, &'a str)]),
}

struct Message<'a> {
    title: &'a str,
    heading: &'a str,
    detail: &'a str,
    actions: Actions<'a>,
}

pub(super) unsafe fn notice(owner: HWND, title: &str, detail: &str) {
    show(
        owner,
        Message {
            title,
            heading: "",
            detail,
            actions: Actions::Acknowledge,
        },
    );
}

pub(super) unsafe fn confirm(owner: HWND, title: &str, heading: &str, detail: &str) -> bool {
    show(
        owner,
        Message {
            title,
            heading,
            detail,
            actions: Actions::Confirm,
        },
    ) == IDOK as isize
}

pub(super) unsafe fn choose(
    owner: HWND,
    title: &str,
    heading: &str,
    detail: &str,
    options: &[(&str, &str)],
) -> Option<usize> {
    let result = show(
        owner,
        Message {
            title,
            heading,
            detail,
            actions: Actions::Choose(options),
        },
    );
    usize::try_from(result - FIRST_OPTION as isize)
        .ok()
        .filter(|&index| index < options.len())
}

unsafe fn show(owner: HWND, message: Message<'_>) -> isize {
    win::modal(
        owner,
        WIDTH as i16,
        116,
        Some(procedure),
        std::ptr::from_ref(&message) as isize,
    )
}

unsafe fn text_size(hwnd: HWND, text: &str, font: HFONT) -> (i32, bool) {
    let mut width = RECT {
        right: CONTENT,
        bottom: 100,
        ..Default::default()
    };
    MapDialogRect(hwnd, &mut width);
    let max_width = width.right;
    let scale = width.bottom.max(1);
    let dc = GetDC(hwnd);
    let previous = SelectObject(dc, font);
    DrawTextW(
        dc,
        win::wide(text).as_ptr(),
        -1,
        &mut width,
        DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
    );
    SelectObject(dc, previous);
    ReleaseDC(hwnd, dc);
    (
        (width.bottom * 100 + scale - 1) / scale + 2,
        width.right > max_width,
    )
}

unsafe fn resize(hwnd: HWND, height: i32) {
    let mut size = RECT {
        bottom: height,
        ..Default::default()
    };
    MapDialogRect(hwnd, &mut size);
    let (mut outer, mut client) = (RECT::default(), RECT::default());
    GetWindowRect(hwnd, &mut outer);
    GetClientRect(hwnd, &mut client);
    let dy = size.bottom - client.bottom;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut top = outer.top - dy / 2;
    if GetMonitorInfoW(monitor, &mut info) != 0 {
        top = top
            .min(info.rcWork.bottom - (outer.bottom - outer.top + dy))
            .max(info.rcWork.top);
    }
    SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        outer.left,
        top,
        outer.right - outer.left,
        outer.bottom - outer.top + dy,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            let message = &*(lp as *const Message<'_>);
            SetPropW(hwnd, crate::theme::NEUTRAL_BUTTONS, 1usize as HANDLE);
            crate::theme::window(hwnd);
            win::set_text(hwnd, message.title);
            let mut y = 15;
            if !message.heading.is_empty() {
                let font = crate::fonts::preset_font(true);
                let (height, _) = text_size(hwnd, message.heading, font);
                let height = height.clamp(20, 46);
                let heading = win::item(
                    hwnd,
                    -1,
                    "static",
                    message.heading,
                    NO_PREFIX,
                    [PAD, y, CONTENT, height],
                );
                SendMessageW(heading, WM_SETFONT, font as usize, 1);
                y += height + 6;
            }
            if !message.detail.is_empty() {
                let (needed, wide) = text_size(hwnd, message.detail, crate::fonts::ui_font());
                let height = needed.clamp(if wide { 44 } else { 14 }, 107);
                if wide || needed > height {
                    win::item(
                        hwnd,
                        -1,
                        "edit",
                        &message.detail.replace("\r\n", "\n").replace('\n', "\r\n"),
                        WS_TABSTOP
                            | WS_VSCROLL
                            | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                        [PAD, y, CONTENT, height],
                    );
                } else {
                    win::item(
                        hwnd,
                        -1,
                        "static",
                        message.detail,
                        NO_PREFIX,
                        [PAD, y, CONTENT, height],
                    );
                }
                y += height + 12;
            }
            if let Actions::Choose(options) = &message.actions {
                for (index, (button, description)) in options.iter().enumerate() {
                    win::item(
                        hwnd,
                        FIRST_OPTION + index as i32,
                        "button",
                        button,
                        WS_TABSTOP,
                        [PAD, y, 84, 19],
                    );
                    win::item(
                        hwnd,
                        -1,
                        "static",
                        description,
                        NO_PREFIX | ELLIPSIS | 0x0200,
                        [PAD + 92, y, CONTENT - 92, 19],
                    );
                    y += 25;
                }
                y += 4;
            }
            let right = WIDTH - PAD;
            let (default_id, default_label, default_x) = match message.actions {
                Actions::Acknowledge => (IDOK, "확인", right - 68),
                Actions::Confirm => {
                    win::item(
                        hwnd,
                        IDOK,
                        "button",
                        "확인",
                        WS_TABSTOP,
                        [right - 144, y, 68, 20],
                    );
                    (IDCANCEL, "취소", right - 68)
                }
                Actions::Choose(_) => (IDCANCEL, "취소", right - 68),
            };
            let default = win::item(
                hwnd,
                default_id,
                "button",
                default_label,
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                [default_x, y, 68, 20],
            );
            resize(hwnd, y + 33);
            SendMessageW(hwnd, DM_SETDEFID, default_id as usize, 0);
            SendMessageW(hwnd, WM_NEXTDLGCTL, default as usize, 1);
            0
        }
        WM_COMMAND if wp >> 16 == BN_CLICKED as usize => {
            let id = wp as u16 as i32;
            if id == IDOK
                || id == IDCANCEL
                || (id >= FIRST_OPTION && lp != 0 && GetDlgItem(hwnd, id) as isize == lp)
            {
                EndDialog(hwnd, id as isize);
                return 1;
            }
            0
        }
        WM_CLOSE => {
            EndDialog(hwnd, IDCANCEL as isize);
            1
        }
        WM_NCDESTROY => {
            RemovePropW(hwnd, crate::theme::NEUTRAL_BUTTONS);
            0
        }
        _ => 0,
    }
}

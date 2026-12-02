use std::cell::Cell;
use std::ptr::null;

use windows_sys::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Controls::{Dialogs::*, DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_FOCUS},
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};

use crate::library_ui::win;
use crate::terminal_palette::{self as palette, Settings, BACKGROUND, COUNT, CURSOR, FOREGROUND};

const PREVIEW: i32 = 770;
const MODE: i32 = 771;
const RESET: i32 = 772;
const ROLE: i32 = 773;
const HEX: i32 = 774;
const CHOOSE: i32 = 775;
const IMPORT: i32 = 776;
const STATUS: i32 = 777;
const BRIGHT_BOLD: i32 = 778;
const SWATCH: i32 = 790;
const CENTER: u32 = 0x0200;

const NAMES: [&str; 8] = [
    "검정", "빨강", "초록", "노랑", "파랑", "자홍", "청록", "흰색",
];
const BASIC: [&str; 3] = ["기본 글자", "배경", "커서"];

struct Dialog {
    draft: Cell<Settings>,
    selected: Cell<usize>,
    updating_hex: Cell<bool>,
    fonts: crate::fonts::Fonts,
}

fn role(index: usize) -> String {
    match index {
        0..=7 => NAMES[index].into(),
        8..=15 => format!("밝은 {}", NAMES[index - 8]),
        _ => BASIC[index - FOREGROUND].into(),
    }
}

unsafe fn status(hwnd: HWND, message: &str) {
    win::set_text(GetDlgItem(hwnd, STATUS), message);
}

unsafe fn repaint(hwnd: HWND, ids: impl IntoIterator<Item = i32>) {
    for id in ids {
        let control = GetDlgItem(hwnd, id);
        if !control.is_null() {
            InvalidateRect(control, null(), 0);
        }
    }
}

unsafe fn allow_save(hwnd: HWND, enabled: bool) {
    let button = GetDlgItem(hwnd, IDOK);
    EnableWindow(button, i32::from(enabled));
    if enabled {
        SendMessageW(button, BM_SETSTYLE, BS_DEFPUSHBUTTON as usize, 1);
    }
    InvalidateRect(button, null(), 0);
}

unsafe fn refresh(hwnd: HWND, state: &Dialog) {
    let index = state.selected.get();
    let draft = state.draft.get();
    win::set_text(GetDlgItem(hwnd, ROLE), &role(index));
    state.updating_hex.set(true);
    win::set_text(GetDlgItem(hwnd, HEX), &palette::hex(draft.colors()[index]));
    state.updating_hex.set(false);
    allow_save(hwnd, true);
    SendMessageW(
        GetDlgItem(hwnd, BRIGHT_BOLD),
        BM_SETCHECK,
        usize::from(draft.bright_bold()),
        0,
    );
    repaint(hwnd, (SWATCH..SWATCH + COUNT as i32).chain([PREVIEW]));
}

unsafe fn set_color(hwnd: HWND, state: &Dialog, color: COLORREF) {
    let mut draft = state.draft.get();
    let mut colors = draft.colors();
    let index = state.selected.get();
    colors[index] = color;
    draft.replace(colors);
    state.draft.set(draft);
    repaint(hwnd, [PREVIEW, SWATCH + index as i32]);
}

unsafe fn init(hwnd: HWND, state: &Dialog) {
    crate::theme::window(hwnd);
    win::set_text(hwnd, "터미널 색상");
    let item =
        |id, class: &str, label: &str, style, rect| win::item(hwnd, id, class, label, style, rect);
    item(-1, "static", "테마", CENTER, [12, 11, 47, 18]);
    let mode = item(
        MODE,
        "combobox",
        "",
        WS_TABSTOP | CBS_DROPDOWNLIST as u32,
        [59, 11, 105, 100],
    );
    for name in ["다크", "라이트"] {
        SendMessageW(mode, CB_ADDSTRING, 0, win::wide(name).as_ptr() as isize);
    }
    SendMessageW(mode, CB_SETCURSEL, usize::from(state.draft.get().light), 0);
    item(
        RESET,
        "button",
        "기본값 복원",
        WS_TABSTOP,
        [271, 11, 71, 18],
    );
    item(
        PREVIEW,
        "button",
        "",
        WS_DISABLED | BS_OWNERDRAW as u32,
        [12, 38, 330, 57],
    );

    item(-1, "static", "기본 색상", CENTER, [12, 102, 83, 16]);
    for (index, name) in BASIC.into_iter().enumerate() {
        item(
            SWATCH + FOREGROUND as i32 + index as i32,
            "button",
            name,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            [12 + 112 * index as i32, 120, 106, 20],
        );
    }
    item(-1, "static", "ANSI 색상", CENTER, [12, 148, 75, 16]);
    item(-1, "static", "기본", CENTER, [12, 181, 32, 17]);
    item(-1, "static", "밝게", CENTER, [12, 202, 32, 17]);
    for (index, name) in NAMES.into_iter().enumerate() {
        let x = 48 + 37 * index as i32;
        item(-1, "static", name, CENTER | 1, [x, 164, 34, 16]);
        for (offset, y) in [(0, 181), (8, 202)] {
            let index = index + offset;
            item(
                SWATCH + index as i32,
                "button",
                &role(index),
                WS_TABSTOP | BS_OWNERDRAW as u32,
                [x, y, 34, 17],
            );
        }
    }
    item(ROLE, "static", "", CENTER, [12, 229, 65, 19]);
    let hex = item(
        HEX,
        "edit",
        "",
        WS_TABSTOP | ES_AUTOHSCROLL as u32,
        [80, 229, 63, 19],
    );
    SendMessageW(hex, EM_SETLIMITTEXT, 7, 0);
    item(CHOOSE, "button", "색 선택…", WS_TABSTOP, [149, 229, 60, 19]);
    item(
        BRIGHT_BOLD,
        "button",
        "굵은 ANSI 글자는 밝은 색으로",
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        [217, 229, 125, 19],
    );
    item(STATUS, "static", "", CENTER | 0x80, [12, 253, 330, 17]);

    item(
        IMPORT,
        "button",
        "MobaXterm 가져오기…",
        WS_TABSTOP,
        [12, 277, 120, 20],
    );
    item(IDCANCEL, "button", "취소", WS_TABSTOP, [220, 277, 58, 20]);
    item(
        IDOK,
        "button",
        "저장",
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        [284, 277, 58, 20],
    );
    SendMessageW(hwnd, DM_SETDEFID, IDOK as usize, 0);
    refresh(hwnd, state);
    SetFocus(mode);
    allow_save(hwnd, true);
}

unsafe fn fill(dc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, rect, brush);
    DeleteObject(brush);
}

unsafe fn preview(draw: &DRAWITEMSTRUCT, state: &Dialog) {
    let draft = state.draft.get();
    let colors = draft.colors();
    let bold_blue = if draft.bright_bold() { 12 } else { 4 };
    let bg = colors[BACKGROUND];
    fill(draw.hDC, &draw.rcItem, bg);
    let font = SelectObject(draw.hDC, state.fonts.normal());
    let previous = SetBkMode(draw.hDC, TRANSPARENT as i32);
    let mut contrast = crate::terminal_contrast::Colors::default();
    let original = SetTextColor(draw.hDC, colors[FOREGROUND]);
    let bounds = draw.rcItem;
    let mut metric = TEXTMETRICW::default();
    GetTextMetricsW(draw.hDC, &mut metric);
    let pitch = (metric.tmHeight + metric.tmExternalLeading + 3).max(1);
    for (row, segments) in [
        [
            (2, "user@server"),
            (FOREGROUND, ":"),
            (4, "~/projects"),
            (FOREGROUND, "$ ls"),
        ],
        [
            (FOREGROUND, "README.md   "),
            (4, "Downloads/   "),
            (bold_blue, "src/   "),
            (1, "archive.zip"),
        ],
        [
            (2, "user@server"),
            (FOREGROUND, ":"),
            (4, "~/projects"),
            (FOREGROUND, "$ "),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        let mut x = bounds.left + 15;
        let y = bounds.top + 12 + row as i32 * pitch;
        for (index, sample) in segments {
            let color = if crate::terminal_contrast::enabled() {
                contrast.foreground(colors[index], bg, sample)
            } else {
                colors[index]
            };
            let wide = win::wide(sample);
            let length = (wide.len() - 1) as i32;
            SetTextColor(draw.hDC, color);
            TextOutW(draw.hDC, x, y, wide.as_ptr(), length);
            let mut size = windows_sys::Win32::Foundation::SIZE::default();
            GetTextExtentPoint32W(draw.hDC, wide.as_ptr(), length, &mut size);
            x += size.cx;
        }
        if row == 2 {
            let cursor = RECT {
                left: x,
                right: x + metric.tmAveCharWidth,
                top: y,
                bottom: y + metric.tmHeight,
            };
            fill(draw.hDC, &cursor, colors[CURSOR]);
        }
    }
    SetTextColor(draw.hDC, original);
    SetBkMode(draw.hDC, previous);
    SelectObject(draw.hDC, font);
}

unsafe fn swatch(draw: &DRAWITEMSTRUCT, state: &Dialog, index: usize) {
    let mut rect = draw.rcItem;
    let selected = state.selected.get() == index;
    let fg = crate::theme::row_background(draw.hDC, &rect, selected);
    if index >= FOREGROUND {
        let square = RECT {
            left: rect.left + 8,
            right: rect.left + 28,
            top: rect.top + 8,
            bottom: rect.bottom - 8,
        };
        fill(draw.hDC, &square, state.draft.get().colors()[index]);
        rect.left += 36;
        let font = SelectObject(draw.hDC, crate::fonts::ui_font());
        let color = SetTextColor(draw.hDC, fg);
        let mode = SetBkMode(draw.hDC, TRANSPARENT as i32);
        DrawTextW(
            draw.hDC,
            win::wide(BASIC[index - FOREGROUND]).as_ptr(),
            -1,
            &mut rect,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        SetBkMode(draw.hDC, mode);
        SetTextColor(draw.hDC, color);
        SelectObject(draw.hDC, font);
    } else {
        rect.left += 4;
        rect.right -= 4;
        rect.top += 4;
        rect.bottom -= 4;
        fill(draw.hDC, &rect, state.draft.get().colors()[index]);
    }
    if selected || draw.itemState & ODS_FOCUS != 0 {
        crate::theme::row_focus(draw.hDC, &draw.rcItem);
    } else {
        FrameRect(
            draw.hDC,
            &draw.rcItem,
            if crate::theme::enabled() {
                crate::theme::brush(crate::theme::LINE)
            } else {
                GetSysColorBrush(COLOR_3DSHADOW)
            },
        );
    }
}

unsafe fn choose(hwnd: HWND, state: &Dialog) {
    let mut custom = [0xffffff; 16];
    let mut dialog = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd,
        rgbResult: state.draft.get().colors()[state.selected.get()],
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        ..Default::default()
    };
    if ChooseColorW(&mut dialog) != 0 {
        set_color(hwnd, state, dialog.rgbResult);
        status(hwnd, "");
        refresh(hwnd, state);
    }
}

unsafe fn import(hwnd: HWND, state: &Dialog) {
    let Some(file) = win::pick_file(
        hwnd,
        "MobaXterm 색상 가져오기",
        "MobaXterm 색상\0*.mxtcolors;*.ini;*.txt\0모든 파일\0*.*\0",
    ) else {
        return;
    };
    let mut draft = state.draft.get();
    match palette::read_moba(&file, &mut draft) {
        Ok(count) => {
            state.draft.set(draft);
            refresh(hwnd, state);
            status(
                hwnd,
                &format!("색상 {count}개를 가져왔습니다. 저장하면 적용됩니다."),
            );
        }
        Err(reason) => status(hwnd, &reason),
    }
}

unsafe extern "system" fn dialog(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
        init(hwnd, &*(lp as *const Dialog));
        return 0;
    }
    let Some(state) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Dialog).as_ref() else {
        return 0;
    };
    match message {
        WM_DRAWITEM if lp != 0 => {
            let draw = &*(lp as *const DRAWITEMSTRUCT);
            let id = wp as i32;
            if id == PREVIEW {
                preview(draw, state);
            } else if (SWATCH..SWATCH + COUNT as i32).contains(&id) {
                swatch(draw, state, (id - SWATCH) as usize);
            } else {
                return 0;
            }
        }
        WM_COMMAND => {
            let id = wp as u16 as i32;
            let code = (wp >> 16) as u32;
            match id {
                IDCANCEL => {
                    EndDialog(hwnd, 0);
                }
                IDOK => {
                    if palette::parse_hex(&win::text(GetDlgItem(hwnd, HEX))).is_some() {
                        match palette::save(state.draft.get()) {
                            Ok(()) => {
                                EndDialog(hwnd, 1);
                            }
                            Err(reason) => status(hwnd, &reason),
                        }
                    }
                }
                MODE if code == CBN_SELCHANGE => {
                    let mut draft = state.draft.get();
                    draft.light = SendMessageW(GetDlgItem(hwnd, MODE), CB_GETCURSEL, 0, 0) == 1;
                    state.draft.set(draft);
                    status(hwnd, "");
                    refresh(hwnd, state);
                }
                HEX if code == EN_CHANGE && !state.updating_hex.get() => {
                    let color = palette::parse_hex(&win::text(GetDlgItem(hwnd, HEX)));
                    allow_save(hwnd, color.is_some());
                    if let Some(color) = color {
                        set_color(hwnd, state, color);
                        status(hwnd, "");
                    } else {
                        status(hwnd, "#RRGGBB 형식으로 입력하세요.");
                    }
                }
                RESET => {
                    let mut draft = state.draft.get();
                    draft.reset();
                    state.draft.set(draft);
                    status(hwnd, "");
                    refresh(hwnd, state);
                }
                CHOOSE => choose(hwnd, state),
                IMPORT => import(hwnd, state),
                BRIGHT_BOLD => {
                    let checked =
                        SendMessageW(GetDlgItem(hwnd, BRIGHT_BOLD), BM_GETCHECK, 0, 0) != 0;
                    let mut draft = state.draft.get();
                    draft.set_bright_bold(checked);
                    state.draft.set(draft);
                    repaint(hwnd, [PREVIEW]);
                }
                id if (SWATCH..SWATCH + COUNT as i32).contains(&id) => {
                    state.selected.set((id - SWATCH) as usize);
                    status(hwnd, "");
                    refresh(hwnd, state);
                }
                _ => return 0,
            }
        }
        WM_CLOSE => {
            EndDialog(hwnd, 0);
        }
        _ => return 0,
    }
    1
}

pub(super) unsafe fn show(owner: HWND) {
    let state = Dialog {
        draft: Cell::new(palette::current()),
        selected: Cell::new(4),
        updating_hex: Cell::new(false),
        fonts: crate::fonts::Fonts::new(),
    };
    if win::modal(owner, 354, 310, Some(dialog), &state as *const _ as LPARAM) == 1 {
        crate::redraw_terminal_colors();
    }
}

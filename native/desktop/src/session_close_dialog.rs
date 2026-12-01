use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::*,
};

use crate::library_ui::win;

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            crate::theme::window(hwnd);
            win::set_text(hwnd, "SSH 세션 종료 확인");
            let heading = win::item(
                hwnd,
                -1,
                "static",
                "SSH 연결을 종료할까요?",
                0x0200,
                [15, 12, 223, 22],
            );
            SendMessageW(
                heading,
                WM_SETFONT,
                crate::fonts::preset_font(true) as usize,
                1,
            );
            win::item(
                hwnd,
                -1,
                "static",
                &format!("연결된 SSH 세션 {lp}개가 종료됩니다."),
                0x0200,
                [15, 38, 223, 18],
            );
            let cancel = win::item(
                hwnd,
                IDCANCEL,
                "button",
                "취소",
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                [105, 72, 62, 19],
            );
            let close = win::item(hwnd, IDOK, "button", "종료", WS_TABSTOP, [176, 72, 62, 19]);
            SendMessageW(hwnd, DM_SETDEFID, IDCANCEL as usize, 0);
            SendMessageW(hwnd, WM_NEXTDLGCTL, cancel as usize, 1);
            SendMessageW(close, BM_SETSTYLE, BS_PUSHBUTTON as usize, 1);
            SendMessageW(cancel, BM_SETSTYLE, BS_DEFPUSHBUTTON as usize, 1);
            0
        }
        WM_COMMAND if wp as u16 as i32 == IDOK => {
            EndDialog(hwnd, 1);
            1
        }
        WM_CLOSE | WM_COMMAND if msg == WM_CLOSE || wp as u16 as i32 == IDCANCEL => {
            EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}

pub(super) unsafe fn confirm(owner: HWND, count: usize) -> bool {
    win::modal(owner, 254, 104, Some(dialog), count as LPARAM) == 1
}

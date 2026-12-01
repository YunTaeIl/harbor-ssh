use std::ptr::{null, null_mut};

use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::workspace_model::Mode;
use super::{
    wide, LAYOUT_COLUMNS, LAYOUT_FOUR, LAYOUT_ONE, LAYOUT_ROWS, PANE_STATUS_DETAIL, TAB_DETACH,
    TAB_DOCK, TAB_MOVE_TO,
};

pub const CMD_LIBRARY: u16 = 4401;
pub const CMD_NEW: u16 = 4402;
pub const CMD_LAYOUT: u16 = 4403;
pub const CMD_MOVE: u16 = 4404;
pub const CMD_RECONNECT: u16 = 4405;
pub const CMD_SERVICES: u16 = 4406;
pub const CMD_BROADCAST: u16 = 4407;
pub const CMD_PRESETS: u16 = 4408;
pub const CMD_CLOSE_TAB: u16 = 4409;
pub const CMD_SIDEBAR: u16 = 4420;

const IDC_TAB: usize = 5000;
const SS_NOTIFY: u32 = 0x100;
const SS_LEFTNOWORDWRAP: u32 = 0x0c;
pub const STATUS_HEIGHT: i32 = 23;
const LABELS: [(&str, u16); 10] = [
    ("세션 목록", CMD_LIBRARY),
    ("새 창", CMD_NEW),
    ("분할", CMD_LAYOUT),
    ("탭 이동", CMD_MOVE),
    ("다시 연결", CMD_RECONNECT),
    ("파일·모니터", CMD_SERVICES),
    ("동시 명령", CMD_BROADCAST),
    ("프리셋", CMD_PRESETS),
    ("탭 닫기", CMD_CLOSE_TAB),
    ("사이드바", CMD_SIDEBAR),
];

#[derive(Clone, Copy)]
pub struct Chrome {
    pub tab: HWND,
    pub status: HWND,
    buttons: [HWND; LABELS.len()],
}

pub unsafe fn init() -> Result<(), String> {
    let config = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_TAB_CLASSES,
    };
    if InitCommonControlsEx(&config) == 0 {
        return Err("탭 컨트롤을 초기화할 수 없습니다.".into());
    }
    Ok(())
}

impl Chrome {
    pub unsafe fn create(parent: HWND) -> Result<Self, String> {
        let instance = GetModuleHandleW(null());
        let font = crate::fonts::ui_font();
        let mut buttons = [null_mut(); LABELS.len()];
        for (slot, (label, id)) in buttons.iter_mut().zip(LABELS) {
            let style = if id == CMD_SIDEBAR {
                BS_PUSHLIKE | BS_AUTOCHECKBOX
            } else {
                BS_PUSHBUTTON
            };
            let button = CreateWindowExW(
                0,
                w!("BUTTON"),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | style as u32,
                0,
                0,
                0,
                0,
                parent,
                id as usize as HMENU,
                instance,
                null(),
            );
            if button.is_null() {
                return Err(format!("'{label}' 버튼을 만들 수 없습니다."));
            }
            SendMessageW(button, WM_SETFONT, font as usize, 1);
            *slot = button;
        }
        let tab = CreateWindowExW(
            0,
            w!("SysTabControl32"),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_CLIPSIBLINGS | TCS_HOTTRACK | TCS_TOOLTIPS,
            0,
            0,
            0,
            0,
            parent,
            IDC_TAB as HMENU,
            instance,
            null(),
        );
        if tab.is_null() {
            return Err("탭 표시줄을 만들 수 없습니다.".into());
        }
        SendMessageW(tab, WM_SETFONT, font as usize, 1);
        let status = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_CHILD | SS_NOTIFY | SS_LEFTNOWORDWRAP,
            0,
            0,
            0,
            0,
            parent,
            PANE_STATUS_DETAIL as usize as HMENU,
            instance,
            null(),
        );
        if status.is_null() {
            return Err("연결 상태 표시줄을 만들 수 없습니다.".into());
        }
        SendMessageW(status, WM_SETFONT, font as usize, 1);
        Ok(Self {
            tab,
            status,
            buttons,
        })
    }

    pub unsafe fn layout(self, width: i32) {
        let available = (width - 8 - 4 * (LABELS.len() as i32 - 1)).max(0);
        let width_per_button = available / LABELS.len() as i32;
        for (index, button) in self.buttons.into_iter().enumerate() {
            let x = 4 + index as i32 * (width_per_button + 4);
            SetWindowPos(
                button,
                null_mut(),
                x,
                4,
                width_per_button,
                28,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        SetWindowPos(
            self.tab,
            null_mut(),
            4,
            38,
            (width - 8).max(0),
            29,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    pub unsafe fn set_tabs(self, titles: &[String], active: Option<usize>) {
        SendMessageW(self.tab, TCM_DELETEALLITEMS, 0, 0);
        for (index, title) in titles.iter().enumerate() {
            let mut text = wide(title);
            let mut item = TCITEMW {
                mask: TCIF_TEXT,
                pszText: text.as_mut_ptr(),
                ..Default::default()
            };
            SendMessageW(
                self.tab,
                TCM_INSERTITEMW,
                index,
                &mut item as *mut _ as LPARAM,
            );
        }
        self.select(active);
    }

    pub unsafe fn select(self, index: Option<usize>) {
        SendMessageW(self.tab, TCM_SETCURSEL, index.unwrap_or(usize::MAX), 0);
    }

    pub unsafe fn selection(self) -> Option<usize> {
        usize::try_from(SendMessageW(self.tab, TCM_GETCURSEL, 0, 0)).ok()
    }

    pub unsafe fn hit_tab(self, x: i32, y: i32) -> Option<usize> {
        let mut target = TCHITTESTINFO::default();
        target.pt.x = x;
        target.pt.y = y;
        usize::try_from(SendMessageW(
            self.tab,
            TCM_HITTEST,
            0,
            &mut target as *mut _ as LPARAM,
        ))
        .ok()
    }

    pub unsafe fn tab_bounds(self, index: usize) -> Option<RECT> {
        let mut rect = RECT::default();
        (SendMessageW(
            self.tab,
            TCM_GETITEMRECT,
            index,
            &mut rect as *mut _ as LPARAM,
        ) != 0)
            .then_some(rect)
    }

    pub unsafe fn availability(self, has_active: bool) {
        for index in [3, 4, 5, 8] {
            EnableWindow(self.buttons[index], i32::from(has_active));
        }
    }

    pub unsafe fn sidebar(self, enabled: bool, open: bool) {
        let button = self.buttons[LABELS.len() - 1];
        EnableWindow(button, i32::from(enabled));
        SendMessageW(button, BM_SETCHECK, usize::from(open), 0);
    }

    pub unsafe fn choose_layout(self, parent: HWND, active: Mode) -> Option<u16> {
        let entries = [
            ("단일", LAYOUT_ONE, Mode::One),
            ("좌우", LAYOUT_COLUMNS, Mode::Columns),
            ("상하", LAYOUT_ROWS, Mode::Rows),
            ("4분할", LAYOUT_FOUR, Mode::Four),
        ];
        let items = entries
            .map(|(label, id, mode)| (label, id, if mode == active { MF_CHECKED } else { 0 }));
        popup(parent, self.buttons[2], &items)
    }

    pub unsafe fn choose_move(self, parent: HWND, main: bool, destinations: bool) -> Option<u16> {
        let entries = [
            ("새 창으로\tCtrl+Shift+D", TAB_DETACH, 0),
            (
                "본창으로\tCtrl+Shift+M",
                TAB_DOCK,
                if main { MF_GRAYED } else { 0 },
            ),
            (
                "다른 창 선택…",
                TAB_MOVE_TO,
                if destinations { 0 } else { MF_GRAYED },
            ),
        ];
        popup(parent, self.buttons[3], &entries)
    }
}

unsafe fn popup(parent: HWND, button: HWND, entries: &[(&str, u16, u32)]) -> Option<u16> {
    let mut rect = RECT::default();
    if GetWindowRect(button, &mut rect) == 0 {
        return None;
    }
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return None;
    }
    for (label, id, flags) in entries {
        AppendMenuW(menu, MF_STRING | *flags, *id as usize, wide(label).as_ptr());
    }
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
        rect.left,
        rect.bottom,
        0,
        parent,
        null(),
    );
    DestroyMenu(menu);
    (command > 0).then_some(command as u16)
}

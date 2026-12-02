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

pub const CMD_NEW: u16 = 4402;
pub const CMD_LAYOUT: u16 = 4403;
pub const CMD_MOVE: u16 = 4404;
pub const CMD_RECONNECT: u16 = 4405;
pub const CMD_SERVICES: u16 = 4406;
pub const CMD_BROADCAST: u16 = 4407;
pub const CMD_PRESETS: u16 = 4408;
pub const CMD_CLOSE_TAB: u16 = 4409;
pub const CMD_LOCAL: u16 = 4431;
pub const CMD_POWERSHELL: u16 = 4432;
pub const CMD_SIDE_SESSIONS: u16 = 4433;
pub const CMD_SIDE_SFTP: u16 = 4434;
pub const CMD_TERMINAL_CONTRAST: u16 = 4435;
pub const CMD_TERMINAL_COLORS: u16 = 4436;
pub const CMD_SIDE_RECENT: u16 = 4437;
pub const RAIL_WIDTH: i32 = 61;

const IDC_TAB: usize = 5000;
const SS_NOTIFY: u32 = 0x100;
const SS_LEFTNOWORDWRAP: u32 = 0x0c;
pub const STATUS_HEIGHT: i32 = 23;
const LABELS: [(&str, u16); 10] = [
    ("PowerShell", CMD_POWERSHELL),
    ("새 창", CMD_NEW),
    ("분할", CMD_LAYOUT),
    ("탭 이동", CMD_MOVE),
    ("다시 연결", CMD_RECONNECT),
    ("동시 명령", CMD_BROADCAST),
    ("프리셋", CMD_PRESETS),
    ("탭 닫기", CMD_CLOSE_TAB),
    ("고대비", CMD_TERMINAL_CONTRAST),
    ("색상 설정", CMD_TERMINAL_COLORS),
];

#[derive(Clone, Copy)]
pub struct Chrome {
    pub tab: HWND,
    pub status: HWND,
    pub metrics: HWND,
    buttons: [HWND; LABELS.len()],
    local_tab: HWND,
    rail: [HWND; 3],
    pub sftp_hint: HWND,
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
            let style = if matches!(id, CMD_POWERSHELL | CMD_TERMINAL_CONTRAST) {
                BS_AUTOCHECKBOX
            } else if id == CMD_BROADCAST {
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
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_CLIPSIBLINGS
                | WS_CLIPCHILDREN
                | TCS_HOTTRACK
                | TCS_FIXEDWIDTH
                | TCS_TOOLTIPS,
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
        SendMessageW(
            tab,
            WM_SETFONT,
            crate::fonts::library_font(false) as usize,
            1,
        );
        SendMessageW(tab, TCM_SETITEMSIZE, 0, (40 << 16) | 174);
        crate::theme::tabs(tab);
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
        let metrics = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            WS_CHILD,
            0,
            0,
            0,
            0,
            parent,
            null_mut(),
            instance,
            null(),
        );
        if metrics.is_null() {
            return Err("서버 상태 표시줄을 만들 수 없습니다.".into());
        }
        SendMessageW(metrics, WM_SETFONT, font as usize, 1);
        crate::metrics_view::attach(metrics);
        let tab_button = |label, id| {
            crate::library_ui::win::control(
                parent,
                i32::from(id),
                "BUTTON",
                label,
                WS_TABSTOP | (BS_PUSHLIKE | BS_AUTOCHECKBOX) as u32,
                0,
            )
        };
        let local_tab = tab_button("로컬 터미널", CMD_LOCAL);
        let rail = [
            ("세션", CMD_SIDE_SESSIONS),
            ("SFTP", CMD_SIDE_SFTP),
            ("최근", CMD_SIDE_RECENT),
        ]
        .map(|(label, id)| tab_button(label, id));
        let sftp_hint = crate::library_ui::win::control(parent, 0, "STATIC", "", 0, 0);
        if local_tab.is_null() || rail.contains(&null_mut()) || sftp_hint.is_null() {
            return Err("세로 탭을 만들 수 없습니다.".into());
        }
        Ok(Self {
            tab,
            status,
            metrics,
            buttons,
            local_tab,
            rail,
            sftp_hint,
        })
    }

    pub unsafe fn layout(self, width: i32) {
        let available = (width - 8 - 4 * (LABELS.len() as i32 - 1)).max(0);
        let fixed = 102;
        let width_per_button = (available - fixed).max(0) / (LABELS.len() as i32 - 1);
        let mut x = 4;
        for (index, button) in self.buttons.into_iter().enumerate() {
            let button_width = if LABELS[index].1 == CMD_POWERSHELL {
                fixed
            } else {
                width_per_button
            };
            SetWindowPos(
                button,
                null_mut(),
                x,
                4,
                button_width,
                28,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            x += button_width + 4;
        }
        SetWindowPos(
            self.local_tab,
            null_mut(),
            4,
            41,
            125,
            40,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        SetWindowPos(
            self.tab,
            null_mut(),
            134,
            38,
            (width - 138).max(0),
            46,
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
        for id in [CMD_MOVE, CMD_RECONNECT, CMD_CLOSE_TAB] {
            EnableWindow(self.button(id), i32::from(has_active));
        }
    }

    fn button(self, id: u16) -> HWND {
        self.buttons[LABELS
            .iter()
            .position(|(_, command)| *command == id)
            .unwrap()]
    }

    pub unsafe fn shell(self, powershell: bool, active: bool) {
        SendMessageW(
            self.button(CMD_POWERSHELL),
            BM_SETCHECK,
            usize::from(powershell),
            0,
        );
        SendMessageW(self.local_tab, BM_SETCHECK, usize::from(active), 0);
    }

    pub(super) unsafe fn side_navigation(self, visible: bool, active: Option<super::SidePage>) {
        for (index, (button, page)) in self
            .rail
            .into_iter()
            .zip([
                super::SidePage::Sessions,
                super::SidePage::Sftp,
                super::SidePage::Recent,
            ])
            .enumerate()
        {
            ShowWindow(button, if visible { SW_SHOWNA } else { SW_HIDE });
            SendMessageW(button, BM_SETCHECK, usize::from(active == Some(page)), 0);
            SetWindowPos(
                button,
                null_mut(),
                5,
                super::TOP_HEIGHT + 8 + index as i32 * 43,
                RAIL_WIDTH - 10,
                36,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub unsafe fn terminal_contrast(self, enabled: bool) {
        SendMessageW(
            self.button(CMD_TERMINAL_CONTRAST),
            BM_SETCHECK,
            usize::from(enabled),
            0,
        );
    }

    pub unsafe fn broadcast(self, available: bool, active: bool) {
        let button = self.button(CMD_BROADCAST);
        EnableWindow(button, i32::from(available));
        SendMessageW(button, BM_SETCHECK, usize::from(active), 0);
        EnableWindow(self.button(CMD_LAYOUT), i32::from(!active));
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

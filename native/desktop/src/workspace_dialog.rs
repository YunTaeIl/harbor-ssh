use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use windows_sys::core::w;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    DrawTextW, FillRect, GetMonitorInfoW, GetSysColorBrush, MonitorFromWindow, SelectObject,
    SetBkMode, SetTextColor, COLOR_3DSHADOW, COLOR_BTNFACE, DT_END_ELLIPSIS, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HBRUSH, MONITORINFO, MONITOR_DEFAULTTONEAREST, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_FOCUS, ODS_SELECTED};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::wide;

pub const COMMAND: u16 = 4310;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Quick,
    Presets,
    Move,
}

pub struct Entry {
    pub id: usize,
    pub label: String,
    pub description: String,
}

pub enum Action {
    Quick(usize),
    RestorePreset(usize),
    SavePreset,
    EditPreset(usize),
    Shortcut(usize),
    Move(usize),
    DeletePreset(usize),
}

struct Dialog {
    hwnd: HWND,
    owner: HWND,
    kind: Kind,
    entries: Vec<Entry>,
}

thread_local! {
    static DIALOG: RefCell<Option<Rc<Dialog>>> = const { RefCell::new(None) };
    static MAILBOX: RefCell<Option<(HWND, Action)>> = const { RefCell::new(None) };
}

const EDIT_ID: i32 = 5201;
const LIST_ID: i32 = 5202;
const PRIMARY_ID: i32 = 5203;
const SAVE_ID: i32 = 5204;
const DELETE_ID: i32 = 5205;
const CANCEL_ID: i32 = 5206;
const SHORTCUT_ID: i32 = 5207;
const EDIT_PRESET_ID: i32 = 5208;

fn current(hwnd: HWND) -> Option<Rc<Dialog>> {
    DIALOG.with(|state| {
        state
            .borrow()
            .as_ref()
            .filter(|dlg| dlg.hwnd == hwnd)
            .cloned()
    })
}

unsafe fn control(
    parent: HWND,
    class: *const u16,
    text: &str,
    style: u32,
    exstyle: u32,
    id: i32,
    [x, y, width, height]: [i32; 4],
) -> Result<HWND, String> {
    let hwnd = CreateWindowExW(
        exstyle,
        class,
        wide(text).as_ptr(),
        style | WS_CHILD | WS_VISIBLE,
        x,
        y,
        width,
        height,
        parent,
        id as usize as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    if hwnd.is_null() {
        return Err(format!(
            "대화상자 컨트롤을 만들 수 없습니다. Windows 오류 {}",
            GetLastError()
        ));
    }
    crate::theme::register_button_style(hwnd, style);
    SendMessageW(hwnd, WM_SETFONT, crate::fonts::ui_font() as WPARAM, 1);
    if exstyle & WS_EX_CLIENTEDGE != 0 {
        crate::theme::field(hwnd);
    }
    if id == EDIT_ID {
        crate::theme::center_edit(hwnd);
    }
    Ok(hwnd)
}

unsafe fn refresh_list(hwnd: HWND, kind: Kind, entries: &[Entry], filter: &str) {
    let list = GetDlgItem(hwnd, LIST_ID);
    if list.is_null() {
        return;
    }
    let query = filter.trim().to_lowercase();
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for entry in entries
        .iter()
        .filter(|entry| query.is_empty() || entry.label.to_lowercase().contains(&query))
    {
        let label = wide(&entry.label);
        let index = SendMessageW(list, LB_ADDSTRING, 0, label.as_ptr() as LPARAM);
        if index >= 0 {
            SendMessageW(list, LB_SETITEMDATA, index as WPARAM, entry.id as LPARAM);
        }
    }
    let nonempty = SendMessageW(list, LB_GETCOUNT, 0, 0) > 0;
    EnableWindow(GetDlgItem(hwnd, PRIMARY_ID), i32::from(nonempty));
    if kind == Kind::Presets {
        for id in [DELETE_ID, SHORTCUT_ID, EDIT_PRESET_ID] {
            EnableWindow(GetDlgItem(hwnd, id), i32::from(nonempty));
        }
    }
    if nonempty {
        SendMessageW(list, LB_SETCURSEL, 0, 0);
    }
}

unsafe fn create_controls(hwnd: HWND, kind: Kind, entries: &[Entry]) -> Result<(), String> {
    if kind == Kind::Presets {
        return create_preset_controls(hwnd, entries);
    }
    let label = match kind {
        Kind::Quick => "세션 이름, 사용자 또는 호스트",
        Kind::Move => "탭을 옮길 작업공간",
        Kind::Presets => unreachable!(),
    };
    control(hwnd, w!("STATIC"), label, 0, 0, 0, [12, 11, 440, 22])?;
    let list_y = if kind == Kind::Move { 35 } else { 67 };
    if kind != Kind::Move {
        let edit = control(
            hwnd,
            w!("EDIT"),
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
            EDIT_ID,
            [12, 33, 434, 26],
        )?;
        SendMessageW(edit, EM_SETLIMITTEXT, 8192, 0);
    }
    let list_flags = LBS_NOTIFY | LBS_NOINTEGRALHEIGHT;
    let list = control(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_TABSTOP | WS_VSCROLL | list_flags as u32 | crate::theme::TEXT_LIST,
        WS_EX_CLIENTEDGE,
        LIST_ID,
        [12, list_y, 434, 345 - list_y],
    )?;
    crate::theme::text_list(list);
    let primary = match kind {
        Kind::Quick => "선택",
        Kind::Move => "이동",
        Kind::Presets => unreachable!(),
    };
    let push = WS_TABSTOP | BS_PUSHBUTTON as u32;
    control(
        hwnd,
        w!("BUTTON"),
        primary,
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        0,
        PRIMARY_ID,
        [12, 355, 94, 28],
    )?;
    control(
        hwnd,
        w!("BUTTON"),
        "닫기",
        push,
        0,
        CANCEL_ID,
        [352, 355, 94, 28],
    )?;
    refresh_list(hwnd, kind, entries, "");
    Ok(())
}

unsafe fn create_preset_controls(hwnd: HWND, entries: &[Entry]) -> Result<(), String> {
    let scale = |v| crate::services_ui::from_dip(hwnd, v);
    let mut bounds = RECT::default();
    GetClientRect(hwnd, &mut bounds);
    let w = crate::services_ui::to_dip(hwnd, bounds.right);
    let h = crate::services_ui::to_dip(hwnd, bounds.bottom);
    let pad = 16;
    let title = control(
        hwnd,
        w!("STATIC"),
        "저장된 프리셋",
        0x0200,
        0,
        0,
        [pad, 12, w - 222, 36].map(scale),
    )?;
    SendMessageW(
        title,
        WM_SETFONT,
        crate::fonts::preset_font(true) as WPARAM,
        1,
    );
    control(
        hwnd,
        w!("BUTTON"),
        "현재 작업공간 저장",
        WS_TABSTOP,
        0,
        SAVE_ID,
        [w - pad - 161, 14, 161, 32].map(scale),
    )?;
    let list = control(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32
            | crate::theme::TEXT_LIST,
        WS_EX_CLIENTEDGE,
        LIST_ID,
        [pad, 56, w - 2 * pad, h - 115].map(scale),
    )?;
    crate::theme::scrollbars(list);
    SendMessageW(list, LB_SETITEMHEIGHT, 0, scale(76) as LPARAM);
    if entries.is_empty() {
        control(
            hwnd,
            w!("STATIC"),
            "저장된 프리셋이 없습니다.",
            0x0200,
            0,
            0,
            [pad + 14, 66, w - 60, 30].map(scale),
        )?;
    }
    for (id, label, x, width, style) in [
        (PRIMARY_ID, "열기", pad, 74, BS_DEFPUSHBUTTON),
        (
            SHORTCUT_ID,
            "바로가기 만들기…",
            pad + 82,
            143,
            BS_PUSHBUTTON,
        ),
        (
            EDIT_PRESET_ID,
            "이름·설명 편집",
            pad + 233,
            122,
            BS_PUSHBUTTON,
        ),
        (DELETE_ID, "삭제", pad + 363, 70, BS_PUSHBUTTON),
        (CANCEL_ID, "닫기", w - pad - 74, 74, BS_PUSHBUTTON),
    ] {
        control(
            hwnd,
            w!("BUTTON"),
            label,
            WS_TABSTOP | style as u32,
            0,
            id,
            [x, h - 45, width, 30].map(scale),
        )?;
    }
    refresh_list(hwnd, Kind::Presets, entries, "");
    Ok(())
}

unsafe fn draw_preset_row(hwnd: HWND, draw: &DRAWITEMSTRUCT, entries: &[Entry]) {
    let selected = draw.itemState & ODS_SELECTED != 0;
    let dc = draw.hDC;
    let foreground = crate::theme::row_background(dc, &draw.rcItem, selected);
    if draw.itemID == u32::MAX {
        return;
    }
    let Some(entry) = entries.get(draw.itemData) else {
        return;
    };
    let scale = |v| crate::services_ui::from_dip(hwnd, v);
    let color = SetTextColor(dc, foreground);
    let mode = SetBkMode(dc, TRANSPARENT as i32);
    let row = draw.rcItem;
    let mut name = RECT {
        left: row.left + scale(14),
        right: row.right - scale(14),
        top: row.top + scale(8),
        bottom: row.top + scale(34),
    };
    if entry.description.is_empty() {
        name.top = row.top;
        name.bottom = row.bottom;
    }
    let font = SelectObject(dc, crate::fonts::preset_font(true));
    DrawTextW(
        dc,
        wide(&entry.label).as_ptr(),
        -1,
        &mut name,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if !entry.description.is_empty() {
        let description_color = if crate::theme::enabled() && !selected {
            crate::theme::MUTED
        } else {
            foreground
        };
        SetTextColor(dc, description_color);
        SelectObject(dc, crate::fonts::preset_font(false));
        for (line, text) in entry.description.lines().take(2).enumerate() {
            let top = row.top + scale(35 + line as i32 * 17);
            let mut description = RECT {
                top,
                bottom: top + scale(17),
                ..name
            };
            DrawTextW(
                dc,
                wide(text).as_ptr(),
                -1,
                &mut description,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
    let divider = RECT {
        top: row.bottom - 1,
        ..row
    };
    if !selected {
        let brush = if crate::theme::enabled() {
            crate::theme::brush(crate::theme::LINE)
        } else {
            GetSysColorBrush(COLOR_3DSHADOW)
        };
        FillRect(dc, &divider, brush);
    }
    SetTextColor(dc, color);
    SetBkMode(dc, mode);
    SelectObject(dc, font);
    if draw.itemState & ODS_FOCUS != 0 {
        crate::theme::row_focus(dc, &row);
    }
}

unsafe fn get_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0; len as usize + 1];
    let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe fn selected_id(list: HWND) -> Option<usize> {
    let row = usize::try_from(SendMessageW(list, LB_GETCURSEL, 0, 0)).ok()?;
    usize::try_from(SendMessageW(list, LB_GETITEMDATA, row, 0)).ok()
}

unsafe fn complete(dlg: &Dialog, action: Action) {
    MAILBOX.with(|mailbox| *mailbox.borrow_mut() = Some((dlg.owner, action)));
    DestroyWindow(dlg.hwnd);
    if PostMessageW(dlg.owner, WM_COMMAND, COMMAND as WPARAM, 0) == 0 {
        MAILBOX.with(|mailbox| *mailbox.borrow_mut() = None);
    }
}

unsafe fn handle_command(dlg: &Dialog, id: i32, code: u32) {
    let hwnd = dlg.hwnd;
    let list = GetDlgItem(hwnd, LIST_ID);
    let edit = GetDlgItem(hwnd, EDIT_ID);
    let action = match (id, dlg.kind) {
        (CANCEL_ID, _) => {
            DestroyWindow(hwnd);
            return;
        }
        (EDIT_ID, Kind::Quick) if code == EN_CHANGE => {
            refresh_list(hwnd, dlg.kind, &dlg.entries, &get_text(edit));
            None
        }
        (LIST_ID, _) if code == LBN_DBLCLK => {
            handle_command(dlg, PRIMARY_ID, 0);
            None
        }
        (PRIMARY_ID, Kind::Quick) => selected_id(list).map(Action::Quick),
        (PRIMARY_ID, Kind::Move) => selected_id(list).map(Action::Move),
        (PRIMARY_ID, Kind::Presets) => selected_id(list).map(Action::RestorePreset),
        (SAVE_ID, Kind::Presets) => Some(Action::SavePreset),
        (SHORTCUT_ID, Kind::Presets) => selected_id(list).map(Action::Shortcut),
        (EDIT_PRESET_ID, Kind::Presets) => selected_id(list).map(Action::EditPreset),
        (DELETE_ID, Kind::Presets) => selected_id(list).map(Action::DeletePreset),
        _ => None,
    };
    if let Some(action) = action {
        complete(dlg, action);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_DRAWITEM if wparam == LIST_ID as usize && lparam != 0 => {
            if let Some(dialog) = current(hwnd).filter(|dialog| dialog.kind == Kind::Presets) {
                draw_preset_row(hwnd, &*(lparam as *const DRAWITEMSTRUCT), &dialog.entries);
            } else {
                crate::theme::draw_text_row(lparam);
            }
            1
        }
        WM_COMMAND => {
            if let Some(dlg) = current(hwnd) {
                handle_command(&dlg, (wparam & 0xffff) as i32, (wparam >> 16) as u32);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_NCDESTROY => {
            DIALOG.with(|state| {
                let mut state = state.borrow_mut();
                if state.as_ref().is_some_and(|dlg| dlg.hwnd == hwnd) {
                    *state = None;
                }
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn centered(owner: HWND, width: i32, height: i32) -> (i32, i32) {
    let mut window = RECT::default();
    GetWindowRect(owner, &mut window);
    let x = window.left + (window.right - window.left - width) / 2;
    let y = window.top + (window.bottom - window.top - height) / 2;
    let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
    let mut monitor_info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut monitor_info) == 0 {
        return (x, y);
    }
    let work = monitor_info.rcWork;
    (
        x.clamp(work.left, (work.right - width).max(work.left)),
        y.clamp(work.top, (work.bottom - height).max(work.top)),
    )
}

pub unsafe fn open(
    owner: HWND,
    kind: Kind,
    entries: Vec<Entry>,
    selected: Option<usize>,
) -> Result<(), String> {
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        lpszClassName: w!("HarborWorkspaceDialog"),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: (COLOR_BTNFACE as usize + 1) as HBRUSH,
        ..Default::default()
    };
    if RegisterClassW(&class) == 0 && GetLastError() != 1410 {
        return Err("작업공간 대화상자를 등록할 수 없습니다.".into());
    }
    let title = match kind {
        Kind::Quick => "빠른 전환",
        Kind::Presets => "작업공간 프리셋",
        Kind::Move => "탭 이동",
    };
    let (width, height) = if kind == Kind::Presets {
        (
            crate::services_ui::from_dip(owner, 672),
            crate::services_ui::from_dip(owner, 497),
        )
    } else {
        (480, 425)
    };
    let (x, y) = centered(owner, width, height);
    let hwnd = CreateWindowExW(
        WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT,
        class.lpszClassName,
        wide(title).as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        x,
        y,
        width,
        height,
        owner,
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        return Err("작업공간 대화상자를 열 수 없습니다.".into());
    }
    crate::theme::window(hwnd);
    let dialog = Rc::new(Dialog {
        hwnd,
        owner,
        kind,
        entries,
    });
    DIALOG.with(|state| *state.borrow_mut() = Some(Rc::clone(&dialog)));
    if let Err(reason) = create_controls(hwnd, kind, &dialog.entries) {
        DestroyWindow(hwnd);
        return Err(reason);
    }
    if let Some(index) = selected.filter(|_| kind == Kind::Presets) {
        SendMessageW(GetDlgItem(hwnd, LIST_ID), LB_SETCURSEL, index, 0);
    }
    ShowWindow(hwnd, SW_SHOW);
    let first = match kind {
        Kind::Quick => EDIT_ID,
        Kind::Presets if dialog.entries.is_empty() => SAVE_ID,
        _ => LIST_ID,
    };
    SetFocus(GetDlgItem(hwnd, first));
    Ok(())
}

pub fn take_action(owner: HWND) -> Option<Action> {
    MAILBOX.with(|mailbox| {
        let mut mailbox = mailbox.borrow_mut();
        if mailbox.as_ref().is_some_and(|(window, _)| *window == owner) {
            mailbox.take().map(|(_, action)| action)
        } else {
            None
        }
    })
}

pub unsafe fn translate(msg: &MSG) -> bool {
    let root = GetAncestor(msg.hwnd, GA_ROOT);
    let Some(dlg) = current(root) else {
        return false;
    };
    if msg.message == WM_KEYDOWN {
        let control = GetDlgCtrlID(msg.hwnd);
        match msg.wParam as u16 {
            VK_ESCAPE => {
                DestroyWindow(root);
                return true;
            }
            VK_RETURN => {
                let id = match control {
                    SAVE_ID | DELETE_ID | CANCEL_ID | SHORTCUT_ID | EDIT_PRESET_ID => control,
                    _ => PRIMARY_ID,
                };
                handle_command(&dlg, id, 0);
                return true;
            }
            VK_UP | VK_DOWN if dlg.kind == Kind::Quick && control == EDIT_ID => {
                let list = GetDlgItem(root, LIST_ID);
                let count = SendMessageW(list, LB_GETCOUNT, 0, 0);
                if count > 0 {
                    let selected = SendMessageW(list, LB_GETCURSEL, 0, 0).max(0);
                    let step = if msg.wParam as u16 == VK_UP { -1 } else { 1 };
                    SendMessageW(
                        list,
                        LB_SETCURSEL,
                        (selected + step).rem_euclid(count) as WPARAM,
                        0,
                    );
                }
                return true;
            }
            _ => {}
        }
    }
    IsDialogMessageW(root, msg) != 0
}

pub unsafe fn close(owner: HWND) {
    let _ = take_action(owner);
    let hwnd = DIALOG.with(|state| {
        state
            .borrow()
            .as_ref()
            .filter(|dlg| dlg.owner == owner)
            .map(|dlg| dlg.hwnd)
    });
    if let Some(hwnd) = hwnd {
        DestroyWindow(hwnd);
    }
}

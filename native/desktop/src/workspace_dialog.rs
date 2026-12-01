use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use windows_sys::core::w;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, COLOR_BTNFACE, HBRUSH, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, SetFocus, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::wide;

pub const COMMAND: u16 = 4310;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Quick,
    Broadcast,
    Presets,
    Move,
}

pub struct Entry {
    pub id: usize,
    pub label: String,
}

pub enum Action {
    Quick(usize),
    Broadcast(Vec<usize>, String),
    RestorePreset(usize),
    SavePreset(String),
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
    SendMessageW(hwnd, WM_SETFONT, crate::fonts::ui_font() as WPARAM, 1);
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
        EnableWindow(GetDlgItem(hwnd, DELETE_ID), i32::from(nonempty));
    }
    if nonempty && kind != Kind::Broadcast {
        SendMessageW(list, LB_SETCURSEL, 0, 0);
    }
}

unsafe fn create_controls(hwnd: HWND, kind: Kind, entries: &[Entry]) -> Result<(), String> {
    let label = match kind {
        Kind::Quick => "세션 이름, 사용자 또는 호스트",
        Kind::Broadcast => "명령 한 줄을 입력하고 Ctrl 또는 Shift로 대상 탭을 선택하세요.",
        Kind::Presets => "저장할 프리셋 이름",
        Kind::Move => "탭을 옮길 작업공간",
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
        SendMessageW(
            edit,
            EM_SETLIMITTEXT,
            if kind == Kind::Presets { 256 } else { 8192 },
            0,
        );
    }
    let list_flags = LBS_NOTIFY
        | LBS_NOINTEGRALHEIGHT
        | if kind == Kind::Broadcast {
            LBS_EXTENDEDSEL
        } else {
            0
        };
    control(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_TABSTOP | WS_VSCROLL | list_flags as u32,
        WS_EX_CLIENTEDGE,
        LIST_ID,
        [12, list_y, 434, 345 - list_y],
    )?;
    let primary = match kind {
        Kind::Quick => "선택",
        Kind::Broadcast => "전송",
        Kind::Presets => "열기",
        Kind::Move => "이동",
    };
    let push = WS_TABSTOP | BS_PUSHBUTTON as u32;
    control(
        hwnd,
        w!("BUTTON"),
        primary,
        push,
        0,
        PRIMARY_ID,
        [12, 355, 94, 28],
    )?;
    if kind == Kind::Presets {
        control(
            hwnd,
            w!("BUTTON"),
            "저장",
            push,
            0,
            SAVE_ID,
            [113, 355, 94, 28],
        )?;
        control(
            hwnd,
            w!("BUTTON"),
            "삭제",
            push,
            0,
            DELETE_ID,
            [214, 355, 94, 28],
        )?;
    }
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

unsafe fn selected_ids(list: HWND) -> Vec<usize> {
    let count = SendMessageW(list, LB_GETSELCOUNT, 0, 0);
    if count <= 0 {
        return Vec::new();
    }
    let mut rows = vec![0i32; count as usize];
    let used = SendMessageW(
        list,
        LB_GETSELITEMS,
        rows.len(),
        rows.as_mut_ptr() as LPARAM,
    );
    rows.iter()
        .take(used.max(0) as usize)
        .filter_map(|row| {
            usize::try_from(SendMessageW(list, LB_GETITEMDATA, *row as WPARAM, 0)).ok()
        })
        .collect()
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
        (LIST_ID, kind) if code == LBN_DBLCLK && kind != Kind::Broadcast => {
            handle_command(dlg, PRIMARY_ID, 0);
            None
        }
        (PRIMARY_ID, Kind::Quick) => selected_id(list).map(Action::Quick),
        (PRIMARY_ID, Kind::Move) => selected_id(list).map(Action::Move),
        (PRIMARY_ID, Kind::Presets) => selected_id(list).map(Action::RestorePreset),
        (PRIMARY_ID, Kind::Broadcast) => {
            let ids = selected_ids(list);
            let text = get_text(edit);
            if ids.is_empty() || text.trim().is_empty() {
                super::notify(hwnd, "명령 한 줄을 입력하고 전송할 탭을 선택하세요.");
                return;
            }
            Some(Action::Broadcast(ids, text))
        }
        (SAVE_ID, Kind::Presets) => {
            let name = get_text(edit);
            if name.trim().is_empty() {
                super::notify(hwnd, "프리셋 이름을 입력하세요.");
                return;
            }
            Some(Action::SavePreset(name))
        }
        (DELETE_ID, Kind::Presets) => selected_id(list).map(Action::DeletePreset),
        _ => None,
    };
    if let Some(action) = action {
        complete(dlg, action);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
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

pub unsafe fn open(owner: HWND, kind: Kind, entries: Vec<Entry>) -> Result<(), String> {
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
        Kind::Broadcast => "동시 명령",
        Kind::Presets => "작업공간 프리셋",
        Kind::Move => "탭 이동",
    };
    let (width, height) = (480, 425);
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
    ShowWindow(hwnd, SW_SHOW);
    let first = if kind == Kind::Move { LIST_ID } else { EDIT_ID };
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
                    SAVE_ID | DELETE_ID | CANCEL_ID => control,
                    EDIT_ID if dlg.kind == Kind::Presets => SAVE_ID,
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

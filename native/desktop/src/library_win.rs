use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    System::{Com::CoTaskMemFree, LibraryLoader::GetModuleHandleW},
    UI::{Controls::Dialogs::*, Shell::*, WindowsAndMessaging::*},
};

pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

pub(crate) unsafe fn text(window: HWND) -> String {
    let mut buffer = vec![0; GetWindowTextLengthW(window).max(0) as usize + 1];
    let used = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32).max(0);
    String::from_utf16_lossy(&buffer[..used as usize])
}

pub(crate) unsafe fn set_text(window: HWND, value: &str) {
    SetWindowTextW(window, wide(value).as_ptr());
}

pub(crate) unsafe fn control(
    parent: HWND,
    id: i32,
    class: &str,
    label: &str,
    style: u32,
    ex: u32,
) -> HWND {
    let hwnd = CreateWindowExW(
        ex,
        wide(class).as_ptr(),
        wide(label).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        1,
        1,
        parent,
        id as usize as _,
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    if !hwnd.is_null() {
        SendMessageW(hwnd, WM_SETFONT, crate::fonts::ui_font() as usize, 0);
        if ex & WS_EX_CLIENTEDGE != 0 {
            crate::theme::field(hwnd);
        }
        if class.eq_ignore_ascii_case("listbox") {
            crate::theme::scrollbars(hwnd);
        }
        if class.eq_ignore_ascii_case("COMBOBOX") && style & 3 == CBS_DROPDOWNLIST as u32 {
            crate::theme::combo(hwnd);
        }
    }
    hwnd
}

pub(crate) unsafe fn item(
    dlg: HWND,
    id: i32,
    class: &str,
    label: &str,
    style: u32,
    bounds: [i32; 4],
) -> HWND {
    let [x, y, w, h] = bounds;
    let ex = if class.eq_ignore_ascii_case("EDIT") || class.eq_ignore_ascii_case("LISTBOX") {
        WS_EX_CLIENTEDGE
    } else {
        0
    };
    let win = control(dlg, id, class, label, style, ex);
    let mut bounds = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    MapDialogRect(dlg, &mut bounds);
    MoveWindow(
        win,
        bounds.left,
        bounds.top,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
        1,
    );
    if class.eq_ignore_ascii_case("edit") && style & ES_MULTILINE as u32 == 0 {
        crate::theme::center_edit(win);
    }
    win
}

#[repr(C, align(4))]
struct EmptyDialog {
    header: DLGTEMPLATE,
    menu: u16,
    class: u16,
    title: u16,
}

pub(crate) unsafe fn modal(owner: HWND, w: i16, h: i16, proc: DLGPROC, param: isize) -> isize {
    let template = EmptyDialog {
        header: DLGTEMPLATE {
            style: WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_CENTER as u32 | DS_MODALFRAME as u32,
            dwExtendedStyle: WS_EX_CONTROLPARENT,
            cdit: 0,
            x: 0,
            y: 0,
            cx: w,
            cy: h,
        },
        menu: 0,
        class: 0,
        title: 0,
    };
    DialogBoxIndirectParamW(
        GetModuleHandleW(ptr::null()),
        ptr::addr_of!(template.header),
        owner,
        proc,
        param,
    )
}

pub(super) unsafe fn pick(owner: HWND, key_file: bool) -> Option<PathBuf> {
    let filter = if key_file {
        "개인 키 파일\0*.*\0"
    } else {
        "MobaXterm · WindTerm\0*.mxtsessions;*.moba;*.ini;*.sessions;*.json\0모든 파일\0*.*\0"
    };
    let title = if key_file {
        "개인 키 파일 선택"
    } else {
        "세션 파일 선택"
    };
    pick_file(owner, title, filter)
}

pub(crate) unsafe fn pick_file(owner: HWND, title: &str, filter: &str) -> Option<PathBuf> {
    let mut path = vec![0u16; 32768];
    let filter = wide(filter);
    let title = wide(title);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut ofn) == 0 {
        return None;
    }
    let n = path.iter().position(|x| *x == 0)?;
    Some(PathBuf::from(OsString::from_wide(&path[..n])))
}

#[derive(Clone)]
pub(crate) struct Roots {
    pub home: PathBuf,
    pub documents: PathBuf,
    pub appdata: PathBuf,
}

impl Roots {
    pub(super) unsafe fn current() -> Self {
        let known = |id: &windows_sys::core::GUID| -> Option<PathBuf> {
            let mut raw = ptr::null_mut();
            if SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, ptr::null_mut(), &mut raw) < 0
                || raw.is_null()
            {
                return None;
            }
            let mut n = 0;
            while *raw.add(n) != 0 {
                n += 1
            }
            let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, n)));
            CoTaskMemFree(raw.cast());
            Some(path)
        };
        let home = known(&FOLDERID_Profile)
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
            .unwrap_or_default();
        let documents = known(&FOLDERID_Documents).unwrap_or_else(|| home.join("Documents"));
        let appdata = known(&FOLDERID_RoamingAppData)
            .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
            .unwrap_or_default();
        Self {
            home,
            documents,
            appdata,
        }
    }
}

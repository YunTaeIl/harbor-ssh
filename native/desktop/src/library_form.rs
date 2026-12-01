use std::cell::RefCell;
use std::collections::HashMap;

use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::win;

pub(super) enum Kind {
    Text,
    Number,
    Password(Option<&'static str>),
    File,
    Choice(Vec<(String, String)>),
    Check,
}

pub(super) struct Field {
    pub id: i32,
    pub label: String,
    pub kind: Kind,
    pub value: String,
}

pub(super) type Values = HashMap<i32, String>;

const IDOK_: i32 = 1;
const IDCANCEL_: i32 = 2;
const ALT_ID: i32 = 998;
const STATUS_ID: i32 = 900;

type Submit<'a> = dyn FnMut(bool, &Values) -> Result<(), String> + 'a;

struct FormData<'a> {
    fields: &'a [Field],
    submit: RefCell<&'a mut Submit<'a>>,
    title: &'a str,
    primary: &'a str,
    alternate: Option<&'a str>,
}

unsafe fn wide(v: &str) -> Vec<u16> {
    win::wide(v)
}

unsafe fn get_ctl(dlg: HWND, id: i32) -> HWND {
    GetDlgItem(dlg, id)
}

unsafe fn set_status(dlg: HWND, msg: &str) {
    let h = get_ctl(dlg, STATUS_ID);
    if !h.is_null() {
        win::set_text(h, msg);
    }
}

unsafe fn read_field(dlg: HWND, f: &Field) -> String {
    match &f.kind {
        Kind::Text | Kind::Number | Kind::Password(_) | Kind::File => win::text(get_ctl(dlg, f.id)),
        Kind::Choice(items) => {
            let cb = get_ctl(dlg, f.id);
            let sel = SendMessageW(cb, CB_GETCURSEL, 0, 0);
            if sel == CB_ERR as isize {
                return String::new();
            }
            let idx = sel as usize;
            items.get(idx).map(|(k, _)| k.clone()).unwrap_or_default()
        }
        Kind::Check => {
            let b = get_ctl(dlg, f.id);
            if SendMessageW(b, BM_GETCHECK, 0, 0) == BST_CHECKED as isize {
                "1".into()
            } else {
                "0".into()
            }
        }
    }
}

unsafe fn collect(dlg: HWND, fields: &[Field]) -> Values {
    let mut v = HashMap::new();
    for f in fields {
        v.insert(f.id, read_field(dlg, f));
    }
    v
}

unsafe fn refresh_auth(dlg: HWND, fields: &[Field]) {
    let mut auth_is_key = false;
    let mut has_auth = false;
    let mut pass_label: Option<HWND> = None;
    for f in fields {
        if f.id == 115 {
            has_auth = true;
            let cb = get_ctl(dlg, 115);
            let sel = SendMessageW(cb, CB_GETCURSEL, 0, 0);
            if sel >= 0 {
                if let Kind::Choice(items) = &f.kind {
                    if let Some((k, _)) = items.get(sel as usize) {
                        auth_is_key = k == "key";
                    }
                }
            }
        }
        if f.id == 117 {
            pass_label = Some(get_ctl(dlg, 3000 + 117));
        }
    }
    if has_auth {
        let key_edit = get_ctl(dlg, 116);
        let key_btn = get_ctl(dlg, 2000 + 116);
        let en = if auth_is_key { 1 } else { 0 };
        EnableWindow(key_edit, en);
        EnableWindow(key_btn, en);
        if let Some(l) = pass_label {
            let t = if auth_is_key {
                "키 암호 (선택)"
            } else {
                "비밀번호"
            };
            win::set_text(l, t);
        }
    }
}

unsafe fn browse(dlg: HWND, id: i32) {
    let h = get_ctl(dlg, id);
    let picked = win::pick(dlg, true);
    if let Some(p) = picked {
        win::set_text(h, &p.to_string_lossy());
    }
    SetFocus(h);
}

unsafe fn init(dlg: HWND, param: isize) {
    let data = &*(param as *const FormData);
    SetWindowLongPtrW(dlg, GWLP_USERDATA, param);

    win::set_text(dlg, data.title);

    let margin = 9i32;
    let label_w = 76i32;
    let input_x = margin + label_w + 4;
    let input_w = 180i32;
    let browse_w = 28i32;
    let pitch = 21i32;
    let mut y = margin;

    for f in data.fields {
        let lid = 3000 + f.id;
        if !matches!(f.kind, Kind::Check) {
            win::item(
                dlg,
                lid,
                "static",
                &f.label,
                0,
                [margin, y + 2, label_w, 14],
            );
        }
        match &f.kind {
            Kind::Text | Kind::Number => {
                let style = if matches!(f.kind, Kind::Number) {
                    ES_NUMBER
                } else {
                    0
                };
                let e = win::item(
                    dlg,
                    f.id,
                    "edit",
                    &f.value,
                    WS_TABSTOP | ES_AUTOHSCROLL as u32 | style as u32,
                    [input_x, y, input_w, 14],
                );
                let _ = e;
            }
            Kind::Password(hint) => {
                let field = win::item(
                    dlg,
                    f.id,
                    "edit",
                    &f.value,
                    WS_TABSTOP | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32,
                    [input_x, y, input_w, 14],
                );
                if let Some(hint) = hint {
                    SendMessageW(field, EM_SETCUEBANNER, 1, wide(hint).as_ptr() as isize);
                }
            }
            Kind::File => {
                win::item(
                    dlg,
                    f.id,
                    "edit",
                    &f.value,
                    WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    [input_x, y, input_w, 14],
                );
                win::item(
                    dlg,
                    2000 + f.id,
                    "button",
                    "...",
                    WS_TABSTOP | BS_PUSHBUTTON as u32,
                    [input_x + input_w + 2, y, browse_w, 14],
                );
            }
            Kind::Choice(items) => {
                let cb = win::item(
                    dlg,
                    f.id,
                    "combobox",
                    "",
                    WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
                    [input_x, y, input_w, 200],
                );
                for (_, disp) in items {
                    SendMessageW(cb, CB_ADDSTRING, 0, wide(disp).as_ptr() as isize);
                }
                let mut sel = 0isize;
                for (i, (k, _)) in items.iter().enumerate() {
                    if *k == f.value {
                        sel = i as isize;
                        break;
                    }
                }
                SendMessageW(cb, CB_SETCURSEL, sel as usize, 0);
            }
            Kind::Check => {
                let checked = f.value == "1";
                let b = win::item(
                    dlg,
                    f.id,
                    "button",
                    &f.label,
                    WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                    [margin, y, label_w + input_w, 14],
                );
                if checked {
                    SendMessageW(b, BM_SETCHECK, BST_CHECKED as usize, 0);
                }
            }
        }
        y += pitch;
    }

    // footer status
    win::item(
        dlg,
        STATUS_ID,
        "static",
        "",
        0,
        [margin, y, input_x + input_w - margin, 14],
    );
    y += pitch;

    let total_w = input_x + input_w + browse_w + margin;
    let btn_y = y + 4;
    let bw = 70i32;
    let bx = total_w - margin - bw;
    win::item(
        dlg,
        IDOK_,
        "button",
        data.primary,
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        [bx, btn_y, bw, 16],
    );
    if let Some(label) = data.alternate {
        win::item(
            dlg,
            ALT_ID,
            "button",
            label,
            WS_TABSTOP | BS_PUSHBUTTON as u32,
            [bx - bw - 6, btn_y, bw, 16],
        );
    }
    win::item(
        dlg,
        IDCANCEL_,
        "button",
        "취소",
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        [margin, btn_y, bw, 16],
    );

    refresh_auth(dlg, data.fields);
}

unsafe extern "system" fn dlg_proc(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            init(dlg, lp);
            for id in [111, 121, 117, 122] {
                let field = GetDlgItem(dlg, id);
                if !field.is_null() {
                    SetFocus(field);
                    return 0;
                }
            }
            1
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u16;
            let p = GetWindowLongPtrW(dlg, GWLP_USERDATA) as *mut FormData;
            if p.is_null() {
                return 0;
            }
            let data = &*p;

            if id == IDCANCEL_ {
                EndDialog(dlg, 0);
                return 1;
            }
            if id == 115 && code == CBN_SELCHANGE as u16 {
                refresh_auth(dlg, data.fields);
                return 1;
            }
            if (2000..3000).contains(&id) {
                browse(dlg, id - 2000);
                return 1;
            }
            if id == IDOK_ || id == ALT_ID {
                let values = collect(dlg, data.fields);
                let Ok(mut submit) = data.submit.try_borrow_mut() else {
                    return 1;
                };
                let ok = submit(id == ALT_ID, &values);
                drop(submit);
                match ok {
                    Ok(()) => {
                        EndDialog(dlg, 1);
                    }
                    Err(e) => {
                        set_status(dlg, &e);
                    }
                }
                return 1;
            }
            0
        }
        WM_CLOSE => {
            EndDialog(dlg, 0);
            1
        }
        _ => 0,
    }
}

pub(super) unsafe fn show(
    owner: HWND,
    title: &str,
    fields: Vec<Field>,
    primary: &str,
    alternate: Option<&str>,
    submit: &mut dyn FnMut(bool, &Values) -> Result<(), String>,
) -> bool {
    let height = (9 + 21 * fields.len() + 21 + 4 + 16 + 10) as i16;
    let state = FormData {
        title,
        fields: &fields,
        primary,
        alternate,
        submit: RefCell::new(submit),
    };
    win::modal(
        owner,
        310,
        height,
        Some(dlg_proc),
        std::ptr::addr_of!(state) as isize,
    ) == 1
}

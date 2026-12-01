use std::cell::RefCell;
use std::collections::HashMap;

use harbor_profile_store::HarborStore;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::win;

pub(super) enum Kind {
    Text,
    Multiline(usize),
    Number,
    Password(Option<&'static str>),
    File,
    Choice(Vec<(String, String)>),
    Check,
    HostKey,
    Tunnels(RefCell<String>),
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
const KEY_TEXT: i32 = 901;
const KEY_DELETE: i32 = 902;
const MULTILINE_EXTRA: i32 = 42;

type Submit<'a> = dyn FnMut(bool, &Values) -> Result<(), String> + 'a;

struct FormData<'a> {
    fields: &'a [Field],
    submit: RefCell<&'a mut Submit<'a>>,
    title: &'a str,
    primary: &'a str,
    alternate: Option<&'a str>,
    host_key: Option<HostKey<'a>>,
}

pub(super) struct HostKey<'a> {
    pub store: &'a HarborStore,
    pub endpoint: String,
    pub address: String,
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
        Kind::Text | Kind::Multiline(_) | Kind::Number | Kind::Password(_) | Kind::File => {
            win::text(get_ctl(dlg, f.id))
        }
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
        Kind::HostKey => String::new(),
        Kind::Tunnels(value) => value.borrow().clone(),
    }
}

unsafe fn collect(dlg: HWND, fields: &[Field]) -> Values {
    let mut v = HashMap::new();
    for f in fields {
        if matches!(f.kind, Kind::HostKey) {
            continue;
        }
        v.insert(f.id, read_field(dlg, f));
    }
    v
}

unsafe fn refresh_host_key(dlg: HWND, key: &HostKey<'_>) {
    let label = get_ctl(dlg, KEY_TEXT);
    let delete = get_ctl(dlg, KEY_DELETE);
    match key.store.host_key(&key.endpoint) {
        Ok(Some(fingerprint)) => {
            win::set_text(label, &fingerprint);
            EnableWindow(delete, 1);
        }
        Ok(None) => {
            win::set_text(label, "저장된 지문 없음");
            EnableWindow(delete, 0);
        }
        Err(error) => {
            win::set_text(label, "지문 조회 실패");
            EnableWindow(delete, 0);
            set_status(dlg, &error.to_string());
        }
    }
}

unsafe fn delete_host_key(dlg: HWND, key: &HostKey<'_>) {
    let fingerprint = win::text(get_ctl(dlg, KEY_TEXT));
    let question = format!(
        "{}\n{}\n\n이 주소를 사용하는 모든 세션의 저장된 지문을 삭제할까요? 다음 연결에서 새 지문을 확인합니다.",
        key.address, fingerprint
    );
    if MessageBoxW(
        dlg,
        wide(&question).as_ptr(),
        wide("저장된 서버 키 삭제").as_ptr(),
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    ) == IDYES
    {
        match key.store.forget_host_key(&key.endpoint, &fingerprint) {
            Ok(()) => set_status(dlg, "저장된 서버 키를 삭제했습니다."),
            Err(error) => set_status(dlg, &format!("서버 키 삭제 실패: {error}")),
        }
        refresh_host_key(dlg, key);
    }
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

    let margin = 12i32;
    let label_w = 76i32;
    let input_x = margin + label_w + 4;
    let input_w = 201i32;
    let browse_w = 28i32;
    let text_w = if data
        .fields
        .iter()
        .any(|field| matches!(field.kind, Kind::Multiline(_)))
    {
        input_w + browse_w + 3
    } else {
        input_w
    };
    let pitch = 23i32;
    let row_h = 18i32;
    let mut y = margin;

    for f in data.fields {
        let lid = 3000 + f.id;
        if !matches!(f.kind, Kind::Check) {
            win::item(
                dlg,
                lid,
                "static",
                &f.label,
                0x0200, // SS_CENTERIMAGE
                [margin, y, label_w, row_h],
            );
        }
        let edit = |id, value: &str, style| {
            win::item(
                dlg,
                id,
                "edit",
                value,
                WS_TABSTOP | ES_AUTOHSCROLL as u32 | style,
                [input_x, y, text_w, row_h],
            )
        };
        match &f.kind {
            Kind::Text | Kind::Number => {
                let style = if matches!(f.kind, Kind::Number) {
                    ES_NUMBER
                } else {
                    0
                };
                edit(f.id, &f.value, style as u32);
            }
            Kind::Multiline(limit) => {
                let field = win::item(
                    dlg,
                    f.id,
                    "edit",
                    &f.value,
                    WS_TABSTOP
                        | WS_VSCROLL
                        | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                    [input_x, y, input_w + browse_w + 3, row_h + MULTILINE_EXTRA],
                );
                SendMessageW(field, EM_SETLIMITTEXT, *limit, 0);
                crate::theme::scrollbars(field);
                y += MULTILINE_EXTRA;
            }
            Kind::Password(hint) => {
                let field = edit(f.id, &f.value, ES_PASSWORD as u32);
                if let Some(hint) = hint {
                    SendMessageW(field, EM_SETCUEBANNER, 1, wide(hint).as_ptr() as isize);
                }
            }
            Kind::File => {
                edit(f.id, &f.value, 0);
                win::item(
                    dlg,
                    2000 + f.id,
                    "button",
                    "...",
                    WS_TABSTOP | BS_PUSHBUTTON as u32,
                    [input_x + input_w + 3, y, browse_w, row_h],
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
                let mut size = RECT {
                    bottom: row_h,
                    ..Default::default()
                };
                MapDialogRect(dlg, &mut size);
                SendMessageW(
                    cb,
                    CB_SETITEMHEIGHT,
                    usize::MAX,
                    (size.bottom - 6).max(1) as isize,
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
                    [input_x, y, input_w + browse_w, row_h],
                );
                if checked {
                    SendMessageW(b, BM_SETCHECK, BST_CHECKED as usize, 0);
                }
            }
            Kind::HostKey => {
                edit(KEY_TEXT, "", ES_READONLY as u32);
                win::item(
                    dlg,
                    KEY_DELETE,
                    "button",
                    "삭제",
                    WS_TABSTOP | BS_PUSHBUTTON as u32,
                    [input_x + input_w + 3, y, browse_w, row_h],
                );
                if let Some(key) = &data.host_key {
                    refresh_host_key(dlg, key);
                }
            }
            Kind::Tunnels(value) => {
                let count = value
                    .borrow()
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .count();
                win::item(
                    dlg,
                    f.id,
                    "button",
                    &format!("설정…  {count}개"),
                    WS_TABSTOP | BS_PUSHBUTTON as u32,
                    [input_x, y, 102, row_h],
                );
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

    let total_w = input_x + input_w + browse_w + margin + 3;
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
            crate::theme::window(dlg);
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
            if id == KEY_DELETE {
                if let Some(key) = &data.host_key {
                    delete_host_key(dlg, key);
                }
                return 1;
            }
            if let Some(Kind::Tunnels(value)) = data
                .fields
                .iter()
                .find(|field| field.id == id)
                .map(|f| &f.kind)
            {
                let initial = value.borrow().clone();
                if let Some(changed) = super::tunnel_dialog::edit(dlg, initial) {
                    let count = changed
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .count();
                    *value.borrow_mut() = changed;
                    win::set_text(get_ctl(dlg, id), &format!("설정…  {count}개"));
                }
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
    show_with_key(owner, title, fields, primary, alternate, None, submit)
}

pub(super) unsafe fn show_with_key(
    owner: HWND,
    title: &str,
    fields: Vec<Field>,
    primary: &str,
    alternate: Option<&str>,
    host_key: Option<HostKey<'_>>,
    submit: &mut dyn FnMut(bool, &Values) -> Result<(), String>,
) -> bool {
    let multiline = fields
        .iter()
        .filter(|field| matches!(field.kind, Kind::Multiline(_)))
        .count();
    let height =
        (12 + 23 * fields.len() + MULTILINE_EXTRA as usize * multiline + 23 + 4 + 16 + 12) as i16;
    let state = FormData {
        title,
        fields: &fields,
        primary,
        alternate,
        host_key,
        submit: RefCell::new(submit),
    };
    win::modal(
        owner,
        350,
        height,
        Some(dlg_proc),
        std::ptr::addr_of!(state) as isize,
    ) == 1
}

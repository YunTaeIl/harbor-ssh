use std::cell::RefCell;

use harbor_profile_store::{local_forwards, LocalForward};
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::DT_LEFT;
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, EM_SETCUEBANNER, EM_SETLIMITTEXT, MEASUREITEMSTRUCT, ODS_FOCUS, ODS_SELECTED,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::win;

const LISTEN: i32 = 710;
const STATUS: i32 = 711;
const HOST: i32 = 712;
const PORT: i32 = 713;
const RULES: i32 = 714;
const ADD: i32 = 715;
const UPDATE: i32 = 716;
const DELETE: i32 = 717;

pub(super) fn format_rules(value: Option<&Value>) -> String {
    local_forwards(value)
        .unwrap_or_default()
        .iter()
        .map(|rule| {
            format!(
                "{} {} {}",
                rule.listen_port, rule.target_host, rule.target_port
            )
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}

pub(super) fn parse_rules(text: &str) -> Result<Value, String> {
    let mut rules = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let invalid = || {
            format!(
                "{}번째 줄에 로컬 포트, 대상 호스트, 대상 포트를 입력하세요.",
                index + 1
            )
        };
        let parts = line.split_whitespace().collect::<Vec<_>>();
        let [listen, host, port] = parts.as_slice() else {
            return Err(invalid());
        };
        let listen = listen.parse::<u16>().map_err(|_| invalid())?;
        let port = port.parse::<u16>().map_err(|_| invalid())?;
        rules.push(json!({"listenPort": listen, "targetHost": host, "targetPort": port}));
    }
    let rules = local_forwards(Some(&Value::Array(rules))).map_err(|error| error.to_string())?;
    Ok(Value::Array(
        rules.iter().map(LocalForward::to_value).collect(),
    ))
}

#[derive(Default)]
struct Rules {
    items: Vec<LocalForward>,
    result: Option<String>,
}

fn value(rules: &[LocalForward]) -> Value {
    Value::Array(rules.iter().map(LocalForward::to_value).collect())
}

fn fields(rule: Option<&LocalForward>) -> [String; 3] {
    rule.map(|rule| {
        [
            rule.listen_port.to_string(),
            rule.target_host.clone(),
            rule.target_port.to_string(),
        ]
    })
    .unwrap_or_default()
}

unsafe fn set_fields(hwnd: HWND, rule: Option<&LocalForward>) {
    for (id, text) in [LISTEN, HOST, PORT].into_iter().zip(fields(rule)) {
        win::set_text(GetDlgItem(hwnd, id), &text);
    }
    for id in [UPDATE, DELETE] {
        EnableWindow(GetDlgItem(hwnd, id), i32::from(rule.is_some()));
    }
}

unsafe fn refresh(hwnd: HWND, rules: &[LocalForward], selected: Option<usize>) {
    let list = GetDlgItem(hwnd, RULES);
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for rule in rules {
        let row = win::wide(&format!(
            "{}\t{}\t{}",
            rule.listen_port, rule.target_host, rule.target_port
        ));
        SendMessageW(list, LB_ADDSTRING, 0, row.as_ptr() as isize);
    }
    if let Some(index) = selected {
        SendMessageW(list, LB_SETCURSEL, index, 0);
    }
    set_fields(hwnd, selected.and_then(|index| rules.get(index)));
}

fn upsert(
    rules: &mut Vec<LocalForward>,
    index: Option<usize>,
    input: &[String; 3],
) -> Result<(), String> {
    let port = |value: &str, label: &str| {
        value
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&port| port != 0)
            .ok_or_else(|| format!("{label}에 1~65535 사이의 숫자를 입력하세요."))
    };
    let rule = LocalForward {
        listen_port: port(&input[0], "로컬 포트")?,
        target_host: input[1].trim().to_owned(),
        target_port: port(&input[2], "대상 포트")?,
    };
    let mut updated = rules.clone();
    if let Some(index) = index {
        updated[index] = rule;
    } else {
        updated.push(rule);
    }
    *rules = local_forwards(Some(&value(&updated))).map_err(|error| error.to_string())?;
    Ok(())
}

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
        crate::theme::window(hwnd);
        win::set_text(hwnd, "SSH 로컬 포트 포워딩");
        win::item(
            hwnd,
            -1,
            "static",
            "이 PC의 로컬 포트로 연결하면 SSH 서버를 통해 지정한 대상으로 전달됩니다.",
            0,
            [14, 13, 324, 18],
        );
        for (id, title, cue, x, width, limit) in [
            (LISTEN, "이 PC의 로컬 포트", "예 15432", 14, 81, 5),
            (
                HOST,
                "SSH 서버에서 접근할 대상 호스트",
                "예 127.0.0.1 또는 db.internal",
                102,
                156,
                253,
            ),
            (PORT, "대상 포트", "예 5432", 265, 71, 5),
        ] {
            win::item(hwnd, -1, "static", title, 0, [x, 38, width, 13]);
            let field = win::item(
                hwnd,
                id,
                "edit",
                "",
                WS_TABSTOP | ES_AUTOHSCROLL as u32,
                [x, 52, width, 23],
            );
            SendMessageW(field, EM_SETLIMITTEXT, limit, 0);
            SendMessageW(field, EM_SETCUEBANNER, 1, win::wide(cue).as_ptr() as isize);
        }
        for (id, text, x) in [
            (ADD, "규칙 추가", 14),
            (UPDATE, "규칙 수정", 77),
            (DELETE, "규칙 삭제", 140),
        ] {
            win::item(hwnd, id, "button", text, WS_TABSTOP, [x, 82, 56, 20]);
        }
        win::item(
            hwnd,
            -1,
            "static",
            "등록된 포워딩 규칙",
            0,
            [14, 113, 324, 14],
        );
        let list = win::item(
            hwnd,
            RULES,
            "listbox",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32
                | crate::theme::TEXT_LIST,
            [14, 132, 322, 87],
        );
        SendMessageW(list, LB_SETITEMHEIGHT, 0, 25);
        win::item(hwnd, STATUS, "static", "", 0, [14, 226, 322, 20]);
        win::item(
            hwnd,
            IDOK,
            "button",
            "적용",
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            [210, 254, 59, 20],
        );
        win::item(
            hwnd,
            IDCANCEL,
            "button",
            "취소",
            WS_TABSTOP,
            [277, 254, 59, 20],
        );
        let state = &*(lp as *const RefCell<Rules>);
        refresh(hwnd, &state.borrow().items, None);
        SetFocus(GetDlgItem(hwnd, LISTEN));
        return 0;
    }
    if msg == WM_CLOSE || (msg == WM_COMMAND && wp as u16 as i32 == IDCANCEL) {
        EndDialog(hwnd, 0);
        return 1;
    }
    if msg == WM_MEASUREITEM && wp == RULES as usize && lp != 0 {
        (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = 25;
        return 1;
    }
    if msg == WM_DRAWITEM && wp == RULES as usize && lp != 0 {
        draw_rule(&*(lp as *const DRAWITEMSTRUCT));
        return 1;
    }
    if msg != WM_COMMAND {
        return 0;
    }
    let Some(state) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Rules>).as_ref()
    else {
        return 0;
    };
    let id = wp as u16 as i32;
    let list = GetDlgItem(hwnd, RULES);
    let selected = usize::try_from(SendMessageW(list, LB_GETCURSEL, 0, 0)).ok();
    if id == RULES && wp >> 16 == LBN_SELCHANGE as usize {
        let rules = state.borrow();
        set_fields(hwnd, selected.and_then(|index| rules.items.get(index)));
        return 1;
    }
    if !matches!(id, ADD | UPDATE | DELETE | IDOK) {
        return 0;
    }
    let input = [LISTEN, HOST, PORT].map(|field| win::text(GetDlgItem(hwnd, field)));
    let mut rules = state.borrow_mut();
    let selected = selected.filter(|&index| index < rules.items.len());
    let result = match id {
        ADD => upsert(&mut rules.items, None, &input),
        UPDATE => selected.map_or(Ok(()), |index| {
            upsert(&mut rules.items, Some(index), &input)
        }),
        DELETE => {
            if let Some(index) = selected {
                rules.items.remove(index);
            }
            Ok(())
        }
        IDOK if !input.iter().all(|field| field.trim().is_empty())
            && input != fields(selected.and_then(|index| rules.items.get(index))) =>
        {
            upsert(&mut rules.items, selected, &input)
        }
        _ => Ok(()),
    };
    if let Err(message) = result {
        win::set_text(GetDlgItem(hwnd, STATUS), &message);
    } else if id == IDOK {
        rules.result = Some(format_rules(Some(&value(&rules.items))));
        EndDialog(hwnd, 1);
    } else {
        win::set_text(GetDlgItem(hwnd, STATUS), "");
        refresh(
            hwnd,
            &rules.items,
            if id == UPDATE { selected } else { None },
        );
        SetFocus(GetDlgItem(hwnd, LISTEN));
    }
    1
}

unsafe fn draw_rule(draw: &DRAWITEMSTRUCT) {
    let chosen = draw.itemState & ODS_SELECTED != 0;
    let color = crate::theme::row_background(draw.hDC, &draw.rcItem, chosen);
    let length = SendMessageW(draw.hwndItem, LB_GETTEXTLEN, draw.itemID as usize, 0);
    if length < 0 {
        return;
    }
    let mut text = vec![0u16; length as usize + 1];
    if SendMessageW(
        draw.hwndItem,
        LB_GETTEXT,
        draw.itemID as usize,
        text.as_mut_ptr() as isize,
    ) < 0
    {
        return;
    }
    let row = String::from_utf16_lossy(&text[..length as usize]);
    let width = draw.rcItem.right - draw.rcItem.left;
    let edges = [0, width * 27 / 100, width * 78 / 100, width];
    for (text, edges) in row.split('\t').zip(edges.windows(2)) {
        let mut bounds = RECT {
            left: draw.rcItem.left + edges[0] + 4,
            right: draw.rcItem.left + edges[1] - 5,
            ..draw.rcItem
        };
        crate::theme::label(
            draw.hDC,
            crate::fonts::ui_font(),
            &mut bounds,
            &win::wide(text),
            color,
            DT_LEFT,
        );
    }
    if draw.itemState & ODS_FOCUS != 0 && !chosen {
        crate::theme::row_focus(draw.hDC, &draw.rcItem);
    }
}

pub(super) unsafe fn edit(owner: HWND, rules: String) -> Option<String> {
    let rules = parse_rules(&rules).ok();
    let state = RefCell::new(Rules {
        items: local_forwards(rules.as_ref()).unwrap_or_default(),
        result: None,
    });
    (win::modal(
        owner,
        350,
        287,
        Some(dialog),
        std::ptr::from_ref(&state) as isize,
    ) == 1)
        .then(|| state.into_inner().result)
        .flatten()
}

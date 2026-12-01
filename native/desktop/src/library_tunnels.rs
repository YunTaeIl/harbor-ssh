use harbor_profile_store::{local_forwards, LocalForward};
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::win;

const RULES: i32 = 710;
const STATUS: i32 = 711;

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

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
            let initial = &*(lp as *const String);
            crate::theme::window(hwnd);
            win::set_text(hwnd, "SSH 로컬 포트 포워딩");
            win::item(
                hwnd,
                -1,
                "static",
                "이 PC의 127.0.0.1 포트를 SSH 서버가 접근할 수 있는 주소로 연결합니다.",
                0,
                [12, 12, 300, 14],
            );
            win::item(
                hwnd,
                -1,
                "static",
                "한 줄에 로컬 포트, 대상 호스트, 대상 포트    예  15432 127.0.0.1 5432",
                0,
                [12, 31, 300, 14],
            );
            let input = win::item(
                hwnd,
                RULES,
                "edit",
                initial,
                WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                [12, 50, 300, 113],
            );
            SendMessageW(input, EM_SETLIMITTEXT, 8192, 0);
            crate::theme::scrollbars(input);
            win::item(hwnd, STATUS, "static", "", 0, [12, 171, 300, 20]);
            win::item(
                hwnd,
                IDCANCEL,
                "button",
                "취소",
                WS_TABSTOP,
                [12, 197, 54, 18],
            );
            win::item(
                hwnd,
                IDOK,
                "button",
                "적용",
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                [258, 197, 54, 18],
            );
            SetFocus(input);
            0
        }
        WM_COMMAND if wp as u16 as i32 == IDOK => {
            let text = win::text(GetDlgItem(hwnd, RULES));
            match parse_rules(&text) {
                Ok(value) => {
                    let result = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut String;
                    if let Some(result) = result.as_mut() {
                        *result = format_rules(Some(&value));
                    }
                    EndDialog(hwnd, 1);
                }
                Err(error) => win::set_text(GetDlgItem(hwnd, STATUS), &error),
            }
            1
        }
        WM_COMMAND if wp as u16 as i32 == RULES && wp >> 16 == EN_CHANGE as usize => {
            win::set_text(GetDlgItem(hwnd, STATUS), "");
            1
        }
        WM_CLOSE => EndDialog(hwnd, 0) as isize,
        WM_COMMAND if wp as u16 as i32 == IDCANCEL => EndDialog(hwnd, 0) as isize,
        _ => 0,
    }
}

pub(super) unsafe fn edit(owner: HWND, mut rules: String) -> Option<String> {
    (win::modal(
        owner,
        324,
        226,
        Some(dialog),
        &mut rules as *mut String as isize,
    ) == 1)
        .then_some(rules)
}

use std::{
    cell::RefCell,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::null,
};

use harbor_ssh_transport::RemoteEntry;
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::HWND as ComWindow,
        System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER},
        UI::Shell::{
            FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
            FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
            SIGDN_FILESYSPATH,
        },
    },
};
use windows_sys::Win32::{
    Foundation::*,
    UI::{
        Controls::{
            TaskDialogIndirect, EM_SETLIMITTEXT, EM_SETSEL, TASKDIALOGCONFIG, TASKDIALOG_BUTTON,
            TDCBF_CANCEL_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_USE_COMMAND_LINKS,
        },
        Input::KeyboardAndMouse::SetFocus,
        Shell::{SHOpenWithDialog, OAIF_EXEC, OPENASINFO},
        WindowsAndMessaging::*,
    },
};

use crate::library_ui::win::{item, modal, set_text, text};
use crate::services_tools::{entry_cells, pick_folder_at};

const OK: i32 = 1;
const CANCEL: i32 = 2;
const INPUT: i32 = 180;
const ERROR: i32 = 181;
const FIRST_BIT: i32 = 190;
const CHECKED: usize = 1;
const SINGLE_LINE: u32 = 0x80 | 0x4000; // SS_NOPREFIX | SS_ENDELLIPSIS

enum Form<'a> {
    Rename(&'a RemoteEntry),
    DownloadName(&'a str, &'a Path),
    Permissions(&'a RemoteEntry, u32),
    Properties(&'a RemoteEntry),
}

struct Dialog<'a> {
    form: Form<'a>,
    result: RefCell<Option<String>>,
}

pub unsafe fn rename(owner: HWND, entry: &RemoteEntry) -> Option<String> {
    show(owner, Form::Rename(entry), 103)
}

pub unsafe fn download_name(owner: HWND, name: &str, folder: &Path) -> Option<String> {
    show(owner, Form::DownloadName(name, folder), 103)
}

pub enum Conflict {
    Overwrite,
    Rename,
    AutoNumber,
}

pub unsafe fn download_conflict(owner: HWND, path: &Path, can_overwrite: bool) -> Option<Conflict> {
    const OVERWRITE: i32 = 51;
    const RENAME: i32 = 52;
    const NUMBER: i32 = 53;
    use windows_sys::core::w;
    let mut buttons = Vec::with_capacity(3);
    if can_overwrite {
        buttons.push(TASKDIALOG_BUTTON {
            nButtonID: OVERWRITE,
            pszButtonText: w!("덮어쓰기\n다운로드가 끝나면 기존 파일을 교체합니다."),
        });
    }
    buttons.extend([
        TASKDIALOG_BUTTON {
            nButtonID: RENAME,
            pszButtonText: w!("이름 변경\n새 파일 이름을 입력합니다."),
        },
        TASKDIALOG_BUTTON {
            nButtonID: NUMBER,
            pszButtonText: w!("자동 번호 붙이기\n파일 이름 끝에 (1), (2)처럼 번호를 붙입니다."),
        },
    ]);
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: w!("다운로드 이름 충돌"),
        pszMainInstruction: w!("같은 이름의 항목이 있습니다"),
        pszContent: destination.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCANCEL,
        ..Default::default()
    };
    let mut button = 0;
    if TaskDialogIndirect(
        &config,
        &mut button,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ) < 0
    {
        return None;
    }
    match button {
        OVERWRITE if can_overwrite => Some(Conflict::Overwrite),
        RENAME => Some(Conflict::Rename),
        NUMBER => Some(Conflict::AutoNumber),
        _ => None,
    }
}

pub unsafe fn permissions(owner: HWND, entry: &RemoteEntry, mode: u32) -> Option<u32> {
    parse_mode(&show(owner, Form::Permissions(entry, mode), 157)?)
}

pub unsafe fn properties(owner: HWND, entry: &RemoteEntry) {
    show(owner, Form::Properties(entry), 143);
}

fn parse_mode(value: &str) -> Option<u32> {
    if !(3..=4).contains(&value.len()) || !value.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
        return None;
    }
    u32::from_str_radix(value, 8).ok()
}

pub fn shell_path(path: &str) -> Option<String> {
    if path.chars().any(char::is_control) {
        return None;
    }
    if path
        .chars()
        .all(|c| c.is_alphanumeric() || "/._-+:@".contains(c))
    {
        Some(path.into())
    } else {
        Some(format!("'{}'", path.replace('\'', "'\\''")))
    }
}

unsafe fn show(owner: HWND, form: Form<'_>, height: i16) -> Option<String> {
    let dialog = Dialog {
        form,
        result: RefCell::new(None),
    };
    modal(
        owner,
        289,
        height,
        Some(dialog_proc),
        (&dialog as *const Dialog) as isize,
    );
    dialog.result.into_inner()
}

unsafe fn label(dlg: HWND, caption: &str, x: i32, y: i32, width: i32) {
    item(dlg, 0, "STATIC", caption, SINGLE_LINE, [x, y, width, 13]);
}

unsafe fn set_checks(dlg: HWND, mode: u32) {
    for index in 0..9 {
        let checked = usize::from(mode & (0o400 >> index) != 0);
        SendMessageW(GetDlgItem(dlg, FIRST_BIT + index), BM_SETCHECK, checked, 0);
    }
}

unsafe fn setup(dlg: HWND, form: &Form<'_>) -> HWND {
    crate::theme::window(dlg);
    let (title, button_y, editable) = match form {
        Form::Rename(entry) => {
            name_fields(dlg, &entry.path, &entry.name);
            ("이름 변경", 80, true)
        }
        Form::DownloadName(name, folder) => {
            name_fields(dlg, &folder.display().to_string(), name);
            ("다운로드 이름 변경", 80, true)
        }
        Form::Permissions(entry, mode) => {
            label(dlg, &entry.path, 12, 11, 264);
            for (col, title) in ["읽기", "쓰기", "실행"].into_iter().enumerate() {
                label(dlg, title, 92 + col as i32 * 55, 31, 46);
            }
            for (row, role) in ["소유자", "그룹", "기타 사용자"].into_iter().enumerate() {
                let y = 48 + row as i32 * 16;
                label(dlg, role, 12, y + 1, 75);
                for (col, name) in ["읽기", "쓰기", "실행"].into_iter().enumerate() {
                    let index = (row * 3 + col) as i32;
                    item(
                        dlg,
                        FIRST_BIT + index,
                        "BUTTON",
                        name,
                        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                        [90 + col as i32 * 55, y, 48, 14],
                    );
                }
            }
            label(dlg, "8진수", 12, 101, 40);
            let edit = item(
                dlg,
                INPUT,
                "EDIT",
                &format!("{:04o}", mode & 0o7777),
                WS_TABSTOP | ES_AUTOHSCROLL as u32,
                [55, 97, 50, 17],
            );
            SendMessageW(edit, EM_SETLIMITTEXT, 4, 0);
            set_checks(dlg, *mode);
            ("권한 변경", 137, true)
        }
        Form::Properties(entry) => {
            let [name, size, date, permissions, kind] = entry_cells(entry);
            label(dlg, &name, 12, 12, 264);
            let path = entry
                .path
                .chars()
                .map(|ch| if ch.is_control() { '�' } else { ch })
                .collect::<String>();
            item(
                dlg,
                INPUT,
                "EDIT",
                &path,
                WS_TABSTOP | (ES_READONLY | ES_AUTOHSCROLL) as u32,
                [12, 29, 264, 17],
            );
            for (index, (label_text, value)) in [
                ("종류", kind),
                ("크기", size),
                ("수정 날짜", date),
                ("권한", permissions),
            ]
            .into_iter()
            .enumerate()
            {
                let y = 54 + index as i32 * 15;
                label(dlg, label_text, 12, y, 67);
                label(dlg, &value, 84, y, 192);
            }
            ("원격 파일 속성", 120, false)
        }
    };
    set_text(dlg, title);
    if editable {
        item(
            dlg,
            ERROR,
            "STATIC",
            "",
            SINGLE_LINE,
            [12, button_y - 13, 264, 13],
        );
    }
    let primary = item(
        dlg,
        OK,
        "BUTTON",
        if editable { "적용" } else { "닫기" },
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        [if editable { 166 } else { 222 }, button_y, 54, 16],
    );
    if editable {
        item(
            dlg,
            CANCEL,
            "BUTTON",
            "취소",
            WS_TABSTOP,
            [222, button_y, 54, 16],
        );
        GetDlgItem(dlg, INPUT)
    } else {
        primary
    }
}

unsafe fn name_fields(dlg: HWND, path: &str, name: &str) {
    label(dlg, path, 12, 11, 264);
    label(dlg, "새 이름", 12, 32, 264);
    let edit = item(
        dlg,
        INPUT,
        "EDIT",
        name,
        WS_TABSTOP | ES_AUTOHSCROLL as u32,
        [12, 47, 264, 17],
    );
    SendMessageW(edit, EM_SETLIMITTEXT, 255, 0);
    SendMessageW(edit, EM_SETSEL, 0, -1);
}

unsafe extern "system" fn dialog_proc(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, lp);
        let dialog = &*(lp as *const Dialog);
        SetFocus(setup(dlg, &dialog.form));
        return 0;
    }
    if msg == WM_CLOSE || (msg == WM_COMMAND && wp as u16 as i32 == CANCEL) {
        EndDialog(dlg, 0);
        return 1;
    }
    if msg != WM_COMMAND {
        return 0;
    }
    let ptr = GetWindowLongPtrW(dlg, GWLP_USERDATA) as *const Dialog;
    let Some(dialog) = ptr.as_ref() else { return 0 };
    let id = wp as u16 as i32;
    let code = (wp >> 16) as u16 as u32;
    let edit = GetDlgItem(dlg, INPUT);
    if id == INPUT && code == EN_CHANGE {
        set_text(GetDlgItem(dlg, ERROR), "");
    }
    if let Form::Permissions(_, initial) = dialog.form {
        if id == INPUT && code == EN_CHANGE {
            if let Some(mode) = parse_mode(&text(edit)) {
                set_checks(dlg, mode);
            }
        }
        if (FIRST_BIT..FIRST_BIT + 9).contains(&id) && code == BN_CLICKED {
            let mut mode = parse_mode(&text(edit)).unwrap_or(initial) & 0o7000;
            for index in 0..9 {
                if SendMessageW(GetDlgItem(dlg, FIRST_BIT + index), BM_GETCHECK, 0, 0)
                    == CHECKED as isize
                {
                    mode |= 0o400 >> index;
                }
            }
            set_text(edit, &format!("{mode:04o}"));
            return 1;
        }
    }
    if id != OK {
        return 0;
    }
    let value = text(edit);
    let validation = match dialog.form {
        Form::Rename(_)
            if matches!(value.as_str(), "" | "." | "..")
                || value.contains('/')
                || value.chars().any(char::is_control) =>
        {
            Some("빈 이름, /, 제어문자는 사용할 수 없습니다.")
        }
        Form::Permissions(..) if parse_mode(&value).is_none() => {
            Some("0000~7777 사이의 8진수 3~4자리를 입력하세요.")
        }
        Form::DownloadName(_, _)
            if harbor_ssh_transport::validate_download_name(&value).is_err() =>
        {
            Some("Windows에서 사용할 수 있는 파일 이름을 입력하세요.")
        }
        Form::DownloadName(_, folder) if std::fs::symlink_metadata(folder.join(&value)).is_ok() => {
            Some("같은 이름의 파일 또는 폴더가 이미 있습니다.")
        }
        _ => None,
    };
    if let Some(problem) = validation {
        set_text(GetDlgItem(dlg, ERROR), problem);
        SetFocus(edit);
    } else {
        dialog.result.replace(Some(value));
        EndDialog(dlg, 1);
    }
    1
}

pub unsafe fn download_folder(owner: HWND, start: &Path) -> Option<PathBuf> {
    let Ok(dialog) =
        CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
    else {
        return pick_folder_at(owner, Some(start));
    };
    dialog
        .SetTitle(windows::core::w!("다운로드할 폴더 선택"))
        .ok()?;
    dialog
        .SetOkButtonLabel(windows::core::w!("여기에 다운로드"))
        .ok()?;
    let options = dialog.GetOptions().ok()?
        | FOS_PICKFOLDERS
        | FOS_FORCEFILESYSTEM
        | FOS_PATHMUSTEXIST
        | FOS_NOCHANGEDIR;
    dialog.SetOptions(options).ok()?;
    if start.is_absolute() {
        let start: Vec<u16> = start.as_os_str().encode_wide().chain([0]).collect();
        if let Ok(folder) =
            SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(start.as_ptr()), None)
        {
            let _ = dialog.SetFolder(&folder);
        }
    }
    dialog.Show(Some(ComWindow(owner))).ok()?;
    let path = dialog
        .GetResult()
        .ok()?
        .GetDisplayName(SIGDN_FILESYSPATH)
        .ok()?;
    let local = PathBuf::from(std::ffi::OsString::from_wide(path.as_wide()));
    CoTaskMemFree(Some(path.0.cast()));
    local.is_absolute().then_some(local)
}

pub unsafe fn open_local(owner: HWND, path: &Path) -> Result<(), String> {
    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let code = SHOpenWithDialog(
        owner,
        &OPENASINFO {
            pcszFile: file.as_ptr(),
            pcszClass: null(),
            oaifInFlags: OAIF_EXEC,
        },
    );
    if code >= 0 || code == 0x800704c7u32 as i32 {
        Ok(())
    } else {
        Err(format!(
            "Windows 연결 프로그램을 열 수 없습니다. (0x{:08X})",
            code as u32
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_mode_and_path_entry_reject_unintended_keystrokes() {
        assert_eq!(parse_mode("4750"), Some(0o4750));
        for invalid in ["888", "77", "-777", "07777", " 644"] {
            assert_eq!(parse_mode(invalid), None);
        }
        assert_eq!(
            shell_path("/tmp/a file'$b").as_deref(),
            Some("'/tmp/a file'\\''$b'")
        );
        assert_eq!(shell_path("/tmp/a\nnext"), None);
    }
}

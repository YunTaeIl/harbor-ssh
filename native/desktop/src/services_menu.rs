use std::{
    path::PathBuf,
    ptr::null,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use harbor_ssh_transport::{RemoteChange, RemoteEntry};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{ClientToScreen, ScreenToClient},
    UI::{Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

use super::{
    current_path, download_batch, find_panel, get, open_directory, row_entry, selected_entries,
    set_status, set_text, table, wide, Panel, ID_LIST, ID_TRANSFER_STATUS,
};
use crate::services_dialogs as dialogs;

const OPEN: u32 = 1;
const DOWNLOAD: u32 = 2;
const DELETE: u32 = 3;
const RENAME: u32 = 4;
const COPY: u32 = 5;
const PASTE: u32 = 6;
const PROPERTIES: u32 = 7;
const PERMISSIONS: u32 = 8;

pub(super) unsafe fn context(hwnd: HWND, list: HWND, mut screen: POINT) {
    let Some(p) = find_panel(hwnd).filter(|p| !p.pending.get() && list == get(hwnd, ID_LIST))
    else {
        return;
    };
    let row = if screen.x == -1 && screen.y == -1 {
        let row = table::selected_row(list);
        let Some(at) = table::row_anchor(list, row) else {
            return;
        };
        screen = at;
        row
    } else {
        let mut local = screen;
        if ScreenToClient(list, &mut local) == 0 {
            return;
        }
        table::hit_row(list, local)
    };
    let Some(entry) = row_entry(&p, list, row) else {
        return;
    };
    table::select_for_context(list, row);
    let selected = selected_entries(&p);
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let transferable = entry.file || entry.dir;
    let root = GetAncestor(hwnd, GA_ROOT);
    let multi_download = format!(
        "선택 항목 {}개 다운로드…",
        selected.iter().filter(|e| e.dir || e.file).count()
    );
    let multi_delete = format!("선택 항목 {}개 삭제…", selected.len());
    let single = [
        (OPEN, "열기", transferable),
        (DOWNLOAD, "다운로드…", transferable),
        (0, "", true),
        (DELETE, "삭제…", true),
        (RENAME, "이름 변경…", true),
        (0, "", true),
        (COPY, "파일 경로 복사", true),
        (
            PASTE,
            "터미널에 파일 경로 입력",
            dialogs::shell_path(&entry.path).is_some(),
        ),
        (0, "", true),
        (PROPERTIES, "속성", true),
        (PERMISSIONS, "권한…", transferable && entry.mode.is_some()),
    ];
    let multi = [
        (
            DOWNLOAD,
            multi_download.as_str(),
            selected.iter().any(|e| e.dir || e.file),
        ),
        (DELETE, multi_delete.as_str(), true),
    ];
    for &(command, label, enabled) in if selected.len() > 1 {
        &multi[..]
    } else {
        &single[..]
    } {
        if command == 0 {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
        } else {
            AppendMenuW(
                menu,
                MF_STRING | if enabled { 0 } else { MF_GRAYED },
                command as usize,
                wide(label).as_ptr(),
            );
        }
    }
    if selected.len() == 1 {
        SetMenuDefaultItem(menu, OPEN, 0);
    }
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        screen.x,
        screen.y,
        0,
        root,
        null(),
    ) as u32;
    DestroyMenu(menu);
    if command != 0 && alive(&p) {
        match command {
            DOWNLOAD => {
                let initial = p.dest.borrow().clone();
                if let Some(dest) = dialogs::download_folder(root, &initial).filter(|_| alive(&p)) {
                    download_batch(&p, selected, dest);
                }
            }
            DELETE => delete(&p, selected),
            _ => action(&p, root, entry, command),
        }
    }
}

pub(super) unsafe fn delete(p: &Rc<Panel>, entries: Vec<RemoteEntry>) {
    let Some(dir) = current_path(p).filter(|_| !entries.is_empty() && !p.pending.get()) else {
        return;
    };
    let count = entries.len();
    let mut names: Vec<_> = entries
        .iter()
        .take(6)
        .map(|entry| entry.name.clone())
        .collect();
    if count > names.len() {
        names.push(format!("외 {}개", count - names.len()));
    }
    let detail = if entries.iter().any(|entry| entry.dir) {
        "\n선택한 폴더의 하위 항목도 삭제됩니다."
    } else {
        ""
    };
    let confirmation = format!(
        "선택한 원격 항목 {count}개를 삭제할까요?{detail}\n\n{}",
        names.join("\n")
    );
    if MessageBoxW(
        GetAncestor(p.hwnd, GA_ROOT),
        wide(&confirmation).as_ptr(),
        wide("원격 항목 삭제").as_ptr(),
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    ) == IDYES
        && alive(p)
    {
        let entries = entries
            .into_iter()
            .map(|entry| (entry.path, entry.dir))
            .collect();
        if p.actions.borrow_mut().delete(entries, dir) {
            set_text(p.hwnd, ID_TRANSFER_STATUS, &format!("{count}개 삭제 중…"));
        } else {
            set_status(p, "진행 중인 원격 파일 작업이 끝난 뒤 다시 시도하세요.");
        }
    }
}

pub(super) unsafe fn right_click(hwnd: HWND, list: HWND, mut at: POINT) {
    if ClientToScreen(list, &mut at) != 0 {
        context(hwnd, list, at);
    }
}

pub(super) unsafe fn middle_click(hwnd: HWND, list: HWND, at: POINT) {
    if let Some(panel) = find_panel(hwnd).filter(|p| !p.pending.get()) {
        if let Some(entry) = row_entry(&panel, list, table::hit_row(list, at)) {
            paste_path(&panel, &entry.path);
        }
    }
}

fn alive(p: &Rc<Panel>) -> bool {
    unsafe { find_panel(p.hwnd).is_some_and(|live| Rc::ptr_eq(&live, p)) }
}

unsafe fn paste_path(p: &Panel, path: &str) {
    if let Some(text) = dialogs::shell_path(path) {
        SetFocus(p.owner);
        crate::deliver_paste(p.owner, &text);
    } else {
        set_status(p, "제어 문자가 있는 경로는 클립보드에 복사하세요.");
    }
}

unsafe fn action(p: &Rc<Panel>, root: HWND, entry: RemoteEntry, command: u32) {
    match command {
        OPEN if entry.dir => open_directory(p, Some(entry)),
        OPEN if entry.file => match open_directory_for_copy() {
            Ok(folder) => p.actions.borrow_mut().open(entry.path, folder, &entry.name),
            Err(error) => set_status(p, &format!("열기 실패 · {error}")),
        },
        RENAME => {
            if let Some(new) = dialogs::rename(root, &entry).filter(|_| alive(p)) {
                if new != entry.name {
                    mutate(p, entry.path, "이름 변경", RemoteChange::Rename(new));
                }
            }
        }
        COPY => {
            let copied = crate::copy_text(root, &entry.path);
            set_status(
                p,
                if copied {
                    "파일 경로를 복사했습니다."
                } else {
                    "클립보드를 열 수 없습니다."
                },
            );
        }
        PASTE => paste_path(p, &entry.path),
        PROPERTIES => dialogs::properties(root, &entry),
        PERMISSIONS if entry.file || entry.dir => {
            if let Some(previous) = entry.mode.map(|mode| mode & 0o7777) {
                if let Some(mode) =
                    dialogs::permissions(root, &entry, previous).filter(|_| alive(p))
                {
                    if mode != previous {
                        mutate(p, entry.path, "권한 변경", RemoteChange::Permissions(mode));
                    }
                }
            }
        }
        _ => {}
    }
}

unsafe fn mutate(p: &Panel, path: String, label: &'static str, change: RemoteChange) {
    if let Some(dir) = current_path(p) {
        if p.actions.borrow_mut().change(path, dir, label, change) {
            set_text(p.hwnd, ID_TRANSFER_STATUS, &format!("{label} 처리 중…"));
        } else {
            set_status(p, "진행 중인 원격 파일 작업이 끝난 뒤 다시 시도하세요.");
        }
    }
}

fn open_directory_for_copy() -> std::io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path =
        std::env::temp_dir().join(format!("Harbor-SSH-open-{}-{stamp:x}", std::process::id()));
    std::fs::create_dir(&path)?;
    Ok(path)
}

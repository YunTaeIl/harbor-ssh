use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::services_actions::{Actions, DownloadRequest, Event};
use crate::services_preferences::{save_download_folder, saved_download_folder};
use crate::services_table::{self as table, Sort};
use crate::services_tools::{
    default_download_folder, entry_cells, metrics_text, pick_files, pick_folder, pick_folder_at,
};

#[path = "services_directory.rs"]
mod directory;
#[path = "services_menu.rs"]
mod menu;
#[path = "services_drag.rs"]
mod services_drag;

const CLS: &str = "HarborSessionServices";
const TITLE: &str = "원격 파일 및 서버 상태";
const TIMER_ID: usize = 1;
const BEGIN_DRAG: u32 = WM_APP + 1;

const ID_PARENT: i32 = 100;
const ID_PATH: i32 = 101;
const ID_GO: i32 = 102;
const ID_REFRESH: i32 = 103;
const ID_LIST: i32 = 104;
const ID_UPLOAD_FILE: i32 = 105;
const ID_UPLOAD_FOLDER: i32 = 106;
const ID_DOWNLOAD: i32 = 107;
const ID_CHOOSE_DEST: i32 = 108;
const ID_DEST: i32 = 109;
const ID_METRICS: i32 = 110;
const ID_STATUS: i32 = 111;
const ID_HISTORY: i32 = 112;
const ID_FOLLOW: i32 = 115;
const ID_TRANSFER_STATUS: i32 = 119;
const ID_HEADING: i32 = 120;

thread_local! {
    static PANELS: RefCell<HashMap<usize, Rc<Panel>>> = RefCell::new(HashMap::new());
}

struct Panel {
    hwnd: HWND,
    owner: HWND,
    actions: RefCell<Actions>,
    remote: RefCell<Option<harbor_ssh_transport::RemoteList>>,
    requested_path: RefCell<String>,
    pending: Cell<bool>,
    sort: Cell<Sort>,
    table_width: Cell<i32>,
    table_busy: Cell<bool>,
    selection_before_reload: RefCell<Vec<String>>,
    drag_entry: RefCell<Option<harbor_ssh_transport::RemoteEntry>>,
    docked: bool,
    metrics_here: Cell<bool>,
    history_indices: RefCell<HashMap<u64, i32>>,
    expanded: Cell<bool>,
    active: Cell<bool>,
    pending_follow: RefCell<Option<String>>,
    directory_watch: RefCell<directory::DirectoryWatch>,
    font: HFONT,
    dest: RefCell<PathBuf>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn get(hwnd: HWND, id: i32) -> HWND {
    GetDlgItem(hwnd, id)
}

unsafe fn set_text(hwnd: HWND, id: i32, s: &str) {
    let w = wide(s);
    SetWindowTextW(get(hwnd, id), w.as_ptr());
}

unsafe fn text_of(hwnd: HWND, id: i32) -> String {
    let h = get(hwnd, id);
    let n = GetWindowTextLengthW(h);
    let mut buf = vec![0u16; (n + 1) as usize];
    let r = GetWindowTextW(h, buf.as_mut_ptr(), n + 1);
    String::from_utf16_lossy(&buf[..r as usize])
}

unsafe fn create_children(p: &Panel) {
    let hwnd = p.hwnd;
    let controls = [
        (ID_PARENT, "BUTTON", "상위", WS_TABSTOP),
        (
            ID_PATH,
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32 | WS_BORDER,
        ),
        (ID_GO, "BUTTON", "이동", WS_TABSTOP),
        (ID_REFRESH, "BUTTON", "새로고침", WS_TABSTOP),
        (ID_UPLOAD_FILE, "BUTTON", "파일 올리기", WS_TABSTOP),
        (ID_UPLOAD_FOLDER, "BUTTON", "폴더 올리기", WS_TABSTOP),
        (ID_DOWNLOAD, "BUTTON", "선택 다운로드", WS_TABSTOP),
        (ID_CHOOSE_DEST, "BUTTON", "저장 위치 변경", WS_TABSTOP),
        // SS_PATHELLIPSIS | SS_NOPREFIX keeps the path on the available single line.
        (ID_DEST, "STATIC", "", 0x8000 | 0x80),
        (
            ID_LIST,
            "SysListView32",
            "",
            WS_TABSTOP | WS_BORDER | LVS_REPORT | LVS_SHOWSELALWAYS,
        ),
        (
            ID_FOLLOW,
            "BUTTON",
            "터미널 경로 따라가기",
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        ),
        (ID_TRANSFER_STATUS, "STATIC", "전송 대기", 0x80), // SS_NOPREFIX
        (ID_METRICS, "STATIC", "서버 상태 측정 중", 0),
        (ID_STATUS, "STATIC", "", 0x8000 | 0x80), // SS_PATHELLIPSIS | SS_NOPREFIX
        (ID_HEADING, "STATIC", "원격 파일", 0),
        (
            ID_HISTORY,
            "LISTBOX",
            "",
            WS_TABSTOP
                | WS_HSCROLL
                | WS_VSCROLL
                | WS_BORDER
                | LBS_NOINTEGRALHEIGHT as u32
                | crate::theme::TEXT_LIST,
        ),
    ];
    for (id, class, mut label, style) in controls {
        if (p.docked && id == ID_HISTORY) || (!p.docked && id == ID_HEADING) {
            continue;
        }
        if p.docked {
            label = match id {
                ID_DOWNLOAD => "다운로드",
                ID_CHOOSE_DEST => "저장 위치",
                ID_REFRESH => "갱신",
                _ => label,
            };
        }
        let control = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            hwnd,
            id as usize as _,
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        SendMessageW(control, WM_SETFONT, p.font as usize, 0);
        if style & WS_BORDER != 0 {
            crate::theme::field(control);
        }
        if id == ID_PATH {
            crate::theme::center_edit(control);
        }
        if id == ID_METRICS {
            crate::metrics_view::attach(control);
        }
        if id == ID_HISTORY {
            crate::theme::text_list(control);
            crate::theme::scrollbars(control);
        }
        if id == ID_LIST {
            table::setup(control);
            crate::theme::scrollbars(control);
        }
    }
}

// Match the saved Electron CSS width to the Win32 client area, excluding its frame.
#[link(name = "user32")]
extern "system" {
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn AdjustWindowRectExForDpi(
        rect: *mut RECT,
        style: u32,
        menu: i32,
        exstyle: u32,
        dpi: u32,
    ) -> i32;
}
const STYLE: u32 = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
const EXSTYLE: u32 = WS_EX_CONTROLPARENT;

unsafe fn dpi(hwnd: HWND) -> i32 {
    let dpi = GetDpiForWindow(hwnd) as i32;
    if dpi > 0 {
        dpi
    } else {
        96
    }
}
fn scaled(n: i32, from: i32, to: i32) -> i32 {
    ((i64::from(n) * i64::from(to) + i64::from(from) / 2) / i64::from(from)) as i32
}
pub unsafe fn from_dip(hwnd: HWND, value: i32) -> i32 {
    scaled(value, 96, dpi(hwnd))
}

pub unsafe fn to_dip(hwnd: HWND, value: i32) -> i32 {
    scaled(value, dpi(hwnd), 96)
}
unsafe fn outer_size(hwnd: HWND, width: i32, height: i32) -> (i32, i32) {
    let d = dpi(hwnd);
    let mut r = RECT {
        left: 0,
        top: 0,
        right: scaled(width, 96, d),
        bottom: scaled(height, 96, d),
    };
    AdjustWindowRectExForDpi(&mut r, STYLE, 0, EXSTYLE, d as u32);
    (r.right - r.left, r.bottom - r.top)
}

unsafe fn layout(p: &Panel) {
    let hwnd = p.hwnd;
    let mut r = RECT::default();
    GetClientRect(hwnd, &mut r);
    let d = dpi(hwnd);
    let w = scaled(r.right, d, 96);
    let h = scaled(r.bottom, d, 96);
    let pad = 6;
    let gap = 4;
    let row = 26;
    let inner = (w - 2 * pad).max(1);
    let place = |id, x, y, width: i32, height: i32| {
        MoveWindow(
            get(hwnd, id),
            scaled(x, 96, d),
            scaled(y, 96, d),
            scaled(width.max(1), 96, d),
            scaled(height.max(1), 96, d),
            1,
        );
    };
    let buttons = |ids: &[i32], y| {
        let columns = ids.len() as i32;
        let width = (inner - gap * (columns - 1)) / columns;
        for (i, id) in ids.iter().enumerate() {
            place(*id, pad + i as i32 * (width + gap), y, width, row);
        }
    };
    if p.docked {
        let button_width = (inner / 3).clamp(64, 90);
        place(
            ID_HEADING,
            pad,
            pad + 6,
            inner - 2 * (button_width + gap),
            row,
        );
        place(
            ID_UPLOAD_FILE,
            w - pad - 2 * button_width - gap,
            pad,
            button_width,
            row,
        );
        place(
            ID_UPLOAD_FOLDER,
            w - pad - button_width,
            pad,
            button_width,
            row,
        );
        let path_y = pad + row + gap;
        place(ID_PARENT, pad, path_y, 35, row);
        place(ID_PATH, pad + 39, path_y, inner - 39 - 97, row);
        place(ID_GO, w - pad - 93, path_y, 37, row);
        place(ID_REFRESH, w - pad - 52, path_y, 52, row);
        let follow_y = path_y + row + gap;
        place(ID_FOLLOW, pad, follow_y, inner, 20);
        let list_y = follow_y + 23;
        let footer_y = (h - pad - 25).max(list_y + 84);
        let transfer_y = footer_y - 39;
        let available = (transfer_y - 19 - list_y - 36).max(0);
        let metrics_h = if p.metrics_here.get() && available >= crate::metrics_view::HEIGHT {
            crate::metrics_view::HEIGHT
        } else {
            0
        };
        let status_y = transfer_y - 19 - metrics_h;
        place(ID_LIST, pad, list_y, inner, (status_y - list_y - 3).max(30));
        table::fit(get(hwnd, ID_LIST), scaled(inner, 96, d), &p.table_width);
        place(ID_STATUS, pad, status_y, inner, 18);
        ShowWindow(
            get(hwnd, ID_METRICS),
            if metrics_h > 0 { SW_SHOWNA } else { SW_HIDE },
        );
        place(ID_METRICS, pad, status_y + 18, inner, metrics_h);
        place(ID_TRANSFER_STATUS, pad, transfer_y, inner, 36);
        place(ID_DOWNLOAD, pad, footer_y, 76, 24);
        place(ID_CHOOSE_DEST, w - pad - 54, footer_y, 54, 24);
        place(ID_DEST, pad + 80, footer_y + 5, inner - 138, 18);
        return;
    }
    let narrow = w < 680;
    let (body_top, body_w) = if narrow {
        place(ID_PATH, pad, pad, inner - 52 - gap, row);
        place(ID_GO, w - pad - 52, pad, 52, row);
        let mut y = pad + row + gap;
        buttons(&[ID_PARENT, ID_REFRESH], y);
        y += row + gap;
        buttons(&[ID_UPLOAD_FILE, ID_UPLOAD_FOLDER], y);
        y += row + gap;
        buttons(&[ID_DOWNLOAD, ID_CHOOSE_DEST], y);
        y += row + gap;
        place(ID_DEST, pad, y, inner, 17);
        y += 19;
        place(ID_FOLLOW, pad, y, inner, row);
        y += row + gap;
        place(ID_METRICS, pad, y, inner, crate::metrics_view::HEIGHT);
        y += crate::metrics_view::HEIGHT + gap;
        (y, inner)
    } else {
        place(ID_PARENT, pad, pad, 52, row);
        place(ID_PATH, pad + 56, pad, inner - 56 - 140, row);
        place(ID_REFRESH, w - pad - 136, pad, 76, row);
        place(ID_GO, w - pad - 56, pad, 56, row);
        let y = pad + row + gap;
        let mut x = pad;
        for (id, width) in [
            (ID_UPLOAD_FILE, 86),
            (ID_UPLOAD_FOLDER, 86),
            (ID_DOWNLOAD, 104),
            (ID_CHOOSE_DEST, 104),
        ] {
            place(id, x, y, width, row);
            x += width + gap;
        }
        place(ID_DEST, x, y + 3, w - pad - x, 20);
        let top = y + row + gap;
        let aside = (inner / 4).clamp(172, 290);
        let rx = w - pad - aside;
        place(ID_FOLLOW, rx, top, aside, row);
        place(
            ID_METRICS,
            rx,
            top + row + gap,
            aside,
            crate::metrics_view::HEIGHT,
        );
        (top, inner - aside - gap)
    };
    let hist = if narrow { 72 } else { 92 };
    let history_y = (h - pad - hist).max(body_top + 87);
    let transfer_y = history_y - 38;
    let status_y = transfer_y - 20;
    place(
        ID_LIST,
        pad,
        body_top,
        body_w,
        (status_y - body_top - 4).max(30),
    );
    table::fit(get(hwnd, ID_LIST), scaled(body_w, 96, d), &p.table_width);
    place(ID_STATUS, pad, status_y, inner, 19);
    place(ID_TRANSFER_STATUS, pad, transfer_y, inner, 35);
    place(ID_HISTORY, pad, history_y, inner, hist);
}

unsafe fn measured_text(p: &Panel, text: &[u16]) -> usize {
    let dc = GetDC(p.hwnd);
    if dc.is_null() {
        return 0;
    }
    let old = SelectObject(dc, p.font as _);
    let mut extent = SIZE::default();
    GetTextExtentPoint32W(
        dc,
        text.as_ptr(),
        text.len().saturating_sub(1) as i32,
        &mut extent,
    );
    SelectObject(dc, old);
    ReleaseDC(p.hwnd, dc);
    (extent.cx + 12).max(0) as usize
}

unsafe fn append_history(p: &Panel, line: &str) {
    history_row(p, None, line);
}
unsafe fn history_row(p: &Panel, id: Option<u64>, line: &str) {
    if p.docked {
        return;
    }
    let h = get(p.hwnd, ID_HISTORY);
    let n = SendMessageW(h, LB_GETCOUNT, 0, 0) as i32;
    let previous = id.and_then(|id| p.history_indices.borrow().get(&id).copied());
    let row = previous.map(|offset| n - 1 - offset).unwrap_or(0) as usize;
    let top = SendMessageW(h, LB_GETTOPINDEX, 0, 0).max(0) as usize;
    let selection = SendMessageW(h, LB_GETCURSEL, 0, 0);
    if previous.is_some() {
        SendMessageW(h, LB_DELETESTRING, row, 0);
    }
    let w = wide(line);
    if SendMessageW(h, LB_INSERTSTRING, row, w.as_ptr() as isize) < 0 {
        return;
    }
    if let Some(id) = id {
        p.history_indices.borrow_mut().entry(id).or_insert(n);
    }
    if selection >= 0 && previous.is_some() {
        SendMessageW(h, LB_SETCURSEL, selection as usize, 0);
    }
    SendMessageW(
        h,
        LB_SETTOPINDEX,
        if previous.is_none() && top > 0 {
            top + 1
        } else {
            top
        },
        0,
    );
    let width = measured_text(p, &w);
    if width > SendMessageW(h, LB_GETHORIZONTALEXTENT, 0, 0) as usize {
        SendMessageW(h, LB_SETHORIZONTALEXTENT, width, 0);
    }
}

unsafe fn set_status(p: &Panel, s: &str) {
    set_text(p.hwnd, ID_STATUS, s);
}

unsafe fn current_path(p: &Panel) -> Option<String> {
    let r = p.remote.borrow();
    r.as_ref().map(|l| l.current.clone())
}

pub unsafe fn follow_path(owner: HWND, path: &str) {
    if let Some(panel) = for_owner(owner) {
        panel.pending_follow.replace(Some(path.to_owned()));
        apply_follow(&panel);
    }
}

unsafe fn apply_follow(p: &Panel) {
    if !p.active.get()
        || !p.expanded.get()
        || IsWindowVisible(p.hwnd) == 0
        || GetFocus() == get(p.hwnd, ID_PATH)
    {
        return;
    }
    if let Some(path) = p.pending_follow.take() {
        let current = if p.pending.get() {
            p.requested_path.borrow().clone()
        } else {
            current_path(p).unwrap_or_default()
        };
        if current != path {
            start_list(p, path);
        }
    }
}

unsafe fn poll_directory(p: &Panel) {
    let (enabled, reported) = crate::terminal_follow(p.owner, None);
    let activity = (enabled
        && reported.is_none()
        && p.active.get()
        && p.expanded.get()
        && IsWindowVisible(p.hwnd) != 0
        && IsIconic(GetAncestor(p.hwnd, GA_ROOT)) == 0)
        .then(|| crate::terminal_activity(p.owner));
    let path = p
        .directory_watch
        .borrow_mut()
        .poll(activity, &p.actions.borrow());
    if let Some(path) = path {
        p.pending_follow.replace(Some(path));
    }
    apply_follow(p);
}

unsafe fn start_list(p: &Panel, path: String) {
    set_status(p, "불러오는 중...");
    if !p.pending.get() {
        p.selection_before_reload.replace(selected_paths(p));
    }
    p.drag_entry.take();
    *p.requested_path.borrow_mut() = path.clone();
    p.pending.set(true);
    update_navigation(p);
    SendMessageW(get(p.hwnd, ID_LIST), LVM_DELETEALLITEMS, 0, 0);
    p.actions.borrow_mut().list(path);
}

unsafe fn update_navigation(p: &Panel) {
    let list = p.remote.borrow();
    let ready = !p.pending.get() && list.is_some();
    for id in [ID_UPLOAD_FILE, ID_UPLOAD_FOLDER] {
        EnableWindow(get(p.hwnd, id), ready as i32);
    }
    EnableWindow(
        get(p.hwnd, ID_PARENT),
        (ready && list.as_ref().is_some_and(|d| d.parent != d.current)) as i32,
    );
    drop(list);
    update_download(p);
}

unsafe fn update_download(p: &Panel) {
    let available =
        !p.pending.get() && selected_entries(p).iter().any(|item| item.file || item.dir);
    EnableWindow(get(p.hwnd, ID_DOWNLOAD), i32::from(available));
}

unsafe fn rebuild_table(p: &Panel, selected: &[String]) {
    let (rows, selected) = {
        let remote = p.remote.borrow();
        let Some(remote) = remote.as_ref() else {
            return;
        };
        let sort = p.sort.get();
        let mut order: Vec<_> = remote.entries.iter().enumerate().collect();
        order.sort_by(|a, b| sort.compare(a.1, b.1));
        let paths: std::collections::HashSet<_> = selected.iter().map(String::as_str).collect();
        let selected = remote
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| paths.contains(entry.path.as_str()).then_some(index))
            .collect();
        let rows: Vec<_> = order
            .into_iter()
            .map(|(index, entry)| (index, entry_cells(entry)))
            .collect();
        (rows, selected)
    };
    let list = get(p.hwnd, ID_LIST);
    p.table_busy.set(true);
    table::replace(list, &rows, &selected);
    table::sort_marker(list, p.sort.get());
    p.table_busy.set(false);
    update_download(p);
}

unsafe fn handle_event(p: &Panel, ev: Event) {
    match ev {
        Event::Listed(Ok(l)) => {
            p.pending.set(false);
            let cur = l.current.clone();
            let empty = l.entries.is_empty();
            *p.requested_path.borrow_mut() = cur.clone();
            *p.remote.borrow_mut() = Some(l);
            set_text(p.hwnd, ID_PATH, &cur);
            let selected = p.selection_before_reload.take();
            rebuild_table(p, &selected);
            set_status(
                p,
                &if empty {
                    format!("목록: {cur} · 빈 폴더")
                } else {
                    format!("목록: {cur}")
                },
            );
            update_navigation(p);
        }
        Event::Listed(Err(e)) => {
            p.pending.set(false);
            if let Some(previous) = current_path(p) {
                set_text(p.hwnd, ID_PATH, &previous);
                *p.requested_path.borrow_mut() = previous;
                let selected = p.selection_before_reload.take();
                rebuild_table(p, &selected);
            }
            update_navigation(p);
            set_status(p, &format!("목록 오류: {}", e));
            append_history(p, &format!("목록 실패: {}", e));
        }
        Event::Metrics(result) => {
            let text = match result {
                Ok(value) => metrics_text(&value),
                Err(error) => format!("메트릭 오류: {error}"),
            };
            set_text(p.hwnd, ID_METRICS, &text);
            if p.docked {
                workspace_notice(p, crate::workspace::PANE_METRICS_CHANGED);
            }
        }
        Event::Changed { dir, line } => {
            set_text(p.hwnd, ID_TRANSFER_STATUS, &line);
            append_history(p, &line);
            if !p.pending.get() && current_path(p).as_deref() == Some(dir.as_str()) {
                start_list(p, dir);
            }
        }
        Event::Job { id, line } => {
            history_row(p, Some(id), &line);
            set_text(p.hwnd, ID_TRANSFER_STATUS, &line);
        }
        Event::Completed {
            id,
            refresh_dir,
            line,
            open_local,
            conflict,
        } => {
            history_row(p, Some(id), &line);
            set_text(p.hwnd, ID_TRANSFER_STATUS, &line);
            if let Some(dir) =
                refresh_dir.filter(|dir| !p.pending.get() && current_path(p).as_ref() == Some(dir))
            {
                start_list(p, dir);
            }
            if let Some(path) = open_local {
                let root = GetAncestor(p.hwnd, GA_ROOT);
                if !root.is_null() {
                    if let Err(error) = crate::services_dialogs::open_local(root, &path) {
                        set_text(p.hwnd, ID_TRANSFER_STATUS, &error);
                        append_history(p, &error);
                    }
                }
            }
            if let Some(request) = conflict {
                choose_download(p, request);
            }
        }
    }
}

unsafe fn poll_events(p: &Panel) {
    let events = p.actions.borrow_mut().poll();
    for ev in events {
        handle_event(p, ev);
    }
}

unsafe fn selected_entry(p: &Panel) -> Option<harbor_ssh_transport::RemoteEntry> {
    let index = table::selected(get(p.hwnd, ID_LIST))?;
    p.remote.borrow().as_ref()?.entries.get(index).cloned()
}

unsafe fn selected_entries(p: &Panel) -> Vec<harbor_ssh_transport::RemoteEntry> {
    let list = get(p.hwnd, ID_LIST);
    table::selected_rows(list)
        .into_iter()
        .filter_map(|row| row_entry(p, list, row))
        .collect()
}

unsafe fn selected_paths(p: &Panel) -> Vec<String> {
    selected_entries(p)
        .into_iter()
        .map(|entry| entry.path)
        .collect()
}

unsafe fn refresh_dest(p: &Panel) {
    let d = saved_download_folder().unwrap_or_else(default_download_folder);
    *p.dest.borrow_mut() = d.clone();
    set_text(p.hwnd, ID_DEST, &format!("저장: {}", d.display()));
}

unsafe fn download_entry(p: &Panel, entry: harbor_ssh_transport::RemoteEntry, folder: PathBuf) {
    choose_download(
        p,
        DownloadRequest {
            remote: entry.path,
            folder,
            name: entry.name,
            file: entry.file,
        },
    );
}

unsafe fn download_batch(
    p: &Panel,
    entries: Vec<harbor_ssh_transport::RemoteEntry>,
    folder: PathBuf,
) {
    let mut count = 0;
    for entry in entries {
        if entry.file || entry.dir {
            if !find_panel(p.hwnd).is_some_and(|panel| std::ptr::eq(p, panel.as_ref())) {
                return;
            }
            download_entry(p, entry, folder.clone());
            count += 1;
        }
    }
    if count == 0 {
        set_status(p, "일반 파일 또는 폴더를 선택하세요.");
    }
}

unsafe fn choose_download(p: &Panel, mut request: DownloadRequest) {
    use crate::services_dialogs::{self, Conflict};
    use harbor_ssh_transport::DownloadTarget;

    let root = GetAncestor(p.hwnd, GA_ROOT);
    let mut target = DownloadTarget::Original;
    loop {
        let path = request.folder.join(&request.name);
        let existing = std::fs::symlink_metadata(&path).ok();
        let reserved = p
            .actions
            .borrow()
            .reserved_download(&request.folder, &request.name);
        if existing.is_none() && !reserved {
            break;
        }
        let can_overwrite = request.file
            && existing
                .as_ref()
                .is_none_or(|meta| meta.is_file() && !meta.file_type().is_symlink());
        match services_dialogs::download_conflict(root, &path, can_overwrite) {
            Some(Conflict::Overwrite) => {
                target = DownloadTarget::Overwrite(request.name.clone());
                break;
            }
            Some(Conflict::Rename) => {
                let Some(name) =
                    services_dialogs::download_name(root, &request.name, &request.folder)
                else {
                    return;
                };
                target = DownloadTarget::Rename(name.clone());
                request.name = name;
            }
            Some(Conflict::AutoNumber) => {
                target = DownloadTarget::AutoNumber(request.name.clone());
                break;
            }
            None => return,
        }
    }
    if find_panel(p.hwnd).is_some_and(|panel| std::ptr::eq(p, panel.as_ref())) {
        if matches!(target, DownloadTarget::Original)
            && request.remote.trim_end_matches('/').rsplit('/').next()
                != Some(request.name.as_str())
        {
            target = DownloadTarget::Rename(request.name.clone());
        }
        p.actions.borrow_mut().download(request, target);
    }
}

unsafe fn command(p: &Panel, id: i32, code: u32) {
    let hwnd = p.hwnd;
    if code != BN_CLICKED {
        return;
    }
    if p.pending.get()
        && matches!(
            id,
            ID_UPLOAD_FILE | ID_UPLOAD_FOLDER | ID_DOWNLOAD | ID_PARENT
        )
    {
        return;
    }
    match id {
        ID_GO => {
            let path = text_of(hwnd, ID_PATH);
            if !path.is_empty() {
                start_list(p, path);
            }
        }
        ID_REFRESH => {
            let dir = current_path(p).unwrap_or_else(|| ".".into());
            start_list(p, dir);
        }
        ID_PARENT => {
            let parent = p.remote.borrow().as_ref().map(|l| l.parent.clone());
            if let Some(parent) = parent {
                start_list(p, parent);
            }
        }
        ID_UPLOAD_FILE => {
            let dest = current_path(p);
            if let Some(d) = dest {
                let files = pick_files(GetAncestor(hwnd, GA_ROOT));
                for f in files {
                    p.actions.borrow_mut().upload(f, d.clone());
                }
            } else {
                set_status(p, "먼저 목록을 불러오세요");
            }
        }
        ID_UPLOAD_FOLDER => {
            let dest = current_path(p);
            if let Some(d) = dest {
                if let Some(f) = pick_folder(GetAncestor(hwnd, GA_ROOT)) {
                    p.actions.borrow_mut().upload(f, d);
                }
            } else {
                set_status(p, "먼저 목록을 불러오세요");
            }
        }
        ID_DOWNLOAD => {
            refresh_dest(p);
            let dest = p.dest.borrow().clone();
            if !dest.is_absolute() {
                set_status(p, "먼저 다운로드 저장 위치를 선택하세요.");
                return;
            }
            download_batch(p, selected_entries(p), dest);
        }
        ID_CHOOSE_DEST => {
            let previous = p.dest.borrow().clone();
            if let Some(f) = pick_folder_at(GetAncestor(hwnd, GA_ROOT), Some(&previous)) {
                match save_download_folder(&f) {
                    Ok(()) => {
                        *p.dest.borrow_mut() = f.clone();
                        set_text(hwnd, ID_DEST, &format!("저장: {}", f.display()));
                    }
                    Err(e) => set_status(p, &format!("저장 위치 오류: {}", e)),
                }
            }
        }
        ID_FOLLOW => {
            let checked =
                SendMessageW(get(hwnd, ID_FOLLOW), BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
            let (_, path) = crate::terminal_follow(p.owner, Some(checked));
            p.directory_watch
                .replace(directory::DirectoryWatch::default());
            p.pending_follow.replace(path);
            poll_directory(p);
        }
        _ => {}
    }
}

unsafe fn find_panel(hwnd: HWND) -> Option<Rc<Panel>> {
    PANELS.with(|panels| panels.borrow().get(&(hwnd as usize)).cloned())
}

unsafe fn open_directory(p: &Panel, entry: Option<harbor_ssh_transport::RemoteEntry>) {
    if let Some(entry) = entry.filter(|entry| entry.dir && !p.pending.get()) {
        start_list(p, entry.path);
    }
}

unsafe fn row_entry(p: &Panel, list: HWND, row: i32) -> Option<harbor_ssh_transport::RemoteEntry> {
    let index = table::entry_at(list, row)?;
    p.remote.borrow().as_ref()?.entries.get(index).cloned()
}

unsafe fn table_notice(p: &Panel, here: HWND, lp: LPARAM) -> LRESULT {
    let hdr = &*(lp as *const NMHDR);
    let list = hdr.hwndFrom;
    if hdr.code == NM_CUSTOMDRAW {
        return table::draw(&*(lp as *const NMLVCUSTOMDRAW));
    }
    if p.pending.get() || p.table_busy.get() {
        return 0;
    }
    match hdr.code {
        LVN_COLUMNCLICK => {
            let clicked = (*(lp as *const NMLISTVIEW)).iSubItem;
            if let Some(sort) = p.sort.get().clicked(clicked) {
                let selected = selected_paths(p);
                p.sort.set(sort);
                rebuild_table(p, &selected);
            }
        }
        LVN_ITEMCHANGED => update_download(p),
        NM_DBLCLK => {
            let row = (*(lp as *const NMITEMACTIVATE)).iItem;
            open_directory(p, row_entry(p, list, row));
        }
        NM_RCLICK => {
            menu::right_click(here, list, (*(lp as *const NMITEMACTIVATE)).ptAction);
            return 1;
        }
        LVN_BEGINDRAG => {
            let row = (*(lp as *const NMLISTVIEW)).iItem;
            if let Some(entry) = row_entry(p, list, row).filter(|entry| entry.file || entry.dir) {
                p.drag_entry.replace(Some(entry));
                PostMessageW(here, BEGIN_DRAG, 0, 0);
            }
        }
        _ => {}
    }
    0
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_CREATE => 0,
        WM_DRAWITEM if wp as i32 == ID_HISTORY && lp != 0 => {
            crate::theme::draw_text_row(lp);
            1
        }
        WM_NOTIFY if wp as i32 == ID_LIST && lp != 0 => {
            find_panel(hwnd).map_or(0, |p| table_notice(&p, hwnd, lp))
        }
        WM_CONTEXTMENU if wp as HWND == get(hwnd, ID_LIST) => {
            menu::context(hwnd, wp as HWND, message_point(lp));
            0
        }
        BEGIN_DRAG => {
            if let Some(p) = find_panel(hwnd) {
                let entry = p.drag_entry.take();
                if let Some(entry) =
                    entry.filter(|_| !p.pending.get() && GetAsyncKeyState(VK_LBUTTON as i32) < 0)
                {
                    drag_selected(&p, entry);
                }
            }
            0
        }
        WM_GETMINMAXINFO => {
            if lp != 0 {
                let m = &mut *(lp as *mut MINMAXINFO);
                let (w, h) = outer_size(hwnd, 220, 475);
                m.ptMinTrackSize.x = w;
                m.ptMinTrackSize.y = h;
            }
            0
        }
        WM_SIZE => {
            if let Some(p) = find_panel(hwnd) {
                layout(&p);
            }
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xffff) as i32;
            let code = ((wp >> 16) & 0xffff) as u32;
            if let Some(p) = find_panel(hwnd) {
                command(&p, id, code);
            }
            0
        }
        WM_TIMER if wp == TIMER_ID => {
            if let Some(p) = find_panel(hwnd) {
                let root = GetAncestor(p.owner, GA_ROOT);
                let interested = if p.docked {
                    p.active.get() && IsIconic(root) == 0 && IsWindowVisible(root) != 0
                } else {
                    IsWindowVisible(hwnd) != 0
                };
                poll_events(&p);
                poll_directory(&p);
                let active = GetActiveWindow();
                if interested && (active == hwnd || active == root) {
                    p.actions.borrow_mut().metrics();
                }
                if !(if p.docked { p.active.get() } else { interested })
                    && !p.actions.borrow().has_transfers()
                {
                    KillTimer(hwnd, TIMER_ID);
                }
            }
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            if let Some(p) = find_panel(hwnd) {
                p.expanded.set(false);
                if p.docked {
                    SetFocus(p.owner);
                    workspace_notice(&p, crate::workspace::PANE_SERVICES_CHANGED);
                } else {
                    SetActiveWindow(GetAncestor(p.owner, GA_ROOT));
                }
            }
            0
        }
        WM_NCDESTROY => {
            let key = hwnd as usize;
            let taken = PANELS.with(|m| m.borrow_mut().remove(&key));
            if taken.is_some() {
                KillTimer(hwnd, TIMER_ID);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn message_point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

unsafe fn ensure_class() -> bool {
    if !table::init() {
        return false;
    }
    let cw = wide(CLS);
    let hinst = GetModuleHandleW(std::ptr::null());
    let mut wc: WNDCLASSW = std::mem::zeroed();
    if GetClassInfoW(hinst, cw.as_ptr(), &mut wc) != 0 {
        return true;
    }
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinst;
    wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
    wc.hbrBackground = (COLOR_BTNFACE + 1) as usize as HBRUSH;
    wc.lpszClassName = cw.as_ptr();
    RegisterClassW(&wc) != 0
}

unsafe fn build_panel(
    hwnd: HWND,
    owner: HWND,
    services: harbor_ssh_transport::SessionServices,
    runtime: tokio::runtime::Handle,
    docked: bool,
) -> Rc<Panel> {
    let font = crate::fonts::ui_font();
    let actions = Actions::new(services, runtime);
    let panel = Rc::new(Panel {
        hwnd,
        owner,
        actions: RefCell::new(actions),
        remote: RefCell::new(None),
        requested_path: RefCell::new(".".to_string()),
        pending: Cell::new(false),
        sort: Cell::new(Sort::default()),
        table_width: Cell::new(0),
        table_busy: Cell::new(false),
        selection_before_reload: Default::default(),
        drag_entry: Default::default(),
        docked,
        metrics_here: Cell::new(true),
        history_indices: Default::default(),
        expanded: Cell::new(true),
        active: Cell::new(!docked),
        pending_follow: RefCell::default(),
        directory_watch: RefCell::default(),
        font,
        dest: RefCell::new(PathBuf::new()),
    });
    PANELS.with(|m| m.borrow_mut().insert(hwnd as usize, panel.clone()));
    create_children(&panel);
    set_text(hwnd, ID_METRICS, panel.actions.borrow().monitoring_label());
    update_navigation(&panel);
    if let Err(error) = services_drag::attach(get(hwnd, ID_LIST)) {
        let message = format!("파일 드래그를 시작할 수 없습니다. {error}");
        set_text(hwnd, ID_TRANSFER_STATUS, &message);
        append_history(&panel, &message);
    }
    layout(&panel);
    let (following, _) = crate::terminal_follow(owner, None);
    SendMessageW(get(hwnd, ID_FOLLOW), BM_SETCHECK, usize::from(following), 0);
    refresh_dest(&panel);
    SetTimer(hwnd, TIMER_ID, 130, None);
    panel
}

/// Opens or reactivates the tools for this live terminal.
///
/// # Safety
/// Call on the thread that owns the live Win32 terminal window.
pub unsafe fn open(
    owner: HWND,
    services: harbor_ssh_transport::SessionServices,
    runtime: tokio::runtime::Handle,
) {
    if let Some(p) = panel_window(owner, services, runtime) {
        p.expanded.set(true);
        p.active.set(true);
        if p.docked {
            workspace_notice(&p, crate::workspace::PANE_SERVICES_CHANGED);
        } else {
            ShowWindow(p.hwnd, SW_SHOWNORMAL);
            SetForegroundWindow(p.hwnd);
            SetFocus(get(p.hwnd, ID_PATH));
        }
        if p.remote.borrow().is_none() {
            let dir = crate::terminal_follow(owner, None)
                .1
                .unwrap_or_else(|| p.requested_path.borrow().clone());
            start_list(&p, dir);
        }
    }
}

/// Recreates a preset's expanded file browser without moving keyboard focus.
///
/// # Safety
/// Call on the UI thread that owns the live terminal pane.
pub unsafe fn open_restored(
    owner: HWND,
    services: harbor_ssh_transport::SessionServices,
    runtime: tokio::runtime::Handle,
    dir: &str,
) {
    if let Some(p) = panel_window(owner, services, runtime) {
        start_list(
            &p,
            crate::terminal_follow(owner, None).1.unwrap_or_else(|| {
                if dir.is_empty() {
                    ".".into()
                } else {
                    dir.to_owned()
                }
            }),
        );
        p.expanded.set(true);
        if p.docked {
            workspace_notice(&p, crate::workspace::PANE_SERVICES_CHANGED);
        } else {
            set_active(owner, IsWindowVisible(owner) != 0, None, true);
        }
    }
}

unsafe fn panel_window(
    owner: HWND,
    services: harbor_ssh_transport::SessionServices,
    runtime: tokio::runtime::Handle,
) -> Option<Rc<Panel>> {
    if !ensure_class() {
        return None;
    }
    let existing = for_owner(owner);
    if let Some(p) = existing {
        if IsWindow(p.hwnd) != 0 {
            SetTimer(p.hwnd, TIMER_ID, 130, None);
            reowner(owner);
            refresh_dest(&p);
            return Some(p);
        }
    }
    let cw = wide(CLS);
    let tw = wide(TITLE);
    let hinst = GetModuleHandleW(std::ptr::null());
    let docked = crate::workspace::file_width(owner).is_some();
    let (style, x, y, width, height) = if docked {
        (WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, 0, 0, 0, 0)
    } else {
        (STYLE, CW_USEDEFAULT, CW_USEDEFAULT, 920, 600)
    };
    let hwnd = CreateWindowExW(
        EXSTYLE,
        cw.as_ptr(),
        tw.as_ptr(),
        style,
        x,
        y,
        width,
        height,
        GetAncestor(owner, GA_ROOT),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return None;
    }
    crate::theme::window(hwnd);
    Some(build_panel(hwnd, owner, services, runtime, docked))
}

fn for_owner(owner: HWND) -> Option<Rc<Panel>> {
    PANELS.with(|m| m.borrow().values().find(|p| p.owner == owner).cloned())
}

unsafe fn workspace_notice(p: &Panel, command: u16) {
    PostMessageW(
        GetAncestor(p.owner, GA_ROOT),
        WM_COMMAND,
        command as WPARAM,
        p.owner as LPARAM,
    );
}

pub fn is_expanded(owner: HWND) -> bool {
    for_owner(owner).is_some_and(|p| p.expanded.get())
}

pub unsafe fn metrics_label(owner: HWND) -> Option<String> {
    for_owner(owner).map(|p| text_of(p.hwnd, ID_METRICS))
}

pub unsafe fn monitoring_changed(owner: HWND) {
    if let Some(p) = for_owner(owner) {
        let mut actions = p.actions.borrow_mut();
        actions.reset_monitoring();
        set_text(p.hwnd, ID_METRICS, actions.monitoring_label());
    }
}

pub(super) unsafe fn drop_paths(hwnd: HWND, paths: Vec<PathBuf>) {
    let Some(p) = find_panel(hwnd) else {
        return;
    };
    if paths.is_empty() {
        return;
    }
    if p.pending.get() {
        set_status(&p, "목록을 불러온 뒤 파일을 놓으세요.");
        return;
    }
    let Some(destination) = current_path(&p) else {
        set_status(&p, "목록을 불러온 뒤 파일을 놓으세요.");
        return;
    };
    let mut actions = p.actions.borrow_mut();
    for path in paths {
        actions.upload(path, destination.clone());
    }
}

unsafe fn drag_selected(p: &Rc<Panel>, entry: harbor_ssh_transport::RemoteEntry) {
    let hwnd = p.hwnd;
    let id = p.actions.borrow_mut().alloc_id();
    let start = format!("다운로드 · {} · 드래그 중", entry.name);
    history_row(p, Some(id), &start);
    set_text(p.hwnd, ID_TRANSFER_STATUS, &start);
    let (services, runtime) = p.actions.borrow().session();
    let result = crate::shell_drag::begin(hwnd, services, runtime, entry.path);
    if !find_panel(hwnd).is_some_and(|live| Rc::ptr_eq(&live, p)) {
        return;
    }
    let detail = match result {
        Ok(outcome) if outcome.canceled => "드래그를 취소했습니다.".to_string(),
        Ok(outcome) if outcome.skipped != 0 => {
            format!("드래그 완료 · 건너뜀 {}개", outcome.skipped)
        }
        Ok(_) => "드래그를 완료했습니다.".to_string(),
        Err(error) => format!("드래그 실패 · {error}"),
    };
    let message = format!("다운로드 · {} · {detail}", entry.name);
    set_text(p.hwnd, ID_TRANSFER_STATUS, &message);
    history_row(p, Some(id), &message);
}

/// # Safety
/// Call after reparenting a terminal pane on its owning UI thread.
pub unsafe fn reowner(owner: HWND) {
    if let Some(p) = for_owner(owner) {
        let top = GetAncestor(owner, GA_ROOT);
        if p.docked && !top.is_null() && GetParent(p.hwnd) != top {
            ShowWindow(p.hwnd, SW_HIDE);
            SetParent(p.hwnd, top);
        } else if !p.docked && !top.is_null() && GetWindow(p.hwnd, GW_OWNER) != top {
            SetWindowLongPtrW(p.hwnd, GWLP_HWNDPARENT, top as isize);
        }
    }
}

/// # Safety
/// Call on the terminal's UI thread with its live window handle.
pub unsafe fn snapshot(owner: HWND) -> Option<(String, bool)> {
    let p = for_owner(owner)?;
    let path = p.requested_path.borrow().clone();
    Some((path, !p.expanded.get()))
}

/// # Safety
/// Call on the terminal's UI thread with its live window handle.
pub unsafe fn restore(owner: HWND, dir: &str, folded: bool) {
    if let Some(p) = for_owner(owner) {
        if !dir.is_empty() {
            start_list(&p, dir.to_owned());
        }
        p.expanded.set(!folded);
        if p.docked {
            workspace_notice(&p, crate::workspace::PANE_SERVICES_CHANGED);
        } else {
            set_active(owner, p.active.get(), None, true);
        }
    }
}

/// Shows the active tab's expanded file browser without changing its preset.
///
/// # Safety
/// Call on the terminal's UI thread when tab visibility changes.
pub unsafe fn set_active(owner: HWND, active: bool, bounds: Option<RECT>, metrics_here: bool) {
    if let Some(p) = for_owner(owner) {
        p.active.set(active);
        if let Some(rect) = bounds.filter(|_| p.docked && active) {
            let changed = p.metrics_here.replace(metrics_here) != metrics_here;
            MoveWindow(
                p.hwnd,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                1,
            );
            if changed {
                layout(&p);
            }
        }
        if active {
            SetTimer(p.hwnd, TIMER_ID, 130, None);
            apply_follow(&p);
        }
        let show = active && p.expanded.get() && (!p.docked || bounds.is_some());
        if show == (IsWindowVisible(p.hwnd) != 0) {
            return;
        }
        if show {
            ShowWindow(p.hwnd, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(p.hwnd, SW_HIDE);
        }
    }
}

/// # Safety
/// Call on the thread that created the terminal and its tools.
pub unsafe fn close(owner: HWND) {
    if let Some(p) = for_owner(owner) {
        if p.docked {
            workspace_notice(&p, crate::workspace::PANE_SERVICES_CHANGED);
        }
        DestroyWindow(p.hwnd);
    }
}

/// # Safety
/// Pass an unmodified message obtained from this UI thread's Win32 message queue.
pub unsafe fn translate(msg: &MSG) -> bool {
    let mut hwnd = msg.hwnd;
    let p = loop {
        if hwnd.is_null() {
            return false;
        }
        if let Some(panel) = find_panel(hwnd) {
            break panel;
        }
        hwnd = GetAncestor(hwnd, GA_PARENT);
    };
    if msg.message == WM_KEYDOWN {
        match msg.wParam as u16 {
            VK_RETURN if msg.hwnd == get(hwnd, ID_PATH) => {
                command(&p, ID_GO, BN_CLICKED);
                return true;
            }
            VK_RETURN if msg.hwnd == get(hwnd, ID_LIST) => {
                open_directory(&p, selected_entry(&p));
                return true;
            }
            VK_ESCAPE => {
                SendMessageW(hwnd, WM_CLOSE, 0, 0);
                return true;
            }
            _ => {}
        }
    }
    IsDialogMessageW(hwnd, msg) != 0
}

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::services_actions::{Actions, Event};
use crate::services_preferences::{save_download_folder, saved_download_folder};
use crate::services_tools::{
    compare_filenames, default_download_folder, entry_text, favorites, metrics_text, pick_files,
    pick_folder, pick_folder_at, remove_favorite, toggle_favorite,
};

#[path = "services_drag.rs"]
mod services_drag;

const CLS: &str = "HarborSessionServices";
const TITLE: &str = "원격 파일 및 서버 상태";
const TIMER_ID: usize = 1;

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
const ID_FAV_TOGGLE: i32 = 115;
const ID_FAV_COMBO: i32 = 116;
const ID_FAV_REMOVE: i32 = 117;
const ID_COLUMNS: i32 = 118;
const ID_TRANSFER_STATUS: i32 = 119;

thread_local! {
    static PANELS: RefCell<HashMap<usize, Rc<Panel>>> = RefCell::new(HashMap::new());
}

struct Panel {
    hwnd: HWND,
    owner: HWND,
    profile: String,
    store: std::sync::Arc<harbor_profile_store::HarborStore>,
    actions: RefCell<Actions>,
    remote: RefCell<Option<harbor_ssh_transport::RemoteList>>,
    requested_path: RefCell<String>,
    pending: Cell<bool>,
    resize_start: Cell<Option<i32>>,
    sizing: Cell<bool>,
    history_indices: RefCell<HashMap<u64, i32>>,
    expanded: Cell<bool>,
    active: Cell<bool>,
    favs: RefCell<Vec<String>>,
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
        (ID_DEST, "STATIC", "", 0),
        (
            ID_LIST,
            "LISTBOX",
            "",
            WS_TABSTOP | WS_HSCROLL | WS_VSCROLL | LBS_NOTIFY as u32 | WS_BORDER,
        ),
        (
            ID_FAV_COMBO,
            "COMBOBOX",
            "",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
        ),
        (ID_FAV_TOGGLE, "BUTTON", "현재 경로 즐겨찾기", WS_TABSTOP),
        (ID_FAV_REMOVE, "BUTTON", "즐겨찾기 삭제", WS_TABSTOP),
        (
            ID_COLUMNS,
            "STATIC",
            "이름 · 종류 · 권한 · 수정 날짜 · 크기",
            0,
        ),
        (ID_TRANSFER_STATUS, "STATIC", "전송 대기", 0),
        (ID_METRICS, "STATIC", "서버 상태 측정 중", 0),
        (ID_STATUS, "STATIC", "", 0),
        (
            ID_HISTORY,
            "LISTBOX",
            "",
            WS_TABSTOP | WS_HSCROLL | WS_VSCROLL | WS_BORDER | LBS_NOINTEGRALHEIGHT as u32,
        ),
    ];
    for (id, class, label, style) in controls {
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
unsafe fn client_width(hwnd: HWND) -> i32 {
    let mut r = RECT::default();
    GetClientRect(hwnd, &mut r);
    scaled(r.right, dpi(hwnd), 96)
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

unsafe fn layout(hwnd: HWND) {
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
        place(ID_FAV_COMBO, pad, y, inner, 148);
        y += row + gap;
        buttons(&[ID_FAV_TOGGLE, ID_FAV_REMOVE], y);
        y += row + gap;
        place(ID_METRICS, pad, y, inner, 39);
        y += 41;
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
        place(ID_FAV_COMBO, rx, top, aside, 160);
        place(ID_FAV_TOGGLE, rx, top + row + gap, aside, row);
        place(ID_FAV_REMOVE, rx, top + 2 * (row + gap), aside, row);
        place(ID_METRICS, rx, top + 3 * (row + gap), aside, 100);
        (top, inner - aside - gap)
    };
    let hist = if narrow { 72 } else { 92 };
    let history_y = (h - pad - hist).max(body_top + 87);
    let transfer_y = history_y - 22;
    let status_y = transfer_y - 20;
    place(ID_COLUMNS, pad, body_top, body_w, 18);
    place(
        ID_LIST,
        pad,
        body_top + 19,
        body_w,
        (status_y - body_top - 23).max(30),
    );
    place(ID_STATUS, pad, status_y, inner, 19);
    place(ID_TRANSFER_STATUS, pad, transfer_y, inner, 21);
    place(ID_HISTORY, pad, history_y, inner, hist);
}

unsafe fn load_favorites(p: &Panel) {
    let hwnd = p.hwnd;
    let profile = p.profile.clone();
    let store = p.store.clone();
    let result = favorites(&store, &profile);
    let combo = get(hwnd, ID_FAV_COMBO);
    let selected = SendMessageW(combo, CB_GETCURSEL, 0, 0);
    let previous = usize::try_from(selected)
        .ok()
        .and_then(|i| p.favs.borrow().get(i).cloned());
    SendMessageW(combo, CB_RESETCONTENT, 0, 0);
    p.favs.borrow_mut().clear();
    match result {
        Ok(v) => {
            for f in &v {
                let w = wide(f);
                SendMessageW(combo, CB_ADDSTRING, 0, w.as_ptr() as isize);
            }
            *p.favs.borrow_mut() = v;
            let current = current_path(p);
            let favs = p.favs.borrow();
            let choice = current
                .as_ref()
                .and_then(|path| favs.iter().position(|s| s == path))
                .or_else(|| {
                    previous
                        .as_ref()
                        .and_then(|path| favs.iter().position(|s| s == path))
                });
            if let Some(i) = choice {
                SendMessageW(combo, CB_SETCURSEL, i, 0);
            }
            EnableWindow(get(hwnd, ID_FAV_REMOVE), choice.is_some() as i32);
            set_text(
                hwnd,
                ID_FAV_TOGGLE,
                if current.as_ref().is_some_and(|cur| favs.contains(cur)) {
                    "현재 경로 해제"
                } else {
                    "현재 경로 즐겨찾기"
                },
            );
        }
        Err(e) => append_history(p, &format!("즐겨찾기 오류: {}", e)),
    }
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

unsafe fn start_list(p: &Panel, path: String) {
    set_status(p, "불러오는 중...");
    services_drag::cancel(get(p.hwnd, ID_LIST));
    *p.requested_path.borrow_mut() = path.clone();
    p.pending.set(true);
    update_navigation(p);
    SendMessageW(get(p.hwnd, ID_LIST), LB_RESETCONTENT, 0, 0);
    p.actions.borrow_mut().list(path);
}

unsafe fn update_navigation(p: &Panel) {
    let list = p.remote.borrow();
    let ready = !p.pending.get() && list.is_some();
    for id in [ID_UPLOAD_FILE, ID_UPLOAD_FOLDER, ID_DOWNLOAD, ID_FAV_TOGGLE] {
        EnableWindow(get(p.hwnd, id), ready as i32);
    }
    EnableWindow(
        get(p.hwnd, ID_PARENT),
        (ready && list.as_ref().is_some_and(|d| d.parent != d.current)) as i32,
    );
}
unsafe fn populate_list(p: &Panel, l: &harbor_ssh_transport::RemoteList) {
    let lb = get(p.hwnd, ID_LIST);
    SendMessageW(lb, LB_RESETCONTENT, 0, 0);
    let mut width = 0;
    for e in &l.entries {
        let t = entry_text(e);
        let w = wide(&t);
        SendMessageW(lb, LB_ADDSTRING, 0, w.as_ptr() as isize);
        width = width.max(measured_text(p, &w));
    }
    SendMessageW(lb, LB_SETHORIZONTALEXTENT, width, 0);
    let path = wide(&l.current);
    SetWindowTextW(get(p.hwnd, ID_PATH), path.as_ptr());
}

unsafe fn handle_event(p: &Panel, ev: Event) {
    match ev {
        Event::Listed(Ok(mut l)) => {
            p.pending.set(false);
            l.entries.sort_by(|a, b| {
                b.dir
                    .cmp(&a.dir)
                    .then_with(|| compare_filenames(&a.name, &b.name))
            });
            populate_list(p, &l);
            let cur = l.current.clone();
            *p.requested_path.borrow_mut() = cur.clone();
            *p.remote.borrow_mut() = Some(l);
            let empty = p
                .remote
                .borrow()
                .as_ref()
                .is_some_and(|dir| dir.entries.is_empty());
            set_status(
                p,
                &if empty {
                    format!("목록: {cur} · 빈 폴더")
                } else {
                    format!("목록: {cur}")
                },
            );
            update_navigation(p);
            load_favorites(p);
        }
        Event::Listed(Err(e)) => {
            p.pending.set(false);
            if let Some(previous) = p.remote.borrow().as_ref() {
                populate_list(p, previous);
                *p.requested_path.borrow_mut() = previous.current.clone();
            }
            update_navigation(p);
            set_status(p, &format!("목록 오류: {}", e));
            append_history(p, &format!("목록 실패: {}", e));
        }
        Event::Metrics(Ok(v)) => {
            let t = metrics_text(&v);
            set_text(p.hwnd, ID_METRICS, &t);
        }
        Event::Metrics(Err(e)) => {
            set_text(p.hwnd, ID_METRICS, &format!("메트릭 오류: {}", e));
        }
        Event::Job { id, line } => {
            history_row(p, Some(id), &line);
            set_text(p.hwnd, ID_TRANSFER_STATUS, &line);
        }
        Event::Completed {
            id,
            refresh_dir,
            line,
        } => {
            history_row(p, Some(id), &line);
            set_text(p.hwnd, ID_TRANSFER_STATUS, &line);
            if let Some(dir) =
                refresh_dir.filter(|dir| !p.pending.get() && current_path(p).as_ref() == Some(dir))
            {
                start_list(p, dir);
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
    let lb = get(p.hwnd, ID_LIST);
    let idx = SendMessageW(lb, LB_GETCURSEL, 0, 0) as i32;
    if idx < 0 {
        return None;
    }
    let r = p.remote.borrow();
    let l = r.as_ref()?;
    l.entries.get(idx as usize).cloned()
}

unsafe fn refresh_dest(p: &Panel) {
    let d = saved_download_folder().unwrap_or_else(default_download_folder);
    *p.dest.borrow_mut() = d.clone();
    set_text(p.hwnd, ID_DEST, &format!("저장: {}", d.display()));
}

unsafe fn command(p: &Panel, id: i32, code: u32) {
    let hwnd = p.hwnd;
    if id != ID_FAV_COMBO && id != ID_LIST && code != BN_CLICKED {
        return;
    }
    if p.pending.get()
        && matches!(
            id,
            ID_UPLOAD_FILE | ID_UPLOAD_FOLDER | ID_DOWNLOAD | ID_PARENT | ID_FAV_TOGGLE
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
                let files = pick_files(hwnd);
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
                if let Some(f) = pick_folder(hwnd) {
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
            if let Some(e) = selected_entry(p) {
                if e.file || e.dir {
                    p.actions.borrow_mut().download(e.path, dest);
                } else {
                    set_status(p, "일반 파일 또는 폴더를 선택하세요");
                }
            }
        }
        ID_CHOOSE_DEST => {
            let previous = p.dest.borrow().clone();
            if let Some(f) = pick_folder_at(hwnd, Some(&previous)) {
                match save_download_folder(&f) {
                    Ok(()) => {
                        *p.dest.borrow_mut() = f.clone();
                        set_text(hwnd, ID_DEST, &format!("저장: {}", f.display()));
                    }
                    Err(e) => set_status(p, &format!("저장 위치 오류: {}", e)),
                }
            }
        }
        ID_FAV_TOGGLE => {
            if let Some(cur) = current_path(p) {
                let profile = p.profile.clone();
                let store = p.store.clone();
                match toggle_favorite(&store, &profile, &cur) {
                    Ok(()) => refresh_all_favorites(),
                    Err(e) => append_history(p, &format!("즐겨찾기 오류: {}", e)),
                }
            }
        }
        ID_FAV_COMBO => {
            if code == CBN_SELENDOK {
                let combo = get(hwnd, ID_FAV_COMBO);
                let idx = SendMessageW(combo, CB_GETCURSEL, 0, 0) as i32;
                if idx >= 0 {
                    let favs = p.favs.borrow().clone();
                    if let Some(f) = favs.get(idx as usize) {
                        EnableWindow(get(hwnd, ID_FAV_REMOVE), 1);
                        start_list(p, f.clone());
                    }
                }
            }
        }
        ID_FAV_REMOVE => {
            let idx = SendMessageW(get(hwnd, ID_FAV_COMBO), CB_GETCURSEL, 0, 0);
            let selected = usize::try_from(idx)
                .ok()
                .and_then(|i| p.favs.borrow().get(i).cloned());
            if let Some(f) = selected {
                match remove_favorite(&p.store, &p.profile, &f) {
                    Ok(()) => refresh_all_favorites(),
                    Err(err) => set_status(p, &format!("즐겨찾기 삭제 실패 · {err}")),
                }
            }
        }
        ID_LIST => {
            if code == LBN_DBLCLK {
                if let Some(e) = selected_entry(p) {
                    if e.dir {
                        start_list(p, e.path);
                    }
                }
            }
        }
        _ => {}
    }
}

unsafe fn refresh_all_favorites() {
    let panels: Vec<_> = PANELS.with(|m| m.borrow().values().cloned().collect());
    for panel in panels {
        load_favorites(&panel);
    }
}
unsafe fn find_panel(hwnd: HWND) -> Option<Rc<Panel>> {
    let key = hwnd as usize;
    PANELS.with(|m| m.borrow().get(&key).cloned())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        WM_CREATE => 0,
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
                layout(p.hwnd);
            }
            0
        }
        WM_ENTERSIZEMOVE => {
            if let Some(p) = find_panel(hwnd) {
                p.sizing.set(false);
                p.resize_start.set(Some(client_width(hwnd)));
            }
            0
        }
        WM_SIZING => {
            if let Some(p) = find_panel(hwnd) {
                p.sizing.set(true);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_EXITSIZEMOVE => {
            if let Some(p) = find_panel(hwnd) {
                let w = client_width(hwnd);
                if p.resize_start.take().is_some_and(|start| start != w) && p.sizing.replace(false)
                {
                    crate::workspace::note_file_width(p.owner, w);
                }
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
                let visible = IsWindowVisible(hwnd) != 0;
                let active = GetActiveWindow();
                poll_events(&p);
                if visible && (active == hwnd || active == GetAncestor(p.owner, GA_ROOT)) {
                    p.actions.borrow_mut().metrics();
                }
                if !visible && !p.actions.borrow().has_transfers() {
                    KillTimer(hwnd, TIMER_ID);
                }
            }
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            if let Some(p) = find_panel(hwnd) {
                p.expanded.set(false);
                SetActiveWindow(GetAncestor(p.owner, GA_ROOT));
            }
            0
        }
        WM_NCDESTROY => {
            let key = hwnd as usize;
            let taken = PANELS.with(|m| m.borrow_mut().remove(&key));
            if let Some(p) = taken {
                KillTimer(hwnd, TIMER_ID);
                let f = p.font;
                DeleteObject(f);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn ensure_class() -> bool {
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
    profile: &str,
    store: std::sync::Arc<harbor_profile_store::HarborStore>,
) -> Rc<Panel> {
    let mut lf: LOGFONTW = std::mem::zeroed();
    lf.lfHeight = -12;
    lf.lfWeight = FW_NORMAL as i32;
    let name = wide("Malgun Gothic");
    for (i, c) in name.iter().enumerate().take(31) {
        lf.lfFaceName[i] = *c;
    }
    let font = CreateFontIndirectW(&lf);
    let actions = Actions::new(services, runtime);
    let panel = Rc::new(Panel {
        hwnd,
        owner,
        profile: profile.to_string(),
        store,
        actions: RefCell::new(actions),
        remote: RefCell::new(None),
        requested_path: RefCell::new(".".to_string()),
        pending: Cell::new(false),
        resize_start: Default::default(),
        sizing: Default::default(),
        history_indices: Default::default(),
        expanded: Cell::new(true),
        active: Cell::new(true),
        favs: RefCell::new(Vec::new()),
        font,
        dest: RefCell::new(PathBuf::new()),
    });
    PANELS.with(|m| m.borrow_mut().insert(hwnd as usize, panel.clone()));
    create_children(&panel);
    if let Err(error) = services_drag::attach(get(hwnd, ID_LIST)) {
        append_history(
            &panel,
            &format!("파일 드래그를 시작할 수 없습니다. {error}"),
        );
    }
    layout(hwnd);
    load_favorites(&panel);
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
    profile_id: &str,
    store: std::sync::Arc<harbor_profile_store::HarborStore>,
) {
    if let Some(p) = panel_window(owner, services, runtime, profile_id, store) {
        p.expanded.set(true);
        p.active.set(true);
        ShowWindow(p.hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(p.hwnd);
        SetFocus(get(p.hwnd, ID_PATH));
        if p.remote.borrow().is_none() {
            let dir = p.requested_path.borrow().clone();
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
    profile_id: &str,
    store: std::sync::Arc<harbor_profile_store::HarborStore>,
    dir: &str,
) {
    if let Some(p) = panel_window(owner, services, runtime, profile_id, store) {
        start_list(
            &p,
            if dir.is_empty() {
                ".".into()
            } else {
                dir.to_owned()
            },
        );
        p.expanded.set(true);
        set_active(owner, IsWindowVisible(owner) != 0);
    }
}

unsafe fn panel_window(
    owner: HWND,
    services: harbor_ssh_transport::SessionServices,
    runtime: tokio::runtime::Handle,
    profile_id: &str,
    store: std::sync::Arc<harbor_profile_store::HarborStore>,
) -> Option<Rc<Panel>> {
    if !ensure_class() {
        return None;
    }
    let existing = for_owner(owner);
    if let Some(p) = existing {
        if IsWindow(p.hwnd) != 0 {
            SetTimer(p.hwnd, TIMER_ID, 130, None);
            reowner(owner);
            load_favorites(&p);
            refresh_dest(&p);
            return Some(p);
        }
    }
    let cw = wide(CLS);
    let tw = wide(TITLE);
    let hinst = GetModuleHandleW(std::ptr::null());
    let (width, height) = match crate::workspace::file_width(owner) {
        Some(v) => outer_size(owner, v.clamp(220, 4096), 560),
        None => (920, 600),
    };
    let hwnd = CreateWindowExW(
        EXSTYLE,
        cw.as_ptr(),
        tw.as_ptr(),
        STYLE,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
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
    Some(build_panel(
        hwnd, owner, services, runtime, profile_id, store,
    ))
}

fn for_owner(owner: HWND) -> Option<Rc<Panel>> {
    PANELS.with(|m| m.borrow().values().find(|p| p.owner == owner).cloned())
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

pub(super) unsafe fn drag_selected(hwnd: HWND, index: usize) {
    let Some(p) = find_panel(hwnd) else {
        return;
    };
    let entry = p
        .remote
        .borrow()
        .as_ref()
        .and_then(|l| l.entries.get(index))
        .cloned();
    let Some(entry) = entry else {
        return;
    };
    if !entry.dir && !entry.file {
        set_status(&p, "일반 파일 또는 폴더를 선택하세요.");
        return;
    }
    let id = p.actions.borrow_mut().alloc_id();
    let start = format!("다운로드 · {} · 드래그 중", entry.name);
    history_row(&p, Some(id), &start);
    set_text(p.hwnd, ID_TRANSFER_STATUS, &start);
    let (services, runtime) = p.actions.borrow().session();
    let result = crate::shell_drag::begin(hwnd, services, runtime, entry.path);
    if !find_panel(hwnd).is_some_and(|live| Rc::ptr_eq(&live, &p)) {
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
    history_row(&p, Some(id), &message);
}

/// # Safety
/// Call after reparenting a terminal pane on its owning UI thread.
pub unsafe fn reowner(owner: HWND) {
    if let Some(p) = for_owner(owner) {
        let top = GetAncestor(owner, GA_ROOT);
        if !top.is_null() && GetWindow(p.hwnd, GW_OWNER) != top {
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
        set_active(owner, p.active.get());
    }
}

/// Shows the active tab's expanded file browser without changing its preset.
///
/// # Safety
/// Call on the terminal's UI thread when tab visibility changes.
pub unsafe fn set_active(owner: HWND, active: bool) {
    if let Some(p) = for_owner(owner) {
        p.active.set(active);
        let show = active && p.expanded.get();
        if show == (IsWindowVisible(p.hwnd) != 0) {
            return;
        }
        if show {
            SetTimer(p.hwnd, TIMER_ID, 130, None);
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
        DestroyWindow(p.hwnd);
    }
}

/// # Safety
/// Pass an unmodified message obtained from this UI thread's Win32 message queue.
pub unsafe fn translate(msg: &MSG) -> bool {
    let hwnd = GetAncestor(msg.hwnd, GA_ROOT);
    let Some(p) = find_panel(hwnd) else {
        return false;
    };
    if msg.message == WM_KEYDOWN {
        match msg.wParam as u16 {
            VK_RETURN if msg.hwnd == get(hwnd, ID_PATH) => {
                command(&p, ID_GO, BN_CLICKED);
                return true;
            }
            VK_RETURN if msg.hwnd == get(hwnd, ID_LIST) => {
                command(&p, ID_LIST, LBN_DBLCLK);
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

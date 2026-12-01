use std::cell::RefCell;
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
    default_download_folder, entry_text, favorites, metrics_text, pick_files, pick_folder,
    toggle_favorite,
};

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
            WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32 | WS_BORDER,
        ),
        (
            ID_FAV_COMBO,
            "COMBOBOX",
            "",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
        ),
        (ID_FAV_TOGGLE, "BUTTON", "현재 경로 즐겨찾기", WS_TABSTOP),
        (ID_METRICS, "STATIC", "서버 상태 측정 중", 0),
        (ID_STATUS, "STATIC", "", 0),
        (
            ID_HISTORY,
            "LISTBOX",
            "",
            WS_TABSTOP | WS_VSCROLL | WS_BORDER | LBS_NOINTEGRALHEIGHT as u32,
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

unsafe fn layout(hwnd: HWND) {
    let mut r = RECT::default();
    GetClientRect(hwnd, &mut r);
    let cw = r.right - r.left;
    let ch = r.bottom - r.top;
    let m = 8;
    let pad = 4;
    let top = 26;
    let row = m + top + pad;
    MoveWindow(get(hwnd, ID_PARENT), m, m, 56, top, 1);
    MoveWindow(get(hwnd, ID_GO), cw - m - 56, m, 56, top, 1);
    MoveWindow(get(hwnd, ID_REFRESH), cw - m - 56 - pad - 80, m, 80, top, 1);
    MoveWindow(
        get(hwnd, ID_PATH),
        m + 56 + pad,
        m,
        cw - m * 2 - 56 - pad - 56 - pad - 80 - pad,
        top,
        1,
    );
    let bx = m;
    MoveWindow(get(hwnd, ID_UPLOAD_FILE), bx, row, 96, top, 1);
    MoveWindow(get(hwnd, ID_UPLOAD_FOLDER), bx + 96 + pad, row, 96, top, 1);
    MoveWindow(
        get(hwnd, ID_DOWNLOAD),
        bx + 96 * 2 + pad * 2,
        row,
        110,
        top,
        1,
    );
    MoveWindow(
        get(hwnd, ID_CHOOSE_DEST),
        bx + 96 * 2 + 110 + pad * 3,
        row,
        110,
        top,
        1,
    );
    MoveWindow(
        get(hwnd, ID_DEST),
        bx + 96 * 2 + 110 + 110 + pad * 4,
        row + 3,
        cw - (bx + 96 * 2 + 110 + 110 + pad * 4) - m,
        20,
        1,
    );
    let list_top = row + top + pad;
    let right_w = (cw / 4).clamp(200, 350);
    let status_h = 20;
    let hist_h = 96;
    let list_h = ch - list_top - status_h - hist_h - m - pad * 3;
    MoveWindow(
        get(hwnd, ID_LIST),
        m,
        list_top,
        cw - m * 2 - right_w - pad,
        list_h,
        1,
    );
    let rx = cw - m - right_w;
    MoveWindow(get(hwnd, ID_FAV_COMBO), rx, list_top, right_w, 200, 1);
    MoveWindow(get(hwnd, ID_FAV_TOGGLE), rx, list_top + 28, right_w, top, 1);
    MoveWindow(
        get(hwnd, ID_METRICS),
        rx,
        list_top + 28 + top + pad,
        right_w,
        list_h - 28 - top - pad,
        1,
    );
    MoveWindow(
        get(hwnd, ID_STATUS),
        m,
        ch - m - status_h - hist_h - pad,
        cw - m * 2,
        status_h,
        1,
    );
    MoveWindow(
        get(hwnd, ID_HISTORY),
        m,
        ch - m - hist_h,
        cw - m * 2,
        hist_h,
        1,
    );
}

unsafe fn load_favorites(p: &Panel) {
    let hwnd = p.hwnd;
    let profile = p.profile.clone();
    let store = p.store.clone();
    let result = favorites(&store, &profile);
    let combo = get(hwnd, ID_FAV_COMBO);
    SendMessageW(combo, CB_RESETCONTENT, 0, 0);
    p.favs.borrow_mut().clear();
    match result {
        Ok(v) => {
            for f in &v {
                let w = wide(f);
                SendMessageW(combo, CB_ADDSTRING, 0, w.as_ptr() as isize);
            }
            *p.favs.borrow_mut() = v;
        }
        Err(e) => append_history(p, &format!("즐겨찾기 오류: {}", e)),
    }
}

unsafe fn append_history(p: &Panel, line: &str) {
    let h = get(p.hwnd, ID_HISTORY);
    let n = SendMessageW(h, LB_GETCOUNT, 0, 0) as i32;
    if n >= 400 {
        SendMessageW(h, LB_DELETESTRING, 0, 0);
    }
    let w = wide(line);
    SendMessageW(h, LB_ADDSTRING, 0, w.as_ptr() as isize);
    SendMessageW(
        h,
        LB_SETTOPINDEX,
        (SendMessageW(h, LB_GETCOUNT, 0, 0) - 1).max(0) as usize,
        0,
    );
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
    p.actions.borrow_mut().list(path);
}

unsafe fn populate_list(p: &Panel, l: &harbor_ssh_transport::RemoteList) {
    let lb = get(p.hwnd, ID_LIST);
    SendMessageW(lb, LB_RESETCONTENT, 0, 0);
    for e in &l.entries {
        let t = entry_text(&e.name, e.dir, e.link, e.mode, e.size, e.mtime);
        let w = wide(&t);
        SendMessageW(lb, LB_ADDSTRING, 0, w.as_ptr() as isize);
    }
    let path = wide(&l.current);
    SetWindowTextW(get(p.hwnd, ID_PATH), path.as_ptr());
}

unsafe fn handle_event(p: &Panel, ev: Event) {
    match ev {
        Event::Listed(Ok(mut l)) => {
            l.entries
                .sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.cmp(&b.name)));
            populate_list(p, &l);
            let cur = l.current.clone();
            *p.remote.borrow_mut() = Some(l);
            set_status(p, &format!("목록: {}", cur));
        }
        Event::Listed(Err(e)) => {
            let lb = get(p.hwnd, ID_LIST);
            SendMessageW(lb, LB_RESETCONTENT, 0, 0);
            *p.remote.borrow_mut() = None;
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
        Event::Queued(s) => {
            append_history(p, &s);
        }
        Event::Progress(s) => {
            set_status(p, &s);
        }
        Event::Completed { upload, line } => {
            append_history(p, &line);
            set_status(p, &line);
            if upload {
                if let Some(cur) = current_path(p) {
                    start_list(p, cur);
                }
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
    match id {
        ID_GO => {
            let path = text_of(hwnd, ID_PATH);
            if !path.is_empty() {
                start_list(p, path);
            }
        }
        ID_REFRESH => {
            if let Some(cur) = current_path(p) {
                start_list(p, cur);
            }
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
            if let Some(f) = pick_folder(hwnd) {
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
                    Ok(()) => load_favorites(p),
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
                        start_list(p, f.clone());
                    }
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
                m.ptMinTrackSize.x = 720;
                m.ptMinTrackSize.y = 500;
            }
            0
        }
        WM_SIZE => {
            if let Some(p) = find_panel(hwnd) {
                layout(p.hwnd);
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
                if visible && (active == hwnd || active == p.owner) {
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
                SetActiveWindow(p.owner);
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
        favs: RefCell::new(Vec::new()),
        font,
        dest: RefCell::new(PathBuf::new()),
    });
    PANELS.with(|m| m.borrow_mut().insert(hwnd as usize, panel.clone()));
    create_children(&panel);
    layout(hwnd);
    load_favorites(&panel);
    refresh_dest(&panel);
    SetTimer(hwnd, TIMER_ID, 130, None);
    start_list(&panel, ".".to_string());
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
    if !ensure_class() {
        return;
    }
    let existing = for_owner(owner);
    if let Some(p) = existing {
        if IsWindow(p.hwnd) != 0 {
            ShowWindow(p.hwnd, SW_SHOW);
            SetTimer(p.hwnd, TIMER_ID, 130, None);
            SetForegroundWindow(p.hwnd);
            load_favorites(&p);
            refresh_dest(&p);
            return;
        }
    }
    let cw = wide(CLS);
    let tw = wide(TITLE);
    let hinst = GetModuleHandleW(std::ptr::null());
    let hwnd = CreateWindowExW(
        WS_EX_CONTROLPARENT,
        cw.as_ptr(),
        tw.as_ptr(),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        920,
        600,
        owner,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return;
    }
    build_panel(hwnd, owner, services, runtime, profile_id, store);
    ShowWindow(hwnd, SW_SHOWNORMAL);
    SetActiveWindow(hwnd);
    SetFocus(get(hwnd, ID_PATH));
}

fn for_owner(owner: HWND) -> Option<Rc<Panel>> {
    PANELS.with(|m| m.borrow().values().find(|p| p.owner == owner).cloned())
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
            VK_ESCAPE => {
                SendMessageW(hwnd, WM_CLOSE, 0, 0);
                return true;
            }
            _ => {}
        }
    }
    IsDialogMessageW(hwnd, msg) != 0
}

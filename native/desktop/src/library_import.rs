use super::win::{item, modal, pick, set_text, wide, Roots};
use harbor_profile_store::HarborStore;
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    ptr,
    sync::{mpsc, Arc},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const SOURCE: i32 = 6100;
const BROWSE: i32 = 6101;
const LIST: i32 = 6102;
const DEST: i32 = 6103;
const ALL: i32 = 6104;
const STATUS: i32 = 6105;
const TIMER: usize = 1;

enum Response {
    Found(Vec<PathBuf>),
    Preview(Result<Value, String>),
    Applied(Result<(usize, usize), String>),
}
struct Import<'a> {
    destinations: &'a [(String, String)],
    current: &'a str,
    roots: Roots,
    store: Arc<HarborStore>,
    tx: mpsc::Sender<Response>,
    rx: mpsc::Receiver<Response>,
    found: RefCell<Vec<PathBuf>>,
    preview: RefCell<Option<Value>>,
    busy: Cell<bool>,
    applying: Cell<bool>,
    result: Cell<Option<(usize, usize)>>,
}

fn discover(roots: &Roots) -> Vec<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    cands.push(roots.documents.join("MobaXterm").join("MobaXterm.ini"));
    cands.push(roots.appdata.join("MobaXterm").join("MobaXterm.ini"));
    cands.push(
        roots
            .home
            .join("OneDrive")
            .join("Documents")
            .join("MobaXterm")
            .join("MobaXterm.ini"),
    );
    for parent in [&roots.home, &roots.documents, &roots.appdata] {
        let base = parent.join(".wind").join("profiles");
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    cands.push(e.path().join("terminal").join("user.sessions"));
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for c in cands {
        let s = c.to_string_lossy().into_owned();
        if !seen.insert(s) {
            continue;
        }
        if c.is_file() {
            out.push(c);
        }
    }
    out
}

impl Import<'_> {
    unsafe fn controls(&self, dlg: HWND) {
        set_text(dlg, "세션 가져오기");
        item(
            dlg,
            6120,
            "STATIC",
            "MobaXterm 북마크 또는 WindTerm의 user.sessions 파일을 선택하세요.",
            0,
            [9, 9, 334, 16],
        );
        item(
            dlg,
            SOURCE,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP | WS_VSCROLL,
            [9, 28, 260, 170],
        );
        item(
            dlg,
            BROWSE,
            "BUTTON",
            "파일 선택…",
            WS_TABSTOP,
            [275, 28, 67, 16],
        );
        item(dlg, 6121, "STATIC", "저장할 폴더", 0, [9, 54, 60, 15]);
        item(
            dlg,
            DEST,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP | WS_VSCROLL,
            [74, 51, 268, 150],
        );
        item(
            dlg,
            ALL,
            "BUTTON",
            "전체 선택",
            BS_3STATE as u32 | WS_TABSTOP,
            [9, 75, 65, 15],
        );
        item(
            dlg,
            6122,
            "STATIC",
            "Ctrl 또는 Shift로 여러 세션을 선택할 수 있습니다.",
            0,
            [85, 77, 257, 15],
        );
        item(
            dlg,
            LIST,
            "LISTBOX",
            "",
            LBS_NODATA as u32
                | LBS_OWNERDRAWFIXED as u32
                | LBS_EXTENDEDSEL as u32
                | LBS_NOTIFY as u32
                | LBS_NOINTEGRALHEIGHT as u32
                | WS_TABSTOP
                | WS_VSCROLL,
            [9, 93, 333, 132],
        );
        item(dlg, STATUS, "STATIC", "", 0, [9, 231, 333, 30]);
        item(
            dlg,
            IDCANCEL,
            "BUTTON",
            "취소",
            WS_TABSTOP,
            [205, 264, 63, 17],
        );
        item(
            dlg,
            IDOK,
            "BUTTON",
            "가져오기",
            BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
            [274, 264, 68, 17],
        );
        let combo = GetDlgItem(dlg, DEST);
        for (i, (id, label)) in self.destinations.iter().enumerate() {
            SendMessageW(combo, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
            if id == self.current {
                SendMessageW(combo, CB_SETCURSEL, i, 0);
            }
        }
        if SendMessageW(combo, CB_GETCURSEL, 0, 0) < 0 {
            SendMessageW(combo, CB_SETCURSEL, 0, 0);
        }
        let src = GetDlgItem(dlg, SOURCE);
        SendMessageW(
            src,
            CB_ADDSTRING,
            0,
            wide("이 PC에서 찾은 설정 파일…").as_ptr() as isize,
        );
        SendMessageW(src, CB_SETCURSEL, 0, 0);
        EnableWindow(src, 0);
        self.buttons(dlg);
        SetTimer(dlg, TIMER, 40, None);
        let tx = self.tx.clone();
        let roots = self.roots.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Response::Found(discover(&roots)));
        });
    }
    unsafe fn count(&self, dlg: HWND) -> usize {
        SendMessageW(GetDlgItem(dlg, LIST), LB_GETSELCOUNT, 0, 0).max(0) as usize
    }
    unsafe fn buttons(&self, dlg: HWND) {
        let total = self
            .preview
            .borrow()
            .as_ref()
            .and_then(|v| v["rows"].as_array())
            .map_or(0, Vec::len);
        let count = self.count(dlg);
        EnableWindow(GetDlgItem(dlg, BROWSE), (!self.busy.get()) as i32);
        EnableWindow(
            GetDlgItem(dlg, SOURCE),
            (!self.busy.get() && !self.found.borrow().is_empty()) as i32,
        );
        for id in [LIST, ALL, DEST] {
            EnableWindow(GetDlgItem(dlg, id), (!self.busy.get() && total > 0) as i32);
        }
        EnableWindow(GetDlgItem(dlg, IDCANCEL), (!self.applying.get()) as i32);
        let apply = GetDlgItem(dlg, IDOK);
        EnableWindow(apply, (!self.busy.get() && count > 0) as i32);
        set_text(
            apply,
            &if count > 0 {
                format!("{count}개 가져오기")
            } else {
                "가져오기".into()
            },
        );
        SendMessageW(
            GetDlgItem(dlg, ALL),
            BM_SETCHECK,
            if count > 0 && count == total {
                BST_CHECKED
            } else if count > 0 {
                BST_INDETERMINATE
            } else {
                BST_UNCHECKED
            } as usize,
            0,
        );
    }
    unsafe fn start(&self, dlg: HWND, file: PathBuf) {
        if self.busy.replace(true) {
            return;
        }
        self.preview.take();
        SendMessageW(GetDlgItem(dlg, LIST), LB_SETCOUNT, 0, 0);
        self.buttons(dlg);
        set_text(GetDlgItem(dlg, STATUS), "선택한 파일을 읽고 있습니다…");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Response::Preview(harbor_session_import::preview_file(
                &file,
            )));
        });
    }
    unsafe fn receive(&self, dlg: HWND) {
        while let Ok(response) = self.rx.try_recv() {
            match response {
                Response::Found(paths) => {
                    let src = GetDlgItem(dlg, SOURCE);
                    for path in &paths {
                        SendMessageW(
                            src,
                            CB_ADDSTRING,
                            0,
                            wide(&path.to_string_lossy()).as_ptr() as isize,
                        );
                    }
                    self.found.replace(paths);
                    self.buttons(dlg);
                }
                Response::Preview(result) => {
                    self.busy.set(false);
                    match result {
                        Err(e) => set_text(GetDlgItem(dlg, STATUS), &e),
                        Ok(preview) => {
                            let total = preview["rows"].as_array().map_or(0, Vec::len);
                            let invalid = preview["unicodeSkipped"].as_u64().unwrap_or(0);
                            let mut caption = format!(
                                "{} · {} · SSH {}개 · 제외 {}개",
                                preview["source"].as_str().unwrap_or(""),
                                preview["filename"].as_str().unwrap_or(""),
                                total,
                                preview["skipped"].as_u64().unwrap_or(0)
                            );
                            if invalid > 0 {
                                caption.push_str(&format!(" (잘못된 유니코드 {invalid}개)"));
                            }
                            self.preview.replace(Some(preview));
                            let list = GetDlgItem(dlg, LIST);
                            SendMessageW(list, LB_SETCOUNT, total, 0);
                            if total > 0 {
                                SendMessageW(list, LB_SETSEL, 1, -1);
                            }
                            InvalidateRect(list, ptr::null(), 1);
                            set_text(GetDlgItem(dlg, STATUS), &caption);
                        }
                    }
                    self.buttons(dlg);
                }
                Response::Applied(result) => {
                    self.applying.set(false);
                    self.busy.set(false);
                    match result {
                        Ok(counts) => {
                            self.result.set(Some(counts));
                            EndDialog(dlg, 1);
                            return;
                        }
                        Err(e) => {
                            set_text(GetDlgItem(dlg, STATUS), &e);
                            self.buttons(dlg);
                        }
                    }
                }
            }
        }
    }
    unsafe fn apply(&self, dlg: HWND) {
        if self.busy.get() {
            return;
        }
        let count = self.count(dlg);
        if count == 0 {
            return;
        }
        let Some((dest, _)) =
            usize::try_from(SendMessageW(GetDlgItem(dlg, DEST), CB_GETCURSEL, 0, 0))
                .ok()
                .and_then(|i| self.destinations.get(i))
        else {
            return;
        };
        let mut indices = vec![0i32; count];
        let valid = SendMessageW(
            GetDlgItem(dlg, LIST),
            LB_GETSELITEMS,
            count,
            indices.as_mut_ptr() as isize,
        );
        if valid <= 0 {
            return;
        }
        indices.truncate(valid as usize);
        let preview = self.preview.borrow();
        let Some(source) = preview.as_ref().and_then(|v| v["rows"].as_array()) else {
            return;
        };
        let rows: Vec<_> = indices
            .into_iter()
            .filter_map(|i| usize::try_from(i).ok().and_then(|i| source.get(i)).cloned())
            .collect();
        drop(preview);
        if rows.is_empty() {
            return;
        }
        let store = self.store.clone();
        let tx = self.tx.clone();
        let dest = dest.clone();
        self.applying.set(true);
        self.busy.set(true);
        self.buttons(dlg);
        set_text(GetDlgItem(dlg, STATUS), "선택한 세션을 저장하고 있습니다…");
        std::thread::spawn(move || {
            let result = store
                .import_profiles(&rows, &dest)
                .map(|v| {
                    (
                        v["added"].as_u64().unwrap_or(0) as usize,
                        v["duplicates"].as_u64().unwrap_or(0) as usize,
                    )
                })
                .map_err(|e| format!("세션을 저장할 수 없습니다. {e}"));
            let _ = tx.send(Response::Applied(result));
        });
    }
    unsafe fn draw(&self, draw: &DRAWITEMSTRUCT) {
        let selected = draw.itemState & ODS_SELECTED != 0;
        let (bg, fg) = if selected {
            (COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT)
        } else {
            (COLOR_WINDOW, COLOR_WINDOWTEXT)
        };
        FillRect(draw.hDC, &draw.rcItem, GetSysColorBrush(bg));
        let text = {
            let preview = self.preview.borrow();
            let Some(row) = preview
                .as_ref()
                .and_then(|p| p["rows"].get(draw.itemID as usize))
            else {
                return;
            };
            let mut label = format!(
                "{}   {}",
                row["name"].as_str().unwrap_or(""),
                super::view::address(row)
            );
            if let Some(group) = row["group"].as_array() {
                let path: Vec<_> = group.iter().filter_map(Value::as_str).collect();
                if !path.is_empty() {
                    label.push_str("   ·   ");
                    label.push_str(&path.join(" / "));
                }
            }
            if row["user"].as_str().unwrap_or("").is_empty() {
                label.push_str("   ·   사용자 입력 필요");
            }
            if let Some(key) = row["keyFile"].as_str().filter(|k| !k.is_empty()) {
                label.push_str("   ·   ");
                label.push_str(key);
            } else if row["needsKey"] == true {
                label.push_str("   ·   키 파일 선택 필요");
            }
            label
        };
        let mode = SetBkMode(draw.hDC, TRANSPARENT as i32);
        let prev = SetTextColor(draw.hDC, GetSysColor(fg));
        let mut rect = draw.rcItem;
        rect.left += 5;
        rect.right -= 3;
        DrawTextW(
            draw.hDC,
            wide(&text).as_ptr(),
            -1,
            &mut rect,
            DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SetTextColor(draw.hDC, prev);
        SetBkMode(draw.hDC, mode);
        if draw.itemState & ODS_FOCUS != 0 {
            DrawFocusRect(draw.hDC, &draw.rcItem);
        }
    }
}

unsafe extern "system" fn procedure(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, lp);
    }
    let raw = GetWindowLongPtrW(dlg, GWLP_USERDATA) as *const Import;
    let Some(state) = raw.as_ref() else {
        return 0;
    };
    match msg {
        WM_INITDIALOG => {
            state.controls(dlg);
            1
        }
        WM_TIMER if wp == TIMER => {
            state.receive(dlg);
            1
        }
        WM_COMMAND => {
            let id = (wp & 0xffff) as i32;
            let code = ((wp >> 16) & 0xffff) as u32;
            match id {
                IDCANCEL => {
                    if !state.applying.get() {
                        EndDialog(dlg, 0);
                    }
                }
                IDOK => state.apply(dlg),
                BROWSE if !state.busy.get() => {
                    if let Some(file) = pick(dlg, false) {
                        state.start(dlg, file)
                    }
                }
                SOURCE if code == CBN_SELCHANGE && !state.busy.get() => {
                    let idx = SendMessageW(GetDlgItem(dlg, SOURCE), CB_GETCURSEL, 0, 0);
                    let path = usize::try_from(idx - 1)
                        .ok()
                        .and_then(|i| state.found.borrow().get(i).cloned());
                    if let Some(file) = path {
                        state.start(dlg, file);
                    }
                }
                LIST if code == LBN_SELCHANGE => state.buttons(dlg),
                ALL if !state.busy.get() => {
                    let select = SendMessageW(GetDlgItem(dlg, ALL), BM_GETCHECK, 0, 0)
                        != BST_CHECKED as isize;
                    SendMessageW(GetDlgItem(dlg, LIST), LB_SETSEL, select as usize, -1);
                    state.buttons(dlg);
                }
                _ => return 0,
            }
            1
        }
        WM_MEASUREITEM if wp == LIST as usize && lp != 0 => {
            (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = 24;
            1
        }
        WM_DRAWITEM if wp == LIST as usize && lp != 0 => {
            state.draw(&*(lp as *const DRAWITEMSTRUCT));
            1
        }
        WM_CLOSE => {
            if !state.applying.get() {
                EndDialog(dlg, 0);
            }
            1
        }
        WM_DESTROY => {
            KillTimer(dlg, TIMER);
            0
        }
        _ => 0,
    }
}

pub(super) unsafe fn show(
    owner: HWND,
    store: Arc<HarborStore>,
    destinations: &[(String, String)],
    current: &str,
    roots: &Roots,
) -> Option<(usize, usize)> {
    let (tx, rx) = mpsc::channel();
    let state = Import {
        destinations,
        current,
        roots: roots.clone(),
        store,
        tx,
        rx,
        found: RefCell::default(),
        preview: RefCell::default(),
        busy: Cell::new(false),
        applying: Cell::new(false),
        result: Cell::default(),
    };
    modal(
        owner,
        352,
        290,
        Some(procedure),
        ptr::addr_of!(state) as isize,
    );
    state.result.get()
}

#[path = "library_edit.rs"]
mod edit;
#[path = "library_form.rs"]
mod form;
#[path = "library_import.rs"]
mod import;
#[path = "library_view.rs"]
mod view;
#[path = "library_win.rs"]
pub(crate) mod win;

use harbor_profile_store::HarborStore;
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr,
    rc::Rc,
    sync::Arc,
};
use view::{Catalog, Node, Tree};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const SEARCH: i32 = 4501;
const TREE: i32 = 4502;
const SESSIONS: i32 = 4503;
const CONNECT: i32 = 4504;
const NEW: i32 = 4505;
const EDIT: i32 = 4506;
const REMOVE: i32 = 4507;
const MOVE: i32 = 4508;
const IMPORT: i32 = 4509;
const FOLDER_NEW: i32 = 4510;
const FOLDER_EDIT: i32 = 4511;
const FOLDER_REMOVE: i32 = 4512;
const TITLE: i32 = 4513;
const STATUS: i32 = 4514;
const SCOPE: i32 = 4516;
const QUERY_LABEL: i32 = 4517;
const COUNT: i32 = 4518;
const RELOAD: u32 = WM_APP + 306;

struct Panel {
    hwnd: HWND,
    parent: HWND,
    store: Arc<HarborStore>,
    roots: win::Roots,
    model: RefCell<Rc<Catalog>>,
    tree: RefCell<Tree>,
    scope: RefCell<String>,
    visible: RefCell<Vec<usize>>,
    choices: RefCell<Vec<(String, String)>>,
    rebuilding: Cell<bool>,
    selection: RefCell<Option<String>>,
    login: RefCell<Option<(String, bool)>>,
    drag_message: u32,
    drag: RefCell<Option<String>>,
    tree_capture: Cell<bool>,
}

thread_local! {
    static PANELS:RefCell<HashMap<usize,Rc<Panel>>>=RefCell::new(HashMap::new());
}

fn lookup(window: HWND) -> Option<Rc<Panel>> {
    PANELS.with(|all| all.borrow().get(&(window as usize)).cloned())
}

pub unsafe fn create(parent: HWND, store: Arc<HarborStore>) -> HWND {
    create_with_roots(parent, store, win::Roots::current())
}

pub(crate) unsafe fn create_with_roots(
    parent: HWND,
    store: Arc<HarborStore>,
    roots: win::Roots,
) -> HWND {
    InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_TREEVIEW_CLASSES | ICC_STANDARD_CLASSES,
    });
    let instance = GetModuleHandleW(ptr::null());
    let class = win::wide("HarborSessionLibrary");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: instance,
        hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
        hbrBackground: GetSysColorBrush(COLOR_WINDOW),
        lpszClassName: class.as_ptr(),
        ..Default::default()
    });
    let hwnd = CreateWindowExW(
        WS_EX_CONTROLPARENT,
        class.as_ptr(),
        win::wide("세션 보관함").as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        parent,
        ptr::null_mut(),
        instance,
        ptr::null(),
    );
    if hwnd.is_null() {
        return hwnd;
    }
    let panel = Rc::new(Panel {
        hwnd,
        parent,
        store,
        roots,
        model: RefCell::new(Rc::new(Catalog::new(Value::Null))),
        tree: Default::default(),
        scope: RefCell::new("*".into()),
        visible: Default::default(),
        choices: Default::default(),
        rebuilding: Cell::new(true),
        selection: Default::default(),
        login: Default::default(),
        drag_message: RegisterWindowMessageW(DRAGLISTMSGSTRING),
        drag: Default::default(),
        tree_capture: Cell::new(false),
    });
    PANELS.with(|all| all.borrow_mut().insert(hwnd as usize, panel.clone()));
    panel.controls();
    panel.reload(None);
    panel.layout();
    hwnd
}

pub unsafe fn refresh(child: HWND) {
    if let Some(panel) = lookup(child) {
        panel.reload(None)
    }
}
pub unsafe fn take_selection(child: HWND) -> Option<String> {
    lookup(child)?.selection.take()
}
pub unsafe fn take_login(child: HWND) -> Option<(String, bool)> {
    lookup(child)?.login.take()
}
pub unsafe fn credential(owner: HWND, profile: &Value) -> Option<(String, bool)> {
    edit::credential(owner, profile)
}

impl Panel {
    unsafe fn ctl(&self, id: i32) -> HWND {
        GetDlgItem(self.hwnd, id)
    }
    unsafe fn status(&self, message: &str) {
        win::set_text(self.ctl(STATUS), message)
    }
    fn model(&self) -> Rc<Catalog> {
        self.model.borrow().clone()
    }
    fn scope(&self) -> String {
        self.scope.borrow().clone()
    }
    fn destination(&self) -> String {
        let s = self.scope();
        if s == "*" {
            String::new()
        } else {
            s
        }
    }
    unsafe fn controls(&self) {
        let create = |id, cls, text, style, ex| win::control(self.hwnd, id, cls, text, style, ex);
        create(TITLE, "STATIC", "세션 보관함", 0, 0);
        create(QUERY_LABEL, "STATIC", "검색", 0, 0);
        create(STATUS, "STATIC", "", 0, 0);
        create(COUNT, "STATIC", "", 0, 0);
        let search = create(
            SEARCH,
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
        );
        let cue = win::wide("이름, 호스트 또는 폴더");
        SendMessageW(search, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
        create(
            SCOPE,
            "COMBOBOX",
            "",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            0,
        );
        create(
            TREE,
            "SysTreeView32",
            "폴더와 세션",
            WS_TABSTOP | TVS_HASBUTTONS | TVS_HASLINES | TVS_LINESATROOT | TVS_SHOWSELALWAYS,
            WS_EX_CLIENTEDGE,
        );
        let list = create(
            SESSIONS,
            "LISTBOX",
            "저장된 세션",
            WS_TABSTOP
                | WS_VSCROLL
                | LBS_NOTIFY as u32
                | LBS_HASSTRINGS as u32
                | LBS_OWNERDRAWFIXED as u32
                | LBS_NOINTEGRALHEIGHT as u32,
            WS_EX_CLIENTEDGE,
        );
        SendMessageW(list, LB_SETITEMHEIGHT, 0, 40);
        MakeDragList(list);
        for (id, label) in [
            (NEW, "새 세션"),
            (IMPORT, "가져오기"),
            (FOLDER_NEW, "새 폴더"),
            (FOLDER_EDIT, "폴더 편집"),
            (FOLDER_REMOVE, "폴더 삭제"),
            (CONNECT, "연결"),
            (EDIT, "세션 편집"),
            (MOVE, "폴더로 이동"),
            (REMOVE, "세션 삭제"),
        ] {
            create(id, "BUTTON", label, WS_TABSTOP | BS_PUSHBUTTON as u32, 0);
        }
    }

    unsafe fn layout(&self) {
        let mut rect = RECT::default();
        GetClientRect(self.hwnd, &mut rect);
        let (w, h) = (rect.right.max(1), rect.bottom.max(1));
        let narrow = w < 625;
        let pad = 12;
        let gap = 6;
        let inner = (w - pad * 2).max(40);
        let left = if narrow {
            0
        } else {
            (w / 4).clamp(150, 235) + gap
        };
        let body_x = pad + left;
        let body_w = (inner - left).max(40);
        let place = |id, x, y, cx: i32, cy: i32| {
            MoveWindow(self.ctl(id), x, y, cx.max(1), cy.max(1), 1);
        };
        let show = |id, visible| {
            ShowWindow(self.ctl(id), if visible { SW_SHOW } else { SW_HIDE });
        };
        place(TITLE, pad, 12, 100, 22);
        let bw = if w < 460 { 62 } else { 78 };
        for (n, id) in [FOLDER_NEW, IMPORT, NEW].iter().enumerate() {
            place(*id, w - pad - (3 - n as i32) * (bw + gap) + gap, 7, bw, 27);
        }
        let y = 43;
        show(SCOPE, narrow);
        show(TREE, !narrow);
        if narrow {
            place(SCOPE, pad, y, (inner / 3).clamp(75, 140), 180);
        }
        let search_x = if narrow {
            pad + (inner / 3).clamp(75, 140) + gap
        } else {
            body_x
        };
        place(QUERY_LABEL, search_x, y + 5, 31, 20);
        place(
            SEARCH,
            search_x + 32,
            y,
            (w - pad - search_x - 97).max(44),
            26,
        );
        place(COUNT, w - pad - 62, y + 5, 62, 20);
        let folder_actions_y = if narrow { 74 } else { h - 64 };
        let list_y = if narrow { 108 } else { 77 };
        if !narrow {
            place(TREE, pad, y, left - gap, (folder_actions_y - y - 6).max(20));
        }
        let folder_w = if narrow {
            78
        } else {
            ((left - gap - gap) / 2).max(54)
        };
        place(FOLDER_EDIT, pad, folder_actions_y, folder_w, 25);
        place(
            FOLDER_REMOVE,
            pad + folder_w + gap,
            folder_actions_y,
            folder_w,
            25,
        );
        let action_y = (h - 64).max(list_y + 36);
        place(
            SESSIONS,
            body_x,
            list_y,
            body_w,
            (action_y - list_y - 7).max(24),
        );
        let action_w = ((body_w - 3 * gap) / 4).clamp(46, 94);
        for (n, id) in [CONNECT, EDIT, MOVE, REMOVE].iter().enumerate() {
            place(
                *id,
                body_x + (action_w + gap) * n as i32,
                action_y,
                action_w,
                26,
            );
        }
        place(STATUS, pad, (h - 29).max(action_y + 29), inner, 23);
    }

    unsafe fn reload(&self, preferred: Option<&str>) {
        let saved = preferred.map(str::to_owned).or_else(|| self.selected());
        let catalog = match self.store.library() {
            Ok(v) => Rc::new(Catalog::new(v)),
            Err(e) => {
                self.rebuilding.set(false);
                self.status(&format!("보관함을 읽을 수 없습니다. {e}"));
                return;
            }
        };
        if self.scope() != "*"
            && !self.scope().is_empty()
            && catalog.folder(&self.scope()).is_none()
        {
            *self.scope.borrow_mut() = "*".into();
        }
        self.model.replace(catalog.clone());
        self.rebuilding.set(true);
        self.tree
            .borrow_mut()
            .rebuild(self.ctl(TREE), &catalog, &self.scope());
        let mut choices = catalog.choices(None);
        if let Some(root) = choices.iter_mut().find(|(id, _)| id.is_empty()) {
            root.1 = "미분류".into();
        }
        choices.insert(0, ("*".into(), "모든 세션".into()));
        let combo = self.ctl(SCOPE);
        SendMessageW(combo, CB_RESETCONTENT, 0, 0);
        for (i, (id, label)) in choices.iter().enumerate() {
            SendMessageW(combo, CB_ADDSTRING, 0, win::wide(label).as_ptr() as isize);
            if id == &self.scope() {
                SendMessageW(combo, CB_SETCURSEL, i, 0);
            }
        }
        self.choices.replace(choices);
        self.rebuilding.set(false);
        self.filter(saved.as_deref());
    }

    unsafe fn selected(&self) -> Option<String> {
        let row = SendMessageW(self.ctl(SESSIONS), LB_GETCURSEL, 0, 0);
        let idx = *self.visible.borrow().get(usize::try_from(row).ok()?)?;
        self.model()
            .sessions
            .get(idx)?
            .get("id")?
            .as_str()
            .map(str::to_owned)
    }

    unsafe fn filter(&self, preferred: Option<&str>) {
        let catalog = self.model();
        let rows = catalog.matches(&self.scope(), &win::text(self.ctl(SEARCH)));
        let list = self.ctl(SESSIONS);
        let saved = preferred.map(str::to_string).or_else(|| self.selected());
        SendMessageW(list, WM_SETREDRAW, 0, 0);
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        let mut visible = Vec::with_capacity(rows.len());
        SendMessageW(
            list,
            LB_INITSTORAGE,
            rows.len(),
            (rows.len().saturating_mul(96)) as isize,
        );
        for idx in rows {
            let p = &catalog.sessions[idx];
            let name = p["name"].as_str().unwrap_or("");
            let path = catalog.folder_path(p["folderId"].as_str().unwrap_or(""));
            let label = format!("{name}   {}   {path}", view::address(p));
            let pos = SendMessageW(list, LB_ADDSTRING, 0, win::wide(&label).as_ptr() as isize);
            if pos < 0 {
                break;
            }
            visible.push(idx);
        }
        let count = visible.len();
        let selection = saved.as_ref().and_then(|id| {
            visible
                .iter()
                .position(|idx| catalog.sessions[*idx]["id"].as_str() == Some(id))
        });
        self.visible.replace(visible);
        if count > 0 {
            SendMessageW(list, LB_SETCURSEL, selection.unwrap_or(0), 0);
        }
        SendMessageW(list, WM_SETREDRAW, 1, 0);
        InvalidateRect(list, ptr::null(), 1);
        win::set_text(self.ctl(COUNT), &format!("{count}개"));
        let folder = !matches!(self.scope().as_str(), "*" | "");
        for id in [FOLDER_EDIT, FOLDER_REMOVE] {
            EnableWindow(self.ctl(id), folder as i32);
        }
        for id in [CONNECT, MOVE, EDIT, REMOVE] {
            EnableWindow(self.ctl(id), (count > 0) as i32);
        }
        self.status(if count == 0 {
            "표시할 세션이 없습니다."
        } else {
            ""
        });
    }

    unsafe fn after_write(&self, preferred: Option<&str>) {
        self.reload(preferred);
        PANELS.with(|all| {
            for panel in all.borrow().values() {
                if panel.hwnd != self.hwnd {
                    PostMessageW(panel.hwnd, RELOAD, 0, 0);
                }
                PostMessageW(panel.parent, WM_COMMAND, 4303, panel.hwnd as isize);
            }
        });
    }

    unsafe fn activate(&self, id: String, login: Option<(String, bool)>) {
        self.selection.replace(Some(id));
        self.login.replace(login);
        SendMessageW(self.parent, WM_COMMAND, 4301, self.hwnd as isize);
    }
    unsafe fn edit(&self, id: Option<&str>) {
        let catalog = self.model();
        let owner = GetAncestor(self.hwnd, GA_ROOT);
        if let Some(saved) = edit::profile(
            owner,
            &self.store,
            &catalog,
            id.and_then(|v| catalog.session(v)),
            &self.destination(),
        ) {
            self.after_write(Some(&saved.id));
            if saved.connect {
                self.activate(saved.id, saved.login);
            }
        }
    }
    unsafe fn connect(&self, id: String) {
        let m = self.model();
        if let Some(p) = m.session(&id) {
            if p["user"].as_str().unwrap_or("").is_empty() {
                self.edit(Some(&id))
            } else {
                self.activate(id, None)
            }
        }
    }
    unsafe fn action(&self, id: i32) {
        let model = self.model();
        let selected = self.selected();
        let profile = selected.as_ref().and_then(|id| model.session(id));
        let owner = GetAncestor(self.hwnd, GA_ROOT);
        let dest = self.destination();
        let confirm = |title: &str, question: String| {
            MessageBoxW(
                owner,
                win::wide(&question).as_ptr(),
                win::wide(title).as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
            ) == IDYES
        };
        match id {
            CONNECT => {
                if let Some(id) = selected {
                    self.connect(id)
                }
            }
            NEW => self.edit(None),
            EDIT => {
                if let Some(id) = selected {
                    self.edit(Some(&id))
                }
            }
            REMOVE => {
                if let Some(p) = profile {
                    if confirm(
                        "세션 삭제",
                        format!(
                            "보관함에서 ‘{}’ 세션을 삭제할까요?",
                            p["name"].as_str().unwrap_or("")
                        ),
                    ) {
                        match self.store.remove_profile(p["id"].as_str().unwrap_or("")) {
                            Ok(()) => self.after_write(None),
                            Err(e) => self.status(&e.to_string()),
                        }
                    }
                }
            }
            MOVE => {
                if let Some(p) = profile {
                    if edit::move_to(owner, &self.store, &model, p) {
                        self.after_write(selected.as_deref());
                    }
                }
            }
            FOLDER_NEW | FOLDER_EDIT => {
                let original = if id == FOLDER_EDIT {
                    model.folder(&dest)
                } else {
                    None
                };
                if let Some(fid) = edit::folder(owner, &self.store, &model, original, &dest) {
                    self.scope.replace(fid);
                    self.after_write(None);
                }
            }
            FOLDER_REMOVE => {
                if let Some(f) = model.folder(&dest) {
                    if confirm(
                        "폴더 삭제",
                        format!(
                            "‘{}’ 폴더를 삭제하고 안의 세션과 하위 폴더를 한 단계 위로 옮길까요?",
                            f["name"].as_str().unwrap_or("")
                        ),
                    ) {
                        match self.store.remove_folder(&dest) {
                            Ok(()) => {
                                self.scope.replace(
                                    f["parentId"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or("*")
                                        .into(),
                                );
                                self.after_write(None);
                            }
                            Err(e) => self.status(&e.to_string()),
                        }
                    }
                }
            }
            IMPORT => {
                if let Some((added, duplicates)) = import::show(
                    owner,
                    self.store.clone(),
                    &model.choices(None),
                    &dest,
                    &self.roots,
                ) {
                    self.scope.replace("*".into());
                    win::set_text(self.ctl(SEARCH), "");
                    self.after_write(None);
                    self.status(&format!(
                        "{added}개 가져옴 · 기존 또는 중복 세션 {duplicates}개 건너뜀"
                    ));
                }
            }
            _ => {}
        }
    }

    unsafe fn select_scope(&self, scope: String, preferred: Option<&str>, update_tree: bool) {
        self.scope.replace(scope.clone());
        self.rebuilding.set(true);
        if update_tree {
            self.tree.borrow().select_scope(self.ctl(TREE), &scope);
        }
        if let Some(n) = self
            .choices
            .borrow()
            .iter()
            .position(|(id, _)| id == &scope)
        {
            SendMessageW(self.ctl(SCOPE), CB_SETCURSEL, n, 0);
        }
        self.rebuilding.set(false);
        self.filter(preferred);
    }

    unsafe fn drop_target(&self, mut pt: POINT, highlight: bool) -> Option<String> {
        let tree = self.ctl(TREE);
        if IsWindowVisible(tree) == 0 {
            return None;
        }
        ScreenToClient(tree, &mut pt);
        let mut hit = TVHITTESTINFO {
            pt,
            ..Default::default()
        };
        let item = SendMessageW(tree, TVM_HITTEST, 0, ptr::addr_of_mut!(hit) as isize);
        let folder = match self.tree.borrow().by_handle(item) {
            Some(Node::All) => Some(String::new()),
            Some(Node::Folder(id)) => Some(id),
            _ => None,
        };
        if highlight {
            SendMessageW(
                tree,
                TVM_SELECTITEM,
                TVGN_DROPHILITE as usize,
                if folder.is_some() { item } else { 0 },
            );
        }
        folder
    }
    unsafe fn finish_drag(&self, pt: Option<POINT>) {
        let id = self.drag.take();
        self.tree_capture.set(false);
        if GetCapture() == self.hwnd {
            ReleaseCapture();
        }
        SendMessageW(self.ctl(TREE), TVM_SELECTITEM, TVGN_DROPHILITE as usize, 0);
        if let (Some(id), Some(dest)) = (id, pt.and_then(|point| self.drop_target(point, false))) {
            match self.store.move_profile(&id, &dest) {
                Ok(()) => {
                    self.scope.replace(dest);
                    self.after_write(Some(&id));
                }
                Err(e) => self.status(&e.to_string()),
            }
        }
    }
    unsafe fn draw(&self, draw: &DRAWITEMSTRUCT) {
        let chosen = draw.itemState & ODS_SELECTED != 0;
        let bg = if chosen {
            COLOR_HIGHLIGHT
        } else {
            COLOR_WINDOW
        };
        let fg = if chosen {
            COLOR_HIGHLIGHTTEXT
        } else {
            COLOR_WINDOWTEXT
        };
        FillRect(draw.hDC, &draw.rcItem, GetSysColorBrush(bg));
        let Some(&row) = self.visible.borrow().get(draw.itemID as usize) else {
            return;
        };
        let model = self.model();
        let Some(p) = model.sessions.get(row) else {
            return;
        };
        let mode = SetBkMode(draw.hDC, TRANSPARENT as i32);
        let prev = SetTextColor(draw.hDC, GetSysColor(fg));
        let mut line = draw.rcItem;
        line.left += 8;
        line.right -= 6;
        line.top += 2;
        line.bottom = line.top + (draw.rcItem.bottom - draw.rcItem.top) / 2;
        let style = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        DrawTextW(
            draw.hDC,
            win::wide(p["name"].as_str().unwrap_or("")).as_ptr(),
            -1,
            &mut line,
            style,
        );
        line.top = line.bottom;
        line.bottom = draw.rcItem.bottom;
        let mut secondary = view::address(p);
        let path = model.folder_path(p["folderId"].as_str().unwrap_or(""));
        if !path.is_empty() {
            secondary.push_str("  ·  ");
            secondary.push_str(path);
        }
        DrawTextW(
            draw.hDC,
            win::wide(&secondary).as_ptr(),
            -1,
            &mut line,
            style,
        );
        SetTextColor(draw.hDC, prev);
        SetBkMode(draw.hDC, mode);
        if draw.itemState & ODS_FOCUS != 0 {
            DrawFocusRect(draw.hDC, &draw.rcItem);
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        PANELS.with(|p| p.borrow_mut().remove(&(hwnd as usize)));
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(panel) = lookup(hwnd) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    if msg != 0 && msg == panel.drag_message && lp != 0 {
        let info = &*(lp as *const DRAGLISTINFO);
        if info.hWnd == panel.ctl(SESSIONS) {
            match info.uNotification {
                DL_BEGINDRAG => {
                    let row = LBItemFromPt(info.hWnd, info.ptCursor, 0);
                    let selected = usize::try_from(row)
                        .ok()
                        .and_then(|i| panel.visible.borrow().get(i).copied())
                        .and_then(|i| panel.model().sessions[i]["id"].as_str().map(str::to_owned));
                    let active = selected.is_some();
                    panel.drag.replace(selected);
                    return active as isize;
                }
                DL_DRAGGING => {
                    return if panel.drop_target(info.ptCursor, true).is_some() {
                        DL_MOVECURSOR
                    } else {
                        DL_STOPCURSOR
                    } as isize
                }
                DL_DROPPED => panel.finish_drag(Some(info.ptCursor)),
                DL_CANCELDRAG => panel.finish_drag(None),
                _ => {}
            }
        }
        return 0;
    }
    match msg {
        WM_SIZE => panel.layout(),
        WM_SETFOCUS => {
            SetFocus(panel.ctl(SEARCH));
        }
        RELOAD => panel.reload(None),
        WM_COMMAND if !panel.rebuilding.get() => {
            let id = (wp & 0xffff) as i32;
            let notify = (wp >> 16) & 0xffff;
            match (id, notify as u32) {
                (SEARCH, EN_CHANGE) => panel.filter(None),
                (SCOPE, CBN_SELCHANGE) => {
                    let i = SendMessageW(panel.ctl(SCOPE), CB_GETCURSEL, 0, 0);
                    let dest = usize::try_from(i)
                        .ok()
                        .and_then(|i| panel.choices.borrow().get(i).map(|x| x.0.clone()));
                    if let Some(id) = dest {
                        panel.select_scope(id, None, true);
                    }
                }
                (SESSIONS, LBN_DBLCLK) => panel.action(CONNECT),
                (_, n) if n == BN_CLICKED => panel.action(id),
                _ => {}
            }
        }
        WM_NOTIFY if !panel.rebuilding.get() && lp != 0 => {
            let hdr = &*(lp as *const NMHDR);
            if hdr.idFrom == TREE as usize {
                match hdr.code {
                    TVN_SELCHANGEDW => {
                        let selected = panel.tree.borrow().selected(panel.ctl(TREE));
                        match selected {
                            Some(Node::All) => panel.select_scope("*".into(), None, false),
                            Some(Node::Folder(id)) => panel.select_scope(id, None, false),
                            Some(Node::Profile(id)) => {
                                if let Some(p) = panel.model().session(&id) {
                                    let folder = p["folderId"].as_str().unwrap_or("").to_owned();
                                    win::set_text(panel.ctl(SEARCH), "");
                                    panel.select_scope(folder, Some(&id), false);
                                }
                            }
                            None => {}
                        }
                    }
                    NM_DBLCLK => {
                        let selected = panel.tree.borrow().selected(panel.ctl(TREE));
                        if let Some(Node::Profile(id)) = selected {
                            panel.connect(id);
                            return 1;
                        }
                    }
                    TVN_BEGINDRAGW => {
                        let item = (*(lp as *const NMTREEVIEWW)).itemNew.hItem;
                        if let Some(Node::Profile(id)) = panel.tree.borrow().by_handle(item) {
                            panel.drag.replace(Some(id));
                            panel.tree_capture.set(true);
                            SetCapture(hwnd);
                        }
                    }
                    _ => {}
                }
            }
        }
        WM_MOUSEMOVE if panel.tree_capture.get() => {
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            panel.drop_target(pt, true);
        }
        WM_LBUTTONUP if panel.tree_capture.get() => {
            let mut pt = POINT::default();
            GetCursorPos(&mut pt);
            panel.finish_drag(Some(pt));
        }
        WM_CAPTURECHANGED if panel.tree_capture.get() => panel.finish_drag(None),
        WM_DRAWITEM if wp == SESSIONS as usize && lp != 0 => {
            panel.draw(&*(lp as *const DRAWITEMSTRUCT));
            return 1;
        }
        WM_MEASUREITEM if wp == SESSIONS as usize && lp != 0 => {
            (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = 40;
            return 1;
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

pub unsafe fn translate(msg: &MSG) -> bool {
    let panels = PANELS.with(|all| all.borrow().values().cloned().collect::<Vec<_>>());
    let Some(p) = panels.into_iter().find(|p| {
        IsWindowVisible(p.hwnd) != 0 && (msg.hwnd == p.hwnd || IsChild(p.hwnd, msg.hwnd) != 0)
    }) else {
        return false;
    };
    if msg.message == WM_KEYDOWN {
        let key = msg.wParam as u16;
        if key == VK_ESCAPE && p.drag.borrow().is_some() {
            p.finish_drag(None);
            return true;
        }
        if key == b'F' as u16 && GetKeyState(VK_CONTROL as i32) < 0 {
            SetFocus(p.ctl(SEARCH));
            return true;
        }
        if msg.hwnd == p.ctl(TREE) {
            let node = p.tree.borrow().selected(p.ctl(TREE));
            match (key, node) {
                (VK_RETURN, Some(Node::Profile(id))) => {
                    p.connect(id);
                    return true;
                }
                (VK_RETURN, Some(_)) => {
                    let item = SendMessageW(p.ctl(TREE), TVM_GETNEXTITEM, TVGN_CARET as usize, 0);
                    SendMessageW(p.ctl(TREE), TVM_EXPAND, TVE_TOGGLE as usize, item);
                    return true;
                }
                (VK_F2, Some(Node::Folder(id))) if !id.is_empty() => {
                    p.action(FOLDER_EDIT);
                    return true;
                }
                (VK_DELETE, Some(Node::Folder(id))) if !id.is_empty() => {
                    p.action(FOLDER_REMOVE);
                    return true;
                }
                (VK_F2, Some(Node::Profile(id))) => {
                    p.edit(Some(&id));
                    return true;
                }
                (VK_DELETE, Some(Node::Profile(_))) => {
                    p.action(REMOVE);
                    return true;
                }
                _ => {}
            }
        } else if msg.hwnd == p.ctl(SESSIONS) {
            match key {
                VK_RETURN => {
                    p.action(CONNECT);
                    return true;
                }
                VK_F2 => {
                    p.action(EDIT);
                    return true;
                }
                VK_DELETE => {
                    p.action(REMOVE);
                    return true;
                }
                _ => {}
            }
        }
    }
    IsDialogMessageW(p.hwnd, msg) != 0
}

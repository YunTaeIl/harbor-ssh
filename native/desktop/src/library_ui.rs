#[path = "library_edit.rs"]
mod edit;
#[path = "library_form.rs"]
mod form;
#[path = "library_import.rs"]
mod import;
#[path = "library_tunnels.rs"]
mod tunnel_dialog;
#[path = "library_view.rs"]
mod view;
#[path = "library_win.rs"]
pub(crate) mod win;

use harbor_profile_store::HarborStore;
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ptr,
    rc::Rc,
    sync::Arc,
};
use view::{Catalog, Node, Tree};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::*,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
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
const COUNT: i32 = 4518;
const CREATE_MENU: i32 = 4519;
const TREE_LABEL: i32 = 4520;
const SEARCH_LABEL: i32 = 4521;
const EMPTY: i32 = 4522;
const OPEN_LIBRARY: i32 = 4523;
const RECENT_SCOPE: &str = "@recent";
const PAD: i32 = 22;
const DIVIDER_GAP: i32 = 26;
const RELOAD: u32 = WM_APP + 306;
pub(crate) const SESSION_ROW_HEIGHT: i32 = 54;
const MOUSE_SHIFT: usize = 0x0004;
const MOUSE_CONTROL: usize = 0x0008;

#[derive(Clone, Copy)]
struct ListPress {
    row: usize,
    start: POINT,
    dragging: bool,
}

struct Panel {
    hwnd: HWND,
    parent: HWND,
    compact: bool,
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
    drag: RefCell<Vec<String>>,
    list_press: Cell<Option<ListPress>>,
    tree_capture: Cell<bool>,
    tree_width: Cell<i32>,
    resize_tree: Cell<Option<i32>>,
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

pub unsafe fn create_compact(parent: HWND, store: Arc<HarborStore>) -> HWND {
    create_panel(parent, store, win::Roots::current(), true)
}

pub(crate) unsafe fn create_with_roots(
    parent: HWND,
    store: Arc<HarborStore>,
    roots: win::Roots,
) -> HWND {
    create_panel(parent, store, roots, false)
}

unsafe fn create_panel(
    parent: HWND,
    store: Arc<HarborStore>,
    roots: win::Roots,
    compact: bool,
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
        win::wide(if compact {
            "저장한 세션"
        } else {
            "세션 보관함"
        })
        .as_ptr(),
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
    crate::theme::window(hwnd);
    let panel = Rc::new(Panel {
        hwnd,
        parent,
        compact,
        store,
        roots,
        model: RefCell::new(Rc::new(Catalog::new(Value::Null))),
        tree: Default::default(),
        scope: RefCell::new(if compact { "*" } else { RECENT_SCOPE }.into()),
        visible: Default::default(),
        choices: Default::default(),
        rebuilding: Cell::new(true),
        selection: Default::default(),
        login: Default::default(),
        drag: Default::default(),
        list_press: Cell::new(None),
        tree_capture: Cell::new(false),
        tree_width: Cell::new(crate::services_preferences::library_tree_width()),
        resize_tree: Cell::new(None),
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

pub unsafe fn preset_details(
    owner: HWND,
    title: &str,
    name: &str,
    description: &str,
    mut save: impl FnMut(&str, &str) -> Result<String, String>,
) -> Option<String> {
    const NAME: i32 = 111;
    const DESCRIPTION: i32 = 124;
    let fields = vec![
        form::Field {
            id: NAME,
            label: "이름".into(),
            kind: form::Kind::Text,
            value: name.into(),
        },
        form::Field {
            id: DESCRIPTION,
            label: "설명 (선택)".into(),
            kind: form::Kind::Multiline(512),
            value: description.replace("\r\n", "\n").replace('\n', "\r\n"),
        },
    ];
    let mut id = None;
    form::show(owner, title, fields, "저장", None, &mut |_, values| {
        id = Some(save(values[&NAME].as_str(), values[&DESCRIPTION].as_str())?);
        Ok(())
    });
    id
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
        if matches!(s.as_str(), "*" | RECENT_SCOPE) {
            String::new()
        } else {
            s
        }
    }
    unsafe fn controls(&self) {
        let create = |id, cls, text, style, ex| win::control(self.hwnd, id, cls, text, style, ex);
        const CENTER: u32 = 0x0200; // SS_CENTERIMAGE
        let title = create(TITLE, "STATIC", "세션 보관함", CENTER, 0);
        SendMessageW(
            title,
            WM_SETFONT,
            crate::fonts::library_font(true) as usize,
            0,
        );
        create(STATUS, "STATIC", "", CENTER, 0);
        create(COUNT, "STATIC", "", CENTER, 0);
        create(TREE_LABEL, "STATIC", "저장한 세션", CENTER, 0);
        create(SEARCH_LABEL, "STATIC", "검색", CENTER, 0);
        let search = create(
            SEARCH,
            "EDIT",
            "",
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
        );
        let cue = win::wide("이름, 호스트 또는 폴더");
        SendMessageW(search, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
        crate::theme::center_edit(search);
        create(
            SCOPE,
            "COMBOBOX",
            "",
            WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            0,
        );
        let tree = create(
            TREE,
            "SysTreeView32",
            "폴더와 세션",
            WS_TABSTOP | TVS_HASBUTTONS | TVS_HASLINES | TVS_LINESATROOT | TVS_SHOWSELALWAYS,
            0,
        );
        crate::theme::tree(tree);
        SetWindowSubclass(tree, Some(tree_gesture), 0, 0);
        self.tree.borrow_mut().set_icons(tree);
        SendMessageW(tree, TVM_SETITEMHEIGHT, 27, 0);
        let list = create(
            SESSIONS,
            "LISTBOX",
            "저장된 세션",
            WS_TABSTOP
                | WS_VSCROLL
                | LBS_NOTIFY as u32
                | LBS_EXTENDEDSEL as u32
                | LBS_HASSTRINGS as u32
                | LBS_OWNERDRAWFIXED as u32
                | LBS_NOINTEGRALHEIGHT as u32,
            0,
        );
        SendMessageW(list, LB_SETITEMHEIGHT, 0, SESSION_ROW_HEIGHT as isize);
        SetWindowSubclass(list, Some(list_gesture), 0, 0);
        crate::theme::scrollbars(list);
        create(CREATE_MENU, "BUTTON", "보관함 작업  ▾", WS_TABSTOP, 0);
        create(CONNECT, "BUTTON", "연결", WS_TABSTOP, 0);
        create(EMPTY, "STATIC", "", 0x0201, 0); // SS_CENTER | SS_CENTERIMAGE
    }

    unsafe fn layout(&self) {
        let mut rect = RECT::default();
        GetClientRect(self.hwnd, &mut rect);
        let (w, h) = (rect.right.max(1), rect.bottom.max(1));
        if self.compact {
            for id in [
                TITLE,
                SCOPE,
                SEARCH_LABEL,
                SEARCH,
                COUNT,
                SESSIONS,
                CONNECT,
                STATUS,
                EMPTY,
            ] {
                ShowWindow(self.ctl(id), SW_HIDE);
            }
            win::set_text(self.ctl(CREATE_MENU), "+");
            MoveWindow(self.ctl(TREE_LABEL), 10, 6, (w - 55).max(1), 31, 1);
            MoveWindow(self.ctl(CREATE_MENU), (w - 36).max(0), 8, 27, 27, 1);
            MoveWindow(self.ctl(TREE), 6, 43, (w - 12).max(1), (h - 49).max(1), 1);
            return;
        }
        let narrow = w < 625;
        let pad = PAD;
        let gap = DIVIDER_GAP;
        let inner = (w - pad * 2).max(40);
        let left = if narrow {
            0
        } else {
            self.shown_tree_width(w) + gap
        };
        let body_x = pad + left;
        let body_w = (inner - left).max(40);
        let place = |id, x, y, cx: i32, cy: i32| {
            MoveWindow(self.ctl(id), x, y, cx.max(1), cy.max(1), 1);
        };
        let show = |id, visible| {
            ShowWindow(self.ctl(id), if visible { SW_SHOW } else { SW_HIDE });
        };
        place(TITLE, body_x, 23, (body_w - 120).max(1), 42);
        place(CREATE_MENU, w - pad - 112, 29, 112, 32);
        let y = 78;
        show(SCOPE, narrow);
        show(TREE, !narrow);
        show(TREE_LABEL, !narrow);
        if narrow {
            place(SCOPE, pad, y, (inner / 3).clamp(75, 140), 180);
        } else {
            place(TREE_LABEL, pad + 6, y, left - gap - 6, 28);
            place(TREE, pad, y + 38, left - gap, (h - y - 58).max(1));
        }
        let search_w = (body_w / 3).clamp(130, 300);
        place(SEARCH_LABEL, w - pad - search_w - 38, y, 34, 29);
        place(SEARCH, w - pad - search_w, y, search_w, 29);
        let count_x = if narrow {
            pad + (inner / 3).clamp(75, 140) + 8
        } else {
            body_x + 6
        };
        place(
            COUNT,
            count_x,
            y,
            (w - pad - search_w - count_x - 42).max(1),
            28,
        );
        let list_y = y + 38;
        let action_y = (h - 53).max(list_y + 55);
        place(
            SESSIONS,
            body_x,
            list_y,
            body_w,
            (action_y - list_y - 7).max(24),
        );
        place(CONNECT, w - pad - 112, action_y, 112, 32);
        place(STATUS, body_x + 6, action_y, (body_w - 130).max(1), 32);
        place(EMPTY, body_x, list_y + 26, body_w, 32);
        InvalidateRect(self.hwnd, ptr::null(), 1);
    }

    fn shown_tree_width(&self, width: i32) -> i32 {
        self.tree_width.get().min((width - 440).clamp(155, 540))
    }

    unsafe fn divider(&self) -> Option<RECT> {
        let mut rect = RECT::default();
        GetClientRect(self.hwnd, &mut rect);
        if self.compact || rect.right < 625 || rect.bottom <= 116 {
            return None;
        }
        let left = PAD + self.shown_tree_width(rect.right);
        Some(RECT {
            left: left + 4,
            right: left + DIVIDER_GAP - 4,
            top: 84,
            bottom: rect.bottom - 20,
        })
    }

    unsafe fn finish_resize(&self) {
        if self.resize_tree.take().is_some() {
            crate::services_preferences::save_library_tree_width(self.tree_width.get());
            if GetCapture() == self.hwnd {
                ReleaseCapture();
            }
        }
    }

    unsafe fn reload(&self, preferred: Option<&str>) {
        let saved = self.retain_selection(preferred);
        let catalog = match self.store.library() {
            Ok(v) => Rc::new(Catalog::new(v)),
            Err(e) => {
                self.rebuilding.set(false);
                self.status(&format!("보관함을 읽을 수 없습니다. {e}"));
                return;
            }
        };
        if !matches!(self.scope().as_str(), "*" | RECENT_SCOPE)
            && !self.scope().is_empty()
            && catalog.folder(&self.scope()).is_none()
        {
            *self.scope.borrow_mut() = RECENT_SCOPE.into();
        }
        self.model.replace(catalog.clone());
        self.rebuilding.set(true);
        self.tree
            .borrow_mut()
            .rebuild(self.ctl(TREE), &catalog, &self.scope(), self.compact);
        let mut choices = catalog.choices(None);
        if let Some(root) = choices.iter_mut().find(|(id, _)| id.is_empty()) {
            root.1 = "미분류".into();
        }
        choices.insert(0, ("*".into(), "모든 세션".into()));
        choices.insert(0, (RECENT_SCOPE.into(), "최근 연결".into()));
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
        self.filter_to(saved);
    }

    fn session_at(&self, row: usize) -> Option<String> {
        let idx = *self.visible.borrow().get(row)?;
        self.model()
            .sessions
            .get(idx)?
            .get("id")?
            .as_str()
            .map(str::to_owned)
    }

    unsafe fn selected(&self) -> Vec<String> {
        let list = self.ctl(SESSIONS);
        let count = SendMessageW(list, LB_GETSELCOUNT, 0, 0).max(0) as usize;
        let mut rows = vec![0i32; count];
        let copied = SendMessageW(list, LB_GETSELITEMS, count, rows.as_mut_ptr() as isize);
        rows.truncate(copied.max(0) as usize);
        rows.into_iter()
            .filter_map(|row| self.session_at(row as usize))
            .collect()
    }

    unsafe fn retain_selection(&self, preferred: Option<&str>) -> Vec<String> {
        preferred.map_or_else(|| self.selected(), |id| vec![id.into()])
    }

    unsafe fn select_row(&self, row: usize) {
        let list = self.ctl(SESSIONS);
        SendMessageW(list, LB_SETSEL, 0, -1);
        SendMessageW(list, LB_SETSEL, 1, row as isize);
        SendMessageW(list, LB_SETANCHORINDEX, row, 0);
        SendMessageW(list, LB_SETCARETINDEX, row, 0);
        self.update_selection();
    }

    unsafe fn select_with_modifiers(&self, row: usize, shift: bool, control: bool) {
        let list = self.ctl(SESSIONS);
        if shift {
            let anchor = SendMessageW(list, LB_GETANCHORINDEX, 0, 0);
            let anchor = usize::try_from(anchor).unwrap_or(row);
            if !control {
                SendMessageW(list, LB_SETSEL, 0, -1);
            }
            SendMessageW(
                list,
                LB_SELITEMRANGEEX,
                anchor.min(row),
                anchor.max(row) as isize,
            );
            SendMessageW(list, LB_SETANCHORINDEX, anchor, 0);
        } else {
            let selected = SendMessageW(list, LB_GETSEL, row, 0) > 0;
            SendMessageW(list, LB_SETSEL, usize::from(!selected), row as isize);
            SendMessageW(list, LB_SETANCHORINDEX, row, 0);
        }
        SendMessageW(list, LB_SETCARETINDEX, row, 0);
        self.update_selection();
    }

    unsafe fn update_selection(&self) {
        let count = self.visible.borrow().len();
        let selected = SendMessageW(self.ctl(SESSIONS), LB_GETSELCOUNT, 0, 0).max(0);
        win::set_text(
            self.ctl(COUNT),
            &if selected > 0 {
                format!("{count}개 · {selected}개 선택")
            } else {
                format!("{count}개")
            },
        );
        win::set_text(
            self.ctl(CONNECT),
            &if selected > 1 {
                format!("{selected}개 연결")
            } else {
                "연결".into()
            },
        );
        EnableWindow(self.ctl(CONNECT), (selected != 0) as i32);
    }

    unsafe fn filter(&self, preferred: Option<&str>) {
        self.filter_to(self.retain_selection(preferred));
    }

    unsafe fn filter_to(&self, saved: Vec<String>) {
        let catalog = self.model();
        let scope = self.scope();
        let search = win::text(self.ctl(SEARCH));
        let recent = scope == RECENT_SCOPE && search.trim().is_empty();
        let title = match scope.as_str() {
            RECENT_SCOPE if recent => "최근 연결",
            RECENT_SCOPE => "검색 결과",
            "*" => "모든 세션",
            "" => "미분류",
            id => catalog
                .folder(id)
                .and_then(|folder| folder["name"].as_str())
                .unwrap_or("세션 보관함"),
        };
        win::set_text(self.ctl(TITLE), title);
        let rows = if recent {
            catalog.recent(&crate::services_preferences::recent_sessions())
        } else {
            catalog.matches(if scope == RECENT_SCOPE { "*" } else { &scope }, &search)
        };
        let list = self.ctl(SESSIONS);
        let saved: HashSet<_> = saved.iter().map(String::as_str).collect();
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
        let mut anchor = None;
        for (row, index) in visible.iter().enumerate() {
            if catalog.sessions[*index]["id"]
                .as_str()
                .is_some_and(|id| saved.contains(id))
            {
                SendMessageW(list, LB_SETSEL, 1, row as isize);
                anchor.get_or_insert(row);
            }
        }
        self.visible.replace(visible);
        if let Some(row) = anchor.or_else(|| (count > 0).then_some(0)) {
            SendMessageW(list, LB_SETSEL, 1, row as isize);
            SendMessageW(list, LB_SETCARETINDEX, row, 0);
            SendMessageW(list, LB_SETANCHORINDEX, row, 0);
        }
        SendMessageW(list, WM_SETREDRAW, 1, 0);
        if self.compact {
            ShowWindow(list, SW_HIDE);
        }
        InvalidateRect(list, ptr::null(), 1);
        self.update_selection();
        self.status("");
        let hint = self.ctl(EMPTY);
        win::set_text(
            hint,
            if recent {
                "최근 연결한 세션이 여기에 표시됩니다."
            } else {
                "표시할 세션이 없습니다."
            },
        );
        if count == 0 && !self.compact {
            SetWindowPos(
                hint,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else {
            ShowWindow(hint, SW_HIDE);
        }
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
                if !edit::connection_user(GetAncestor(self.hwnd, GA_ROOT), &self.store, p) {
                    return;
                }
                self.after_write(Some(&id));
            }
            self.activate(id, None);
        }
    }
    unsafe fn action(&self, id: i32) {
        let model = self.model();
        let ids = self.selected();
        let selected = (ids.len() == 1).then(|| ids[0].as_str());
        let profile = selected.and_then(|id| model.session(id));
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
            OPEN_LIBRARY if self.compact => {
                SendMessageW(
                    self.parent,
                    WM_COMMAND,
                    crate::workspace::OPEN_LIBRARY as usize,
                    self.hwnd as isize,
                );
            }
            CONNECT => {
                for id in ids {
                    self.connect(id);
                }
            }
            CREATE_MENU => {
                let mut button = RECT::default();
                GetWindowRect(self.ctl(CREATE_MENU), &mut button);
                self.menu(
                    POINT {
                        x: button.left,
                        y: button.bottom,
                    },
                    0,
                    true,
                );
            }
            NEW => self.edit(None),
            EDIT => {
                if let Some(id) = selected {
                    self.edit(Some(id))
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
                if !ids.is_empty() && edit::move_to(owner, &self.store, &model, &ids) {
                    self.after_write(None);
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

    unsafe fn menu(&self, point: POINT, count: usize, creation: bool) {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let add = |command, name: &str| {
            AppendMenuW(menu, MF_STRING, command as usize, win::wide(name).as_ptr());
        };
        let separator = || {
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        };
        if count > 0 {
            let connect = if count == 1 {
                "연결".into()
            } else {
                format!("{count}개 연결")
            };
            add(CONNECT, &connect);
            separator();
            if count == 1 {
                add(EDIT, "세션 편집");
            }
            add(MOVE, "폴더로 이동…");
            if count == 1 {
                add(REMOVE, "세션 삭제…");
            }
        }
        if creation {
            add(NEW, "새 세션…");
            add(FOLDER_NEW, "새 폴더…");
            add(IMPORT, "세션 가져오기…");
            if self.model().folder(&self.destination()).is_some() {
                separator();
                add(FOLDER_EDIT, "폴더 편집");
                add(FOLDER_REMOVE, "폴더 삭제…");
            }
            if self.compact {
                separator();
                add(OPEN_LIBRARY, "세션 보관함 열기");
            }
        }
        let command = TrackPopupMenuEx(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            self.hwnd,
            ptr::null(),
        );
        DestroyMenu(menu);
        if command != 0 {
            self.action(command);
        }
    }

    unsafe fn row_at(&self, mut point: POINT) -> Option<usize> {
        let list = self.ctl(SESSIONS);
        ScreenToClient(list, &mut point);
        let mut bounds = RECT::default();
        GetClientRect(list, &mut bounds);
        if PtInRect(&bounds, point) == 0 {
            return None;
        }
        let hit = SendMessageW(list, LB_ITEMFROMPOINT, 0, pack_point(point));
        if hit >> 16 != 0 {
            return None;
        }
        let row = (hit & 0xffff) as usize;
        let mut item = RECT::default();
        let result = SendMessageW(list, LB_GETITEMRECT, row, &mut item as *mut RECT as isize);
        (result >= 0 && PtInRect(&item, point) != 0).then_some(row)
    }

    unsafe fn context_menu(&self, source: HWND, mut point: POINT) {
        let list = self.ctl(SESSIONS);
        let tree = self.ctl(TREE);
        let key = point.x == -1 && point.y == -1;
        if key {
            let mut bounds = RECT::default();
            GetWindowRect(source, &mut bounds);
            point = POINT {
                x: bounds.left + 12,
                y: bounds.top + 18,
            };
        }
        let count = if source == list {
            if !key {
                if let Some(row) = self.row_at(point) {
                    SetFocus(list);
                    if SendMessageW(list, LB_GETSEL, row, 0) <= 0 {
                        self.select_row(row);
                    }
                    self.selected().len()
                } else {
                    0
                }
            } else {
                let row = SendMessageW(list, LB_GETCARETINDEX, 0, 0);
                let mut item = RECT::default();
                if row >= 0
                    && SendMessageW(
                        list,
                        LB_GETITEMRECT,
                        row as usize,
                        &mut item as *mut RECT as isize,
                    ) >= 0
                {
                    point = POINT {
                        x: item.left + 16,
                        y: item.bottom,
                    };
                    ClientToScreen(list, &mut point);
                }
                self.selected().len()
            }
        } else if source == tree {
            let item = if key {
                SendMessageW(tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0)
            } else {
                self.tree_hit(point)
            };
            let node = self.tree.borrow().by_handle(item);
            if node.is_some() {
                SetFocus(tree);
                SendMessageW(tree, TVM_SELECTITEM, TVGN_CARET as usize, item);
            }
            if let Some(Node::Profile(id)) = node {
                self.filter(Some(&id));
                self.selected().len()
            } else {
                0
            }
        } else {
            0
        };
        self.menu(point, count, count == 0);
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

    unsafe fn tree_hit(&self, mut pt: POINT) -> isize {
        let tree = self.ctl(TREE);
        if IsWindowVisible(tree) == 0 {
            return 0;
        }
        ScreenToClient(tree, &mut pt);
        let mut hit = TVHITTESTINFO {
            pt,
            ..Default::default()
        };
        SendMessageW(tree, TVM_HITTEST, 0, ptr::addr_of_mut!(hit) as isize)
    }

    unsafe fn drop_target(&self, pt: POINT, highlight: bool) -> Option<String> {
        let tree = self.ctl(TREE);
        let item = self.tree_hit(pt);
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
        let ids = self.drag.take();
        self.tree_capture.set(false);
        self.list_press.set(None);
        let capture = GetCapture();
        if capture == self.hwnd || capture == self.ctl(SESSIONS) {
            ReleaseCapture();
        }
        SendMessageW(self.ctl(TREE), TVM_SELECTITEM, TVGN_DROPHILITE as usize, 0);
        if ids.is_empty() {
            return;
        }
        if let Some(dest) = pt.and_then(|point| self.drop_target(point, false)) {
            match self.store.move_profiles(&ids, &dest) {
                Ok(()) => {
                    win::set_text(self.ctl(SEARCH), "");
                    self.scope.replace(dest);
                    self.after_write(None);
                    let count = ids.len();
                    self.filter_to(ids);
                    self.status(&format!("세션 {count}개 이동"));
                }
                Err(e) => self.status(&e.to_string()),
            }
        }
    }
    unsafe fn draw(&self, draw: &DRAWITEMSTRUCT) {
        let Some(&row) = self.visible.borrow().get(draw.itemID as usize) else {
            crate::theme::row_background(draw.hDC, &draw.rcItem, false);
            return;
        };
        let model = self.model();
        let Some(profile) = model.sessions.get(row) else {
            return;
        };
        let mut secondary = view::address(profile);
        let path = model.folder_path(profile["folderId"].as_str().unwrap_or(""));
        if !path.is_empty() {
            secondary.push_str("  ·  ");
            secondary.push_str(path);
        }
        draw_session_row(draw, profile["name"].as_str().unwrap_or(""), &secondary);
    }
}

unsafe fn draw_session_row(draw: &DRAWITEMSTRUCT, name: &str, secondary: &str) {
    let chosen = draw.itemState & ODS_SELECTED != 0;
    let fg = crate::theme::row_background(draw.hDC, &draw.rcItem, chosen);
    let mode = SetBkMode(draw.hDC, TRANSPARENT as i32);
    let prev = SetTextColor(draw.hDC, fg);
    let mut line = draw.rcItem;
    let mid = (line.top + line.bottom) / 2;
    let icon_color = if crate::theme::enabled() {
        crate::theme::ACCENT
    } else {
        fg
    };
    for offset in [-6, 1] {
        let rack = RECT {
            left: line.left + 13,
            right: line.left + 27,
            top: mid + offset,
            bottom: mid + offset + 5,
        };
        icon_line(draw.hDC, &rack, icon_color, chosen);
    }
    let separator = RECT {
        top: line.bottom - 1,
        ..line
    };
    if !chosen {
        FillRect(
            draw.hDC,
            &separator,
            if crate::theme::enabled() {
                crate::theme::brush(crate::theme::LINE)
            } else {
                GetSysColorBrush(COLOR_3DSHADOW)
            },
        );
    }
    line.left += 40;
    line.right -= 12;
    line.top += 5;
    line.bottom = mid + 3;
    let style = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
    let font = SelectObject(draw.hDC, crate::fonts::library_font(false));
    DrawTextW(draw.hDC, win::wide(name).as_ptr(), -1, &mut line, style);
    SelectObject(draw.hDC, crate::fonts::ui_font());
    line.top = line.bottom;
    line.bottom = draw.rcItem.bottom - 7;
    if crate::theme::enabled() && !chosen {
        SetTextColor(draw.hDC, crate::theme::MUTED);
    }
    DrawTextW(
        draw.hDC,
        win::wide(secondary).as_ptr(),
        -1,
        &mut line,
        style,
    );
    SetTextColor(draw.hDC, prev);
    SetBkMode(draw.hDC, mode);
    SelectObject(draw.hDC, font);
    if draw.itemState & ODS_FOCUS != 0 {
        crate::theme::row_focus(draw.hDC, &draw.rcItem);
    }
}

unsafe fn icon_line(dc: HDC, rect: &RECT, color: COLORREF, selected: bool) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    Rectangle(dc, rect.left, rect.top, rect.right, rect.bottom);
    SetPixelV(dc, rect.left + 3, rect.top + 2, color);
    if selected {
        SetPixelV(dc, rect.left + 4, rect.top + 2, color);
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    DeleteObject(pen);
}

fn unpack_point(value: LPARAM) -> POINT {
    POINT {
        x: value as i16 as i32,
        y: (value >> 16) as i16 as i32,
    }
}

fn pack_point(point: POINT) -> LPARAM {
    (point.x as u16 as isize) | ((point.y as u16 as isize) << 16)
}

unsafe extern "system" fn list_gesture(
    list: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(list, Some(list_gesture), 0);
    }
    let Some(panel) = lookup(GetParent(list)) else {
        return DefSubclassProc(list, msg, wp, lp);
    };
    match msg {
        WM_LBUTTONDOWN => {
            let mut point = unpack_point(lp);
            ClientToScreen(list, &mut point);
            if let Some(row) = panel.row_at(point) {
                SetFocus(list);
                let shift = wp & MOUSE_SHIFT != 0;
                let control = wp & MOUSE_CONTROL != 0;
                if shift || control {
                    panel.select_with_modifiers(row, shift, control);
                    return 0;
                }
                if SendMessageW(list, LB_GETSEL, row, 0) <= 0 {
                    panel.select_row(row);
                }
                panel.list_press.set(Some(ListPress {
                    row,
                    start: point,
                    dragging: false,
                }));
                SetCapture(list);
                return 0;
            }
        }
        WM_MOUSEMOVE => {
            if let Some(mut press) = panel.list_press.get() {
                let mut point = unpack_point(lp);
                ClientToScreen(list, &mut point);
                if !press.dragging
                    && IsWindowVisible(panel.ctl(TREE)) != 0
                    && ((point.x - press.start.x).abs() >= GetSystemMetrics(SM_CXDRAG)
                        || (point.y - press.start.y).abs() >= GetSystemMetrics(SM_CYDRAG))
                {
                    press.dragging = true;
                    panel.drag.replace(panel.selected());
                    panel.list_press.set(Some(press));
                }
                if press.dragging {
                    let target = panel.drop_target(point, true);
                    let cursor = if target.is_some() {
                        IDC_SIZEALL
                    } else {
                        IDC_NO
                    };
                    SetCursor(LoadCursorW(ptr::null_mut(), cursor));
                }
                return 0;
            }
        }
        WM_LBUTTONUP => {
            if let Some(press) = panel.list_press.take() {
                if press.dragging {
                    let mut point = unpack_point(lp);
                    ClientToScreen(list, &mut point);
                    panel.finish_drag(Some(point));
                } else {
                    ReleaseCapture();
                    panel.select_row(press.row);
                }
                return 0;
            }
        }
        WM_RBUTTONUP => {
            let mut point = unpack_point(lp);
            ClientToScreen(list, &mut point);
            panel.context_menu(list, point);
            return 0;
        }
        WM_CAPTURECHANGED if panel.list_press.get().is_some() => {
            panel.finish_drag(None);
        }
        _ => {}
    }
    DefSubclassProc(list, msg, wp, lp)
}

unsafe extern "system" fn tree_gesture(
    tree: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(tree, Some(tree_gesture), 0);
    }
    if msg == WM_LBUTTONDBLCLK {
        if let Some(panel) = lookup(GetParent(tree)) {
            let mut point = unpack_point(lp);
            ClientToScreen(tree, &mut point);
            let node = panel.tree.borrow().by_handle(panel.tree_hit(point));
            if let Some(Node::Profile(id)) = node {
                panel.connect(id);
                return 0;
            }
        }
    }
    DefSubclassProc(tree, msg, wp, lp)
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        PANELS.with(|p| p.borrow_mut().remove(&(hwnd as usize)));
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(panel) = lookup(hwnd) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_SIZE => panel.layout(),
        WM_CONTEXTMENU => {
            let source = wp as HWND;
            if [
                panel.ctl(SESSIONS),
                panel.ctl(TREE),
                panel.ctl(TITLE),
                panel.ctl(TREE_LABEL),
                panel.ctl(COUNT),
                panel.ctl(EMPTY),
                hwnd,
            ]
            .contains(&source)
            {
                panel.context_menu(source, unpack_point(lp));
            } else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
        }
        WM_SETFOCUS => {
            SetFocus(panel.ctl(if panel.compact { TREE } else { SEARCH }));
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
                (SESSIONS, LBN_SELCHANGE) => panel.update_selection(),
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
                            Some(Node::Recent) => {
                                panel.select_scope(RECENT_SCOPE.into(), None, false)
                            }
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
                            let ids = panel.selected();
                            panel
                                .drag
                                .replace(if ids.contains(&id) { ids } else { vec![id] });
                            panel.tree_capture.set(true);
                            SetCapture(hwnd);
                        }
                    }
                    _ => {}
                }
            }
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            if let Some(mut line) = panel.divider() {
                line.left += (line.right - line.left) / 2;
                line.right = line.left + 1;
                FillRect(
                    dc,
                    &line,
                    if crate::theme::enabled() {
                        crate::theme::brush(crate::theme::LINE)
                    } else {
                        GetSysColorBrush(COLOR_3DSHADOW)
                    },
                );
            }
            EndPaint(hwnd, &paint);
        }
        WM_SETCURSOR if wp as HWND == hwnd => {
            let mut point = POINT::default();
            GetCursorPos(&mut point);
            ScreenToClient(hwnd, &mut point);
            if panel
                .divider()
                .is_some_and(|rect| PtInRect(&rect, point) != 0)
            {
                SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEWE));
                return 1;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_LBUTTONDOWN => {
            let point = unpack_point(lp);
            if let Some(rect) = panel.divider().filter(|rect| PtInRect(rect, point) != 0) {
                panel.resize_tree.set(Some(point.x - (rect.left - 4 - PAD)));
                SetCapture(hwnd);
                SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEWE));
            }
        }
        WM_MOUSEMOVE if panel.resize_tree.get().is_some() => {
            let x = unpack_point(lp).x - panel.resize_tree.get().unwrap_or_default();
            panel.tree_width.set(x.clamp(155, 540));
            panel.layout();
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED if panel.resize_tree.get().is_some() => {
            panel.finish_resize()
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
            (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = SESSION_ROW_HEIGHT as u32;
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
    if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let key = msg.wParam as u16;
        if key == VK_ESCAPE && (p.list_press.get().is_some() || !p.drag.borrow().is_empty()) {
            p.finish_drag(None);
            return true;
        }
        if (key == VK_APPS || (key == VK_F10 && GetKeyState(VK_SHIFT as i32) < 0))
            && [p.ctl(SESSIONS), p.ctl(TREE)].contains(&msg.hwnd)
        {
            p.context_menu(msg.hwnd, POINT { x: -1, y: -1 });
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

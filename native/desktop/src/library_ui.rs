#[path = "library_drag.rs"]
pub(crate) mod drag;
#[path = "library_edit.rs"]
mod edit;
#[path = "library_form.rs"]
mod form;
#[path = "library_import.rs"]
mod import;
#[path = "library_ping.rs"]
mod ping;
#[path = "library_tailscale.rs"]
mod tailscale;
#[path = "library_tunnels.rs"]
mod tunnel_dialog;
#[path = "library_view.rs"]
mod view;
#[path = "library_win.rs"]
pub(crate) mod win;

use crate::drag_preview::{Preview, Source};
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
const IMPORT: i32 = 4509;
const FOLDER_NEW: i32 = 4510;
const FOLDER_EDIT: i32 = 4511;
const FOLDER_REMOVE: i32 = 4512;
const TITLE: i32 = 4513;
const STATUS: i32 = 4514;
const COUNT: i32 = 4518;
const CREATE_MENU: i32 = 4519;
const TREE_LABEL: i32 = 4520;
const SEARCH_LABEL: i32 = 4521;
const EMPTY: i32 = 4522;
const OPEN_LIBRARY: i32 = 4523;
const TAILSCALE_IMPORT: i32 = 4524;
const TAILSCALE_REFRESH: i32 = 4525;
const GROUP_SELECTED: i32 = 4526;
const PING_ALL: i32 = 4527;
const PING_SELECTED: i32 = 4528;
const TAILSCALE_LABEL: windows_sys::core::PCWSTR = windows_sys::core::w!("Tailscale 가져오기");
const RECENT_SCOPE: &str = "@recent";
const PAD: i32 = 22;
const DIVIDER_GAP: i32 = 26;
const RELOAD: u32 = WM_APP + 306;
const PING_TIMER: usize = 4527;
pub(crate) const SESSION_ROW_HEIGHT: i32 = 54;
const MOUSE_SHIFT: usize = 0x0004;
const MOUSE_CONTROL: usize = 0x0008;

#[derive(Clone, Copy)]
struct ListPress {
    row: usize,
    start: POINT,
    dragging: bool,
}

struct SessionDrag {
    ids: Vec<String>,
    preview: Option<Preview>,
    target: Cell<HTREEITEM>,
}

#[derive(Default)]
struct TreeSelection {
    ids: Vec<String>,
    anchor: Option<String>,
}

struct Panel {
    hwnd: HWND,
    parent: HWND,
    compact: bool,
    store: Arc<HarborStore>,
    roots: win::Roots,
    tailscale_tip: Cell<HWND>,
    model: RefCell<Rc<Catalog>>,
    tree: RefCell<Tree>,
    scope: RefCell<String>,
    visible: RefCell<Vec<usize>>,
    rebuilding: Cell<bool>,
    selection: RefCell<Option<String>>,
    login: RefCell<Option<(String, bool)>>,
    drag: RefCell<Option<SessionDrag>>,
    list_press: Cell<Option<ListPress>>,
    tree_press: Cell<Option<(HTREEITEM, POINT)>>,
    tree_selection: RefCell<TreeSelection>,
    preserve_tree_selection: Cell<bool>,
    tree_width: Cell<i32>,
    resize_tree: Cell<Option<i32>>,
}

thread_local! {
    static PANELS:RefCell<HashMap<usize,Rc<Panel>>>=RefCell::new(HashMap::new());
}

fn lookup(window: HWND) -> Option<Rc<Panel>> {
    PANELS.with(|all| all.borrow().get(&(window as usize)).cloned())
}

pub(crate) unsafe fn active_drop_target(tree: HWND) -> HTREEITEM {
    lookup(GetParent(tree)).map_or(0, |panel| {
        panel
            .drag
            .borrow()
            .as_ref()
            .map_or(0, |drag| drag.target.get())
    })
}

pub(crate) unsafe fn tree_item_selected(tree: HWND, item: HTREEITEM) -> Option<bool> {
    let panel = lookup(GetParent(tree))?;
    let Some(Node::Profile(id)) = panel.tree.try_borrow().ok()?.by_handle(item) else {
        return None;
    };
    let selected = panel.tree_selection.borrow().ids.contains(&id);
    Some(selected)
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
        tailscale_tip: Cell::new(ptr::null_mut()),
        model: RefCell::new(Rc::new(Catalog::new(Value::Null))),
        tree: Default::default(),
        scope: RefCell::new(if compact { "*" } else { RECENT_SCOPE }.into()),
        visible: Default::default(),
        rebuilding: Cell::new(true),
        selection: Default::default(),
        login: Default::default(),
        drag: Default::default(),
        list_press: Cell::new(None),
        tree_press: Cell::new(None),
        tree_selection: RefCell::default(),
        preserve_tree_selection: Cell::new(false),
        tree_width: Cell::new(crate::services_preferences::library_tree_width()),
        resize_tree: Cell::new(None),
    });
    PANELS.with(|all| all.borrow_mut().insert(hwnd as usize, panel.clone()));
    panel.controls();
    panel.reload(None);
    panel.layout();
    if ping::running() {
        EnableWindow(panel.ctl(PING_ALL), 0);
        SetTimer(panel.hwnd, PING_TIMER, 70, None);
    }
    hwnd
}

pub unsafe fn refresh(child: HWND) {
    if let Some(panel) = lookup(child) {
        panel.reload(None)
    }
}

pub(crate) unsafe fn connect_saved(child: HWND, id: String) {
    if let Some(panel) = lookup(child) {
        panel.connect(id);
    }
}

pub(crate) fn session_address(profile: &Value) -> String {
    view::address(profile)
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
        let tailscale = create(
            TAILSCALE_IMPORT,
            "BUTTON",
            "Tailscale 가져오기",
            WS_TABSTOP,
            0,
        );
        if !tailscale.is_null() {
            SetPropW(
                tailscale,
                crate::theme::TAILSCALE_BUTTON_ICON,
                1usize as HANDLE,
            );
            let tip = CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                ptr::null(),
                WS_POPUP | TTS_NOPREFIX,
                0,
                0,
                0,
                0,
                self.hwnd,
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            );
            if !tip.is_null() {
                let info = TTTOOLINFOW {
                    cbSize: size_of::<TTTOOLINFOW>() as u32,
                    uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                    hwnd: self.hwnd,
                    uId: tailscale as usize,
                    lpszText: TAILSCALE_LABEL.cast_mut(),
                    ..Default::default()
                };
                SendMessageW(tip, TTM_ADDTOOLW, 0, std::ptr::from_ref(&info) as isize);
                self.tailscale_tip.set(tip);
            }
        }
        create(PING_ALL, "BUTTON", "Ping", WS_TABSTOP, 0);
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
            MoveWindow(self.ctl(TREE_LABEL), 10, 6, (w - 138).max(1), 31, 1);
            MoveWindow(self.ctl(PING_ALL), (w - 120).max(0), 8, 45, 27, 1);
            MoveWindow(self.ctl(TAILSCALE_IMPORT), (w - 69).max(0), 8, 27, 27, 1);
            MoveWindow(self.ctl(CREATE_MENU), (w - 36).max(0), 8, 27, 27, 1);
            MoveWindow(self.ctl(TREE), 6, 43, (w - 12).max(1), (h - 49).max(1), 1);
            return;
        }
        let pad = PAD;
        let gap = DIVIDER_GAP;
        let inner = (w - pad * 2).max(40);
        let tree_width = self.shown_tree_width(w);
        let left = tree_width + gap;
        let body_x = pad + left;
        let body_w = (inner - left).max(40);
        let place = |id, x, y, cx: i32, cy: i32| {
            MoveWindow(self.ctl(id), x, y, cx.max(1), cy.max(1), 1);
        };
        place(TITLE, body_x, 23, (body_w - 220).max(1), 42);
        place(CREATE_MENU, w - pad - 112, 29, 112, 32);
        place(TAILSCALE_IMPORT, w - pad - 152, 29, 32, 32);
        place(PING_ALL, w - pad - 206, 29, 46, 32);
        let y = 78;
        place(TREE_LABEL, pad + 6, y, tree_width - 6, 28);
        place(TREE, pad, y + 38, tree_width, (h - y - 58).max(1));
        let search_w = (body_w / 3).clamp(80, 300);
        let search_label = w - pad - search_w - 38;
        ShowWindow(
            self.ctl(SEARCH_LABEL),
            if body_w >= 250 { SW_SHOW } else { SW_HIDE },
        );
        place(SEARCH_LABEL, search_label, y, 34, 29);
        place(SEARCH, w - pad - search_w, y, search_w, 29);
        let count_x = body_x + 6;
        let count_right = if body_w >= 250 {
            search_label
        } else {
            w - pad - search_w
        };
        place(COUNT, count_x, y, (count_right - count_x - 4).max(1), 28);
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
        self.tree_width.get().min((width - 440).clamp(125, 540))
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
        if self.list_press.get().is_some() || self.tree_press.get().is_some() {
            self.finish_drag(None);
        }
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
        self.tree_selection
            .borrow_mut()
            .ids
            .retain(|id| catalog.session(id).is_some());
        self.rebuilding.set(true);
        self.tree
            .borrow_mut()
            .rebuild(self.ctl(TREE), &catalog, &self.scope(), self.compact);
        self.refresh_ping_icons();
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

    unsafe fn action_selection(&self) -> Vec<String> {
        let tree = self.ctl(TREE);
        if (self.compact || GetFocus() == tree)
            && matches!(self.tree.borrow().selected(tree), Some(Node::Profile(_)))
        {
            return self.tree_selection.borrow().ids.clone();
        }
        self.selected()
    }

    unsafe fn select_tree_profile(&self, item: HTREEITEM, id: &str, shift: bool, control: bool) {
        let tree = self.ctl(TREE);
        {
            let mut selected = self.tree_selection.borrow_mut();
            if shift {
                let ordered = self.tree.borrow().visible_profiles(tree);
                let target = ordered.iter().position(|entry| entry == id);
                let anchor = selected
                    .anchor
                    .as_ref()
                    .and_then(|anchor| ordered.iter().position(|entry| entry == anchor));
                if !control {
                    selected.ids.clear();
                }
                if let Some(end) = target {
                    let start = anchor.unwrap_or(end);
                    let already: HashSet<_> = selected.ids.iter().cloned().collect();
                    selected.ids.extend(
                        ordered[start.min(end)..=start.max(end)]
                            .iter()
                            .filter(|id| !already.contains(*id))
                            .cloned(),
                    );
                }
                if anchor.is_none() {
                    selected.anchor = Some(id.into());
                }
            } else {
                if !control {
                    selected.ids.clear();
                }
                if let Some(index) = selected.ids.iter().position(|entry| entry == id) {
                    selected.ids.remove(index);
                } else {
                    selected.ids.push(id.into());
                }
                selected.anchor = Some(id.into());
            }
        }
        self.set_tree_caret(item);
        InvalidateRect(tree, ptr::null(), 0);
    }

    unsafe fn set_tree_caret(&self, item: HTREEITEM) {
        self.preserve_tree_selection.set(true);
        SendMessageW(self.ctl(TREE), TVM_SELECTITEM, TVGN_CARET as usize, item);
        self.preserve_tree_selection.set(false);
    }

    unsafe fn remember_tree_caret(&self, id: Option<&str>) {
        if !self.preserve_tree_selection.get() {
            let mut selected = self.tree_selection.borrow_mut();
            selected.ids = id.into_iter().map(str::to_owned).collect();
            selected.anchor = id.map(str::to_owned);
        }
        InvalidateRect(self.ctl(TREE), ptr::null(), 0);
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

    unsafe fn refresh_ping_icons(&self) {
        self.tree
            .borrow()
            .set_ping_icons(self.ctl(TREE), &self.model());
        InvalidateRect(self.ctl(SESSIONS), ptr::null(), 0);
    }

    unsafe fn ping_sessions(&self, model: &Catalog, selected: Option<&[String]>) {
        let targets = if let Some(selected) = selected {
            selected
                .iter()
                .filter_map(|id| model.session(id))
                .collect::<Vec<_>>()
        } else {
            model.sessions.iter().collect()
        };
        let hosts = targets
            .into_iter()
            .filter_map(|profile| profile["host"].as_str())
            .map(ping::host_key)
            .filter(|host| !host.is_empty())
            .collect();
        if ping::start(hosts) {
            for panel in current_panels() {
                EnableWindow(panel.ctl(PING_ALL), 0);
                panel.refresh_ping_icons();
                SetTimer(panel.hwnd, PING_TIMER, 70, None);
            }
        }
    }
    unsafe fn action(&self, id: i32) {
        let model = self.model();
        let ids = self.action_selection();
        let selected = (ids.len() == 1).then(|| ids[0].as_str());
        let profile = selected.and_then(|id| model.session(id));
        let owner = GetAncestor(self.hwnd, GA_ROOT);
        let dest = self.destination();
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
            PING_ALL => self.ping_sessions(&model, None),
            PING_SELECTED => self.ping_sessions(&model, Some(&ids)),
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
                    false,
                );
            }
            NEW => self.edit(None),
            EDIT => {
                if let Some(id) = selected {
                    self.edit(Some(id))
                }
            }
            REMOVE if !ids.is_empty() => {
                let heading = profile.map_or_else(
                    || format!("보관함에서 선택한 세션 {}개를 삭제할까요?", ids.len()),
                    |p| {
                        format!(
                            "보관함에서 ‘{}’ 세션을 삭제할까요?",
                            p["name"].as_str().unwrap_or("")
                        )
                    },
                );
                if crate::message_dialog::confirm(owner, "세션 삭제", &heading, "") {
                    match self.store.remove_profiles(&ids) {
                        Ok(()) => self.after_write(None),
                        Err(e) => crate::message_dialog::notice(owner, "세션 삭제", &e.to_string()),
                    }
                }
            }
            FOLDER_NEW | FOLDER_EDIT | GROUP_SELECTED => {
                let original = if id == FOLDER_EDIT {
                    model.folder(&dest)
                } else {
                    None
                };
                let grouped = if id == GROUP_SELECTED {
                    if ids.is_empty() {
                        return;
                    }
                    ids.as_slice()
                } else {
                    &[]
                };
                let parent = if grouped.iter().any(|id| {
                    model
                        .session(id)
                        .is_some_and(|p| p["folderId"].as_str().unwrap_or("") != dest)
                }) {
                    ""
                } else {
                    &dest
                };
                if let Some(fid) =
                    edit::folder(owner, &self.store, &model, original, parent, grouped)
                {
                    self.remember_tree_caret(None);
                    self.scope.replace(fid);
                    self.after_write(None);
                }
            }
            FOLDER_REMOVE => {
                if let Some(f) = model.folder(&dest) {
                    if crate::message_dialog::confirm(
                        owner,
                        "폴더 삭제",
                        &format!("‘{}’ 폴더를 삭제할까요?", f["name"].as_str().unwrap_or("")),
                        "이 폴더에 있는 모든 하위 폴더와 저장된 세션도 함께 삭제됩니다.",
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
            TAILSCALE_IMPORT | TAILSCALE_REFRESH => {
                if let Some(folder) =
                    tailscale::show(owner, self.store.clone(), id == TAILSCALE_REFRESH)
                {
                    self.scope.replace(folder);
                    win::set_text(self.ctl(SEARCH), "");
                    self.after_write(None);
                }
            }
            _ => {}
        }
    }

    unsafe fn menu(&self, point: POINT, count: usize, creation: bool, tailscale_folder: bool) {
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
            add(PING_SELECTED, "Ping");
            separator();
            if count == 1 {
                add(EDIT, "세션 편집");
            }
            add(GROUP_SELECTED, "폴더로 묶기…");
            add(REMOVE, "세션 삭제…");
        }
        if tailscale_folder {
            add(TAILSCALE_REFRESH, "새로고침");
            add(TAILSCALE_IMPORT, "불러오기…");
            separator();
            add(FOLDER_REMOVE, "폴더 삭제…");
        } else if creation {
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
        (PtInRect(&self.list_row_bounds(row)?, point) != 0).then_some(row)
    }

    unsafe fn list_row_bounds(&self, row: usize) -> Option<RECT> {
        let list = self.ctl(SESSIONS);
        let mut item = RECT::default();
        if SendMessageW(list, LB_GETITEMRECT, row, &mut item as *mut RECT as isize) < 0 {
            return None;
        }
        let (name, secondary) = self.row_labels(row)?;
        let dc = GetDC(list);
        let bounds = row_bounds(dc, item, &name, &secondary);
        ReleaseDC(list, dc);
        Some(bounds)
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
        let mut tailscale_folder = false;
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
                    .filter(|hit| hit.flags & TVHT_ONITEM != 0)
                    .map_or(0, |hit| hit.hItem)
            };
            let node = self.tree.borrow().by_handle(item);
            if let Some(Node::Profile(id)) = &node {
                SetFocus(tree);
                if self.tree_selection.borrow().ids.contains(id) {
                    self.set_tree_caret(item);
                } else {
                    self.select_tree_profile(item, id, false, false);
                }
            } else if node.is_some() {
                SetFocus(tree);
                SendMessageW(tree, TVM_SELECTITEM, TVGN_CARET as usize, item);
            }
            if let Some(Node::Folder(id)) = &node {
                tailscale_folder = self.model().is_tailscale_folder(id);
                if tailscale_folder {
                    self.select_scope(id.clone(), None);
                }
            }
            if matches!(node, Some(Node::Profile(_))) {
                self.tree_selection.borrow().ids.len()
            } else {
                0
            }
        } else {
            0
        };
        self.menu(point, count, count == 0, tailscale_folder);
    }

    unsafe fn select_scope(&self, scope: String, preferred: Option<&str>) {
        self.scope.replace(scope);
        self.filter(preferred);
    }

    unsafe fn tree_hit(&self, mut pt: POINT) -> Option<TVHITTESTINFO> {
        let tree = self.ctl(TREE);
        if IsWindowVisible(tree) == 0 {
            return None;
        }
        ScreenToClient(tree, &mut pt);
        let mut hit = TVHITTESTINFO {
            pt,
            ..Default::default()
        };
        SendMessageW(tree, TVM_HITTEST, 0, ptr::addr_of_mut!(hit) as isize);
        (hit.hItem != 0).then_some(hit)
    }

    unsafe fn drop_target(&self, pt: POINT) -> Option<(isize, String)> {
        let tree = self.tree.borrow();
        let mut item = self.tree_hit(pt)?.hItem;
        if matches!(tree.by_handle(item), Some(Node::Profile(_))) {
            item = drag::parent(self.ctl(TREE), item);
        }
        match tree.by_handle(item) {
            Some(Node::All) => Some((item, String::new())),
            Some(Node::Folder(id)) => Some((item, id)),
            _ => None,
        }
    }

    unsafe fn begin_drag(
        &self,
        ids: Vec<String>,
        primary: &str,
        source: Option<Source>,
        point: POINT,
    ) {
        let catalog = self.model();
        let preview = source.and_then(|source| {
            let mut labels: Vec<_> = ids
                .iter()
                .filter(|id| id.as_str() != primary)
                .filter_map(|id| catalog.session(id)?.get("name")?.as_str())
                .take(2)
                .map(win::wide)
                .collect();
            let extra = ids.len().saturating_sub(1 + labels.len());
            if extra > 0 {
                labels.push(win::wide(&format!("외 {extra}개 세션")));
            }
            Preview::new(GetAncestor(self.hwnd, GA_ROOT), source, point, &labels)
        });
        self.drag.replace(Some(SessionDrag {
            ids,
            preview,
            target: Cell::new(0),
        }));
        self.update_drag(point);
    }

    unsafe fn update_drag(&self, pt: POINT) {
        let item = self.drop_target(pt).map_or(0, |(item, _)| item);
        let previous = {
            let state = self.drag.borrow();
            let Some(drag) = state.as_ref() else { return };
            if let Some(preview) = &drag.preview {
                preview.follow(pt);
            }
            drag.target.replace(item)
        };
        if previous != item {
            drag::redraw_targets(self.ctl(TREE), previous, item);
        }
        let cursor = if item != 0 { IDC_SIZEALL } else { IDC_NO };
        SetCursor(LoadCursorW(ptr::null_mut(), cursor));
    }

    unsafe fn finish_drag(&self, pt: Option<POINT>) {
        let active = self.drag.take();
        self.tree_press.set(None);
        self.list_press.set(None);
        let capture = GetCapture();
        if [self.hwnd, self.ctl(SESSIONS), self.ctl(TREE)].contains(&capture) {
            ReleaseCapture();
        }
        let Some(SessionDrag {
            ids,
            preview,
            target,
        }) = active
        else {
            return;
        };
        drop(preview);
        let tree = self.ctl(TREE);
        if target.get() != 0 {
            drag::redraw_targets(tree, target.get(), 0);
        }
        SetCursor(LoadCursorW(ptr::null_mut(), IDC_ARROW));
        if let Some((item, dest)) = pt.and_then(|point| self.drop_target(point)) {
            let catalog = self.model();
            if ids.iter().all(|id| {
                catalog
                    .session(id)
                    .is_some_and(|profile| profile["folderId"].as_str().unwrap_or_default() == dest)
            }) {
                return;
            }
            match self.store.move_profiles(&ids, &dest) {
                Ok(()) => {
                    SendMessageW(tree, TVM_EXPAND, TVE_EXPAND as usize, item);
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
    fn row_labels(&self, row: usize) -> Option<(Vec<u16>, Vec<u16>)> {
        let index = *self.visible.borrow().get(row)?;
        let model = self.model();
        let profile = model.sessions.get(index)?;
        let mut secondary = view::address(profile);
        let path = model.folder_path(profile["folderId"].as_str().unwrap_or(""));
        if !path.is_empty() {
            secondary.push_str("  ·  ");
            secondary.push_str(path);
        }
        Some((
            win::wide(profile["name"].as_str().unwrap_or("")),
            win::wide(&secondary),
        ))
    }

    unsafe fn draw(&self, draw: &DRAWITEMSTRUCT) {
        if let Some((name, secondary)) = self.row_labels(draw.itemID as usize) {
            let reachable = self
                .session_at(draw.itemID as usize)
                .and_then(|id| {
                    self.model()
                        .session(&id)
                        .and_then(|profile| profile["host"].as_str())
                        .map(ping::reachable)
                })
                .unwrap_or(false);
            draw_session_row(draw, &name, &secondary, reachable);
        } else {
            crate::theme::row_background(draw.hDC, &draw.rcItem, false);
        }
    }
}

unsafe fn row_bounds(dc: HDC, row: RECT, name: &[u16], secondary: &[u16]) -> RECT {
    let previous = SelectObject(dc, crate::fonts::library_font(false));
    let mut title_width = SIZE::default();
    GetTextExtentPoint32W(dc, name.as_ptr(), (name.len() - 1) as i32, &mut title_width);
    SelectObject(dc, crate::fonts::ui_font());
    let mut detail_width = SIZE::default();
    GetTextExtentPoint32W(
        dc,
        secondary.as_ptr(),
        (secondary.len() - 1) as i32,
        &mut detail_width,
    );
    SelectObject(dc, previous);
    RECT {
        left: row.left + 5,
        top: row.top + 4,
        right: (row.left + 50 + title_width.cx.max(detail_width.cx)).min(row.right - 5),
        bottom: row.bottom - 5,
    }
}

unsafe fn draw_session_row(
    draw: &DRAWITEMSTRUCT,
    name: &[u16],
    secondary: &[u16],
    reachable: bool,
) {
    let chosen = draw.itemState & ODS_SELECTED != 0;
    let bounds = row_bounds(draw.hDC, draw.rcItem, name, secondary);
    let mut fg = crate::theme::row_background(draw.hDC, &draw.rcItem, false);
    if chosen {
        fg = crate::theme::row_background(draw.hDC, &bounds, true);
    }
    let mode = SetBkMode(draw.hDC, TRANSPARENT as i32);
    let prev = SetTextColor(draw.hDC, fg);
    let mut line = draw.rcItem;
    let mid = (line.top + line.bottom) / 2;
    let icon_color = if crate::theme::enabled() {
        crate::theme::ACCENT
    } else {
        fg
    };
    draw_session_icon(draw.hDC, line.left + 13, mid, icon_color, chosen);
    if reachable {
        draw_ping_marker(draw.hDC, line.left + 27, mid + 6);
    }
    let separator = RECT {
        top: line.bottom - 1,
        ..line
    };
    FillRect(
        draw.hDC,
        &separator,
        if crate::theme::enabled() {
            crate::theme::brush(crate::theme::LINE)
        } else {
            GetSysColorBrush(COLOR_3DSHADOW)
        },
    );
    line.left += 40;
    line.right -= 12;
    line.top += 5;
    line.bottom = mid + 3;
    let style = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
    let font = SelectObject(draw.hDC, crate::fonts::library_font(false));
    DrawTextW(draw.hDC, name.as_ptr(), -1, &mut line, style);
    SelectObject(draw.hDC, crate::fonts::ui_font());
    line.top = line.bottom;
    line.bottom = draw.rcItem.bottom - 7;
    if crate::theme::enabled() && !chosen {
        SetTextColor(draw.hDC, crate::theme::MUTED);
    }
    DrawTextW(draw.hDC, secondary.as_ptr(), -1, &mut line, style);
    SetTextColor(draw.hDC, prev);
    SetBkMode(draw.hDC, mode);
    SelectObject(draw.hDC, font);
    if !chosen && draw.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS {
        if crate::theme::enabled() {
            FrameRect(draw.hDC, &bounds, crate::theme::brush(crate::theme::LINE));
        } else {
            DrawFocusRect(draw.hDC, &bounds);
        }
    }
}

pub(super) unsafe fn draw_ping_marker(dc: HDC, x: i32, y: i32) {
    let color = if crate::theme::enabled() {
        crate::rgb(114, 223, 161)
    } else {
        crate::rgb(0, 109, 70)
    };
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    Ellipse(dc, x - 2, y - 2, x + 3, y + 3);
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    DeleteObject(pen);
}

pub(crate) unsafe fn draw_session_icon(dc: HDC, x: i32, mid: i32, color: COLORREF, selected: bool) {
    for offset in [-6, 1] {
        let rack = RECT {
            left: x,
            right: x + 14,
            top: mid + offset,
            bottom: mid + offset + 5,
        };
        icon_line(dc, &rack, color, selected);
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
            }
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            let mut point = unpack_point(lp);
            ClientToScreen(list, &mut point);
            if panel.row_at(point).is_none() {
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
                    panel.list_press.set(Some(press));
                    let Some(id) = panel.session_at(press.row) else {
                        panel.finish_drag(None);
                        return 0;
                    };
                    let source = panel.list_row_bounds(press.row).map(|bounds| Source {
                        window: list,
                        bounds,
                        pressed: press.start,
                    });
                    panel.begin_drag(panel.selected(), &id, source, point);
                } else if press.dragging {
                    panel.update_drag(point);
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
        WM_CAPTURECHANGED | WM_CANCELMODE if panel.list_press.get().is_some() => {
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
    let Some(panel) = lookup(GetParent(tree)) else {
        return DefSubclassProc(tree, msg, wp, lp);
    };
    match msg {
        WM_RBUTTONDOWN => return 0,
        WM_RBUTTONUP => {
            let mut point = unpack_point(lp);
            ClientToScreen(tree, &mut point);
            panel.context_menu(tree, point);
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let mut point = unpack_point(lp);
            ClientToScreen(tree, &mut point);
            let Some(hit) = panel.tree_hit(point) else {
                return 0;
            };
            if hit.flags & (TVHT_ONITEM | TVHT_ONITEMBUTTON) == 0 {
                return 0;
            }
            let node = panel.tree.borrow().by_handle(hit.hItem);
            if let Some(Node::Profile(id)) = node {
                let shift = wp & MOUSE_SHIFT != 0;
                let control = wp & MOUSE_CONTROL != 0;
                if shift || control {
                    if msg == WM_LBUTTONDOWN {
                        SetFocus(tree);
                        panel.select_tree_profile(hit.hItem, &id, shift, control);
                    }
                    return 0;
                }
                if msg == WM_LBUTTONDBLCLK {
                    panel.connect(id);
                    return 0;
                }
                SetFocus(tree);
                panel.tree_press.set(Some((hit.hItem, point)));
                if panel.tree_selection.borrow().ids.contains(&id) {
                    panel.set_tree_caret(hit.hItem);
                } else {
                    panel.select_tree_profile(hit.hItem, &id, false, false);
                }
                SetCapture(tree);
                return 0;
            }
        }
        WM_MOUSEMOVE => {
            if let Some((item, pressed)) = panel.tree_press.get() {
                let mut point = unpack_point(lp);
                ClientToScreen(tree, &mut point);
                if panel.drag.borrow().is_some() {
                    panel.update_drag(point);
                } else if (point.x - pressed.x).abs() >= GetSystemMetrics(SM_CXDRAG)
                    || (point.y - pressed.y).abs() >= GetSystemMetrics(SM_CYDRAG)
                {
                    let node = panel.tree.borrow().by_handle(item);
                    if let Some(Node::Profile(id)) = node {
                        let source = drag::item_rect(tree, item, true).map(|rect| Source {
                            window: tree,
                            bounds: RECT {
                                left: (rect.left - 23).max(0),
                                right: rect.right + 3,
                                ..rect
                            },
                            pressed,
                        });
                        let ids = panel.tree_selection.borrow().ids.clone();
                        panel.begin_drag(ids, &id, source, point);
                    }
                }
                return 0;
            }
        }
        WM_LBUTTONUP => {
            if let Some((item, _)) = panel.tree_press.get() {
                if panel.drag.borrow().is_some() {
                    let mut point = unpack_point(lp);
                    ClientToScreen(tree, &mut point);
                    panel.finish_drag(Some(point));
                } else {
                    panel.tree_press.set(None);
                    ReleaseCapture();
                    let node = panel.tree.borrow().by_handle(item);
                    if let Some(Node::Profile(id)) = node {
                        panel.select_tree_profile(item, &id, false, false);
                    }
                }
                return 0;
            }
        }
        WM_CAPTURECHANGED | WM_CANCELMODE if panel.tree_press.get().is_some() => {
            panel.finish_drag(None);
        }
        _ => {}
    }
    DefSubclassProc(tree, msg, wp, lp)
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        let panel = PANELS.with(|p| p.borrow_mut().remove(&(hwnd as usize)));
        if let Some(panel) = panel {
            let tip = panel.tailscale_tip.get();
            if !tip.is_null() {
                DestroyWindow(tip);
            }
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(panel) = lookup(hwnd) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_SIZE => panel.layout(),
        WM_TIMER if wp == PING_TIMER => {
            let (running, changed) = ping::poll();
            if changed || !running {
                for panel in current_panels() {
                    if changed {
                        panel.refresh_ping_icons();
                    }
                    if !running {
                        KillTimer(panel.hwnd, PING_TIMER);
                        EnableWindow(panel.ctl(PING_ALL), 1);
                    }
                }
            }
        }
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
                        panel.remember_tree_caret(match &selected {
                            Some(Node::Profile(id)) => Some(id),
                            _ => None,
                        });
                        match selected {
                            Some(Node::Recent) => panel.select_scope(RECENT_SCOPE.into(), None),
                            Some(Node::All) => panel.select_scope("*".into(), None),
                            Some(Node::Folder(id)) => panel.select_scope(id, None),
                            Some(Node::Profile(id)) => {
                                if let Some(p) = panel.model().session(&id) {
                                    let folder = p["folderId"].as_str().unwrap_or("").to_owned();
                                    win::set_text(panel.ctl(SEARCH), "");
                                    panel.select_scope(folder, Some(&id));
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
        WM_SHOWWINDOW
            if wp == 0
                && (panel.tree_press.get().is_some() || panel.list_press.get().is_some()) =>
        {
            panel.finish_drag(None)
        }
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
    let panels = current_panels();
    let Some(p) = panels.into_iter().find(|p| {
        IsWindowVisible(p.hwnd) != 0 && (msg.hwnd == p.hwnd || IsChild(p.hwnd, msg.hwnd) != 0)
    }) else {
        return false;
    };
    if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let key = msg.wParam as u16;
        if key == VK_ESCAPE
            && (p.list_press.get().is_some()
                || p.tree_press.get().is_some()
                || p.drag.borrow().is_some())
        {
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
            let tree = p.ctl(TREE);
            let node = p.tree.borrow().selected(tree);
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            let control = GetKeyState(VK_CONTROL as i32) < 0;
            if (shift || control) && matches!(key, VK_UP | VK_DOWN) {
                let mut item = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0);
                let direction = if key == VK_UP {
                    TVGN_PREVIOUSVISIBLE
                } else {
                    TVGN_NEXTVISIBLE
                };
                while item != 0 {
                    item = SendMessageW(tree, TVM_GETNEXTITEM, direction as usize, item);
                    let node = p.tree.borrow().by_handle(item);
                    if let Some(Node::Profile(id)) = node {
                        if shift {
                            p.select_tree_profile(item, &id, true, control);
                        } else {
                            p.set_tree_caret(item);
                        }
                        SendMessageW(tree, TVM_ENSUREVISIBLE, 0, item);
                        break;
                    }
                }
                return true;
            }
            match (key, node) {
                (VK_SPACE, Some(Node::Profile(id))) if control => {
                    let item = SendMessageW(tree, TVM_GETNEXTITEM, TVGN_CARET as usize, 0);
                    p.select_tree_profile(item, &id, false, true);
                    return true;
                }
                (VK_RETURN, Some(Node::Profile(_))) => {
                    p.action(CONNECT);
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

fn current_panels() -> Vec<Rc<Panel>> {
    PANELS.with(|all| all.borrow().values().cloned().collect())
}

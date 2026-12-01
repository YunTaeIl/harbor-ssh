use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, HBRUSH, LTGRAY_BRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{NMHDR, TCN_SELCHANGE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[path = "workspace_actions.rs"]
mod workspace_actions;
#[path = "workspace_chrome.rs"]
mod workspace_chrome;
#[path = "workspace_dialog.rs"]
mod workspace_dialog;
#[path = "workspace_drag.rs"]
mod workspace_drag;
#[path = "workspace_geometry.rs"]
mod workspace_geometry;
#[path = "workspace_model.rs"]
mod workspace_model;
#[path = "workspace_presets.rs"]
mod workspace_presets;

use workspace_chrome::*;
use workspace_dialog::Kind;
use workspace_geometry::{client_panes, restore_bounds, window_bounds, TOP_HEIGHT};
use workspace_model::{Bounds, Layout, Mode, TabId};

const LIBRARY_CONNECT: u16 = 4301;
const PANE_FOCUSED: u16 = 4302;
const LIBRARY_CHANGED: u16 = 4303;
const PANE_STATUS: u16 = 4304;
const LAYOUT_ONE: u16 = 4411;
const LAYOUT_COLUMNS: u16 = 4412;
const LAYOUT_ROWS: u16 = 4413;
const LAYOUT_FOUR: u16 = 4414;
const TAB_DETACH: u16 = 4415;
const TAB_DOCK: u16 = 4416;
const SIDEBAR: u16 = 4417;
const TAB_MOVE_TO: u16 = 4418;
const PANE_STATUS_DETAIL: u16 = 4419;
const MIN_WIDTH: i32 = 790;
const MIN_HEIGHT: i32 = 530;
const SIDEBAR_DEFAULT: i32 = 220;
static SIDEBAR_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct SidebarPrefs {
    open: bool,
    width: i32,
}

impl Default for SidebarPrefs {
    fn default() -> Self {
        Self {
            open: false,
            width: SIDEBAR_DEFAULT,
        }
    }
}

impl SidebarPrefs {
    fn from_panels(panels: &Value) -> Self {
        Self {
            open: panels["sideOpen"].as_bool().unwrap_or(false),
            width: panels["sideWidth"]
                .as_i64()
                .unwrap_or(SIDEBAR_DEFAULT.into())
                .clamp(150, 440) as i32,
        }
    }

    fn path() -> Option<PathBuf> {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        local
            .is_absolute()
            .then(|| local.join("Harbor SSH/native/sidebar.json"))
    }

    fn load() -> Option<Self> {
        let mut data = Vec::new();
        fs::File::open(Self::path()?)
            .ok()?
            .take(129)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > 128 {
            return None;
        }
        let panels: Value = serde_json::from_slice(&data).ok()?;
        Some(Self::from_panels(&panels))
    }

    fn save(self) -> std::io::Result<()> {
        let Some(path) = Self::path() else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let serial = SIDEBAR_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("{}.{serial}.tmp", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = write!(
            file,
            "{}",
            json!({"sideOpen":self.open,"sideWidth":self.width})
        );
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

#[derive(Clone)]
struct Tab {
    id: TabId,
    hwnd: HWND,
    profile_id: String,
    label: String,
}

#[derive(Clone)]
struct Desk {
    hwnd: HWND,
    chrome: Option<Chrome>,
    library: HWND,
    sidebar: HWND,
    sidebar_profiles: Vec<(String, String)>,
    library_open: bool,
    closing: bool,
    layout: Layout,
    tabs: Vec<Tab>,
    panels: Value,
}

impl Desk {
    fn new(hwnd: HWND, sidebar: SidebarPrefs) -> Self {
        Self {
            hwnd,
            chrome: None,
            library: null_mut(),
            sidebar: null_mut(),
            sidebar_profiles: Vec::new(),
            library_open: true,
            closing: false,
            layout: Layout::default(),
            tabs: Vec::new(),
            panels: json!({"sideOpen":sidebar.open,"sideWidth":sidebar.width,"fileWidth":460}),
        }
    }

    fn active(&self) -> Option<&Tab> {
        let id = self.layout.active?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    fn tab_ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|tab| tab.id).collect()
    }

    fn remove(&mut self, id: TabId) {
        self.tabs.retain(|tab| tab.id != id);
        self.layout.remove(id, &self.tab_ids());
        if self.tabs.is_empty() {
            self.library_open = true;
        }
    }
}

#[derive(Default)]
struct Hub {
    windows: Vec<Desk>,
    main: HWND,
    next_tab: TabId,
    next_window: u64,
    loop_active: bool,
    sidebar: SidebarPrefs,
}

thread_local! {
    static HUB: RefCell<Hub> = RefCell::new(Hub::default());
}

fn desk(hwnd: HWND) -> Option<Desk> {
    HUB.with(|hub| {
        hub.borrow()
            .windows
            .iter()
            .find(|d| d.hwnd == hwnd)
            .cloned()
    })
}

fn edit_desk<R>(hwnd: HWND, edit: impl FnOnce(&mut Desk) -> R) -> Option<R> {
    HUB.with(|hub| {
        let mut hub = hub.borrow_mut();
        hub.windows
            .iter_mut()
            .find(|desk| desk.hwnd == hwnd)
            .map(edit)
    })
}

fn remember_sidebar(hwnd: HWND) {
    let prefs = HUB.with(|hub| {
        let mut hub = hub.borrow_mut();
        let current = hub.windows.iter().find(|desk| desk.hwnd == hwnd)?;
        let prefs = SidebarPrefs::from_panels(&current.panels);
        hub.sidebar = prefs;
        Some(prefs)
    });
    if let Some(prefs) = prefs {
        let _ = prefs.save();
    }
}

fn sidebar_width(width: i32, client_width: i32) -> i32 {
    width.clamp(150, 440).min((client_width - 530).max(0))
}

pub unsafe fn file_width(pane: HWND) -> Option<i32> {
    let hwnd = GetAncestor(pane, GA_ROOT);
    let width = HUB.with(|hub| {
        let hub = hub.borrow();
        hub.windows.iter().find(|desk| desk.hwnd == hwnd)?.panels["fileWidth"].as_i64()
    })?;
    i32::try_from(width).ok().filter(|width| *width >= 220)
}

pub unsafe fn note_file_width(pane: HWND, client_width: i32) {
    if client_width >= 220 {
        let hwnd = GetAncestor(pane, GA_ROOT);
        edit_desk(hwnd, |desk| desk.panels["fileWidth"] = json!(client_width));
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe fn notify(hwnd: HWND, message: &str) {
    MessageBoxW(
        hwnd,
        wide(message).as_ptr(),
        w!("Harbor SSH"),
        MB_OK | MB_ICONINFORMATION,
    );
}

unsafe fn activate_window(hwnd: HWND) {
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    }
    SetForegroundWindow(hwnd);
}

unsafe fn client_dimensions(hwnd: HWND) -> (i32, i32) {
    let mut client = RECT::default();
    GetClientRect(hwnd, &mut client);
    (client.right.max(0), client.bottom.max(0))
}

unsafe fn client_area(hwnd: HWND, desk: &Desk) -> (i32, i32, i32) {
    let (width, height) = client_dimensions(hwnd);
    if desk.library_open {
        return (0, 0, height);
    }
    let prefs = SidebarPrefs::from_panels(&desk.panels);
    let side = if prefs.open {
        sidebar_width(prefs.width, width)
    } else {
        0
    };
    (side, width - side, (height - STATUS_HEIGHT).max(0))
}

unsafe fn pane_status(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut text = vec![0; len as usize + 1];
    let copied = GetWindowTextW(hwnd, text.as_mut_ptr(), len + 1);
    let status = String::from_utf16_lossy(&text[..copied as usize]);
    status
        .strip_prefix("Harbor SSH — ")
        .unwrap_or(&status)
        .to_owned()
}

unsafe fn update_status(current: &Desk, chrome: Chrome) {
    if let Some(tab) = current.active().filter(|_| !current.library_open) {
        let text = pane_status(tab.hwnd);
        SetWindowTextW(chrome.status, wide(&text).as_ptr());
        ShowWindow(chrome.status, SW_SHOWNA);
    } else {
        ShowWindow(chrome.status, SW_HIDE);
    }
}

unsafe fn refresh_sidebar(hwnd: HWND) {
    let Some(current) = desk(hwnd) else { return };
    if current.sidebar.is_null() {
        return;
    }
    let Ok(store) = crate::connection::store() else {
        return;
    };
    let Ok(library) = store.library() else { return };
    let profiles: Vec<_> = library["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|profile| {
            Some((
                profile["id"].as_str()?.to_owned(),
                profile["name"].as_str()?.to_owned(),
            ))
        })
        .collect();
    SendMessageW(current.sidebar, LB_RESETCONTENT, 0, 0);
    let mut committed = Vec::new();
    for (id, label) in profiles {
        let title = wide(&label);
        if SendMessageW(current.sidebar, LB_ADDSTRING, 0, title.as_ptr() as LPARAM) >= 0 {
            committed.push((id, label));
        }
    }
    edit_desk(hwnd, |desk| desk.sidebar_profiles = committed);
}

unsafe fn render(hwnd: HWND, focus: bool, rebuild_tabs: bool) {
    let Some(current) = desk(hwnd) else { return };
    let Some(chrome) = current.chrome else { return };
    let (width, height) = client_dimensions(hwnd);
    let active_index = current
        .layout
        .active
        .and_then(|id| current.tabs.iter().position(|tab| tab.id == id));
    if rebuild_tabs {
        let titles: Vec<_> = current
            .tabs
            .iter()
            .map(|tab| format!("{} · {}", tab.label, tab.id))
            .collect();
        chrome.set_tabs(&titles, active_index);
    } else {
        chrome.select(active_index);
    }
    chrome.availability(current.layout.active.is_some());
    if IsIconic(hwnd) != 0 {
        return;
    }
    chrome.layout(width);
    let (side, terminal_width, body_height) = client_area(hwnd, &current);
    chrome.sidebar(!current.tabs.is_empty(), side > 0);
    MoveWindow(
        chrome.status,
        6,
        (height - STATUS_HEIGHT + 3).max(0),
        (width - 12).max(0),
        STATUS_HEIGHT - 3,
        1,
    );
    update_status(&current, chrome);
    if current.library_open {
        MoveWindow(
            current.library,
            0,
            TOP_HEIGHT,
            width,
            (height - TOP_HEIGHT).max(0),
            1,
        );
        ShowWindow(current.library, SW_SHOWNA);
    } else {
        ShowWindow(current.library, SW_HIDE);
    }
    if side > 0 {
        MoveWindow(
            current.sidebar,
            0,
            TOP_HEIGHT,
            (side - workspace_geometry::GUTTER).max(0),
            (body_height - TOP_HEIGHT).max(0),
            1,
        );
        ShowWindow(current.sidebar, SW_SHOWNA);
    } else {
        ShowWindow(current.sidebar, SW_HIDE);
    }

    let panes = client_panes(
        terminal_width,
        body_height,
        current.layout.mode,
        current.layout.ratios,
    );
    for tab in &current.tabs {
        if let Some(index) = current
            .layout
            .slots
            .iter()
            .position(|slot| *slot == Some(tab.id))
        {
            let rect = panes[index];
            if !current.library_open && rect.right > rect.left && rect.bottom > rect.top {
                MoveWindow(
                    tab.hwnd,
                    side + rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    1,
                );
                ShowWindow(tab.hwnd, SW_SHOWNA);
                crate::services_ui::set_active(tab.hwnd, true);
                continue;
            }
        }
        crate::services_ui::set_active(tab.hwnd, false);
        ShowWindow(tab.hwnd, SW_HIDE);
    }
    if focus {
        if current.library_open {
            SetFocus(current.library);
        } else if let Some(active) = current.active() {
            SetFocus(active.hwnd);
        }
    }
}

unsafe fn select(hwnd: HWND, id: TabId, focus: bool) {
    let changed = edit_desk(hwnd, |desk| {
        if desk.closing || !desk.tabs.iter().any(|tab| tab.id == id) {
            return false;
        }
        let needs_render = desk.library_open || desk.layout.active != Some(id);
        desk.library_open = false;
        desk.layout.place(id, None);
        needs_render
    });
    if changed == Some(true) || (changed.is_some() && focus) {
        render(hwnd, focus, false);
    }
}

unsafe fn set_split(hwnd: HWND, mode: Mode) {
    edit_desk(hwnd, |desk| desk.layout.set_mode(mode, &desk.tab_ids()));
    render(hwnd, true, false);
}

unsafe fn attach(
    hwnd: HWND,
    profile_id: &str,
    label: &str,
    login: Option<(String, bool)>,
    restored: bool,
) -> Result<TabId, String> {
    let id = HUB.with(|hub| {
        let mut hub = hub.borrow_mut();
        if !hub
            .windows
            .iter()
            .any(|desk| desk.hwnd == hwnd && !desk.closing)
        {
            return Err("작업공간이 닫혔습니다.".to_owned());
        }
        hub.next_tab = hub
            .next_tab
            .checked_add(1)
            .ok_or("탭 번호를 할당할 수 없습니다.")?;
        Ok(hub.next_tab)
    })?;
    let pane = if restored {
        crate::restore_terminal_pane(hwnd, profile_id)?
    } else {
        crate::create_terminal_pane(hwnd, profile_id, login)?
    };
    if pane.is_null() {
        return Err("터미널을 열 수 없습니다.".into());
    }
    let attached = edit_desk(hwnd, |desk| {
        if desk.closing {
            return false;
        }
        desk.tabs.push(Tab {
            id,
            hwnd: pane,
            profile_id: profile_id.to_owned(),
            label: label.to_owned(),
        });
        desk.layout.place(id, None);
        desk.library_open = false;
        true
    });
    if attached != Some(true) {
        DestroyWindow(pane);
        return Err("작업공간이 닫혔습니다.".into());
    }
    render(hwnd, !restored, true);
    Ok(id)
}

#[derive(Clone, Copy)]
enum TabPlacement {
    Current,
    Slot(usize),
    Before(TabId),
    End,
    Edge(Mode, usize),
}

unsafe fn move_tab(
    source: HWND,
    dest: HWND,
    id: TabId,
    placement: TabPlacement,
    focus: bool,
) -> Result<(), String> {
    let from = desk(source).ok_or("원래 작업공간이 닫혔습니다.")?;
    let tab = from
        .tabs
        .iter()
        .find(|tab| tab.id == id)
        .cloned()
        .ok_or("탭이 닫혔습니다.")?;
    if desk(dest).is_none_or(|desk| desk.closing) {
        return Err("대상 작업공간이 닫혔습니다.".into());
    }
    if GetParent(tab.hwnd) != source {
        return Err("이동할 탭이 이미 다른 작업공간에 있습니다.".into());
    }
    if source != dest && SetParent(tab.hwnd, dest).is_null() {
        return Err(format!(
            "탭을 이동할 수 없습니다. Windows 오류 {}",
            GetLastError()
        ));
    }
    let committed = HUB.with(|hub| {
        let mut hub = hub.borrow_mut();
        let from = hub
            .windows
            .iter()
            .position(|desk| desk.hwnd == source && desk.tabs.iter().any(|tab| tab.id == id));
        let to = hub
            .windows
            .iter()
            .position(|desk| desk.hwnd == dest && !desk.closing);
        let (Some(from), Some(to)) = (from, to) else {
            return false;
        };
        if source != dest {
            hub.windows[from].remove(id);
        }
        let target = &mut hub.windows[to];
        let reorder = match placement {
            TabPlacement::Before(other) => other != id,
            TabPlacement::End => true,
            _ => false,
        };
        if source != dest || reorder {
            if source == dest {
                target.tabs.retain(|tab| tab.id != id);
            }
            let rank = match placement {
                TabPlacement::Before(before) => target.tabs.iter().position(|tab| tab.id == before),
                _ => None,
            }
            .unwrap_or(target.tabs.len());
            target.tabs.insert(rank, tab.clone());
        }
        let slot = match placement {
            TabPlacement::Slot(index) => Some(index),
            TabPlacement::Edge(mode, index) => {
                let previous = target.layout.active;
                target.layout.set_mode(mode, &target.tab_ids());
                if let Some(previous) = previous.filter(|previous| *previous != id) {
                    target.layout.place(previous, Some(1 - index));
                }
                Some(index)
            }
            _ => None,
        };
        target.layout.place(id, slot);
        target.library_open = false;
        true
    });
    if !committed {
        if source != dest && IsWindow(source) != 0 && IsWindow(tab.hwnd) != 0 {
            SetParent(tab.hwnd, source);
        }
        return Err("이동 중 작업공간이 닫혔습니다.".into());
    }
    if source != dest {
        crate::services_ui::reowner(tab.hwnd);
        let dismiss = HUB.with(|hub| hub.borrow().main != source)
            && desk(source).is_some_and(|desk| !desk.closing && desk.tabs.is_empty());
        if dismiss {
            DestroyWindow(source);
        } else {
            render(source, false, true);
        }
    }
    if focus {
        activate_window(dest);
    }
    render(dest, focus, true);
    Ok(())
}

unsafe fn open_window(bounds: Option<Bounds>) -> Result<HWND, String> {
    let store = crate::connection::store()?;
    let sequence = HUB.with(|hub| {
        let mut hub = hub.borrow_mut();
        hub.next_window = hub.next_window.saturating_add(1);
        hub.next_window
    });
    let title = if sequence == 1 {
        "Harbor SSH".to_owned()
    } else {
        format!("Harbor SSH · {sequence}")
    };
    let instance = GetModuleHandleW(null());
    let hwnd = CreateWindowExW(
        WS_EX_CONTROLPARENT,
        w!("HarborWorkspace"),
        wide(&title).as_ptr(),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        1110,
        720,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        return Err(format!(
            "작업공간을 열 수 없습니다. Windows 오류 {}",
            GetLastError()
        ));
    }
    let chrome = match Chrome::create(hwnd) {
        Ok(chrome) => chrome,
        Err(reason) => {
            DestroyWindow(hwnd);
            return Err(reason);
        }
    };
    let library = crate::library_ui::create(hwnd, store);
    let sidebar = CreateWindowExW(
        WS_EX_CLIENTEDGE,
        w!("LISTBOX"),
        null(),
        WS_CHILD | WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32,
        0,
        0,
        0,
        0,
        hwnd,
        SIDEBAR as usize as HMENU,
        instance,
        null(),
    );
    if library.is_null() || sidebar.is_null() {
        DestroyWindow(hwnd);
        return Err("보관함 화면을 열 수 없습니다.".into());
    }
    edit_desk(hwnd, |desk| {
        desk.chrome = Some(chrome);
        desk.library = library;
        desk.sidebar = sidebar;
    });
    SendMessageW(sidebar, WM_SETFONT, crate::fonts::ui_font() as usize, 1);
    refresh_sidebar(hwnd);
    if let Some(bounds) = bounds {
        restore_bounds(hwnd, bounds);
    }
    if IsWindowVisible(hwnd) == 0 {
        ShowWindow(hwnd, SW_SHOWNORMAL);
    }
    render(hwnd, true, true);
    Ok(hwnd)
}

unsafe fn close_window(hwnd: HWND) {
    let Some(current) = desk(hwnd) else { return };
    if current.closing {
        return;
    }
    let main = HUB.with(|hub| hub.borrow().main);
    if hwnd == main {
        let windows = HUB.with(|hub| {
            let mut hub = hub.borrow_mut();
            hub.windows
                .iter_mut()
                .map(|desk| {
                    desk.closing = true;
                    desk.hwnd
                })
                .collect::<Vec<_>>()
        });
        for child in windows.into_iter().filter(|child| *child != hwnd) {
            DestroyWindow(child);
        }
        DestroyWindow(hwnd);
        return;
    }
    edit_desk(hwnd, |desk| desk.closing = true);
    for tab in &current.tabs {
        if let Err(reason) = move_tab(hwnd, main, tab.id, TabPlacement::Current, false) {
            edit_desk(hwnd, |desk| desk.closing = false);
            notify(hwnd, &reason);
            return;
        }
    }
    DestroyWindow(hwnd);
    if desk(main).is_some() {
        activate_window(main);
        if let Some(tab) = current.active() {
            select(main, tab.id, true);
        } else {
            render(main, true, false);
        }
    }
}

unsafe fn connect_from_library(hwnd: HWND, library: HWND) {
    let Some(current) = desk(hwnd) else { return };
    if library != current.library {
        return;
    }
    let Some(id) = crate::library_ui::take_selection(library) else {
        return;
    };
    let login = crate::library_ui::take_login(library);
    let label = crate::connection::store()
        .and_then(|store| store.library().map_err(|error| error.to_string()))
        .ok()
        .and_then(|data| {
            data["sessions"]
                .as_array()?
                .iter()
                .find(|profile| profile["id"].as_str() == Some(&id))?["name"]
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| id.clone());
    if let Err(reason) = attach(hwnd, &id, &label, login, false) {
        if !reason.is_empty() {
            notify(hwnd, &reason);
        }
    }
    let windows = HUB.with(|hub| {
        hub.borrow()
            .windows
            .iter()
            .map(|desk| desk.hwnd)
            .collect::<Vec<_>>()
    });
    for hwnd in windows {
        refresh_sidebar(hwnd);
    }
}

unsafe fn detach_current(hwnd: HWND) -> Result<(), String> {
    let Some(tab) = desk(hwnd).and_then(|desk| desk.active().cloned()) else {
        return Ok(());
    };
    let bounds = window_bounds(hwnd).map(|mut bounds| {
        bounds.x = bounds.x.saturating_add(48);
        bounds.y = bounds.y.saturating_add(48);
        bounds.maximized = false;
        bounds
    });
    let dest = open_window(bounds)?;
    if let Err(reason) = move_tab(hwnd, dest, tab.id, TabPlacement::Current, true) {
        DestroyWindow(dest);
        return Err(reason);
    }
    Ok(())
}

unsafe fn command(hwnd: HWND, id: u16, code: u16, child: HWND) -> bool {
    let result = match id {
        LIBRARY_CONNECT => {
            connect_from_library(hwnd, child);
            Ok(())
        }
        PANE_FOCUSED => {
            if child == GetFocus() {
                if let Some(tab) =
                    desk(hwnd).and_then(|desk| desk.tabs.into_iter().find(|tab| tab.hwnd == child))
                {
                    select(hwnd, tab.id, false);
                }
            }
            Ok(())
        }
        LIBRARY_CHANGED => {
            if desk(hwnd).is_some_and(|desk| desk.library == child) {
                refresh_sidebar(hwnd);
            }
            Ok(())
        }
        PANE_STATUS => {
            if let Some(current) = desk(hwnd) {
                if let Some(chrome) = current
                    .chrome
                    .filter(|_| current.active().is_some_and(|tab| tab.hwnd == child))
                {
                    update_status(&current, chrome);
                }
            }
            Ok(())
        }
        PANE_STATUS_DETAIL if code == STN_CLICKED as u16 => {
            if let Some(pane) = desk(hwnd).and_then(|desk| desk.active().map(|tab| tab.hwnd)) {
                let message = pane_status(pane);
                if !message.is_empty() {
                    notify(hwnd, &message);
                }
            }
            Ok(())
        }
        workspace_dialog::COMMAND => {
            workspace_actions::dispatch(hwnd);
            Ok(())
        }
        CMD_LIBRARY => {
            let Some(current) = desk(hwnd) else {
                return true;
            };
            let open = current.tabs.is_empty() || !current.library_open;
            edit_desk(hwnd, |desk| desk.library_open = open);
            if open {
                crate::library_ui::refresh(current.library);
            } else {
                refresh_sidebar(hwnd);
            }
            render(hwnd, true, false);
            Ok(())
        }
        CMD_NEW => open_window(None).map(|_| ()),
        CMD_LAYOUT => {
            if let Some(current) = desk(hwnd) {
                if let Some(command_id) = current
                    .chrome
                    .and_then(|chrome| chrome.choose_layout(hwnd, current.layout.mode))
                {
                    command(hwnd, command_id, 0, null_mut());
                }
            }
            Ok(())
        }
        LAYOUT_ONE => {
            set_split(hwnd, Mode::One);
            Ok(())
        }
        LAYOUT_COLUMNS => {
            set_split(hwnd, Mode::Columns);
            Ok(())
        }
        LAYOUT_ROWS => {
            set_split(hwnd, Mode::Rows);
            Ok(())
        }
        LAYOUT_FOUR => {
            set_split(hwnd, Mode::Four);
            Ok(())
        }
        TAB_DETACH => detach_current(hwnd),
        TAB_DOCK => {
            let main = HUB.with(|hub| hub.borrow().main);
            match desk(hwnd).and_then(|desk| desk.active().cloned()) {
                Some(tab) if hwnd != main => {
                    move_tab(hwnd, main, tab.id, TabPlacement::Current, true)
                }
                _ => Ok(()),
            }
        }
        CMD_MOVE => {
            let (main, destinations) = HUB.with(|hub| {
                let hub = hub.borrow();
                (
                    hub.main == hwnd,
                    hub.windows
                        .iter()
                        .any(|desk| desk.hwnd != hwnd && desk.hwnd != hub.main && !desk.closing),
                )
            });
            if let Some(command_id) = desk(hwnd)
                .and_then(|desk| desk.chrome)
                .and_then(|chrome| chrome.choose_move(hwnd, main, destinations))
            {
                command(hwnd, command_id, 0, null_mut());
            }
            Ok(())
        }
        TAB_MOVE_TO => {
            workspace_actions::show(hwnd, Kind::Move);
            Ok(())
        }
        CMD_BROADCAST => {
            workspace_actions::show(hwnd, Kind::Broadcast);
            Ok(())
        }
        CMD_PRESETS => {
            workspace_actions::show(hwnd, Kind::Presets);
            Ok(())
        }
        CMD_RECONNECT => match desk(hwnd).and_then(|desk| desk.active().cloned()) {
            Some(tab) => crate::reconnect_pane(tab.hwnd, &tab.profile_id),
            None => Ok(()),
        },
        CMD_SERVICES => {
            if let Some(tab) = desk(hwnd).and_then(|desk| desk.active().cloned()) {
                crate::open_pane_services(tab.hwnd);
            }
            Ok(())
        }
        CMD_CLOSE_TAB => {
            if let Some(tab) = desk(hwnd).and_then(|desk| desk.active().cloned()) {
                edit_desk(hwnd, |desk| desk.remove(tab.id));
                DestroyWindow(tab.hwnd);
                render(hwnd, true, true);
            }
            Ok(())
        }
        CMD_SIDEBAR => {
            if let Some(true) = edit_desk(hwnd, |desk| {
                if desk.tabs.is_empty() {
                    return false;
                }
                let open = desk.library_open || !SidebarPrefs::from_panels(&desk.panels).open;
                desk.panels["sideOpen"] = json!(open);
                desk.library_open = false;
                true
            }) {
                remember_sidebar(hwnd);
                refresh_sidebar(hwnd);
                render(hwnd, true, false);
            }
            Ok(())
        }
        SIDEBAR if code == LBN_DBLCLK as u16 => {
            let Some(current) = desk(hwnd) else {
                return true;
            };
            if child != current.sidebar {
                return false;
            }
            let index = SendMessageW(child, LB_GETCURSEL, 0, 0);
            if let Some((id, name)) = current.sidebar_profiles.get(index as usize) {
                attach(hwnd, id, name, None, false).map(|_| ())
            } else {
                Ok(())
            }
        }
        _ => return false,
    };
    if let Err(reason) = result {
        if !reason.is_empty() {
            notify(hwnd, &reason);
        }
    }
    true
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCCREATE => {
            HUB.with(|hub| {
                let mut hub = hub.borrow_mut();
                if hub.main.is_null() {
                    hub.main = hwnd;
                }
                let sidebar = hub.sidebar;
                hub.windows.push(Desk::new(hwnd, sidebar));
            });
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam as *mut MINMAXINFO);
            info.ptMinTrackSize.x = MIN_WIDTH;
            info.ptMinTrackSize.y = MIN_HEIGHT;
            return 0;
        }
        WM_SIZE => {
            render(hwnd, false, false);
            return 0;
        }
        WM_COMMAND if command(hwnd, wparam as u16, (wparam >> 16) as u16, lparam as HWND) => {
            return 0
        }
        WM_NOTIFY if lparam != 0 => {
            let notification = &*(lparam as *const NMHDR);
            if notification.code == TCN_SELCHANGE {
                if let Some(current) = desk(hwnd) {
                    if let Some(index) = current
                        .chrome
                        .filter(|chrome| chrome.tab == notification.hwndFrom)
                        .and_then(|c| c.selection())
                    {
                        if let Some(tab) = current.tabs.get(index) {
                            select(hwnd, tab.id, true);
                        }
                    }
                }
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_LBUTTONUP | WM_CAPTURECHANGED
        | WM_CANCELMODE => {
            if workspace_drag::mouse(hwnd, message, lparam) {
                return 0;
            }
        }
        WM_SETCURSOR if wparam as HWND == hwnd && workspace_drag::cursor(hwnd) => return 1,
        WM_CLOSE => {
            close_window(hwnd);
            return 0;
        }
        WM_DESTROY => {
            workspace_dialog::close(hwnd);
            workspace_actions::discard(hwnd);
        }
        WM_NCDESTROY => {
            let quit = HUB.with(|hub| {
                let mut hub = hub.borrow_mut();
                hub.windows.retain(|desk| desk.hwnd != hwnd);
                if hub.main == hwnd {
                    hub.main = null_mut();
                }
                hub.loop_active && hub.windows.is_empty()
            });
            if quit {
                PostQuitMessage(0);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

unsafe fn shortcuts(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN
        || GetKeyState(VK_CONTROL as i32) >= 0
        || GetKeyState(VK_MENU as i32) < 0
    {
        return false;
    }
    let hwnd = GetAncestor(msg.hwnd, GA_ROOT);
    if desk(hwnd).is_none() {
        return false;
    }
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    if !shift && msg.wParam == b'P' as usize {
        if (msg.lParam >> 30) & 1 == 0 {
            workspace_actions::show(hwnd, Kind::Quick);
        }
        return true;
    }
    let id = match (shift, msg.wParam as u8) {
        (true, b'D') => TAB_DETACH,
        (true, b'M') => TAB_DOCK,
        (true, b'N') => CMD_NEW,
        (true, b'W') => CMD_CLOSE_TAB,
        (true, b'B') => CMD_SIDEBAR,
        _ => return false,
    };
    if (msg.lParam >> 30) & 1 == 0 {
        command(hwnd, id, 0, null_mut());
    }
    true
}

pub unsafe fn run() -> Result<(), String> {
    workspace_chrome::init()?;
    if let Some(prefs) = SidebarPrefs::load() {
        HUB.with(|hub| hub.borrow_mut().sidebar = prefs);
    }
    let instance = GetModuleHandleW(null());
    let window_class = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        hIcon: LoadIconW(instance, 101usize as _),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: GetStockObject(LTGRAY_BRUSH) as HBRUSH,
        lpszClassName: w!("HarborWorkspace"),
        ..Default::default()
    };
    if RegisterClassW(&window_class) == 0 && GetLastError() != 1410 {
        return Err(format!(
            "작업공간 창을 등록할 수 없습니다. Windows 오류 {}",
            GetLastError()
        ));
    }
    open_window(None)?;
    HUB.with(|hub| hub.borrow_mut().loop_active = true);
    let mut msg = MSG::default();
    loop {
        let status = GetMessageW(&mut msg, null_mut(), 0, 0);
        if status < 0 {
            let error = GetLastError();
            let main = HUB.with(|hub| hub.borrow().main);
            if !main.is_null() {
                close_window(main);
            }
            return Err(format!("Windows 메시지 처리 오류 {error}"));
        }
        if status == 0 {
            return Ok(());
        }
        if workspace_dialog::translate(&msg)
            || workspace_drag::translate(&msg)
            || shortcuts(&msg)
            || crate::library_ui::translate(&msg)
            || crate::services_ui::translate(&msg)
            || crate::terminal_pretranslate(&msg)
        {
            continue;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

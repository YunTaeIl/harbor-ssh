use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetStockObject, ScreenToClient, HBRUSH, LTGRAY_BRUSH,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{NMHDR, TCN_SELCHANGE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, IsWindowEnabled, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[path = "preset_shortcut.rs"]
mod preset_shortcut;
#[path = "workspace_actions.rs"]
mod workspace_actions;
#[path = "workspace_broadcast.rs"]
mod workspace_broadcast;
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
#[path = "workspace_recent.rs"]
mod workspace_recent;

use workspace_chrome::*;
use workspace_dialog::Kind;
use workspace_geometry::{client_panes, restore_bounds, window_bounds, TOP_HEIGHT};
use workspace_model::{Bounds, Layout, Mode, TabId};

const LIBRARY_CONNECT: u16 = 4301;
const PANE_FOCUSED: u16 = 4302;
const LIBRARY_CHANGED: u16 = 4303;
const PANE_STATUS: u16 = 4304;
pub(crate) const OPEN_LIBRARY: u16 = 4401;
const LAYOUT_ONE: u16 = 4411;
const LAYOUT_COLUMNS: u16 = 4412;
const LAYOUT_ROWS: u16 = 4413;
const LAYOUT_FOUR: u16 = 4414;
const TAB_DETACH: u16 = 4415;
const TAB_DOCK: u16 = 4416;
const TAB_MOVE_TO: u16 = 4418;
const PANE_STATUS_DETAIL: u16 = 4419;
const TOGGLE_SIDE_PANEL: u16 = 4420;
const RECENT_CHANGED: u32 = WM_APP + 226;
const MIN_WIDTH: i32 = 790;
const MIN_HEIGHT: i32 = 530;
const DEFAULT_WIDTH: i32 = 1340;
const DEFAULT_HEIGHT: i32 = 760;
const SIDEBAR_DEFAULT: i32 = 220;
pub(super) const FILE_WIDTH_DEFAULT: i32 = 300;
pub(crate) const PANE_SERVICES_CHANGED: u16 = 4305;
pub(crate) const PANE_METRICS_CHANGED: u16 = 4306;
static SIDEBAR_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct SidebarPrefs {
    open: bool,
    width: i32,
}

impl Default for SidebarPrefs {
    fn default() -> Self {
        Self {
            open: true,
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
    library_open: bool,
    local: HWND,
    local_open: bool,
    recent: Option<workspace_recent::RecentUi>,
    powershell: bool,
    closing: bool,
    layout: Layout,
    tabs: Vec<Tab>,
    panels: Value,
    broadcast: Option<workspace_broadcast::Broadcast>,
}

impl Desk {
    fn new(hwnd: HWND, sidebar: SidebarPrefs) -> Self {
        Self {
            hwnd,
            chrome: None,
            library: null_mut(),
            sidebar: null_mut(),
            library_open: false,
            local: null_mut(),
            local_open: true,
            recent: None,
            powershell: crate::services_preferences::local_powershell(),
            closing: false,
            layout: Layout::default(),
            tabs: Vec::new(),
            broadcast: None,
            panels: json!({"sideOpen":sidebar.open,"sideWidth":sidebar.width,"fileWidth":FILE_WIDTH_DEFAULT}),
        }
    }

    fn active(&self) -> Option<&Tab> {
        let id = self.active_id()?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    fn active_id(&self) -> Option<TabId> {
        self.broadcast
            .as_ref()
            .and_then(|broadcast| broadcast.focus)
            .or(self.layout.active)
    }

    fn tab_ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|tab| tab.id).collect()
    }

    fn remove(&mut self, id: TabId) {
        self.tabs.retain(|tab| tab.id != id);
        self.layout.remove(id, &self.tab_ids());
        if let Some(mode) = self.broadcast.as_mut() {
            mode.excluded.remove(&id);
            if mode.focus == Some(id) {
                mode.focus = self.layout.active;
            }
        }
        if self.tabs.is_empty() {
            self.library_open = false;
            self.local_open = true;
            self.broadcast = None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidePage {
    Sessions,
    Sftp,
    Recent,
}

impl SidePage {
    fn get(panels: &Value) -> Self {
        match panels["sidePage"].as_str() {
            Some("sftp") => Self::Sftp,
            Some("recent") => Self::Recent,
            _ => Self::Sessions,
        }
    }

    fn preference(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Sftp => "sftp",
            Self::Recent => "recent",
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

pub unsafe fn record_opened(pane: HWND) {
    if let Some(current) = desk(GetAncestor(pane, GA_ROOT)) {
        if let Some(tab) = current.tabs.iter().find(|tab| tab.hwnd == pane) {
            crate::services_preferences::remember_session(&tab.profile_id);
            recent_changed();
        }
    }
}

pub(super) unsafe fn recent_changed() {
    HUB.with(|hub| {
        for desk in &hub.borrow().windows {
            PostMessageW(desk.hwnd, RECENT_CHANGED, 0, 0);
        }
    });
}

unsafe fn open_recent(hwnd: HWND, id: String, preset: bool) {
    let Some(current) = desk(hwnd) else { return };
    if preset {
        if let Err(reason) = workspace_presets::restore(hwnd, &id) {
            notify(hwnd, &reason);
        }
    } else {
        crate::library_ui::connect_saved(current.library, id);
    }
}

pub unsafe fn broadcast_targets(pane: HWND) -> Option<Vec<HWND>> {
    let current = desk(GetAncestor(pane, GA_ROOT))?;
    let mode = current.broadcast?;
    current.tabs.iter().any(|tab| tab.hwnd == pane).then(|| {
        current
            .tabs
            .into_iter()
            .filter(|tab| !mode.excluded.contains(&tab.id) && crate::pane_is_connected(tab.hwnd))
            .map(|tab| tab.hwnd)
            .collect()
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
    desk(hwnd).map(|current| preferred_file_width(&current))
}

fn preferred_file_width(current: &Desk) -> i32 {
    current.panels["fileWidth"]
        .as_i64()
        .unwrap_or(i64::from(FILE_WIDTH_DEFAULT))
        .clamp(220, 4096) as i32
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe fn notify(hwnd: HWND, message: &str) {
    crate::message_dialog::notice(hwnd, "Harbor SSH", message);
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
    let prefs = SidebarPrefs::from_panels(&desk.panels);
    let panel = if !prefs.open {
        0
    } else if SidePage::get(&desk.panels) == SidePage::Sftp {
        let minimum = crate::services_ui::from_dip(hwnd, 220);
        let maximum = (width - RAIL_WIDTH - workspace_geometry::GUTTER - 310).max(minimum);
        crate::services_ui::from_dip(hwnd, preferred_file_width(desk)).clamp(minimum, maximum)
    } else {
        sidebar_width(prefs.width, width - RAIL_WIDTH)
    };
    let left = RAIL_WIDTH + panel + i32::from(panel > 0) * workspace_geometry::GUTTER;
    (left, (width - left).max(0), (height - STATUS_HEIGHT).max(0))
}

unsafe fn update_metrics(current: &Desk, chrome: Chrome) -> bool {
    if let Some(text) = current
        .active()
        .and_then(|tab| crate::services_ui::metrics_label(tab.hwnd))
    {
        SetWindowTextW(chrome.metrics, wide(&text).as_ptr());
        true
    } else {
        false
    }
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
    if let Some(tab) = current
        .active()
        .filter(|_| !current.library_open && !current.local_open)
    {
        let text = pane_status(tab.hwnd);
        SetWindowTextW(chrome.status, wide(&text).as_ptr());
        ShowWindow(chrome.status, SW_SHOWNA);
    } else {
        ShowWindow(chrome.status, SW_HIDE);
    }
}

unsafe fn render(hwnd: HWND, focus: bool, rebuild_tabs: bool) {
    let Some(current) = desk(hwnd) else { return };
    let Some(chrome) = current.chrome else { return };
    let (width, height) = client_dimensions(hwnd);
    let active_index = if current.local_open || current.library_open {
        None
    } else {
        current
            .active_id()
            .and_then(|id| current.tabs.iter().position(|tab| tab.id == id))
    };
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
    chrome.availability(current.active_id().is_some());
    chrome.broadcast(!current.tabs.is_empty(), current.broadcast.is_some());
    if IsIconic(hwnd) != 0 {
        return;
    }
    let (side, terminal_width, body_height) = client_area(hwnd, &current);
    let local_visible = current.local_open && !current.library_open && current.broadcast.is_none();
    let side_open = side > RAIL_WIDTH;
    let side_page = SidePage::get(&current.panels);
    let recent_left = side_open && side_page == SidePage::Recent && current.broadcast.is_none();
    let recent_width = crate::services_ui::from_dip(hwnd, workspace_recent::DEFAULT_WIDTH);
    let recent_right = local_visible
        && !recent_left
        && current.recent.is_some()
        && terminal_width - recent_width
            >= crate::services_ui::from_dip(hwnd, workspace_recent::MIN_TERMINAL_WIDTH);
    chrome.layout(width);
    if let Some(recent) = current.recent.filter(|_| !recent_left && !recent_right) {
        ShowWindow(recent.panel, SW_HIDE);
    }
    let sftp = side_page == SidePage::Sftp;
    let active = current.active();
    let panel_right = side - workspace_geometry::GUTTER;
    let dock =
        (side_open && sftp && active.is_some_and(|tab| crate::services_ui::is_expanded(tab.hwnd)))
            .then_some(RECT {
                left: RAIL_WIDTH,
                top: TOP_HEIGHT,
                right: panel_right,
                bottom: body_height,
            });
    chrome.shell(
        current.powershell,
        current.local_open && !current.library_open,
    );
    chrome.terminal_contrast(crate::terminal_contrast::enabled());
    chrome.side_navigation(current.broadcast.is_none(), side_open.then_some(side_page));
    MoveWindow(
        chrome.status,
        6,
        (height - STATUS_HEIGHT + 3).max(0),
        (width - 12).max(0),
        STATUS_HEIGHT - 3,
        1,
    );
    update_status(&current, chrome);
    if current.broadcast.is_some() {
        ShowWindow(current.library, SW_HIDE);
        ShowWindow(current.sidebar, SW_HIDE);
        ShowWindow(current.local, SW_HIDE);
        ShowWindow(chrome.sftp_hint, SW_HIDE);
        ShowWindow(chrome.metrics, SW_HIDE);
        workspace_broadcast::display(&current, width, body_height, focus);
        return;
    }
    workspace_broadcast::clear(hwnd);
    if current.library_open {
        MoveWindow(
            current.library,
            side,
            TOP_HEIGHT,
            terminal_width,
            (height - TOP_HEIGHT).max(0),
            1,
        );
        ShowWindow(current.library, SW_SHOWNA);
    } else {
        ShowWindow(current.library, SW_HIDE);
    }
    if local_visible {
        MoveWindow(
            current.local,
            side,
            TOP_HEIGHT,
            terminal_width - if recent_right { recent_width } else { 0 },
            (height - TOP_HEIGHT).max(0),
            1,
        );
        ShowWindow(current.local, SW_SHOWNA);
    } else {
        ShowWindow(current.local, SW_HIDE);
    }
    if side_open && side_page == SidePage::Sessions {
        let metrics = update_metrics(&current, chrome);
        let metrics_height = if metrics {
            crate::metrics_view::HEIGHT + 12
        } else {
            0
        };
        if metrics {
            MoveWindow(
                chrome.metrics,
                RAIL_WIDTH + 8,
                body_height - metrics_height + 5,
                (panel_right - RAIL_WIDTH - 16).max(0),
                metrics_height - 6,
                1,
            );
        }
        ShowWindow(chrome.metrics, if metrics { SW_SHOWNA } else { SW_HIDE });
        MoveWindow(
            current.sidebar,
            RAIL_WIDTH,
            TOP_HEIGHT,
            (panel_right - RAIL_WIDTH).max(0),
            (body_height - TOP_HEIGHT - metrics_height).max(0),
            1,
        );
        ShowWindow(current.sidebar, SW_SHOWNA);
    } else {
        ShowWindow(current.sidebar, SW_HIDE);
        ShowWindow(chrome.metrics, SW_HIDE);
    }
    if let Some(recent) = current.recent.filter(|_| recent_left || recent_right) {
        let (x, width) = if recent_left {
            (RAIL_WIDTH, panel_right - RAIL_WIDTH)
        } else {
            (width - recent_width, recent_width)
        };
        SetWindowPos(
            recent.panel,
            HWND_TOP,
            x,
            TOP_HEIGHT,
            width.max(1),
            (body_height - TOP_HEIGHT).max(1),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    if side_open && sftp && dock.is_none() {
        let hint = if active.is_some_and(|tab| crate::pane_is_connected(tab.hwnd)) {
            "SFTP 탭을 다시 누르면 원격 파일을 엽니다."
        } else if active.is_some() {
            "SSH 연결이 완료되면 원격 파일을 볼 수 있습니다."
        } else {
            "세션 탭에서 SSH에 연결하면 원격 파일을 볼 수 있습니다."
        };
        crate::library_ui::win::set_text(chrome.sftp_hint, hint);
        MoveWindow(
            chrome.sftp_hint,
            RAIL_WIDTH + 12,
            TOP_HEIGHT + 17,
            (panel_right - RAIL_WIDTH - 24).max(0),
            72,
            1,
        );
        ShowWindow(chrome.sftp_hint, SW_SHOWNA);
    } else {
        ShowWindow(chrome.sftp_hint, SW_HIDE);
    }

    let panes = client_panes(
        terminal_width,
        body_height,
        current.layout.mode,
        current.layout.ratios,
    );
    for tab in &current.tabs {
        let active = Some(tab.id) == current.layout.active;
        crate::services_ui::set_active(tab.hwnd, active, dock, sftp);
        if let Some(index) = current
            .layout
            .slots
            .iter()
            .position(|slot| *slot == Some(tab.id))
        {
            let rect = panes[index];
            if !current.library_open
                && !current.local_open
                && rect.right > rect.left
                && rect.bottom > rect.top
            {
                MoveWindow(
                    tab.hwnd,
                    side + rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    1,
                );
                ShowWindow(tab.hwnd, SW_SHOWNA);
                continue;
            }
        }
        ShowWindow(tab.hwnd, SW_HIDE);
    }
    if focus {
        if current.library_open {
            SetFocus(current.library);
        } else if current.local_open {
            SetFocus(current.local);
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
        if let Some(mode) = desk.broadcast.as_mut() {
            return mode.focus.replace(id) != Some(id);
        }
        let needs_render = desk.library_open || desk.local_open || desk.layout.active != Some(id);
        desk.library_open = false;
        desk.local_open = false;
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
        if let Some(mode) = desk.broadcast.as_mut() {
            mode.focus = Some(id);
        }
        desk.library_open = false;
        desk.local_open = false;
        true
    });
    if attached != Some(true) {
        DestroyWindow(pane);
        return Err("작업공간이 닫혔습니다.".into());
    }
    render(hwnd, !restored, true);
    Ok(id)
}

unsafe fn close_tab(hwnd: HWND, id: TabId) {
    if let Some(tab) =
        desk(hwnd).and_then(|window| window.tabs.into_iter().find(|tab| tab.id == id))
    {
        edit_desk(hwnd, |window| window.remove(id));
        DestroyWindow(tab.hwnd);
        render(hwnd, true, true);
    }
}

unsafe fn tab_context(hwnd: HWND, source: HWND, at: LPARAM) -> bool {
    let Some(current) = desk(hwnd) else {
        return false;
    };
    let Some(chrome) = current.chrome.filter(|chrome| chrome.tab == source) else {
        return false;
    };
    let mut point = POINT {
        x: at as i16 as i32,
        y: (at >> 16) as i16 as i32,
    };
    let index = if at == -1 {
        chrome.selection().filter(|index| {
            if let Some(rect) = chrome.tab_bounds(*index) {
                point = POINT {
                    x: rect.left + 12,
                    y: rect.bottom,
                };
                ClientToScreen(source, &mut point) != 0
            } else {
                false
            }
        })
    } else {
        let mut local = point;
        ScreenToClient(source, &mut local);
        chrome.hit_tab(local.x, local.y)
    };
    let Some(tab) = index.and_then(|index| current.tabs.get(index)).cloned() else {
        return true;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return true;
    }
    for (id, caption) in [(1, "탭 복제"), (2, "재연결"), (3, "탭 닫기")] {
        AppendMenuW(menu, MF_STRING, id, wide(caption).as_ptr());
    }
    let chosen = TrackPopupMenuEx(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        point.x,
        point.y,
        hwnd,
        null(),
    );
    DestroyMenu(menu);
    if !desk(hwnd).is_some_and(|window| window.tabs.iter().any(|item| item.id == tab.id)) {
        return true;
    }
    let result = match chosen {
        1 => {
            let (path, folded) = crate::pane_files(tab.hwnd);
            attach(hwnd, &tab.profile_id, &tab.label, None, false).map(|id| {
                if let Some(created) =
                    desk(hwnd).and_then(|window| window.tabs.into_iter().find(|item| item.id == id))
                {
                    crate::restore_pane_files(created.hwnd, &path, folded);
                }
            })
        }
        2 => crate::reconnect_pane(tab.hwnd, &tab.profile_id),
        3 => {
            close_tab(hwnd, tab.id);
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(error) = result {
        if !error.is_empty() {
            notify(hwnd, &error);
        }
    }
    true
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
        target.local_open = false;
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
        DEFAULT_WIDTH,
        DEFAULT_HEIGHT,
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
    crate::theme::window(hwnd);
    let chrome = match Chrome::create(hwnd) {
        Ok(chrome) => chrome,
        Err(reason) => {
            DestroyWindow(hwnd);
            return Err(reason);
        }
    };
    let library = crate::library_ui::create(hwnd, store.clone());
    let sidebar = crate::library_ui::create_compact(hwnd, store);
    let local = crate::create_window_for(hwnd, None);
    let recent = workspace_recent::RecentUi::create(hwnd);
    if library.is_null() || sidebar.is_null() || local.is_null() {
        DestroyWindow(hwnd);
        return Err("세션 보관함 또는 로컬 터미널을 열 수 없습니다.".into());
    }
    edit_desk(hwnd, |desk| {
        desk.chrome = Some(chrome);
        desk.library = library;
        desk.sidebar = sidebar;
        desk.local = local;
        desk.recent = (!recent.panel.is_null()).then_some(recent);
    });
    if let Some(bounds) = bounds {
        restore_bounds(hwnd, bounds);
    } else if let Some(current) = desk(hwnd) {
        let prefs = SidebarPrefs::from_panels(&current.panels);
        let left = RAIL_WIDTH
            + if prefs.open {
                prefs.width + workspace_geometry::GUTTER
            } else {
                0
            };
        let recent_and_terminal = crate::services_ui::from_dip(
            hwnd,
            workspace_recent::DEFAULT_WIDTH + workspace_recent::MIN_TERMINAL_WIDTH,
        );
        workspace_geometry::fit_default_window(
            hwnd,
            crate::services_ui::from_dip(hwnd, DEFAULT_WIDTH),
            crate::services_ui::from_dip(hwnd, DEFAULT_HEIGHT),
            left + recent_and_terminal,
        );
    }
    if IsWindowVisible(hwnd) == 0 {
        ShowWindow(hwnd, SW_SHOWNORMAL);
    }
    render(hwnd, true, true);
    if let Some(desk) = desk(hwnd) {
        crate::start_local_shell(local, desk.powershell, false);
    }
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

pub(super) unsafe fn confirm_ssh_close(hwnd: HWND, connected: usize) -> bool {
    crate::message_dialog::confirm(
        hwnd,
        "SSH 세션 종료 확인",
        "SSH 연결을 종료할까요?",
        &format!("연결된 SSH 세션 {connected}개가 종료됩니다."),
    )
}

unsafe fn request_close(hwnd: HWND) {
    if IsWindowEnabled(hwnd) == 0 {
        return;
    }
    let (main, connected) = HUB.with(|hub| {
        let hub = hub.borrow();
        let connected = hub
            .windows
            .iter()
            .filter(|desk| !desk.closing && (hwnd == hub.main || desk.hwnd == hwnd))
            .flat_map(|desk| desk.tabs.iter())
            .filter(|tab| crate::pane_is_connected(tab.hwnd))
            .count();
        (hub.main, connected)
    });
    if connected == 0 {
        close_window(hwnd);
    } else if confirm_ssh_close(hwnd, connected) && IsWindow(hwnd) != 0 {
        if hwnd == main {
            close_window(hwnd);
        } else {
            edit_desk(hwnd, |desk| desk.closing = true);
            DestroyWindow(hwnd);
        }
    }
}

unsafe fn connect_from_library(hwnd: HWND, library: HWND) {
    let Some(current) = desk(hwnd) else { return };
    if library != current.library && library != current.sidebar {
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
}

unsafe fn show_local(hwnd: HWND, powershell: Option<bool>) -> Result<(), String> {
    if desk(hwnd).is_some_and(|desk| desk.broadcast.is_some()) {
        workspace_broadcast::toggle(hwnd);
    }
    if let Some((pane, shell)) = edit_desk(hwnd, |desk| {
        desk.local_open = true;
        desk.library_open = false;
        if let Some(value) = powershell {
            desk.powershell = value;
        }
        (desk.local, desk.powershell)
    }) {
        render(hwnd, true, false);
        crate::start_local_shell(pane, shell, powershell.is_some());
        if powershell.is_some() {
            crate::services_preferences::save_local_powershell(shell)?;
        }
    }
    Ok(())
}

unsafe fn switch_side_page(hwnd: HWND, page: SidePage, toggle: bool) {
    let Some((open, pane)) = edit_desk(hwnd, |desk| {
        let open = !toggle
            || !SidebarPrefs::from_panels(&desk.panels).open
            || SidePage::get(&desk.panels) != page;
        desk.panels["sideOpen"] = json!(open);
        desk.panels["sidePage"] = json!(page.preference());
        (open, desk.active().map(|tab| tab.hwnd))
    }) else {
        return;
    };
    if open && page == SidePage::Sftp {
        if let Some(pane) = pane.filter(|pane| !crate::services_ui::is_expanded(*pane)) {
            crate::open_pane_services(pane);
        }
    }
    remember_sidebar(hwnd);
    render(hwnd, false, false);
}

unsafe fn toggle_terminal_contrast() -> Result<(), String> {
    let old = crate::terminal_contrast::enabled();
    let result = crate::terminal_contrast::set_enabled(!old);
    let current = crate::terminal_contrast::enabled();
    let controls = HUB.with(|hub| {
        hub.borrow()
            .windows
            .iter()
            .filter_map(|desk| desk.chrome)
            .collect::<Vec<_>>()
    });
    for chrome in controls {
        chrome.terminal_contrast(current);
    }
    if result.is_ok() {
        crate::redraw_terminal_colors();
    }
    result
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
            if let Some(current) = desk(hwnd).filter(|desk| desk.library == child) {
                if let Some(recent) = current.recent {
                    recent.refresh();
                }
                if let Ok(data) = crate::connection::store()
                    .and_then(|store| store.library().map_err(|error| error.to_string()))
                {
                    let profiles = data["sessions"].as_array().into_iter().flatten();
                    for profile in profiles {
                        for tab in current
                            .tabs
                            .iter()
                            .filter(|t| profile["id"] == t.profile_id)
                        {
                            crate::update_pane_monitoring(
                                tab.hwnd,
                                harbor_profile_store::monitors_server(profile),
                            );
                        }
                    }
                    if let Some(chrome) = current.chrome {
                        update_metrics(&current, chrome);
                    }
                }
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
        PANE_SERVICES_CHANGED => {
            if desk(hwnd).is_some_and(|desk| desk.active().is_some_and(|tab| tab.hwnd == child)) {
                render(hwnd, false, false);
            }
            Ok(())
        }
        PANE_METRICS_CHANGED => {
            if let Some(current) = desk(hwnd) {
                if let Some(chrome) = current.chrome.filter(|chrome| {
                    IsWindowVisible(chrome.metrics) != 0
                        && current.active().is_some_and(|tab| tab.hwnd == child)
                }) {
                    update_metrics(&current, chrome);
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
        OPEN_LIBRARY => {
            let Some(current) = desk(hwnd) else {
                return true;
            };
            if current.broadcast.is_some() {
                workspace_broadcast::toggle(hwnd);
            }
            let open = !current.library_open;
            edit_desk(hwnd, |desk| desk.library_open = open);
            if open {
                crate::library_ui::refresh(current.library);
            }
            render(hwnd, true, false);
            Ok(())
        }
        CMD_LOCAL => show_local(hwnd, None),
        CMD_SIDE_RECENT => {
            switch_side_page(hwnd, SidePage::Recent, true);
            Ok(())
        }
        CMD_POWERSHELL => {
            let powershell = desk(hwnd).is_some_and(|desk| !desk.powershell);
            show_local(hwnd, Some(powershell))
        }
        CMD_SIDE_SESSIONS => {
            switch_side_page(hwnd, SidePage::Sessions, true);
            Ok(())
        }
        CMD_SIDE_SFTP | CMD_SERVICES => {
            switch_side_page(hwnd, SidePage::Sftp, id == CMD_SIDE_SFTP);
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
            workspace_broadcast::toggle(hwnd);
            Ok(())
        }
        workspace_broadcast::EXCLUDE if code == BN_CLICKED as u16 => {
            workspace_broadcast::checkbox(hwnd, child);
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
        CMD_CLOSE_TAB => {
            if let Some(tab) = desk(hwnd).and_then(|desk| desk.active().cloned()) {
                close_tab(hwnd, tab.id);
            }
            Ok(())
        }
        CMD_TERMINAL_CONTRAST => toggle_terminal_contrast(),
        CMD_TERMINAL_COLORS => {
            crate::terminal_color_dialog::show(hwnd);
            Ok(())
        }
        TOGGLE_SIDE_PANEL => {
            if let Some(current) = desk(hwnd) {
                switch_side_page(hwnd, SidePage::get(&current.panels), true);
            }
            Ok(())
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
        RECENT_CHANGED => {
            if let Some(recent) = desk(hwnd).and_then(|desk| desk.recent) {
                recent.refresh();
            }
            return 0;
        }
        WM_COMMAND if command(hwnd, wparam as u16, (wparam >> 16) as u16, lparam as HWND) => {
            return 0
        }
        WM_CONTEXTMENU if tab_context(hwnd, wparam as HWND, lparam) => return 0,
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
            request_close(hwnd);
            return 0;
        }
        WM_DESTROY => {
            workspace_drag::cancel(hwnd);
            workspace_dialog::close(hwnd);
            workspace_actions::discard(hwnd);
        }
        WM_NCDESTROY => {
            workspace_broadcast::clear(hwnd);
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
        (true, b'B') => TOGGLE_SIDE_PANEL,
        _ => return false,
    };
    if (msg.lParam >> 30) & 1 == 0 {
        command(hwnd, id, 0, null_mut());
    }
    true
}

pub unsafe fn run(preset: Option<&str>) -> Result<(), String> {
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
    let main = open_window(None)?;
    HUB.with(|hub| hub.borrow_mut().loop_active = true);
    if let Some(preset) = preset {
        if let Err(reason) = workspace_presets::restore(main, preset) {
            notify(main, &reason);
        }
    }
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

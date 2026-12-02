use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};

use serde_json::Value;
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, WindowsAndMessaging::*},
    },
};

use crate::{library_ui::win, services_preferences as preferences, theme};

pub(super) const DEFAULT_WIDTH: i32 = 248;
pub(super) const MIN_TERMINAL_WIDTH: i32 = 640;
const OPEN: i32 = 5600;
const REMOVE: i32 = 5620;
const TITLE: i32 = 5640;
const EMPTY: i32 = 5650;
const COUNT: usize = 5;
const PAD: i32 = 12;
const ROW_HEIGHT: i32 = 42;
const SECTION_HEIGHT: i32 = 29;
const ACTION_WIDTH: i32 = 26;
const REMOVE_SIZE: i32 = 22;

#[derive(Clone, PartialEq)]
struct Entry {
    id: String,
    name: String,
    detail: String,
}

#[derive(Default)]
struct Panel {
    groups: RefCell<[Vec<Entry>; 2]>,
    offset: Cell<i32>,
    scroll_max: Cell<i32>,
}

#[derive(Clone, Copy)]
pub(super) struct RecentUi {
    pub panel: HWND,
}

impl RecentUi {
    pub(super) unsafe fn create(owner: HWND) -> Self {
        let instance = GetModuleHandleW(null());
        let class = w!("HarborRecentPanel");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class,
            ..Default::default()
        });
        let panel = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class,
            w!("최근"),
            WS_CHILD | WS_CLIPCHILDREN | WS_VSCROLL,
            0,
            0,
            1,
            1,
            owner,
            null_mut(),
            instance,
            null(),
        );
        if !panel.is_null() {
            theme::window(panel);
            theme::scrollbars(panel);
            for (section, title) in ["최근 세션", "최근 프리셋"].into_iter().enumerate() {
                let group = section as i32;
                let heading = win::control(panel, TITLE + group, "Static", title, 0x0200, 0);
                SendMessageW(
                    heading,
                    WM_SETFONT,
                    crate::fonts::library_font(false) as usize,
                    0,
                );
                win::control(panel, EMPTY + group, "Static", "최근 기록 없음", 0x0200, 0);
                for row in 0..COUNT {
                    let slot = (section * COUNT + row) as i32;
                    win::control(
                        panel,
                        OPEN + slot,
                        "Button",
                        "",
                        WS_TABSTOP | BS_OWNERDRAW as u32,
                        0,
                    );
                    win::control(
                        panel,
                        REMOVE + slot,
                        "Button",
                        "×",
                        WS_TABSTOP | BS_OWNERDRAW as u32,
                        0,
                    );
                }
            }
        }
        let ui = Self { panel };
        ui.refresh();
        ui
    }

    pub(super) unsafe fn refresh(self) {
        let Some(state) = panel_state(self.panel) else {
            return;
        };
        let data = crate::connection::store()
            .and_then(|store| store.library().map_err(|error| error.to_string()));
        let Ok(data) = data else { return };
        let groups = [
            entries(&data["sessions"], preferences::recent_sessions(), false),
            entries(&data["presets"], preferences::recent_presets(), true),
        ];
        if *state.groups.borrow() == groups {
            return;
        }
        state.groups.replace(groups);
        layout(self.panel, state);
        InvalidateRect(self.panel, null(), 1);
    }
}

fn entries(records: &Value, ids: Vec<String>, preset: bool) -> Vec<Entry> {
    let Some(records) = records.as_array() else {
        return Vec::new();
    };
    ids.into_iter()
        .filter_map(|id| {
            let record = records
                .iter()
                .find(|record| record["id"].as_str() == Some(id.as_str()))?;
            let name = record["name"].as_str()?.to_owned();
            let detail = if preset {
                record["description"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            } else {
                crate::library_ui::session_address(record)
            };
            Some(Entry { id, name, detail })
        })
        .take(COUNT)
        .collect()
}

unsafe fn panel_state(hwnd: HWND) -> Option<&'static Panel> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Panel).as_ref()
}

unsafe fn layout(hwnd: HWND, panel: &Panel) {
    let mut bounds = RECT::default();
    GetClientRect(hwnd, &mut bounds);
    let groups = panel.groups.borrow();
    let content = 2 * PAD
        + 15
        + 2 * SECTION_HEIGHT
        + groups
            .iter()
            .map(|group| group.len().max(1) as i32 * ROW_HEIGHT)
            .sum::<i32>();
    let limit = (content - bounds.bottom).max(0);
    panel.scroll_max.set(limit);
    let offset = panel.offset.get().min(limit);
    panel.offset.set(offset);
    let info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
        nMin: 0,
        nMax: content - 1,
        nPage: bounds.bottom.max(0) as u32,
        nPos: offset,
        ..Default::default()
    };
    SetScrollInfo(hwnd, SB_VERT, &info, 1);
    GetClientRect(hwnd, &mut bounds);
    let width = (bounds.right - 2 * PAD).max(1);
    let mut y = PAD - offset;
    for (section, group) in groups.iter().enumerate() {
        let index = section as i32;
        MoveWindow(
            GetDlgItem(hwnd, TITLE + index),
            PAD,
            y,
            width,
            SECTION_HEIGHT,
            0,
        );
        y += SECTION_HEIGHT;
        let empty = GetDlgItem(hwnd, EMPTY + index);
        MoveWindow(empty, PAD, y, width, 24, 0);
        ShowWindow(empty, if group.is_empty() { SW_SHOWNA } else { SW_HIDE });
        for row in 0..COUNT {
            let slot = (section * COUNT + row) as i32;
            let button = GetDlgItem(hwnd, OPEN + slot);
            let remove = GetDlgItem(hwnd, REMOVE + slot);
            if let Some(entry) = group.get(row) {
                win::set_text(button, &entry.name);
                let entry_width = (width - ACTION_WIDTH).max(1);
                MoveWindow(button, PAD, y, entry_width, ROW_HEIGHT, 0);
                MoveWindow(
                    remove,
                    PAD + entry_width + (ACTION_WIDTH - REMOVE_SIZE) / 2,
                    y + (ROW_HEIGHT - REMOVE_SIZE) / 2,
                    REMOVE_SIZE,
                    REMOVE_SIZE,
                    0,
                );
                ShowWindow(button, SW_SHOWNA);
                ShowWindow(remove, SW_SHOWNA);
                y += ROW_HEIGHT;
            } else {
                ShowWindow(button, SW_HIDE);
                ShowWindow(remove, SW_HIDE);
            }
        }
        if group.is_empty() {
            y += ROW_HEIGHT;
        }
        y += 15;
    }
}

unsafe fn scroll(hwnd: HWND, panel: &Panel, target: i32) {
    let target = target.clamp(0, panel.scroll_max.get());
    if panel.offset.replace(target) != target {
        layout(hwnd, panel);
        InvalidateRect(hwnd, null(), 1);
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            Box::into_raw(Box::<Panel>::default()) as isize,
        );
    }
    if msg == WM_NCDESTROY {
        let data = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Panel;
        if !data.is_null() {
            drop(Box::from_raw(data));
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(panel) = panel_state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        WM_SIZE => layout(hwnd, panel),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut edge = RECT::default();
            GetClientRect(hwnd, &mut edge);
            let right = edge.right - PAD;
            edge.right = 1;
            let brush = separator();
            FillRect(dc, &edge, brush);
            let mut y = PAD - panel.offset.get();
            for group in panel.groups.borrow().iter() {
                y += SECTION_HEIGHT;
                for _ in group {
                    y += ROW_HEIGHT;
                    FillRect(
                        dc,
                        &RECT {
                            left: right - ACTION_WIDTH,
                            right,
                            top: y - 1,
                            bottom: y,
                        },
                        brush,
                    );
                }
                if group.is_empty() {
                    y += ROW_HEIGHT;
                }
                y += 15;
            }
            EndPaint(hwnd, &paint);
        }
        WM_VSCROLL => {
            let position = panel.offset.get();
            let mut info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_TRACKPOS | SIF_PAGE,
                ..Default::default()
            };
            GetScrollInfo(hwnd, SB_VERT, &mut info);
            let target = match wp as u16 as i32 {
                SB_LINEUP => position - ROW_HEIGHT,
                SB_LINEDOWN => position + ROW_HEIGHT,
                SB_PAGEUP => position - info.nPage as i32,
                SB_PAGEDOWN => position + info.nPage as i32,
                SB_THUMBPOSITION | SB_THUMBTRACK => info.nTrackPos,
                SB_TOP => 0,
                SB_BOTTOM => panel.scroll_max.get(),
                _ => position,
            };
            scroll(hwnd, panel, target);
        }
        WM_MOUSEWHEEL => scroll(
            hwnd,
            panel,
            panel.offset.get() - ((wp >> 16) as i16 as i32) * ROW_HEIGHT / 120,
        ),
        WM_DRAWITEM if lp != 0 => {
            let draw = &*(lp as *const DRAWITEMSTRUCT);
            if (REMOVE..REMOVE + (2 * COUNT) as i32).contains(&(draw.CtlID as i32)) {
                draw_remove(draw);
                return 1;
            }
            let slot = draw.CtlID as i32 - OPEN;
            if (0..(2 * COUNT) as i32).contains(&slot) {
                let groups = panel.groups.borrow();
                if let Some(entry) = groups[slot as usize / COUNT].get(slot as usize % COUNT) {
                    draw_entry(draw, entry, slot as usize >= COUNT);
                    return 1;
                }
            }
        }
        WM_COMMAND if wp >> 16 == BN_CLICKED as usize => {
            let id = wp as u16 as i32;
            let removing = id >= REMOVE;
            let slot = id - if removing { REMOVE } else { OPEN };
            if (0..(COUNT * 2) as i32).contains(&slot) {
                let section = slot as usize / COUNT;
                let entry = panel.groups.borrow()[section]
                    .get(slot as usize % COUNT)
                    .cloned();
                if let Some(entry) = entry {
                    let owner = GetParent(hwnd);
                    if removing {
                        if let Err(reason) = preferences::forget_recent(&entry.id, section == 1) {
                            super::notify(owner, &reason);
                        } else {
                            super::recent_changed();
                        }
                    } else {
                        super::open_recent(owner, entry.id, section == 1);
                    }
                }
                return 0;
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

unsafe fn separator() -> HBRUSH {
    if theme::enabled() {
        theme::brush(theme::LINE)
    } else {
        GetSysColorBrush(COLOR_3DSHADOW)
    }
}

unsafe fn draw_remove(draw: &DRAWITEMSTRUCT) {
    let mut bounds = draw.rcItem;
    let pressed = draw.itemState & ODS_SELECTED != 0;
    let focused = draw.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS;
    let color = if theme::enabled() && !pressed {
        FillRect(draw.hDC, &bounds, theme::brush(theme::CANVAS));
        theme::MUTED
    } else {
        theme::row_background(draw.hDC, &bounds, pressed)
    };
    theme::label(
        draw.hDC,
        crate::fonts::ui_font(),
        &mut bounds,
        &['×' as u16, 0],
        color,
        DT_CENTER,
    );
    if focused {
        theme::row_focus(draw.hDC, &bounds);
    }
}

unsafe fn draw_entry(draw: &DRAWITEMSTRUCT, entry: &Entry, preset: bool) {
    let chosen = draw.itemState & (ODS_SELECTED | ODS_FOCUS) != 0;
    let color = theme::row_background(draw.hDC, &draw.rcItem, chosen);
    let mid = (draw.rcItem.top + draw.rcItem.bottom) / 2;
    let icon_x = draw.rcItem.left + 4;
    let icon = if theme::enabled() {
        theme::ACCENT
    } else {
        color
    };
    if preset {
        let pen = CreatePen(PS_SOLID, 1, icon);
        let old = SelectObject(draw.hDC, pen);
        let brush = SelectObject(draw.hDC, GetStockObject(NULL_BRUSH));
        Rectangle(draw.hDC, icon_x, mid - 6, icon_x + 14, mid + 6);
        MoveToEx(draw.hDC, icon_x + 1, mid - 2, null_mut());
        LineTo(draw.hDC, icon_x + 13, mid - 2);
        MoveToEx(draw.hDC, icon_x + 8, mid - 2, null_mut());
        LineTo(draw.hDC, icon_x + 8, mid + 5);
        SelectObject(draw.hDC, brush);
        SelectObject(draw.hDC, old);
        DeleteObject(pen);
    } else {
        crate::library_ui::draw_session_icon(draw.hDC, icon_x, mid, icon, chosen);
    }
    let mut label = RECT {
        left: draw.rcItem.left + 27,
        top: draw.rcItem.top + 4,
        right: draw.rcItem.right - 4,
        bottom: if entry.detail.is_empty() {
            draw.rcItem.bottom - 4
        } else {
            mid + 1
        },
    };
    theme::label(
        draw.hDC,
        crate::fonts::library_font(false),
        &mut label,
        &win::wide(&entry.name),
        color,
        DT_LEFT,
    );
    if !entry.detail.is_empty() {
        label.top = label.bottom;
        label.bottom = draw.rcItem.bottom - 4;
        let color = if theme::enabled() && !chosen {
            theme::MUTED
        } else {
            color
        };
        theme::label(
            draw.hDC,
            crate::fonts::ui_font(),
            &mut label,
            &win::wide(&entry.detail),
            color,
            DT_LEFT,
        );
    }
    FillRect(
        draw.hDC,
        &RECT {
            top: draw.rcItem.bottom - 1,
            ..draw.rcItem
        },
        separator(),
    );
}

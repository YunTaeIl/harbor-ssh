use std::cell::{Cell, RefCell};
use std::ptr::null_mut;

use crate::drag_preview::{Preview, Source};
use serde_json::json;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::workspace_geometry::{drag_ratio, hit_divider, hit_pane, GUTTER, TOP_HEIGHT};
use super::workspace_model::{Bounds, Mode, TabId};
use super::{
    client_area, client_dimensions, desk, edit_desk, move_tab, notify, open_window,
    preferred_file_width, remember_sidebar, render, select, sidebar_width, SidePage, SidebarPrefs,
    TabPlacement, FILE_WIDTH_DEFAULT, HUB, RAIL_WIDTH, SIDEBAR_DEFAULT,
};

#[derive(Clone, Copy)]
enum PanelEdge {
    Sidebar,
    Files,
}

#[derive(Clone, Copy)]
enum Gesture {
    Tab {
        id: TabId,
        start: POINT,
        dragged: bool,
    },
    Divider {
        axes: [bool; 2],
        offset: POINT,
    },
    Panel {
        edge: PanelEdge,
        offset: i32,
        initial: i32,
    },
}

#[derive(Clone, Copy)]
struct Drag {
    owner: HWND,
    gesture: Gesture,
}

thread_local! {
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
    static TAB_PREVIEW: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

fn message_point(lparam: LPARAM) -> POINT {
    POINT {
        x: lparam as i16 as i32,
        y: (lparam >> 16) as i16 as i32,
    }
}

unsafe fn begin(drag: Drag) {
    SetCapture(drag.owner);
    if GetCapture() == drag.owner {
        TAB_PREVIEW.take();
        DRAG.set(Some(drag));
    }
}

pub(super) unsafe fn cancel(owner: HWND) {
    if DRAG.get().is_some_and(|drag| drag.owner == owner) {
        DRAG.set(None);
        TAB_PREVIEW.take();
        if GetCapture() == owner {
            ReleaseCapture();
        }
    }
}

pub unsafe fn translate(msg: &MSG) -> bool {
    if msg.message == WM_KEYDOWN && msg.wParam == VK_ESCAPE as usize {
        if let Some(drag) = DRAG.get() {
            if let Gesture::Panel { edge, initial, .. } = drag.gesture {
                update_panel(drag.owner, edge, initial);
            }
            cancel(drag.owner);
            return true;
        }
    }
    if msg.message != WM_LBUTTONDOWN {
        return false;
    }
    let current = HUB.with(|hub| {
        hub.borrow()
            .windows
            .iter()
            .find(|desk| !desk.closing && desk.chrome.is_some_and(|chrome| chrome.tab == msg.hwnd))
            .cloned()
    });
    let Some(current) = current else { return false };
    if current.broadcast.is_some() {
        return false;
    }
    let point = message_point(msg.lParam);
    let Some(tab) = current
        .chrome
        .and_then(|chrome| chrome.hit_tab(point.x, point.y))
        .and_then(|index| current.tabs.get(index))
    else {
        return false;
    };
    let mut start = point;
    ClientToScreen(msg.hwnd, &mut start);
    begin(Drag {
        owner: current.hwnd,
        gesture: Gesture::Tab {
            id: tab.id,
            start,
            dragged: false,
        },
    });
    true
}

unsafe fn divider_at(hwnd: HWND, point: POINT) -> [bool; 2] {
    let Some(current) = desk(hwnd) else {
        return [false; 2];
    };
    if current.broadcast.is_some() || current.local_open || current.library_open {
        return [false; 2];
    }
    let (left, width, height) = client_area(hwnd, &current);
    hit_divider(
        width,
        height,
        current.layout.mode,
        current.layout.ratios,
        point.x - left,
        point.y,
    )
}

fn sidebar_divider(left: i32, height: i32, point: POINT) -> bool {
    left > 0 && (left - GUTTER..left).contains(&point.x) && (TOP_HEIGHT..height).contains(&point.y)
}

#[cfg(test)]
#[test]
fn sidebar_divider_excludes_list_terminal_and_toolbar_edges() {
    assert!(sidebar_divider(
        220,
        600,
        POINT {
            x: 215,
            y: TOP_HEIGHT
        }
    ));
    assert!(sidebar_divider(220, 600, POINT { x: 219, y: 599 }));
    for (x, y) in [
        (214, TOP_HEIGHT + 10),
        (220, TOP_HEIGHT + 10),
        (215, TOP_HEIGHT - 1),
        (215, 600),
    ] {
        assert!(!sidebar_divider(220, 600, POINT { x, y }));
    }
    assert!(!sidebar_divider(0, 600, POINT { x: 0, y: 100 }));
    assert_eq!(sidebar_width(600, 1090), 440);
    assert_eq!(sidebar_width(600, 780), 250);
    assert_eq!(sidebar_width(0, 900), 150);
}

unsafe fn update_panel(hwnd: HWND, edge: PanelEdge, width: i32) {
    let key = match edge {
        PanelEdge::Sidebar => "sideWidth",
        PanelEdge::Files => "fileWidth",
    };
    edit_desk(hwnd, |desk| desk.panels[key] = json!(width));
    render(hwnd, false, false);
}

unsafe fn panel_divider(
    hwnd: HWND,
    current: &super::Desk,
    point: POINT,
) -> Option<(PanelEdge, i32)> {
    if current.broadcast.is_some() {
        return None;
    }
    let (left, _, height) = client_area(hwnd, current);
    if left > RAIL_WIDTH && sidebar_divider(left, height, point) {
        let edge = if SidePage::get(&current.panels) == SidePage::Sftp {
            PanelEdge::Files
        } else {
            PanelEdge::Sidebar
        };
        return Some((edge, left));
    }
    None
}

pub unsafe fn cursor(hwnd: HWND) -> bool {
    let mut point = POINT::default();
    if GetCursorPos(&mut point) == 0 || ScreenToClient(hwnd, &mut point) == 0 {
        return false;
    }
    let panel = desk(hwnd).is_some_and(|desk| panel_divider(hwnd, &desk, point).is_some());
    let cursor = match (panel, divider_at(hwnd, point)) {
        (true, _) | (false, [true, false]) => IDC_SIZEWE,
        (false, [true, true]) => IDC_SIZEALL,
        (false, [false, true]) => IDC_SIZENS,
        (false, [false, false]) => return false,
    };
    SetCursor(LoadCursorW(null_mut(), cursor));
    true
}

pub unsafe fn mouse(hwnd: HWND, message: u32, lparam: LPARAM) -> bool {
    if matches!(message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
        let point = message_point(lparam);
        let Some(current) = desk(hwnd) else {
            return false;
        };
        let (left, width, height) = client_area(hwnd, &current);
        if let Some((edge, boundary)) = panel_divider(hwnd, &current, point) {
            if message == WM_LBUTTONDBLCLK {
                cancel(hwnd);
                match edge {
                    PanelEdge::Sidebar => {
                        update_panel(hwnd, edge, SIDEBAR_DEFAULT);
                        remember_sidebar(hwnd);
                    }
                    PanelEdge::Files => update_panel(hwnd, edge, FILE_WIDTH_DEFAULT),
                }
            } else {
                let initial = match edge {
                    PanelEdge::Sidebar => SidebarPrefs::from_panels(&current.panels).width,
                    PanelEdge::Files => preferred_file_width(&current),
                };
                begin(Drag {
                    owner: hwnd,
                    gesture: Gesture::Panel {
                        edge,
                        offset: point.x - boundary,
                        initial,
                    },
                });
            }
            return true;
        }
        let axes = divider_at(hwnd, point);
        if axes == [false; 2] {
            return false;
        }
        if message == WM_LBUTTONDBLCLK {
            cancel(hwnd);
            edit_desk(hwnd, |desk| {
                for (axis, reset) in axes.into_iter().enumerate() {
                    if reset {
                        desk.layout.ratios[axis] = 50;
                    }
                }
            });
            render(hwnd, false, false);
            return true;
        }
        let ratio = current.layout.ratios;
        let divider_x = left + (width - GUTTER).max(0) * ratio[0] / 100;
        let divider_y = TOP_HEIGHT + (height - TOP_HEIGHT - GUTTER).max(0) * ratio[1] / 100;
        let offset = POINT {
            x: point.x - divider_x,
            y: point.y - divider_y,
        };
        begin(Drag {
            owner: hwnd,
            gesture: Gesture::Divider { axes, offset },
        });
        return true;
    }

    let Some(drag) = DRAG.get().filter(|drag| drag.owner == hwnd) else {
        return false;
    };
    if message == WM_CAPTURECHANGED || message == WM_CANCELMODE {
        cancel(hwnd);
        if let Gesture::Panel { edge, initial, .. } = drag.gesture {
            update_panel(hwnd, edge, initial);
        }
        return true;
    }
    let mut point = message_point(lparam);
    match (message, drag.gesture) {
        (WM_MOUSEMOVE, Gesture::Tab { id, start, dragged }) => {
            ClientToScreen(hwnd, &mut point);
            if dragged {
                TAB_PREVIEW.with_borrow(|preview| {
                    if let Some(preview) = preview {
                        preview.follow(point);
                    }
                });
            } else if moved(start, point) {
                DRAG.set(Some(Drag {
                    owner: hwnd,
                    gesture: Gesture::Tab {
                        id,
                        start,
                        dragged: true,
                    },
                }));
                let preview = desk(hwnd).and_then(|current| {
                    let chrome = current.chrome?;
                    let index = current.tabs.iter().position(|tab| tab.id == id)?;
                    let bounds = chrome.tab_bounds(index)?;
                    Preview::new(
                        hwnd,
                        Source {
                            window: chrome.tab,
                            bounds,
                            pressed: start,
                        },
                        point,
                        &[],
                    )
                });
                if GetCapture() == hwnd {
                    TAB_PREVIEW.replace(preview);
                }
                SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
            }
        }
        (WM_MOUSEMOVE, Gesture::Divider { axes, offset }) => {
            if let Some(current) = desk(hwnd) {
                let (left, width, height) = client_area(hwnd, &current);
                let ratios = [
                    drag_ratio(point.x - left - offset.x, width - GUTTER),
                    drag_ratio(
                        point.y - TOP_HEIGHT - offset.y,
                        height - TOP_HEIGHT - GUTTER,
                    ),
                ];
                edit_desk(hwnd, |desk| {
                    for (index, resize) in axes.into_iter().enumerate() {
                        if resize {
                            desk.layout.ratios[index] = ratios[index];
                        }
                    }
                });
                render(hwnd, false, false);
            }
        }
        (WM_MOUSEMOVE, Gesture::Panel { edge, offset, .. }) => {
            let (width, _) = client_dimensions(hwnd);
            let panel_width = point.x - offset - RAIL_WIDTH - GUTTER;
            let next = match edge {
                PanelEdge::Sidebar => sidebar_width(panel_width, width - RAIL_WIDTH),
                PanelEdge::Files => crate::services_ui::to_dip(hwnd, panel_width).clamp(220, 4096),
            };
            update_panel(hwnd, edge, next);
        }
        (WM_LBUTTONUP, Gesture::Tab { id, start, dragged }) => {
            ClientToScreen(hwnd, &mut point);
            cancel(hwnd);
            if dragged || moved(start, point) {
                if let Err(reason) = drop_tab(hwnd, id, point) {
                    notify(hwnd, &reason);
                }
            } else {
                select(hwnd, id, true);
            }
        }
        (WM_LBUTTONUP, Gesture::Divider { .. }) => cancel(hwnd),
        (WM_LBUTTONUP, Gesture::Panel { edge, initial, .. }) => {
            cancel(hwnd);
            if matches!(edge, PanelEdge::Sidebar)
                && desk(hwnd)
                    .is_some_and(|desk| SidebarPrefs::from_panels(&desk.panels).width != initial)
            {
                remember_sidebar(hwnd);
            }
        }
        _ => return false,
    }
    true
}

fn moved(start: POINT, at: POINT) -> bool {
    start.x.abs_diff(at.x) >= 5 || start.y.abs_diff(at.y) >= 5
}

unsafe fn drop_tab(source: HWND, id: TabId, point: POINT) -> Result<(), String> {
    if !desk(source).is_some_and(|desk| !desk.closing && desk.tabs.iter().any(|tab| tab.id == id)) {
        return Ok(());
    }
    let under = WindowFromPoint(point);
    let root = GetAncestor(under, GA_ROOT);
    if let Some(target) = desk(root) {
        let tab_placement = match target.chrome {
            Some(chrome) if under == chrome.tab => {
                let mut tab_point = point;
                ScreenToClient(chrome.tab, &mut tab_point);
                let next = chrome.hit_tab(tab_point.x, tab_point.y).and_then(|index| {
                    let rect = chrome.tab_bounds(index)?;
                    let right_half = tab_point.x >= rect.left + (rect.right - rect.left) / 2;
                    target.tabs.get(index + usize::from(right_half))
                });
                Some(next.map_or(TabPlacement::End, |tab| TabPlacement::Before(tab.id)))
            }
            _ => None,
        };
        if let Some(placement) = tab_placement {
            return move_tab(source, root, id, placement, true);
        }
        let (left, width, height) = client_area(root, &target);
        let mut client_point = point;
        ScreenToClient(root, &mut client_point);
        let x = client_point.x - left;
        let slot = (!target.local_open && !target.library_open)
            .then(|| {
                hit_pane(
                    width,
                    height,
                    target.layout.mode,
                    target.layout.ratios,
                    x,
                    client_point.y,
                )
            })
            .flatten();
        let mut placement = slot.map_or(TabPlacement::Current, TabPlacement::Slot);
        if slot.is_some()
            && target.layout.mode == Mode::One
            && target.active().is_some_and(|tab| tab.id != id)
        {
            let fx = f64::from(x) / f64::from(width);
            let fy = f64::from(client_point.y - TOP_HEIGHT) / f64::from(height - TOP_HEIGHT);
            let edges = [
                (fx, Mode::Columns, 0),
                (1.0 - fx, Mode::Columns, 1),
                (fy, Mode::Rows, 0),
                (1.0 - fy, Mode::Rows, 1),
            ];
            if let Some((distance, mode, index)) =
                edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))
            {
                if distance < 0.24 {
                    placement = TabPlacement::Edge(mode, index);
                }
            }
        }
        return move_tab(source, root, id, placement, true);
    }
    let dest = open_window(Some(Bounds {
        x: point.x.saturating_sub(65),
        y: point.y.saturating_sub(16),
        width: 1110,
        height: 720,
        maximized: false,
    }))?;
    if let Err(reason) = move_tab(source, dest, id, TabPlacement::Current, true) {
        if desk(dest).is_some_and(|desk| desk.tabs.is_empty()) {
            DestroyWindow(dest);
        }
        return Err(reason);
    }
    Ok(())
}

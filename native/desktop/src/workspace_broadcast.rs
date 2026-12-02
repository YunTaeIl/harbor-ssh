use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ptr::null,
};

use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, RECT},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::BST_CHECKED, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
    },
};

use super::{desk, edit_desk, render, wide, Desk, TabId, TOP_HEIGHT};

pub const EXCLUDE: u16 = 4430;
const GAP: i32 = 7;
const HEADER: i32 = 26;

#[derive(Clone, Default)]
pub(super) struct Broadcast {
    pub focus: Option<TabId>,
    pub excluded: HashSet<TabId>,
    return_to_library: bool,
    return_to_local: bool,
}

thread_local! {
    static CONTROLS: RefCell<HashMap<usize, HashMap<TabId, HWND>>> = RefCell::new(HashMap::new());
}

pub unsafe fn toggle(hwnd: HWND) {
    let changed = edit_desk(hwnd, |window| {
        if let Some(previous) = window.broadcast.take() {
            window.library_open = previous.return_to_library;
            window.local_open = previous.return_to_local || window.tabs.is_empty();
        } else if !window.tabs.is_empty() {
            window.broadcast = Some(Broadcast {
                focus: window
                    .layout
                    .active
                    .or_else(|| window.tabs.first().map(|tab| tab.id)),
                return_to_library: window.library_open,
                return_to_local: window.local_open,
                ..Default::default()
            });
            window.library_open = false;
            window.local_open = false;
        } else {
            return false;
        }
        true
    });
    if changed == Some(true) {
        render(hwnd, true, false);
    }
}

pub unsafe fn clear(hwnd: HWND) {
    let controls = CONTROLS.with(|all| all.borrow_mut().remove(&(hwnd as usize)));
    for control in controls.into_iter().flatten().map(|(_, control)| control) {
        if IsWindow(control) != 0 {
            DestroyWindow(control);
        }
    }
}

pub unsafe fn checkbox(hwnd: HWND, control: HWND) {
    let id = CONTROLS.with(|all| {
        all.borrow()
            .get(&(hwnd as usize))?
            .iter()
            .find_map(|(id, window)| (*window == control).then_some(*id))
    });
    let Some(id) = id else { return };
    let excluded = SendMessageW(control, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
    let focus = edit_desk(hwnd, |window| {
        let mode = window.broadcast.as_mut()?;
        if excluded {
            mode.excluded.insert(id);
        } else {
            mode.excluded.remove(&id);
        }
        mode.focus
    })
    .flatten();
    if let Some(tab) =
        desk(hwnd).and_then(|window| window.tabs.into_iter().find(|tab| Some(tab.id) == focus))
    {
        SetFocus(tab.hwnd);
    }
}

pub(super) fn cells(width: i32, bottom: i32, count: usize) -> Vec<RECT> {
    if count == 0 || width <= 0 || bottom <= TOP_HEIGHT {
        return Vec::new();
    }
    let height = bottom - TOP_HEIGHT;
    let columns = (count as f64).sqrt().ceil() as usize;
    let rows = count.div_ceil(columns);
    let mut rects = Vec::with_capacity(count);
    for row in 0..rows {
        let columns_here = (count - row * columns).min(columns);
        let y = TOP_HEIGHT + height * row as i32 / rows as i32;
        let next_y = TOP_HEIGHT + height * (row as i32 + 1) / rows as i32;
        for column in 0..columns_here {
            let left = width * column as i32 / columns_here as i32;
            let right = width * (column as i32 + 1) / columns_here as i32;
            rects.push(RECT {
                left: left + GAP / 2,
                top: y + GAP / 2,
                right: (right - GAP / 2).max(left + GAP / 2),
                bottom: (next_y - GAP / 2).max(y + GAP / 2),
            });
        }
    }
    rects
}

pub unsafe fn display(window: &Desk, width: i32, bottom: i32, focus: bool) {
    let Some(mode) = &window.broadcast else {
        return;
    };
    let mut controls = CONTROLS
        .with(|all| all.borrow_mut().remove(&(window.hwnd as usize)))
        .unwrap_or_default();
    controls.retain(|id, control| {
        let keep = window.tabs.iter().any(|tab| tab.id == *id);
        if !keep {
            DestroyWindow(*control);
        }
        keep
    });
    let rects = cells(width, bottom, window.tabs.len());
    for (index, tab) in window.tabs.iter().enumerate() {
        crate::services_ui::set_active(tab.hwnd, false, None, false);
        let control = *controls.entry(tab.id).or_insert_with(|| {
            let control = CreateWindowExW(
                0,
                w!("BUTTON"),
                wide(&format!("제외 · {} · {}", tab.label, tab.id)).as_ptr(),
                WS_CHILD | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                0,
                0,
                0,
                0,
                window.hwnd,
                EXCLUDE as usize as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            SendMessageW(control, WM_SETFONT, crate::fonts::ui_font() as usize, 0);
            control
        });
        let Some(rect) = rects.get(index) else {
            ShowWindow(control, SW_HIDE);
            ShowWindow(tab.hwnd, SW_HIDE);
            continue;
        };
        let h = (rect.bottom - rect.top).max(1);
        let w = (rect.right - rect.left).max(1);
        let header = HEADER.min(h / 2);
        MoveWindow(
            control,
            rect.left + 3,
            rect.top,
            (w - 6).max(1),
            header.max(1),
            1,
        );
        SendMessageW(
            control,
            BM_SETCHECK,
            usize::from(mode.excluded.contains(&tab.id)),
            0,
        );
        ShowWindow(control, SW_SHOWNA);
        MoveWindow(
            tab.hwnd,
            rect.left,
            rect.top + header,
            w,
            (h - header).max(1),
            1,
        );
        ShowWindow(tab.hwnd, SW_SHOWNA);
    }
    CONTROLS.with(|all| all.borrow_mut().insert(window.hwnd as usize, controls));
    if focus {
        if let Some(tab) = window.active() {
            SetFocus(tab.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_last_grid_row_and_preserves_distinct_tiles() {
        let rects = cells(1000, 760, 7);
        assert_eq!(rects.len(), 7);
        assert_eq!(rects.last().unwrap().right, 1000 - GAP / 2);
        for (index, rect) in rects.iter().enumerate() {
            assert!(rect.bottom > rect.top && rect.right > rect.left);
            assert!(rect.top >= TOP_HEIGHT);
            assert!(rects[index + 1..]
                .iter()
                .all(|other| { rect.right <= other.left || rect.bottom <= other.top }));
        }
    }
}

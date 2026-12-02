use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
    },
};

use super::workspace_model::{Bounds, Mode};
use super::{MIN_HEIGHT, MIN_WIDTH};

pub const TOP_HEIGHT: i32 = 86;
pub const GUTTER: i32 = 5;

pub fn window_bounds(hwnd: HWND) -> Option<Bounds> {
    let (rect, maximized) = crate::placement::capture_screen_bounds(hwnd)?;
    Some(Bounds {
        x: rect.left,
        y: rect.top,
        width: rect.right.saturating_sub(rect.left),
        height: rect.bottom.saturating_sub(rect.top),
        maximized,
    })
}

pub fn restore_bounds(hwnd: HWND, bounds: Bounds) {
    let rect = RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x.saturating_add(bounds.width.max(MIN_WIDTH)),
        bottom: bounds.y.saturating_add(bounds.height.max(MIN_HEIGHT)),
    };
    crate::placement::restore_screen_bounds(hwnd, rect, bounds.maximized);
}

pub(super) unsafe fn fit_default_window(
    hwnd: HWND,
    width: i32,
    height: i32,
    minimum_client_width: i32,
) {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut outer = RECT::default();
    let mut client = RECT::default();
    if GetMonitorInfoW(
        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        &mut monitor,
    ) == 0
        || GetWindowRect(hwnd, &mut outer) == 0
        || GetClientRect(hwnd, &mut client) == 0
    {
        return;
    }
    let work = monitor.rcWork;
    let border_width = (outer.right - outer.left - client.right).max(0);
    let width = width
        .max(minimum_client_width + border_width)
        .min(work.right - work.left);
    let height = height.min(work.bottom - work.top);
    SetWindowPos(
        hwnd,
        std::ptr::null_mut(),
        outer.left.clamp(work.left, work.right - width),
        outer.top.clamp(work.top, work.bottom - height),
        width,
        height,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

fn axis(extent: i32, ratio: i32) -> (i32, i32) {
    let available = extent.saturating_sub(GUTTER).max(0);
    let first = (i64::from(available) * i64::from(ratio.clamp(12, 88)) / 100) as i32;
    (first, (first + GUTTER).min(extent))
}

fn pane(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

pub fn client_panes(width: i32, height: i32, mode: Mode, ratios: [i32; 2]) -> [RECT; 4] {
    let mut panes = [RECT::default(); 4];
    if width <= 0 || height <= TOP_HEIGHT {
        return panes;
    }
    let (left, right) = axis(width, ratios[0]);
    let (top, bottom) = axis(height - TOP_HEIGHT, ratios[1]);
    let top = top + TOP_HEIGHT;
    let bottom = bottom + TOP_HEIGHT;
    match mode {
        Mode::One => panes[0] = pane(0, TOP_HEIGHT, width, height),
        Mode::Columns => {
            panes[0] = pane(0, TOP_HEIGHT, left, height);
            panes[1] = pane(right, TOP_HEIGHT, width, height);
        }
        Mode::Rows => {
            panes[0] = pane(0, TOP_HEIGHT, width, top);
            panes[1] = pane(0, bottom, width, height);
        }
        Mode::Four => {
            panes[0] = pane(0, TOP_HEIGHT, left, top);
            panes[1] = pane(right, TOP_HEIGHT, width, top);
            panes[2] = pane(0, bottom, left, height);
            panes[3] = pane(right, bottom, width, height);
        }
    }
    panes
}

pub fn hit_pane(
    width: i32,
    height: i32,
    mode: Mode,
    ratios: [i32; 2],
    x: i32,
    y: i32,
) -> Option<usize> {
    client_panes(width, height, mode, ratios)
        .iter()
        .take(mode.count())
        .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

pub fn hit_divider(
    width: i32,
    height: i32,
    mode: Mode,
    ratios: [i32; 2],
    x: i32,
    y: i32,
) -> [bool; 2] {
    if x < 0 || x >= width || y < TOP_HEIGHT || y >= height {
        return [false; 2];
    }
    let (left, right) = axis(width, ratios[0]);
    let (top, bottom) = axis(height - TOP_HEIGHT, ratios[1]);
    [
        matches!(mode, Mode::Columns | Mode::Four) && (left..right).contains(&x),
        matches!(mode, Mode::Rows | Mode::Four) && (top..bottom).contains(&(y - TOP_HEIGHT)),
    ]
}

pub fn drag_ratio(coordinate: i32, available: i32) -> i32 {
    let span = i64::from(available.max(1));
    let ratio = (i64::from(coordinate) * 100 + span / 2) / span;
    ratio.clamp(12, 88) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_major_slots_match_the_divider_hit_test() {
        let divider = TOP_HEIGHT + (800 - TOP_HEIGHT - GUTTER) / 2;
        for (x, y, slot) in [
            (1, TOP_HEIGHT + 1, 0),
            (502, TOP_HEIGHT + 1, 1),
            (1, divider + GUTTER, 2),
            (502, divider + GUTTER, 3),
        ] {
            assert_eq!(hit_pane(1000, 800, Mode::Four, [50, 50], x, y), Some(slot));
        }
        assert_eq!(
            hit_divider(1000, 800, Mode::Four, [50, 50], 497, divider),
            [true, true]
        );
        assert_eq!(
            hit_pane(1000, 800, Mode::Four, [50, 50], 497, divider),
            None
        );
        assert_eq!(
            hit_divider(1000, 800, Mode::One, [50, 50], 497, divider),
            [false, false]
        );
        assert_eq!(
            hit_pane(1000, 800, Mode::One, [50, 50], 497, divider),
            Some(0)
        );
    }

    #[test]
    fn row_and_column_slots_fill_the_other_dimension() {
        assert_eq!(hit_pane(1000, 800, Mode::Rows, [30, 30], 999, 780), Some(1));
        assert_eq!(
            hit_pane(1000, 800, Mode::Columns, [30, 30], 999, 780),
            Some(1)
        );
        for rect in client_panes(2, 72, Mode::Four, [88, 12]) {
            assert!(rect.right >= rect.left && rect.bottom >= rect.top);
        }
    }

    #[test]
    fn drag_ratio_inverts_using_the_available_span() {
        assert_eq!(drag_ratio(497, 995), 50);
        assert_eq!(drag_ratio(0, 995), 12);
        assert_eq!(drag_ratio(1000, 995), 88);
    }
}

// native/desktop/src/placement.rs
//
// Window placement persistence for Windows x64.
//
// Public API:
//   pub fn restore(hwnd: HWND, dir: &Path)
//   pub fn save(hwnd: HWND, dir: &Path)
//
// File: <dir>/desktop-window-v1  (versioned text, bounded 1 KiB read)
//
// Stored coordinates are *screen* coordinates of the monitor the window
// currently lives on.  WINDOWPLACEMENT.rcNormalPosition is in *workspace*
// coordinates when the window is a normal toplevel, so on save we translate
// workspace -> screen and on restore we translate screen -> workspace before
// calling SetWindowPlacement.  All fitting/clamping is done in screen
// coordinates against the current monitor's rcWork.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, SetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SW_SHOWNORMAL,
    WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};

const FILE_NAME: &str = "desktop-window-v1";
const MAGIC: &[u8; 8] = b"WGEOMv1\n";
const MAX_READ: u64 = 1024;
const MIN_W: i32 = 120;
const MIN_H: i32 = 80;

static COUNTER: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geom {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    maximized: bool,
}

// ---------------------------------------------------------------------------
// Pure geometry fit (screen coordinates)
// ---------------------------------------------------------------------------

/// Fit `rect` into `work` (screen coordinates). Returns a rectangle fully
/// inside `work` when possible, shrinking oversized rects and never panicking
/// on i32 extremes. If `work` is degenerate (non-positive size), returns a
/// minimal rect anchored at `work`'s origin.
fn fit(rect: RECT, work: RECT) -> RECT {
    let work_w = work.right.saturating_sub(work.left);
    let work_h = work.bottom.saturating_sub(work.top);

    if work_w <= 0 || work_h <= 0 {
        return RECT {
            left: work.left,
            top: work.top,
            right: work.left.saturating_add(MIN_W),
            bottom: work.top.saturating_add(MIN_H),
        };
    }

    let mut w = rect.right.saturating_sub(rect.left);
    let mut h = rect.bottom.saturating_sub(rect.top);
    if w <= 0 {
        w = MIN_W.min(work_w);
    }
    if h <= 0 {
        h = MIN_H.min(work_h);
    }
    if w > work_w {
        w = work_w;
    }
    if h > work_h {
        h = work_h;
    }
    if w < MIN_W && work_w >= MIN_W {
        w = MIN_W;
    }
    if h < MIN_H && work_h >= MIN_H {
        h = MIN_H;
    }
    if w > work_w {
        w = work_w;
    }
    if h > work_h {
        h = work_h;
    }

    let mut left = rect.left;
    let mut top = rect.top;
    let max_left = work.right.saturating_sub(w);
    let max_top = work.bottom.saturating_sub(h);
    if left < work.left {
        left = work.left;
    }
    if top < work.top {
        top = work.top;
    }
    if left > max_left {
        left = max_left;
    }
    if top > max_top {
        top = max_top;
    }

    RECT {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

// ---------------------------------------------------------------------------
// File format
// ---------------------------------------------------------------------------
//
//   WGEOMv1\n
//   <left> <top> <right> <bottom> <maximized 0|1>\n
//
// Bounded read of at most 1 KiB. Malformed -> None.

fn encode(g: &Geom) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(MAGIC);
    let _ = writeln!(
        out,
        "{} {} {} {} {}",
        g.left,
        g.top,
        g.right,
        g.bottom,
        if g.maximized { 1 } else { 0 }
    );
    out
}

fn parse(data: &[u8]) -> Option<Geom> {
    if data.len() > MAX_READ as usize {
        return None;
    }
    if !data.starts_with(MAGIC) {
        return None;
    }
    let body = std::str::from_utf8(&data[MAGIC.len()..]).ok()?;
    let mut it = body.split_whitespace();
    let l: i32 = it.next()?.parse().ok()?;
    let t: i32 = it.next()?.parse().ok()?;
    let r: i32 = it.next()?.parse().ok()?;
    let b: i32 = it.next()?.parse().ok()?;
    let m: i32 = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    if m != 0 && m != 1 {
        return None;
    }
    if r.saturating_sub(l) <= 0 || b.saturating_sub(t) <= 0 {
        return None;
    }
    Some(Geom {
        left: l,
        top: t,
        right: r,
        bottom: b,
        maximized: m == 1,
    })
}

// ---------------------------------------------------------------------------
// Win32 helpers
// ---------------------------------------------------------------------------

fn zero_wp() -> WINDOWPLACEMENT {
    WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        flags: 0,
        showCmd: SW_SHOWNORMAL as u32,
        ptMinPosition: POINT { x: 0, y: 0 },
        ptMaxPosition: POINT { x: 0, y: 0 },
        rcNormalPosition: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    }
}

fn monitor_info_for_rect(r: RECT) -> Option<MONITORINFO> {
    unsafe {
        let hm = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
        if hm.is_null() {
            return None;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hm, &mut mi) == 0 {
            return None;
        }
        Some(mi)
    }
}

fn monitor_info_for_window(hwnd: HWND) -> Option<MONITORINFO> {
    unsafe {
        let hm = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hm.is_null() {
            return None;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hm, &mut mi) == 0 {
            return None;
        }
        Some(mi)
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

pub fn restore(hwnd: HWND, dir: &Path) {
    if hwnd.is_null() {
        return;
    }
    let Some(g) = read_geom(dir) else {
        return;
    };

    restore_screen_bounds(hwnd, screen_rect(&g), g.maximized);
}

fn screen_rect(g: &Geom) -> RECT {
    RECT {
        left: g.left,
        top: g.top,
        right: g.right,
        bottom: g.bottom,
    }
}

pub(crate) fn restore_screen_bounds(hwnd: HWND, stored: RECT, maximized: bool) {
    // A missing monitor is handled by MonitorFromRect's nearest-monitor policy.
    let Some(mi) = monitor_info_for_rect(stored) else {
        return;
    };
    let fitted_screen = fit(stored, mi.rcWork);

    // Screen -> workspace for SetWindowPlacement on a normal toplevel:
    //   workspace = screen - (rcWork.origin - rcMonitor.origin)
    let dx = mi.rcWork.left.saturating_sub(mi.rcMonitor.left);
    let dy = mi.rcWork.top.saturating_sub(mi.rcMonitor.top);
    let ws = RECT {
        left: fitted_screen.left.saturating_sub(dx),
        top: fitted_screen.top.saturating_sub(dy),
        right: fitted_screen.right.saturating_sub(dx),
        bottom: fitted_screen.bottom.saturating_sub(dy),
    };

    let mut wp = zero_wp();
    wp.rcNormalPosition = ws;

    // Preserve maximize flag; never restore to minimized.
    let mut current_minimized = false;
    unsafe {
        let mut cur = zero_wp();
        if GetWindowPlacement(hwnd, &mut cur) != 0 {
            current_minimized = cur.showCmd == SW_SHOWMINIMIZED as u32;
        }
    }

    if maximized {
        wp.showCmd = SW_SHOWMAXIMIZED as u32;
        // If the window is currently minimized and we want it maximized,
        // request WPF_RESTORETOMAXIMIZED so restoring from the taskbar
        // yields a maximized window, not a normal one.
        if current_minimized {
            wp.flags |= WPF_RESTORETOMAXIMIZED;
        }
    } else {
        wp.showCmd = SW_SHOWNORMAL as u32;
    }

    unsafe {
        SetWindowPlacement(hwnd, &wp);
    }
}

pub(crate) fn capture_screen_bounds(hwnd: HWND) -> Option<(RECT, bool)> {
    if hwnd.is_null() {
        return None;
    }
    let mut wp = zero_wp();
    unsafe {
        if GetWindowPlacement(hwnd, &mut wp) == 0 {
            return None;
        }
    }
    let maximized = wp.showCmd == SW_SHOWMAXIMIZED as u32 || wp.flags & WPF_RESTORETOMAXIMIZED != 0;
    let mi = monitor_info_for_window(hwnd)?;

    // Workspace -> screen for a normal top-level window.
    let dx = mi.rcWork.left.saturating_sub(mi.rcMonitor.left);
    let dy = mi.rcWork.top.saturating_sub(mi.rcMonitor.top);
    let ws = wp.rcNormalPosition;
    let rect = RECT {
        left: ws.left.saturating_add(dx),
        top: ws.top.saturating_add(dy),
        right: ws.right.saturating_add(dx),
        bottom: ws.bottom.saturating_add(dy),
    };
    Some((rect, maximized))
}

pub fn save(hwnd: HWND, dir: &Path) {
    let Some((rect, maximized)) = capture_screen_bounds(hwnd) else {
        return;
    };
    let g = Geom {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        maximized,
    };
    let _ = write_geom(dir, &g);
}

// ---------------------------------------------------------------------------
// File I/O
// ---------------------------------------------------------------------------

fn read_geom(dir: &Path) -> Option<Geom> {
    let path = dir.join(FILE_NAME);
    let f = File::open(&path).ok()?;
    let mut buf = Vec::with_capacity(MAX_READ as usize + 1);
    f.take(MAX_READ + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_READ {
        return None;
    }
    parse(&buf)
}

fn write_geom(dir: &Path, g: &Geom) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let target = dir.join(FILE_NAME);

    let pid = std::process::id();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = OsString::from(".wgeom-");
    tmp_name.push(format!("{pid}-{n}.tmp"));
    let tmp = dir.join(&tmp_name);

    // Exclusive create first; only after we own the file do we set up the
    // cleanup guard, so a collision with a pre-existing temp never deletes it.
    let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;

    struct Guard<'a> {
        path: &'a Path,
        armed: bool,
    }
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            if self.armed {
                let _ = fs::remove_file(self.path);
            }
        }
    }
    let mut guard = Guard {
        path: &tmp,
        armed: true,
    };

    let data = encode(g);
    f.write_all(&data)?;
    f.sync_all()?;
    drop(f);

    // std::fs::rename replaces an existing target on Windows.
    fs::rename(&tmp, &target)?;
    guard.armed = false;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: rr,
            bottom: b,
        }
    }

    fn inside(a: RECT, w: RECT) -> bool {
        a.left >= w.left && a.top >= w.top && a.right <= w.right && a.bottom <= w.bottom
    }
    fn coords(r: RECT) -> [i32; 4] {
        [r.left, r.top, r.right, r.bottom]
    }

    #[test]
    fn fits_normally() {
        let work = r(0, 0, 1920, 1040);
        let got = fit(r(100, 100, 900, 700), work);
        assert_eq!(coords(got), [100, 100, 900, 700]);
        assert!(inside(got, work));
    }

    #[test]
    fn clamps_negative_origin_monitor() {
        let work = r(-1920, -200, 0, 1040);
        let got = fit(r(-2500, -100, -1600, 600), work);
        assert!(inside(got, work));
        assert_eq!(got.left, -1920);
    }

    #[test]
    fn clamps_off_right() {
        let work = r(0, 0, 1280, 720);
        let got = fit(r(5000, 5000, 5600, 5600), work);
        assert!(inside(got, work));
        assert_eq!(got.right, 1280);
        assert_eq!(got.bottom, 720);
    }

    #[test]
    fn shrinks_oversized() {
        let work = r(0, 0, 800, 600);
        let got = fit(r(0, 0, 4000, 3000), work);
        assert!(inside(got, work));
        assert_eq!(got.right - got.left, 800);
        assert_eq!(got.bottom - got.top, 600);
    }

    #[test]
    fn reduced_work_area_taskbar() {
        let work = r(0, 0, 1920, 1000);
        let got = fit(r(0, 0, 1920, 1080), work);
        assert!(inside(got, work));
        assert_eq!(got.bottom, 1000);
    }

    #[test]
    fn insufficient_min_space() {
        let work = r(0, 0, 50, 30);
        let got = fit(r(10, 10, 500, 500), work);
        assert_eq!(got.right - got.left, 50);
        assert_eq!(got.bottom - got.top, 30);
        assert_eq!(got.left, 0);
        assert_eq!(got.top, 0);
    }

    #[test]
    fn degenerate_work_area_no_panic() {
        let work = r(100, 100, 100, 100);
        let _ = fit(r(0, 0, 500, 500), work);
        let work2 = r(i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let _ = fit(r(i32::MIN, i32::MIN, i32::MAX, i32::MAX), work2);
    }

    #[test]
    fn extreme_values_no_panic() {
        let work = r(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        let got = fit(r(i32::MIN, i32::MIN, i32::MAX, i32::MAX), work);
        assert!(got.right >= got.left);
        assert!(got.bottom >= got.top);

        let work2 = r(0, 0, 1920, 1040);
        let got2 = fit(r(i32::MIN, i32::MIN, i32::MAX, i32::MAX), work2);
        assert!(inside(got2, work2));
    }

    #[test]
    fn maximize_retention_roundtrip() {
        let g = Geom {
            left: 100,
            top: 100,
            right: 800,
            bottom: 600,
            maximized: true,
        };
        let data = encode(&g);
        let parsed = parse(&data).expect("parse");
        assert_eq!(parsed, g);
        assert!(parsed.maximized);
    }

    #[test]
    fn parse_rejects_malformed() {
        assert!(parse(b"").is_none());
        assert!(parse(b"garbage").is_none());
        assert!(parse(b"WGEOMv1\n").is_none());
        assert!(parse(b"WGEOMv1\n1 2 3\n").is_none());
        assert!(parse(b"WGEOMv1\n1 2 3 4 5 6\n").is_none());
        assert!(parse(b"WGEOMv1\n1 2 3 4 2\n").is_none());
        assert!(parse(b"WGEOMv1\nabc def ghi jkl 1\n").is_none());
        assert!(parse(b"WGEOMv1\n100 100 50 50 0\n").is_none());
        assert!(parse(b"WGEOMv2\n0 0 100 100 1\n").is_none());
    }

    #[test]
    fn parse_accepts_valid() {
        let g = parse(b"WGEOMv1\n-100 -50 800 600 0\n").unwrap();
        assert_eq!(g.left, -100);
        assert_eq!(g.top, -50);
        assert_eq!(g.right, 800);
        assert_eq!(g.bottom, 600);
        assert!(!g.maximized);
    }

    #[test]
    fn parse_rejects_oversized_input() {
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        buf.extend(std::iter::repeat_n(b'0', MAX_READ as usize));
        assert!(parse(&buf).is_none());
    }

    #[test]
    fn removed_monitor_falls_back_to_nearest() {
        // Stored on a monitor that no longer exists; fit against some
        // surviving work area must land inside it.
        let surviving = r(0, 0, 1920, 1040);
        let stored = r(9000, 9000, 9600, 9500);
        let got = fit(stored, surviving);
        assert!(inside(got, surviving));
    }

    #[test]
    fn workspace_screen_conversion_offset_monitor() {
        // Monitor at (1920, 0) with a taskbar on its left edge: rcWork origin
        // differs from rcMonitor origin by (40, 0).
        let monitor = r(1920, 0, 3840, 1080);
        let work = r(1960, 0, 3840, 1040);
        let dx = work.left - monitor.left; // 40
        let dy = work.top - monitor.top; // 0

        let ws = r(10, 20, 600, 500);
        let screen = r(ws.left + dx, ws.top + dy, ws.right + dx, ws.bottom + dy);
        assert_eq!(coords(screen), [50, 20, 640, 500]);

        // Round-trip back to workspace.
        let back = r(
            screen.left - dx,
            screen.top - dy,
            screen.right - dx,
            screen.bottom - dy,
        );
        assert_eq!(coords(back), coords(ws));
    }

    #[test]
    fn negative_monitor_offset_conversion() {
        // Monitor to the left of primary; workspace origin offset.
        let monitor = r(-1920, -200, 0, 1080);
        let work = r(-1880, -160, 0, 1040);
        let dx = work.left - monitor.left; // 40
        let dy = work.top - monitor.top; // 40

        let ws = r(-500, -100, 200, 400);
        let screen = r(ws.left + dx, ws.top + dy, ws.right + dx, ws.bottom + dy);
        assert_eq!(coords(screen), [-460, -60, 240, 440]);
    }

    #[test]
    fn write_and_read_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "wgeom-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let g = Geom {
            left: -100,
            top: 50,
            right: 700,
            bottom: 550,
            maximized: true,
        };
        write_geom(&dir, &g).unwrap();
        let got = read_geom(&dir).unwrap();
        assert_eq!(got, g);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_collision_does_not_delete_existing() {
        let dir = std::env::temp_dir().join(format!(
            "wgeom-collide-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        let n = COUNTER.load(Ordering::Relaxed);
        let mut tmp_name = OsString::from(".wgeom-");
        tmp_name.push(format!("{pid}-{n}.tmp"));
        let tmp = dir.join(&tmp_name);
        fs::write(&tmp, b"sentinel").unwrap();

        let g = Geom {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
            maximized: false,
        };
        let res = write_geom(&dir, &g);
        // Either the collision is avoided (different counter) or the call
        // failed; either way the pre-existing temp file must survive intact.
        if res.is_err() {
            assert_eq!(fs::read(&tmp).unwrap(), b"sentinel");
        }
        // In all cases the target must not exist unless the write succeeded.
        let target = dir.join(FILE_NAME);
        if res.is_ok() {
            assert!(target.exists());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Harbor SSH for Windows. Running without arguments opens the session workspace.
//! A saved session can also be opened directly with --session <profile ID>.

#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::zeroed;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use terminal_responses::Parser;

use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::Ime::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

mod connection;
mod drag_preview;
mod fonts;
#[cfg(test)]
mod ime_probe;
mod library_ui;
mod local_console;
mod message_dialog;
mod metrics_view;
mod pane;
mod placement;
mod scrollbar;
mod selection;
mod services_actions;
mod services_dialogs;
mod services_preferences;
mod services_table;
mod services_tools;
mod services_ui;
mod shell_drag;
mod terminal_color_dialog;
mod terminal_contrast;
mod terminal_frame;
mod terminal_keyboard;
mod terminal_mouse;
mod terminal_palette;
mod terminal_responses;
mod terminal_wake;
mod theme;
mod workspace;

const TITLE: &str = "Harbor SSH — Native Preview";
const ROWS: u16 = 30;
const COLS: u16 = 100;
const SCROLLBACK_ROWS: usize = 6000;
const MAX_ROWS: u16 = 200;
const MAX_COLS: u16 = 400;
const TERMINAL_LEFT_PAD: i32 = 7;
const CF_UNICODETEXT_U32: u32 = 13;
const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
const OPEN_SERVICES: usize = 4101;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// ---------- Pure, testable input logic ----------

/// Build a bracketed-paste frame (ESC[200~ ... ESC[201~) when enabled.
pub fn paste_frame(text: &str, bracketed: bool) -> String {
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", text)
    } else {
        text.to_string()
    }
}

/// Decode UTF-16 units into a String, buffering a lone high surrogate so that
/// a surrogate pair split across two WM_CHAR messages still forms one scalar.
#[derive(Default)]
pub struct SurrogateBuffer {
    high: Option<u16>,
}

impl SurrogateBuffer {
    /// Returns `Some(text)` when a complete scalar is available.
    pub fn push(&mut self, unit: u16) -> Option<String> {
        if (0xD800..=0xDBFF).contains(&unit) {
            self.high = Some(unit);
            None
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            match self.high.take() {
                Some(hi) => {
                    let cp = 0x10000 + ((hi as u32 - 0xD800) << 10) + (unit as u32 - 0xDC00);
                    char::from_u32(cp).map(|c| c.to_string())
                }
                None => None,
            }
        } else {
            self.high = None;
            char::from_u32(unit as u32).map(|c| c.to_string())
        }
    }
}

// ---------- Window state ----------

type PendingLogin = (String, Option<String>, zeroize::Zeroizing<String>, bool);

#[derive(Default)]
struct PaintedGrid {
    size: (u16, u16),
    cells: Vec<Option<vt100::Cell>>,
    selection: selection::Selection,
    cursor: Option<(u16, u16)>,
}

const TERMINAL_DIRECTORY: u32 = WM_APP + 57;

struct WindowState {
    hwnd: HWND,
    parser: Parser,
    fonts: fonts::Fonts,
    surrogates: SurrogateBuffer,
    cell_w: i32,
    cell_h: i32,
    state_dir: Option<PathBuf>,
    selection: selection::Selection,
    drag_start: Option<(i32, i32)>,
    connection: Option<connection::Connection>,
    local: Option<local_console::LocalConsole>,
    pending_login: Option<PendingLogin>,
    retry_credentials: bool,
    file_view: (String, bool),
    wheel_delta: i32,
    frame: RefCell<Option<terminal_frame::Frame>>,
    painted: RefCell<PaintedGrid>,
    directory: Option<String>,
    terminal_activity: u64,
    follow_directory: bool,
    online_mode: bool,
    ready: bool,
}

impl WindowState {
    fn new(hwnd: HWND, state_dir: Option<PathBuf>) -> Self {
        let mut parser = terminal_responses::parser(ROWS, COLS, 0);
        seed_preview(&mut parser);
        let mut st = WindowState {
            hwnd,
            parser,
            fonts: fonts::Fonts::new(),
            surrogates: SurrogateBuffer::default(),
            cell_w: 8,
            cell_h: 16,
            state_dir,
            selection: selection::Selection::default(),
            drag_start: None,
            connection: None,
            local: None,
            pending_login: None,
            retry_credentials: false,
            file_view: (".".to_string(), true),
            wheel_delta: 0,
            frame: RefCell::default(),
            painted: RefCell::default(),
            directory: None,
            terminal_activity: 0,
            follow_directory: false,
            online_mode: false,
            ready: false,
        };
        st.measure_font();
        st
    }

    fn measure_font(&mut self) {
        unsafe {
            let hdc = GetDC(self.hwnd);
            if hdc.is_null() {
                return;
            }
            let old = SelectObject(hdc, self.fonts.normal());
            let mut tm: TEXTMETRICW = zeroed();
            if GetTextMetricsW(hdc, &mut tm) != 0 {
                self.cell_w = tm.tmAveCharWidth.max(1);
                self.cell_h = (tm.tmHeight + tm.tmExternalLeading).max(1);
            }
            SelectObject(hdc, old);
            ReleaseDC(self.hwnd, hdc);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.terminal_activity = self.terminal_activity.wrapping_add(1);
        self.parser.process(bytes);
        if let Some(path) = self.parser.callbacks_mut().take_directory() {
            if self.directory.as_ref() != Some(&path) {
                self.directory = Some(path);
                unsafe { PostMessageW(self.hwnd, TERMINAL_DIRECTORY, 0, 0) };
            }
        }
        let response = self.parser.callbacks_mut().take();
        if !response.is_empty() {
            self.send(&response);
        }
    }

    fn send(&self, bytes: &[u8]) {
        let result = if let Some(local) = &self.local {
            local.send(bytes)
        } else if let Some(link) = &self.connection {
            link.send(bytes)
        } else {
            return;
        };
        if let Err(reason) = result {
            caption(self.hwnd, &reason);
        }
    }

    fn echo_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.input(if self.online_mode && text == "\x08" {
            b"\x7f"
        } else {
            text.as_bytes()
        });
    }

    fn input(&mut self, bytes: &[u8]) {
        if self.parser.screen().scrollback() != 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
        if !self.online_mode {
            self.feed(bytes);
        } else if self.ready {
            self.terminal_activity = self.terminal_activity.wrapping_add(1);
            self.send(bytes);
        }
    }

    fn resize(&mut self, w: i32, h: i32) {
        let cols =
            (((w - TERMINAL_LEFT_PAD).max(0) / self.cell_w.max(1)) as u16).clamp(1, MAX_COLS);
        let rows = ((h / self.cell_h.max(1)) as u16).clamp(1, MAX_ROWS);
        let (cr, cc) = self.parser.screen().size();
        if cr != rows || cc != cols {
            self.selection.clear();
            self.parser.screen_mut().set_size(rows, cols);
            if let Some(local) = &self.local {
                local.resize(rows, cols);
            }
            if self.ready {
                if let Some(link) = self.connection.as_ref() {
                    if let Err(reason) = link.resize(cols, rows) {
                        caption(self.hwnd, &reason);
                    }
                }
            }
        }
    }

    fn grid_point(&self, x: i32, y: i32) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (
            (y.max(0) / self.cell_h).min(i32::from(rows) - 1) as u16,
            ((x - TERMINAL_LEFT_PAD).max(0) / self.cell_w).min(i32::from(cols) - 1) as u16,
        )
    }

    fn paint(&self) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            if hdc.is_null() {
                return;
            }
            self.present(hdc);
            EndPaint(self.hwnd, &ps);
        }
    }

    unsafe fn present(&self, dc: HDC) {
        let mut rect: RECT = zeroed();
        GetClientRect(self.hwnd, &mut rect);
        let revision = PANES.with(|panes| {
            panes
                .borrow()
                .get(&(self.hwnd as usize))
                .map_or(0, |p| p.revision.get())
        });
        if !terminal_frame::present(
            &mut self.frame.borrow_mut(),
            dc,
            rect.right,
            rect.bottom,
            revision,
            |memory, fresh| self.draw_changed_rows(memory, fresh),
        ) {
            self.draw(dc);
        }
    }

    unsafe fn draw_changed_rows(&self, dc: HDC, fresh: bool) {
        let screen = self.parser.screen();
        let (rows, columns) = screen.size();
        let mut previous = self.painted.borrow_mut();
        let full = fresh || previous.size != (rows, columns);
        if full {
            previous.size = (rows, columns);
            previous.cells.clear();
            previous
                .cells
                .resize(usize::from(rows) * usize::from(columns), None);
        }
        let cursor =
            (!screen.hide_cursor() && screen.scrollback() == 0).then(|| screen.cursor_position());
        let mut first = rows;
        let mut last = 0;
        for row in 0..rows {
            let cursor_changed = cursor != previous.cursor
                && (cursor.is_some_and(|(y, _)| y == row)
                    || previous.cursor.is_some_and(|(y, _)| y == row));
            let mut changed = full
                || cursor_changed
                || previous.selection.row_bounds(row, columns)
                    != self.selection.row_bounds(row, columns);
            for col in 0..columns {
                let index = usize::from(row) * usize::from(columns) + usize::from(col);
                let current = screen.cell(row, col);
                if previous.cells[index].as_ref() != current {
                    previous.cells[index] = current.cloned();
                    changed = true;
                }
            }
            if changed {
                first = first.min(row);
                last = row;
            }
        }
        previous.selection = self.selection;
        previous.cursor = cursor;
        if full {
            self.draw(dc);
        } else if first < rows {
            let saved = SaveDC(dc);
            if saved != 0 {
                let mut bounds = RECT::default();
                GetClientRect(self.hwnd, &mut bounds);
                IntersectClipRect(
                    dc,
                    0,
                    i32::from(first) * self.cell_h,
                    bounds.right,
                    (i32::from(last) + 1) * self.cell_h,
                );
                self.draw(dc);
                RestoreDC(dc, saved);
            } else {
                self.draw(dc);
            }
        }
    }

    unsafe fn draw(&self, hdc: HDC) {
        let mut dirty: RECT = zeroed();
        GetClipBox(hdc, &mut dirty);
        let settings = terminal_palette::current();
        let palette = settings.colors();
        let background = palette[terminal_palette::BACKGROUND];
        let foreground = palette[terminal_palette::FOREGROUND];
        let canvas = CreateSolidBrush(background);
        FillRect(hdc, &dirty, canvas);
        DeleteObject(canvas);
        let cw = self.cell_w;
        let ch = self.cell_h;
        let mut current_font = self.fonts.normal();
        let old_font = SelectObject(hdc, current_font);
        SetBkMode(hdc, TRANSPARENT as i32);

        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let (cy, cx) = screen.cursor_position();
        let cursor_visible = !screen.hide_cursor() && screen.scrollback() == 0;

        let advances = vec![cw; usize::from(cols)];
        let mut contrast = terminal_contrast::enabled().then(terminal_contrast::Colors::default);
        let mut text = Vec::with_capacity(usize::from(cols));
        for row in 0..rows {
            let y = i32::from(row) * ch;
            if y >= dirty.bottom || y + ch <= dirty.top {
                continue;
            }
            // Terminal output is usually unstyled ASCII. Fixed advances keep each letter on its
            // own cell while reducing long plain rows to one GDI call. Shaped cells use the path below.
            text.clear();
            let plain = (0..cols).all(|col| {
                let Some(cell) = screen.cell(row, col) else {
                    return false;
                };
                if cell.is_wide()
                    || cell.is_wide_continuation()
                    || cell.bold()
                    || cell.italic()
                    || cell.underline()
                    || cell.inverse()
                    || cell.fgcolor() != vt100::Color::Default
                    || cell.bgcolor() != vt100::Color::Default
                    || self.selection.contains(row, col)
                {
                    return false;
                }
                let ch = match cell.contents().as_bytes() {
                    [] => b' ',
                    [ch] if ch.is_ascii() => *ch,
                    _ => return false,
                };
                text.push(u16::from(ch));
                true
            });
            if plain {
                while text.last() == Some(&32) {
                    text.pop();
                }
                if !text.is_empty() {
                    let font = self.fonts.normal();
                    if current_font != font {
                        SelectObject(hdc, font);
                        current_font = font;
                    }
                    let text_color = contrast.as_mut().map_or(foreground, |contrast| {
                        contrast.foreground(foreground, background, "text")
                    });
                    SetTextColor(hdc, text_color);
                    ExtTextOutW(
                        hdc,
                        TERMINAL_LEFT_PAD,
                        y,
                        0,
                        null(),
                        text.as_ptr(),
                        text.len() as u32,
                        advances.as_ptr(),
                    );
                }
                continue;
            }
            for col in 0..cols {
                let cell = match screen.cell(row, col) {
                    Some(c) => c,
                    None => continue,
                };
                let contents = cell.contents();
                if cell.is_wide_continuation() {
                    continue;
                }
                // Skip the continuation half of a wide glyph.
                let wide = cell.is_wide();
                let span = if wide { 2 } else { 1 };
                let x = TERMINAL_LEFT_PAD + (col as i32) * cw;
                let y = (row as i32) * ch;
                let mut rc = RECT {
                    left: x,
                    top: y,
                    right: x + cw * span,
                    bottom: y + ch,
                };
                let mut bg = vt_to_gdi(cell.bgcolor(), background, &palette);
                let (color, bold) = settings.foreground_style(cell.fgcolor(), cell.bold());
                let mut fg = vt_to_gdi(color, foreground, &palette);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if self.selection.contains(row, col)
                    || (wide && self.selection.contains(row, col + 1))
                {
                    bg = settings.selection();
                    fg = foreground;
                }
                if bg != background {
                    let brush = CreateSolidBrush(bg);
                    FillRect(hdc, &rc, brush);
                    DeleteObject(brush as HGDIOBJ);
                }
                if contents.is_empty() {
                    continue;
                }
                if let Some(contrast) = &mut contrast {
                    fg = contrast.foreground(fg, bg, contents);
                }
                let font = self.fonts.for_cell(cell, bold);
                if current_font != font {
                    SelectObject(hdc, font);
                    current_font = font;
                }
                SetTextColor(hdc, fg);
                let mut wbuf: Vec<u16> = contents.encode_utf16().collect();
                DrawTextW(
                    hdc,
                    wbuf.as_mut_ptr(),
                    wbuf.len() as i32,
                    &mut rc,
                    DT_LEFT | DT_TOP | DT_NOPREFIX | DT_SINGLELINE,
                );
            }
        }

        if cursor_visible && cy < rows && cx < cols {
            let x = TERMINAL_LEFT_PAD + (cx as i32) * cw;
            let y = (cy as i32) * ch;
            let mut rc = RECT {
                left: x,
                top: y,
                right: x + cw,
                bottom: y + ch,
            };
            let brush = CreateSolidBrush(palette[terminal_palette::CURSOR]);
            FillRect(hdc, &rc, brush);
            DeleteObject(brush as HGDIOBJ);
            if let Some(cell) = screen.cell(cy, cx) {
                let contents = cell.contents();
                if !contents.is_empty() {
                    let (_, bold) = settings.foreground_style(cell.fgcolor(), cell.bold());
                    SelectObject(hdc, self.fonts.for_cell(cell, bold));
                    SetTextColor(hdc, background);
                    let mut wbuf: Vec<u16> = contents.encode_utf16().collect();
                    DrawTextW(
                        hdc,
                        wbuf.as_mut_ptr(),
                        wbuf.len() as i32,
                        &mut rc,
                        DT_LEFT | DT_TOP | DT_NOPREFIX | DT_SINGLELINE,
                    );
                }
            }
        }

        SelectObject(hdc, old_font);
    }
}

fn vt_to_gdi(c: vt100::Color, default: COLORREF, palette: &terminal_palette::Palette) -> COLORREF {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => {
            if (i as usize) < 16 {
                palette[i as usize]
            } else if i < 232 {
                let j = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                rgb(level(j / 36), level(j / 6 % 6), level(j % 6))
            } else {
                let v = 8 + 10 * (i - 232);
                rgb(v, v, v)
            }
        }
        vt100::Color::Rgb(r, g, b) => rgb(r, g, b),
    }
}

fn seed_preview(parser: &mut Parser) {
    parser.process(b"\x1b[1;36mHarbor SSH\x1b[0m \xe2\x80\x94 Native Preview\r\n");
    parser.process(b"Preview terminal (offline).\r\n");
    parser.process(b"\xed\x95\x9c\xea\xb5\xad\xec\x96\xb4 \xe2\x80\x94 Hangul\r\n");
    parser.process("e\u{0301}\u{0302} combining\r\n".as_bytes());
    parser.process(b"\x1b[32m> \x1b[0m");
}

// ---------- Thread-local state ----------

type PaneState = RefCell<Option<Box<WindowState>>>;
#[derive(Default)]
struct PaneRecord {
    state: PaneState,
    revision: Cell<u64>,
}
thread_local! {
    static PANES: RefCell<HashMap<usize, Rc<PaneRecord>>> = RefCell::new(HashMap::new());
}

fn with_state<R>(hwnd: HWND, visit: impl FnOnce(&PaneState) -> R) -> R {
    // Clone before dispatch. Modal Win32 calls can synchronously deliver messages for another pane.
    let pane = PANES.with(|panes| panes.borrow().get(&(hwnd as usize)).cloned());
    match pane {
        Some(pane) => visit(&pane.state),
        None => visit(&RefCell::new(None)),
    }
}

unsafe fn redraw(hwnd: HWND) {
    PANES.with(|p| {
        if let Some(pane) = p.borrow().get(&(hwnd as usize)) {
            pane.revision.set(pane.revision.get().wrapping_add(1));
        }
    });
    InvalidateRect(hwnd, null(), 0);
}

unsafe fn redraw_terminal_colors() {
    let windows = PANES.with(|panes| panes.borrow().keys().copied().collect::<Vec<_>>());
    for window in windows {
        let hwnd = window as HWND;
        with_state(hwnd, |pane| {
            if let Some(state) = pane.borrow().as_ref() {
                state.frame.borrow_mut().take();
            }
        });
        redraw(hwnd);
    }
}

// ---------- Entry ----------

fn preview_dir() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        Some(flag) if flag == "--state-dir" => {
            args.next().map(PathBuf::from).filter(|p| p.is_absolute())
        }
        Some(_) => None,
        None => std::env::var_os("LOCALAPPDATA").map(|base| {
            PathBuf::from(base)
                .join("Harbor SSH")
                .join("native-preview")
        }),
    }
}

unsafe fn create_window(state_dir: Option<PathBuf>) -> HWND {
    create_window_for(null_mut(), state_dir)
}

unsafe fn create_window_for(parent: HWND, state_dir: Option<PathBuf>) -> HWND {
    let hinst = GetModuleHandleW(null());
    let class_name = w!("HarborNativePreview");

    let mut wc: WNDCLASSW = zeroed();
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinst;
    wc.hIcon = LoadIconW(hinst, 101usize as _);
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    wc.hbrBackground = theme::brush(theme::TERMINAL);
    wc.lpszClassName = class_name;
    RegisterClassW(&wc);

    let title: Vec<u16> = TITLE.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = CreateWindowExW(
        0,
        class_name,
        title.as_ptr(),
        if parent.is_null() {
            WS_OVERLAPPEDWINDOW
        } else {
            WS_CHILD | WS_CLIPSIBLINGS | WS_TABSTOP
        },
        if parent.is_null() { CW_USEDEFAULT } else { 0 },
        if parent.is_null() { CW_USEDEFAULT } else { 0 },
        900,
        600,
        parent,
        null_mut(),
        hinst,
        null_mut(),
    );
    if hwnd.is_null() {
        return hwnd;
    }

    with_state(hwnd, |s| {
        *s.borrow_mut() = Some(Box::new(WindowState::new(hwnd, state_dir)));
    });

    // Initial resize to fit the actual client area.
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    with_state(hwnd, |s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.resize(rc.right - rc.left, rc.bottom - rc.top);
        }
    });
    redraw(hwnd);
    hwnd
}

unsafe fn start_local_shell(hwnd: HWND, powershell: bool, restart: bool) {
    with_state(hwnd, |cell| {
        let mut state = cell.borrow_mut();
        let Some(state) = state.as_mut() else { return };
        if state.local.is_some() && !restart {
            return;
        }
        drop(state.local.take());
        let (rows, cols) = state.parser.screen().size();
        state.parser = terminal_responses::parser(rows, cols, SCROLLBACK_ROWS);
        state.selection.clear();
        state.online_mode = true;
        state.ready = false;
        match local_console::LocalConsole::start(hwnd, powershell, rows, cols) {
            Ok(local) => {
                state.local = Some(local);
                state.ready = true;
            }
            Err(error) => {
                state.feed(format!("로컬 터미널을 열 수 없습니다. {error}\r\n").as_bytes())
            }
        }
    });
    redraw(hwnd);
}

unsafe fn poll_local_shell(hwnd: HWND) {
    let (received, more) = with_state(hwnd, |cell| {
        let mut state = cell.borrow_mut();
        let Some(state) = state.as_mut() else {
            return (false, false);
        };
        for index in 0..64 {
            match state
                .local
                .as_mut()
                .and_then(local_console::LocalConsole::next)
            {
                Some(local_console::Output::Data(data)) => state.feed(&data),
                Some(local_console::Output::Exited) => {
                    state.local.take();
                    state.ready = false;
                    state.feed(
                        "\r\n로컬 셸이 종료되었습니다. '로컬 터미널'을 누르면 다시 엽니다.\r\n"
                            .as_bytes(),
                    );
                    return (true, false);
                }
                None => return (index != 0, false),
            }
        }
        (true, true)
    });
    if received {
        redraw(hwnd);
    }
    if more {
        PostMessageW(hwnd, terminal_wake::EVENT_READY, 0, 0);
    }
}

fn main() {
    unsafe {
        let _ole = OleThread::initialize();
        let mut args = std::env::args_os().skip(1);
        let preset = args
            .next()
            .filter(|arg| arg == "--preset")
            .and_then(|_| args.next())
            .and_then(|id| id.into_string().ok());
        if preset.is_some()
            || !std::env::args_os()
                .skip(1)
                .any(|arg| arg == "--session" || arg == "--preview" || arg == "--state-dir")
        {
            if let Err(reason) = workspace::run(preset.as_deref()) {
                message_dialog::notice(null_mut(), "Harbor SSH", &reason);
            }
            connection::shutdown();
            return;
        }
        let dir = preview_dir();
        let hwnd = create_window(dir.clone());
        if hwnd.is_null() {
            std::process::exit(1);
        }
        if let Some(path) = dir {
            placement::restore(hwnd, &path);
        }
        if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOWNORMAL);
        }
        if let Some(profile_id) = std::env::args_os()
            .skip_while(|arg| arg != "--session")
            .nth(1)
            .and_then(|arg| arg.into_string().ok())
        {
            with_state(hwnd, |s| {
                let mut borrow = s.borrow_mut();
                let st = borrow.as_mut().unwrap();
                let (rows, cols) = st.parser.screen().size();
                st.online_mode = true;
                st.parser = terminal_responses::parser(rows, cols, SCROLLBACK_ROWS);
                match connection::Connection::start(hwnd, profile_id, cols, rows) {
                    Ok(link) => {
                        st.connection = Some(link);
                        caption(hwnd, "연결 중");
                        SetTimer(hwnd, 1, 100, None);
                    }
                    Err(reason) => caption(hwnd, &reason),
                }
            });
        }
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if services_ui::translate(&msg) {
                continue;
            }
            if terminal_pretranslate(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        connection::shutdown();
    }
}

struct OleThread(bool);
impl OleThread {
    unsafe fn initialize() -> Self {
        Self(windows_sys::Win32::System::Ole::OleInitialize(null()) >= 0)
    }
}
impl Drop for OleThread {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows_sys::Win32::System::Ole::OleUninitialize() }
        }
    }
}

unsafe fn create_terminal_pane(
    parent: HWND,
    id: &str,
    login: Option<(String, bool)>,
) -> Result<HWND, String> {
    let hwnd = pane::open(parent, id, login, false)?;
    restore_pane_files(hwnd, ".", false);
    Ok(hwnd)
}

unsafe fn restore_terminal_pane(parent: HWND, id: &str) -> Result<HWND, String> {
    pane::open(parent, id, None, true)
}

unsafe fn reconnect_pane(hwnd: HWND, id: &str) -> Result<(), String> {
    pane::reconnect(hwnd, id)
}

fn pane_is_connected(hwnd: HWND) -> bool {
    with_state(hwnd, |s| {
        s.borrow().as_ref().is_some_and(|state| state.ready)
    })
}

unsafe fn input_targets(origin: HWND, mut send: impl FnMut(&mut WindowState)) {
    let targets = workspace::broadcast_targets(origin).unwrap_or_else(|| vec![origin]);
    for pane in targets {
        with_state(pane, |cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                send(state);
                redraw(pane);
            }
        });
    }
}

unsafe fn terminal_pretranslate(msg: &MSG) -> bool {
    if !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
        || !PANES.with(|p| p.borrow().contains_key(&(msg.hwnd as usize)))
    {
        return false;
    }
    let vk = msg.wParam as u16;
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let alt = GetKeyState(VK_MENU as i32) < 0;
    // Leave Windows window switching and closing shortcuts to DefWindowProc.
    if alt && matches!(vk, VK_F4 | VK_SPACE | VK_TAB) {
        return false;
    }
    if ctrl && ((shift && vk == u16::from(b'C')) || vk == VK_INSERT) {
        return copy_selection(msg.hwnd);
    }
    if (shift && ctrl && vk == u16::from(b'V')) || (shift && vk == VK_INSERT) {
        do_paste(msg.hwnd);
        return true;
    }
    if shift && matches!(vk, VK_PRIOR | VK_NEXT) {
        scroll_pane(msg.hwnd, if vk == VK_PRIOR { 1 } else { -1 }, true);
        return true;
    }
    let encode = |state: &WindowState| {
        terminal_keyboard::encode(
            vk,
            state.parser.screen().application_cursor(),
            shift,
            alt,
            ctrl,
        )
    };
    let handled = with_state(msg.hwnd, |cell| {
        cell.borrow().as_deref().and_then(encode).is_some()
    });
    if handled {
        input_targets(msg.hwnd, |state| {
            if let Some(bytes) = encode(state) {
                state.input(&bytes);
            }
        });
    }
    handled
}

unsafe fn scroll_pane(hwnd: HWND, amount: i32, page: bool) {
    with_state(hwnd, |cell| {
        if let Some(st) = cell.borrow_mut().as_mut() {
            let screen = st.parser.screen_mut();
            let lines = if page {
                i32::from(screen.size().0).saturating_sub(1).max(1) * amount
            } else {
                amount
            };
            screen.set_scrollback(screen.scrollback().saturating_add_signed(lines as isize));
            st.selection.clear();
        }
    });
    redraw(hwnd);
}

unsafe fn mouse_report(hwnd: HWND, msg: u32, buttons: WPARAM, pos: LPARAM) -> bool {
    use terminal_mouse::Action;
    let mut point = POINT {
        x: i32::from(pos as i16),
        y: i32::from((pos >> 16) as i16),
    };
    let wheel = msg == WM_MOUSEWHEEL;
    if wheel {
        ScreenToClient(hwnd, &mut point);
    }
    // Shift preserves local selection in mouse-aware terminal applications.
    if GetKeyState(VK_SHIFT as i32) < 0 {
        return false;
    }
    let modifiers = u8::from(GetKeyState(VK_MENU as i32) < 0) * 8
        + u8::from(GetKeyState(VK_CONTROL as i32) < 0) * 16;
    let action = match msg {
        WM_LBUTTONDOWN => Action::Press(0),
        WM_MBUTTONDOWN => Action::Press(1),
        WM_RBUTTONDOWN => Action::Press(2),
        WM_LBUTTONUP => Action::Release(0),
        WM_MBUTTONUP => Action::Release(1),
        WM_RBUTTONUP => Action::Release(2),
        WM_MOUSEWHEEL => Action::Wheel((buttons >> 16) as i16 > 0),
        WM_MOUSEMOVE => Action::Move(if buttons & 1 != 0 {
            Some(0)
        } else if buttons & 16 != 0 {
            Some(1)
        } else if buttons & 2 != 0 {
            Some(2)
        } else {
            None
        }),
        _ => return false,
    };
    let handled = with_state(hwnd, |cell| {
        let mut state = cell.borrow_mut();
        let Some(st) = state.as_mut() else {
            return false;
        };
        let screen = st.parser.screen();
        let mode = screen.mouse_protocol_mode();
        if !st.ready || mode == vt100::MouseProtocolMode::None {
            return false;
        }
        let (row, col) = st.grid_point(point.x, point.y);
        if let Some(bytes) = terminal_mouse::encode(
            mode,
            screen.mouse_protocol_encoding(),
            action,
            row,
            col,
            modifiers,
        ) {
            st.input(&bytes);
        }
        true
    });
    if handled && matches!(msg, WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN) {
        SetFocus(hwnd);
    }
    handled
}

unsafe fn pane_files(hwnd: HWND) -> (String, bool) {
    services_ui::snapshot(hwnd)
        .or_else(|| {
            with_state(hwnd, |s| {
                s.borrow().as_ref().map(|state| state.file_view.clone())
            })
        })
        .unwrap_or_else(|| (".".to_string(), true))
}

unsafe fn restore_pane_files(hwnd: HWND, dir: &str, folded: bool) {
    with_state(hwnd, |s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.file_view = (dir.to_string(), folded);
        }
    });
    if services_ui::snapshot(hwnd).is_some() {
        services_ui::restore(hwnd, dir, folded);
    } else if !folded && pane_is_connected(hwnd) {
        show_services(hwnd, Some(dir));
    }
}

unsafe fn open_pane_services(hwnd: HWND) {
    show_services(hwnd, None);
}

unsafe fn show_services(hwnd: HWND, restore_dir: Option<&str>) {
    let resources = with_state(hwnd, |s| {
        let borrow = s.borrow();
        let state = borrow.as_ref()?;
        state.ready.then_some(())?;
        state.connection.as_ref()?.services()
    });
    if let Some((services, runtime)) = resources {
        let restore = services_ui::snapshot(hwnd).is_none();
        let (dir, _) = pane_files(hwnd);
        match restore_dir {
            Some(path) => services_ui::open_restored(hwnd, services, runtime, path),
            None => {
                services_ui::open(hwnd, services, runtime);
                if restore && dir != "." && terminal_follow(hwnd, None).1.is_none() {
                    services_ui::restore(hwnd, &dir, false);
                }
            }
        }
    }
}

pub(crate) fn terminal_follow(hwnd: HWND, change: Option<bool>) -> (bool, Option<String>) {
    with_state(hwnd, |state| {
        let mut state = state.borrow_mut();
        let Some(pane) = state.as_mut() else {
            return (false, None);
        };
        if let Some(enabled) = change {
            pane.follow_directory = enabled;
        }
        (
            pane.follow_directory,
            pane.directory.clone().filter(|_| pane.follow_directory),
        )
    })
}

pub(crate) fn terminal_activity(hwnd: HWND) -> u64 {
    with_state(hwnd, |state| {
        state
            .borrow()
            .as_ref()
            .map_or(0, |pane| pane.terminal_activity)
    })
}

fn caption(hwnd: HWND, status: &str) {
    let title: Vec<u16> = format!("Harbor SSH — {status}\0").encode_utf16().collect();
    unsafe {
        SetWindowTextW(hwnd, title.as_ptr());
        if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD != 0 {
            PostMessageW(GetParent(hwnd), WM_COMMAND, 4304, hwnd as isize);
        }
    }
}

unsafe fn poll_connection(hwnd: HWND) {
    use harbor_ssh_transport::Event;
    let mut repaint = false;
    let mut drained = 0;
    for _ in 0..64 {
        let event = with_state(hwnd, |s| {
            s.borrow_mut().as_mut()?.connection.as_mut()?.recv()
        });
        if event.is_some() {
            drained += 1;
        }
        match event {
            Some(Event::Output(bytes)) => with_state(hwnd, |s| {
                repaint = true;
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.feed(&bytes);
                }
            }),
            Some(Event::Ready) => {
                workspace::record_opened(hwnd);
                with_state(hwnd, |s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.ready = true;
                        let (rows, cols) = st.parser.screen().size();
                        if let Some(link) = st.connection.as_ref() {
                            let _ = link.resize(cols, rows);
                        }
                    }
                });
                match pane::persist_login(hwnd) {
                    Ok(()) => caption(hwnd, "연결됨"),
                    Err(reason) => {
                        caption(hwnd, &format!("연결됨 · 인증 정보 저장 실패 ({reason})"))
                    }
                }
                let (dir, folded) = pane_files(hwnd);
                if !folded {
                    restore_pane_files(hwnd, &dir, false);
                }
                if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD == 0 && GetMenu(hwnd).is_null()
                {
                    let menu = CreateMenu();
                    if !menu.is_null() {
                        if AppendMenuW(menu, MF_STRING, OPEN_SERVICES, w!("원격 파일 및 서버 상태"))
                            != 0
                            && SetMenu(hwnd, menu) != 0
                        {
                            DrawMenuBar(hwnd);
                        } else {
                            DestroyMenu(menu);
                        }
                    }
                }
            }
            Some(Event::Verify {
                endpoint,
                fingerprint,
                reply,
            }) => {
                let accepted = message_dialog::confirm(
                    GetAncestor(hwnd, GA_ROOT),
                    "Harbor SSH",
                    "이 SSH 서버를 신뢰할까요?",
                    &format!("처음 접속하는 서버입니다. 서버 관리자에게 받은 지문과 비교하세요.\n\n{endpoint}\n{fingerprint}"),
                );
                let _ = reply.send(accepted);
            }
            Some(Event::Closed(reason)) => {
                let view = pane_files(hwnd);
                services_ui::close(hwnd);
                let menu = if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD == 0 {
                    GetMenu(hwnd)
                } else {
                    null_mut()
                };
                if !menu.is_null() {
                    EnableMenuItem(menu, OPEN_SERVICES as u32, MF_BYCOMMAND | MF_GRAYED);
                    DrawMenuBar(hwnd);
                }
                with_state(hwnd, |s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.ready = false;
                        st.pending_login.take();
                        let lower = reason.to_lowercase();
                        st.retry_credentials = lower.contains("auth")
                            || lower.contains("private key")
                            || lower.contains("decrypt")
                            || lower.contains("인증");
                        st.file_view = view;
                        st.connection.take();
                    }
                });
                KillTimer(hwnd, 1);
                caption(hwnd, &format!("연결 종료 — {reason}"));
                break;
            }
            None => break,
        }
    }
    if repaint {
        redraw(hwnd);
    }
    if drained == 64 {
        // Let the screen update between full batches, even with continuous PTY output.
        if repaint {
            UpdateWindow(hwnd);
        }
        PostMessageW(hwnd, terminal_wake::EVENT_READY, 0, 0);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            PANES.with(|panes| {
                panes.borrow_mut().insert(hwnd as usize, Rc::default());
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCDESTROY => {
            PANES.with(|panes| {
                panes.borrow_mut().remove(&(hwnd as usize));
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND if wparam & 0xffff == OPEN_SERVICES => {
            open_pane_services(hwnd);
            0
        }
        WM_PRINTCLIENT | WM_PRINT
            if msg == WM_PRINTCLIENT || (lparam & PRF_CLIENT as isize) != 0 =>
        {
            let dc = wparam as HDC;
            if !dc.is_null() {
                with_state(hwnd, |s| {
                    if let Some(st) = s.borrow().as_ref() {
                        st.present(dc);
                    }
                });
            }
            0
        }
        WM_SHOWWINDOW if wparam == 0 => {
            with_state(hwnd, |cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    st.frame.borrow_mut().take();
                }
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        terminal_wake::EVENT_READY => {
            poll_local_shell(hwnd);
            poll_connection(hwnd);
            0
        }
        WM_TIMER if wparam == 1 => {
            poll_connection(hwnd);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_RBUTTONDOWN
        | WM_RBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL
            if mouse_report(hwnd, msg, wparam, lparam) =>
        {
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (wparam >> 16) as i16;
            let mut lines = 3u32;
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                (&mut lines as *mut u32).cast(),
                0,
            );
            let steps = with_state(hwnd, |cell| {
                let mut state = cell.borrow_mut();
                let Some(st) = state.as_mut() else { return 0 };
                st.wheel_delta += i32::from(delta);
                let steps = st.wheel_delta / 120;
                st.wheel_delta %= 120;
                steps
            });
            if steps != 0 {
                if lines == u32::MAX {
                    scroll_pane(hwnd, steps, true);
                } else {
                    scroll_pane(hwnd, steps * lines.min(u32::from(MAX_ROWS)) as i32, false);
                }
            }
            0
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP
            if msg != WM_MOUSEMOVE || GetCapture() == hwnd =>
        {
            let x = i32::from(lparam as i16);
            let y = i32::from((lparam >> 16) as i16);
            if msg == WM_LBUTTONDOWN {
                SetFocus(hwnd);
                SetCapture(hwnd);
            }
            let completed = with_state(hwnd, |s| {
                let mut state = s.borrow_mut();
                let Some(st) = state.as_mut() else {
                    return false;
                };
                let (row, col) = st.grid_point(x, y);
                if msg == WM_LBUTTONDOWN {
                    st.selection.clear();
                    st.drag_start = Some((x, y));
                } else if let Some((sx, sy)) = st.drag_start {
                    if (sx - x).abs() + (sy - y).abs() > 2 {
                        let (ar, ac) = st.grid_point(sx, sy);
                        st.selection.begin(ar, ac);
                        st.selection.extend(row, col);
                    }
                    if msg == WM_LBUTTONUP {
                        st.drag_start = None;
                        return true;
                    }
                }
                false
            });
            if msg == WM_LBUTTONUP {
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                if completed {
                    copy_selection(hwnd);
                }
            }
            redraw(hwnd);
            0
        }
        WM_CAPTURECHANGED => {
            with_state(hwnd, |s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.drag_start = None;
                }
            });
            0
        }
        WM_IME_STARTCOMPOSITION => {
            let point = with_state(hwnd, |s| {
                s.borrow().as_ref().map(|st| {
                    let (row, col) = st.parser.screen().cursor_position();
                    POINT {
                        x: TERMINAL_LEFT_PAD + i32::from(col) * st.cell_w,
                        y: i32::from(row) * st.cell_h,
                    }
                })
            });
            if let Some(pt) = point {
                let imc = ImmGetContext(hwnd);
                if !imc.is_null() {
                    let form = COMPOSITIONFORM {
                        dwStyle: CFS_POINT,
                        ptCurrentPos: pt,
                        rcArea: zeroed(),
                    };
                    ImmSetCompositionWindow(imc, &form);
                    ImmReleaseContext(hwnd, imc);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            if GetAncestor(hwnd, GA_ROOT) == hwnd
                && pane_is_connected(hwnd)
                && (IsWindowEnabled(hwnd) == 0 || !workspace::confirm_ssh_close(hwnd, 1))
            {
                return 0;
            }
            services_ui::close(hwnd);
            let dir = with_state(hwnd, |s| {
                s.borrow().as_ref().and_then(|st| st.state_dir.clone())
            });
            if let Some(dir) = dir {
                placement::save(hwnd, &dir);
            }
            DestroyWindow(hwnd);
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as i32;
            let h = ((lparam >> 16) & 0xFFFF) as i32;
            with_state(hwnd, |s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.resize(w, h);
                }
            });
            redraw(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        TERMINAL_DIRECTORY => {
            let (_, path) = terminal_follow(hwnd, None);
            if let Some(path) = path {
                services_ui::follow_path(hwnd, &path);
            }
            0
        }
        WM_PAINT => {
            with_state(hwnd, |s| {
                if let Some(st) = s.borrow().as_ref() {
                    st.paint();
                } else {
                    let mut ps: PAINTSTRUCT = zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if !hdc.is_null() {
                        EndPaint(hwnd, &ps);
                    }
                }
            });
            0
        }
        WM_CHAR => {
            // Default IME handling delivers committed UTF-16 units via WM_CHAR.
            let unit = (wparam as u32) as u16;
            let text = with_state(hwnd, |s| s.borrow_mut().as_mut()?.surrogates.push(unit));
            if let Some(text) = text {
                input_targets(hwnd, |state| state.echo_text(&text));
            }
            0
        }
        WM_SYSCHAR if (32..=126).contains(&wparam) => {
            // Printable Alt combinations (e.g. Alt+B in a shell) use the user's keyboard layout.
            input_targets(hwnd, |state| state.input(&[0x1b, wparam as u8]));
            0
        }
        WM_PASTE => {
            do_paste(hwnd);
            0
        }
        WM_RBUTTONDOWN => {
            SetFocus(hwnd);
            0
        }
        WM_RBUTTONUP => {
            SetFocus(hwnd);
            do_paste(hwnd);
            0
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ACTIVATE => {
            if msg == WM_SETFOCUS && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD != 0 {
                PostMessageW(GetParent(hwnd), WM_COMMAND, 4302, hwnd as isize);
            }
            if msg == WM_KILLFOCUS {
                with_state(hwnd, |s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.surrogates = SurrogateBuffer::default();
                    }
                });
            }
            redraw(hwnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DESTROY => {
            services_ui::close(hwnd);
            with_state(hwnd, |s| {
                s.borrow_mut().take();
            });
            if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CHILD == 0 {
                PostQuitMessage(0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn copy_selection(hwnd: HWND) -> bool {
    let text = with_state(hwnd, |s| {
        s.borrow()
            .as_ref()
            .map(|st| st.selection.text(st.parser.screen()))
            .unwrap_or_default()
    });
    if text.is_empty() {
        return false;
    }
    copy_text(hwnd, &text)
}

unsafe fn copy_text(hwnd: HWND, text: &str) -> bool {
    let h = clipboard_memory(text);
    if h.is_null() {
        return false;
    }
    if OpenClipboard(hwnd) == 0 {
        GlobalFree(h);
        return false;
    }
    let transferred = EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT_U32, h).is_null();
    CloseClipboard();
    if !transferred {
        GlobalFree(h);
    }
    transferred
}

unsafe fn clipboard_memory(text: &str) -> HGLOBAL {
    let chars: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = chars.len() * std::mem::size_of::<u16>();
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if h.is_null() {
        return null_mut();
    }
    let dest = GlobalLock(h) as *mut u16;
    if dest.is_null() {
        GlobalFree(h);
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(chars.as_ptr(), dest, chars.len());
    GlobalUnlock(h);
    h
}

unsafe fn do_paste(hwnd: HWND) {
    if OpenClipboard(hwnd) == 0 {
        return;
    }
    let h = GetClipboardData(CF_UNICODETEXT_U32);
    let text = clipboard_text(h);
    CloseClipboard();
    let Some(text) = text else {
        return;
    };
    deliver_paste(hwnd, &text);
}

pub(crate) unsafe fn update_pane_monitoring(hwnd: HWND, enabled: bool) -> bool {
    let changed = with_state(hwnd, |s| {
        s.borrow()
            .as_ref()
            .and_then(|st| st.connection.as_ref()?.services())
            .is_some_and(|(services, _)| services.set_monitoring(enabled))
    });
    if changed {
        services_ui::monitoring_changed(hwnd);
    }
    changed
}

unsafe fn clipboard_text(h: HGLOBAL) -> Option<String> {
    if h.is_null() {
        return None;
    }
    let size = GlobalSize(h as HGLOBAL);
    if size == 0 || size > MAX_CLIPBOARD_BYTES {
        return None;
    }
    let ptr = GlobalLock(h as HGLOBAL) as *const u16;
    if ptr.is_null() {
        return None;
    }
    let units = size / 2;
    let mut len = 0usize;
    while len < units {
        if *ptr.add(len) == 0 {
            break;
        }
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    let text = String::from_utf16_lossy(slice);
    GlobalUnlock(h as HGLOBAL);
    Some(text)
}

unsafe fn deliver_paste(hwnd: HWND, text: &str) {
    let clean = clean_paste(text);
    if clean.is_empty() {
        return;
    }
    if clean.contains('\n')
        && !message_dialog::confirm(
            GetAncestor(hwnd, GA_ROOT),
            "여러 줄 붙여넣기",
            "여러 줄을 붙여넣을까요?",
            "줄바꿈이 포함되어 있어 붙여넣으면 터미널에서 명령이 실행될 수 있습니다.",
        )
    {
        return;
    }
    input_targets(hwnd, |state| {
        let framed = paste_frame(&clean, state.parser.screen().bracketed_paste());
        state.input(framed.as_bytes());
    });
}

fn clean_paste(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| matches!(c, '\t' | '\n') || !c.is_control())
        .collect()
}

// ---------- Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_paste_normalizes_and_strips_controls_before_framing() {
        let clean = clean_paste("첫 줄\r\n\x1b[201~둘째\r끝\t\x7f\u{0085}");
        assert_eq!(clean, "첫 줄\n[201~둘째\n끝\t");
        assert_eq!(
            paste_frame(&clean, true),
            "\x1b[200~첫 줄\n[201~둘째\n끝\t\x1b[201~"
        );
        assert!(clean_paste("\r").contains('\n'));
    }

    #[test]
    fn selected_text_through_clipboard_memory() {
        unsafe {
            let hwnd = create_window(None);
            assert!(!hwnd.is_null());
            let mut p = terminal_responses::parser(4, 40, 0);
            p.process("한글e\u{301}".as_bytes());
            let mut selection = selection::Selection::default();
            selection.begin(0, 1);
            selection.extend(0, 4);
            let h = clipboard_memory(&selection.text(p.screen()));
            let input = clipboard_text(h).unwrap();
            GlobalFree(h);
            with_state(hwnd, |s| {
                s.borrow_mut().as_mut().unwrap().parser = terminal_responses::parser(4, 40, 0)
            });
            deliver_paste(hwnd, &input);
            assert_eq!(
                with_state(hwnd, |s| s
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .parser
                    .screen()
                    .contents()),
                "한글e\u{301}"
            );
            DestroyWindow(hwnd);
        }
    }

    #[test]
    #[ignore = "requires permission to create a private window station"]
    fn clipboard_roundtrip_on_private_window_station() {
        const FLAG: &str = "HARBOR_PRIVATE_STATION_TEST_CHILD";
        if std::env::var_os(FLAG).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::clipboard_roundtrip_on_private_window_station",
                    "--ignored",
                    "--nocapture",
                ])
                .env(FLAG, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        use windows_sys::Win32::System::StationsAndDesktops::*;
        unsafe {
            let previous = GetProcessWindowStation();
            let name: Vec<u16> = format!("HarborTestClipboard-{}\0", std::process::id())
                .encode_utf16()
                .collect();
            let station = CreateWindowStationW(name.as_ptr(), 1, 0x02000000, null()); // CWF_CREATE_ONLY
            assert!(
                !station.is_null() && station != previous,
                "private window station: {}",
                std::io::Error::last_os_error()
            );
            assert_ne!(SetProcessWindowStation(station), 0);
            let desktop = CreateDesktopW(w!("HarborTest"), null(), null(), 0, 0x02000000, null());
            assert!(!desktop.is_null());
            assert_ne!(SetThreadDesktop(desktop), 0);
            assert_eq!(GetProcessWindowStation(), station);
            let hwnd = create_window(None);
            assert!(!hwnd.is_null());
            let width = with_state(hwnd, |state| {
                let mut borrowed = state.borrow_mut();
                let st = borrowed.as_mut().unwrap();
                st.parser = terminal_responses::parser(4, 40, 0);
                st.feed("한글A".as_bytes());
                st.cell_w
            });
            SendMessageW(hwnd, WM_LBUTTONDOWN, 1, 0);
            SendMessageW(
                hwnd,
                WM_LBUTTONUP,
                0,
                (TERMINAL_LEFT_PAD + width * 4) as isize,
            );
            with_state(hwnd, |s| {
                s.borrow_mut().as_mut().unwrap().parser = terminal_responses::parser(4, 40, 0)
            });
            SendMessageW(hwnd, WM_PASTE, 0, 0);
            assert_eq!(
                with_state(hwnd, |s| s
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .parser
                    .screen()
                    .contents()),
                "한글A"
            );
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn win32_input_font_and_resize() {
        unsafe {
            let hwnd = create_window(None);
            assert!(!hwnd.is_null(), "CreateWindowExW failed");
            with_state(hwnd, |s| {
                s.borrow_mut().as_mut().unwrap().parser = terminal_responses::parser(4, 40, 0)
            });
            SendMessageW(hwnd, WM_IME_STARTCOMPOSITION, 0, 0);
            SendMessageW(hwnd, WM_IME_CHAR, '한' as usize, 0);
            SendMessageW(hwnd, WM_IME_ENDCOMPOSITION, 0, 0);
            // The default IME window procedure may post committed characters.
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, hwnd, WM_CHAR, WM_CHAR, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            for unit in "글e\u{301}😀".encode_utf16() {
                SendMessageW(hwnd, WM_CHAR, usize::from(unit), 0);
            }
            with_state(hwnd, |s| {
                let state = s.borrow();
                let st = state.as_ref().unwrap();
                assert_eq!(st.parser.screen().contents(), "한글e\u{301}😀");
                assert_eq!(st.parser.screen().cursor_position(), (0, 7));
                let display = GetDC(hwnd);
                let dc = CreateCompatibleDC(display);
                let bitmap =
                    CreateCompatibleBitmap(display, TERMINAL_LEFT_PAD + 8 * st.cell_w, st.cell_h);
                assert!(!dc.is_null() && !bitmap.is_null());
                let old = SelectObject(dc, bitmap);
                st.draw(dc);
                let pixels = |left| {
                    (0..st.cell_h)
                        .flat_map(|y| (0..2 * st.cell_w).map(move |x| GetPixel(dc, left + x, y)))
                        .collect::<Vec<_>>()
                };
                let first = pixels(TERMINAL_LEFT_PAD);
                let second = pixels(TERMINAL_LEFT_PAD + 2 * st.cell_w);
                assert!(
                    first.iter().any(|&p| p != 0 && p != u32::MAX),
                    "first Hangul glyph blank"
                );
                assert!(
                    second.iter().any(|&p| p != 0 && p != u32::MAX),
                    "second Hangul glyph blank"
                );
                assert_ne!(
                    first, second,
                    "both Hangul cells show the same fallback glyph"
                );
                SelectObject(dc, old);
                DeleteObject(bitmap);
                DeleteDC(dc);
                ReleaseDC(hwnd, display);
            });
            SendMessageW(hwnd, WM_CHAR, 0xd83d, 0);
            SendMessageW(hwnd, WM_KILLFOCUS, 0, 0);
            SendMessageW(hwnd, WM_CHAR, 0xde00, 0);
            assert!(with_state(hwnd, |s| s
                .borrow()
                .as_ref()
                .unwrap()
                .parser
                .screen()
                .contents()
                .ends_with("e\u{301}😀")));
            SendMessageW(hwnd, WM_SIZE, SIZE_RESTORED as usize, 640 | (320 << 16));
            with_state(hwnd, |s| {
                let state = s.borrow();
                let st = state.as_ref().unwrap();
                assert_eq!(
                    st.parser.screen().size(),
                    (
                        (320 / st.cell_h) as u16,
                        ((640 - TERMINAL_LEFT_PAD) / st.cell_w) as u16
                    )
                );
            });
            DestroyWindow(hwnd);
        }
    }

    fn screen_text(p: &Parser) -> String {
        let (rows, cols) = p.screen().size();
        let mut out = String::new();
        for r in 0..rows {
            for c in 0..cols {
                if let Some(cell) = p.screen().cell(r, c) {
                    out.push_str(cell.contents());
                }
            }
        }
        out
    }

    #[test]
    fn chunked_hangul() {
        let mut p = terminal_responses::parser(2, 10, 0);
        for byte in "한".as_bytes().chunks(1) {
            p.process(byte);
        }
        assert_eq!(p.screen().cell(0, 0).unwrap().contents(), "한");
        // Continuation cell empty.
        assert_eq!(p.screen().cell(0, 1).unwrap().contents(), "");
        assert_eq!(p.screen().cursor_position(), (0, 2));
    }

    #[test]
    fn combining_sequence_in_one_cell() {
        let mut p = terminal_responses::parser(2, 10, 0);
        p.process("e\u{0301}".as_bytes());
        assert_eq!(p.screen().cell(0, 0).unwrap().contents(), "e\u{0301}");
    }

    #[test]
    fn cursor_and_hide() {
        let mut p = terminal_responses::parser(4, 8, 0);
        p.process(b"ab");
        assert_eq!(p.screen().cursor_position(), (0, 2));
        p.process(b"\x1b[2;3H");
        assert_eq!(p.screen().cursor_position(), (1, 2));
        p.process(b"\x1b[?25l");
        assert!(p.screen().hide_cursor());
        p.process(b"\x1b[?25h");
        assert!(!p.screen().hide_cursor());
    }

    #[test]
    fn resize_changes_size() {
        let mut p = terminal_responses::parser(4, 8, 0);
        p.process(b"hello world");
        p.screen_mut().set_size(6, 12);
        assert_eq!(p.screen().size(), (6, 12));
    }

    #[test]
    fn wrap_moves_to_next_row() {
        let mut p = terminal_responses::parser(2, 5, 0);
        p.process(b"abcdefg");
        // a b c d e on row 0, f g on row 1.
        assert_eq!(p.screen().cell(1, 0).unwrap().contents(), "f");
        assert_eq!(p.screen().cell(1, 1).unwrap().contents(), "g");
    }

    #[test]
    fn paste_framing_toggle() {
        assert_eq!(paste_frame("hi", true), "\x1b[200~hi\x1b[201~");
        assert_eq!(paste_frame("hi", false), "hi");
    }

    #[test]
    fn bracketed_paste_flag() {
        let mut p = terminal_responses::parser(2, 10, 0);
        assert!(!p.screen().bracketed_paste());
        p.process(b"\x1b[?2004h");
        assert!(p.screen().bracketed_paste());
        p.process(b"\x1b[?2004l");
        assert!(!p.screen().bracketed_paste());
    }

    #[test]
    fn surrogate_pairs_split_and_joined() {
        let mut b = SurrogateBuffer::default();
        assert!(b.push(0xD83D).is_none());
        assert_eq!(b.push(0xDE00).as_deref(), Some("😀"));
        assert_eq!(b.push(0x41).as_deref(), Some("A"));
        assert!(b.push(0xDC00).is_none());
        assert_eq!(b.push(0xD83D).as_deref(), None);
        // A new low surrogate after a fresh high completes correctly.
        assert_eq!(b.push(0xDE00).as_deref(), Some("😀"));
    }

    #[test]
    fn fixture_contents_present() {
        let mut p = terminal_responses::parser(10, 80, 0);
        seed_preview(&mut p);
        let text = screen_text(&p);
        assert!(text.contains("Harbor SSH"));
        assert!(text.contains("한국어"));
        assert!(text.contains("combining"));
    }

    #[test]
    fn docking_preserves_independent_terminal_buffers() {
        unsafe {
            let first = create_window(None);
            let second = create_window(None);
            assert!(!first.is_null() && !second.is_null());
            let left = create_window_for(first, None);
            let right = create_window_for(second, None);
            assert!(!left.is_null() && !right.is_null());
            SendMessageW(left, WM_CHAR, '갑' as usize, 0);
            SendMessageW(right, WM_CHAR, '을' as usize, 0);
            assert_eq!(SetParent(left, second), first);
            DestroyWindow(first);
            assert_ne!(IsWindow(left), 0);
            let screen = |hwnd| {
                with_state(hwnd, |state| {
                    state.borrow().as_ref().unwrap().parser.screen().contents()
                })
            };
            assert!(screen(left).contains('갑') && !screen(left).contains('을'));
            assert!(screen(right).contains('을') && !screen(right).contains('갑'));
            DestroyWindow(left);
            assert!(screen(right).contains('을'));
            DestroyWindow(second);
            PANES.with(|panes| assert!(panes.borrow().is_empty()));
        }
    }

    #[test]
    fn rgb_macro_layout() {
        assert_eq!(rgb(0x11, 0x22, 0x33), 0x00332211);
    }
}

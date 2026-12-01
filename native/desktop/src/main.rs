//! Harbor SSH — Native Preview: a tiny Win32/GDI terminal preview.
//! A saved session can be opened with --session <profile ID>.

#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::mem::zeroed;
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use vt100::Parser;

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
mod fonts;
#[cfg(test)]
mod ime_probe;
mod placement;
mod selection;
mod services_actions;
mod services_preferences;
mod services_tools;
mod services_ui;

const TITLE: &str = "Harbor SSH — Native Preview";
const ROWS: u16 = 30;
const COLS: u16 = 100;
const MAX_ROWS: u16 = 200;
const MAX_COLS: u16 = 400;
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

/// Map special non-character keys (arrows, function keys, etc.) to the VT
/// escape sequence the terminal should emit. Returns None for keys whose
/// WM_CHAR is enough (letters, digits, Enter, Tab, Backspace, Escape).
pub fn special_key_sequence(vk: u16, application_cursor: bool) -> Option<&'static [u8]> {
    match vk {
        VK_UP if application_cursor => Some(b"\x1bOA"),
        VK_DOWN if application_cursor => Some(b"\x1bOB"),
        VK_RIGHT if application_cursor => Some(b"\x1bOC"),
        VK_LEFT if application_cursor => Some(b"\x1bOD"),
        VK_HOME if application_cursor => Some(b"\x1bOH"),
        VK_END if application_cursor => Some(b"\x1bOF"),
        VK_UP => Some(b"\x1b[A"),
        VK_DOWN => Some(b"\x1b[B"),
        VK_RIGHT => Some(b"\x1b[C"),
        VK_LEFT => Some(b"\x1b[D"),
        VK_HOME => Some(b"\x1b[H"),
        VK_END => Some(b"\x1b[F"),
        VK_DELETE => Some(b"\x1b[3~"),
        VK_INSERT => Some(b"\x1b[2~"),
        VK_PRIOR => Some(b"\x1b[5~"),
        VK_NEXT => Some(b"\x1b[6~"),
        VK_F1 => Some(b"\x1bOP"),
        VK_F2 => Some(b"\x1bOQ"),
        VK_F3 => Some(b"\x1bOR"),
        VK_F4 => Some(b"\x1bOS"),
        VK_F5 => Some(b"\x1b[15~"),
        VK_F6 => Some(b"\x1b[17~"),
        VK_F7 => Some(b"\x1b[18~"),
        VK_F8 => Some(b"\x1b[19~"),
        VK_F9 => Some(b"\x1b[20~"),
        VK_F10 => Some(b"\x1b[21~"),
        VK_F11 => Some(b"\x1b[23~"),
        VK_F12 => Some(b"\x1b[24~"),
        _ => None,
    }
}

// ---------- Window state ----------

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
    online_mode: bool,
    ready: bool,
}

impl WindowState {
    fn new(hwnd: HWND, state_dir: Option<PathBuf>) -> Self {
        let mut parser = Parser::new(ROWS, COLS, 0);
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
        if !bytes.is_empty() {
            self.parser.process(bytes);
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
        if !self.online_mode {
            self.feed(bytes);
        } else if self.ready {
            if let Some(link) = self.connection.as_ref() {
                if let Err(reason) = link.send(bytes) {
                    self.ready = false;
                    link.cancel();
                    caption(self.hwnd, &reason);
                }
            }
        }
    }

    fn resize(&mut self, w: i32, h: i32) {
        let cols = ((w / self.cell_w.max(1)) as u16).clamp(1, MAX_COLS);
        let rows = ((h / self.cell_h.max(1)) as u16).clamp(1, MAX_ROWS);
        let (cr, cc) = self.parser.screen().size();
        if cr != rows || cc != cols {
            self.selection.clear();
            self.parser.screen_mut().set_size(rows, cols);
            if self.ready {
                if let Some(link) = self.connection.as_ref() {
                    if let Err(reason) = link.resize(cols, rows) {
                        link.cancel();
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
            (x.max(0) / self.cell_w).min(i32::from(cols) - 1) as u16,
        )
    }

    fn paint(&self) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            if hdc.is_null() {
                return;
            }
            self.draw(hdc);
            EndPaint(self.hwnd, &ps);
        }
    }

    unsafe fn draw(&self, hdc: HDC) {
        let mut dirty: RECT = zeroed();
        GetClipBox(hdc, &mut dirty);
        FillRect(hdc, &dirty, GetStockObject(BLACK_BRUSH) as HBRUSH);
        let cw = self.cell_w;
        let ch = self.cell_h;
        let mut current_font = self.fonts.normal();
        let old_font = SelectObject(hdc, current_font);
        SetBkMode(hdc, TRANSPARENT as i32);

        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let (cy, cx) = screen.cursor_position();
        let cursor_visible = !screen.hide_cursor();

        for row in 0..rows {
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
                let x = (col as i32) * cw;
                let y = (row as i32) * ch;
                let mut rc = RECT {
                    left: x,
                    top: y,
                    right: x + cw * span,
                    bottom: y + ch,
                };
                let mut bg = vt_to_gdi(cell.bgcolor(), false);
                let mut fg = vt_to_gdi(cell.fgcolor(), true);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if self.selection.contains(row, col)
                    || (wide && self.selection.contains(row, col + 1))
                {
                    bg = rgb(38, 80, 126);
                    fg = rgb(255, 255, 255);
                }
                if bg != rgb(0, 0, 0) {
                    let brush = CreateSolidBrush(bg);
                    FillRect(hdc, &rc, brush);
                    DeleteObject(brush as HGDIOBJ);
                }
                if contents.is_empty() {
                    continue;
                }
                let font = self.fonts.for_cell(cell);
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
            let x = (cx as i32) * cw;
            let y = (cy as i32) * ch;
            let mut rc = RECT {
                left: x,
                top: y,
                right: x + cw,
                bottom: y + ch,
            };
            let brush = CreateSolidBrush(rgb(210, 210, 210));
            FillRect(hdc, &rc, brush);
            DeleteObject(brush as HGDIOBJ);
            if let Some(cell) = screen.cell(cy, cx) {
                let contents = cell.contents();
                if !contents.is_empty() {
                    SelectObject(hdc, self.fonts.for_cell(cell));
                    SetTextColor(hdc, rgb(0, 0, 0));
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

fn vt_to_gdi(c: vt100::Color, is_fg: bool) -> COLORREF {
    const PAL: [COLORREF; 16] = [
        rgb(0, 0, 0),
        rgb(128, 0, 0),
        rgb(0, 128, 0),
        rgb(128, 128, 0),
        rgb(0, 0, 128),
        rgb(128, 0, 128),
        rgb(0, 128, 128),
        rgb(192, 192, 192),
        rgb(128, 128, 128),
        rgb(255, 0, 0),
        rgb(0, 255, 0),
        rgb(255, 255, 0),
        rgb(0, 0, 255),
        rgb(255, 0, 255),
        rgb(0, 255, 255),
        rgb(255, 255, 255),
    ];
    match c {
        vt100::Color::Default => {
            if is_fg {
                rgb(220, 220, 220)
            } else {
                rgb(0, 0, 0)
            }
        }
        vt100::Color::Idx(i) => {
            if (i as usize) < 16 {
                PAL[i as usize]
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

thread_local! {
    static STATE: RefCell<Option<Box<WindowState>>> = const { RefCell::new(None) };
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
    let hinst = GetModuleHandleW(null());
    let class_name = w!("HarborNativePreview");

    let mut wc: WNDCLASSW = zeroed();
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = hinst;
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    wc.hbrBackground = GetStockObject(BLACK_BRUSH) as HBRUSH;
    wc.lpszClassName = class_name;
    RegisterClassW(&wc);

    let title: Vec<u16> = TITLE.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = CreateWindowExW(
        0,
        class_name,
        title.as_ptr(),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        900,
        600,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if hwnd.is_null() {
        return hwnd;
    }

    STATE.with(|s| {
        *s.borrow_mut() = Some(Box::new(WindowState::new(hwnd, state_dir)));
    });

    // Initial resize to fit the actual client area.
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    STATE.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.resize(rc.right - rc.left, rc.bottom - rc.top);
        }
    });
    InvalidateRect(hwnd, null(), 0);
    hwnd
}

fn main() {
    unsafe {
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
            STATE.with(|s| {
                let mut borrow = s.borrow_mut();
                let st = borrow.as_mut().unwrap();
                let (rows, cols) = st.parser.screen().size();
                st.online_mode = true;
                st.parser = Parser::new(rows, cols, 4000);
                match connection::Connection::start(profile_id, cols, rows) {
                    Ok(link) => {
                        st.connection = Some(link);
                        caption(hwnd, "연결 중");
                        SetTimer(hwnd, 1, 16, None);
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
            if msg.hwnd == hwnd
                && msg.message == WM_KEYDOWN
                && msg.wParam == b'C' as usize
                && GetKeyState(VK_CONTROL as i32) < 0
                && GetKeyState(VK_SHIFT as i32) < 0
                && copy_selection(hwnd)
            {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        connection::shutdown();
    }
}

fn caption(hwnd: HWND, status: &str) {
    let title: Vec<u16> = format!("Harbor SSH — {status}\0").encode_utf16().collect();
    unsafe {
        SetWindowTextW(hwnd, title.as_ptr());
    }
}

unsafe fn poll_connection(hwnd: HWND) {
    use harbor_ssh_transport::Event;
    let mut repaint = false;
    for _ in 0..64 {
        let event = STATE.with(|s| s.borrow_mut().as_mut()?.connection.as_mut()?.recv());
        match event {
            Some(Event::Output(bytes)) => STATE.with(|s| {
                repaint = true;
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.feed(&bytes);
                }
            }),
            Some(Event::Ready) => {
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.ready = true;
                        let (rows, cols) = st.parser.screen().size();
                        if let Some(link) = st.connection.as_ref() {
                            let _ = link.resize(cols, rows);
                        }
                    }
                });
                caption(hwnd, "연결됨");
                if GetMenu(hwnd).is_null() {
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
                let message:Vec<u16>=format!("처음 접속하는 서버입니다. 서버 관리자에게 받은 지문과 비교하세요.\n\n{endpoint}\n{fingerprint}\n\n이 서버를 신뢰하시겠습니까?\0").encode_utf16().collect();
                let decision = MessageBoxW(
                    hwnd,
                    message.as_ptr(),
                    w!("Harbor SSH"),
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                );
                let _ = reply.send(decision == IDYES);
            }
            Some(Event::Closed(reason)) => {
                services_ui::close(hwnd);
                let menu = GetMenu(hwnd);
                if !menu.is_null() {
                    EnableMenuItem(menu, OPEN_SERVICES as u32, MF_BYCOMMAND | MF_GRAYED);
                    DrawMenuBar(hwnd);
                }
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.ready = false;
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
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND if wparam & 0xffff == OPEN_SERVICES => {
            let resources = STATE.with(|state| {
                let borrowed = state.borrow();
                let terminal = borrowed.as_ref()?;
                terminal.ready.then_some(())?;
                terminal.connection.as_ref()?.services()
            });
            if let Some((services, runtime, profile_id)) = resources {
                match connection::store() {
                    Ok(store) => services_ui::open(hwnd, services, runtime, &profile_id, store),
                    Err(reason) => caption(hwnd, &reason),
                }
            }
            0
        }
        WM_PRINTCLIENT | WM_PRINT
            if msg == WM_PRINTCLIENT || (lparam & PRF_CLIENT as isize) != 0 =>
        {
            let dc = wparam as HDC;
            if !dc.is_null() {
                STATE.with(|s| {
                    if let Some(st) = s.borrow().as_ref() {
                        st.draw(dc);
                    }
                });
            }
            0
        }
        WM_TIMER if wparam == 1 => {
            poll_connection(hwnd);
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
            let completed = STATE.with(|s| {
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
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_CAPTURECHANGED => {
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.drag_start = None;
                }
            });
            0
        }
        WM_IME_STARTCOMPOSITION => {
            let point = STATE.with(|s| {
                s.borrow().as_ref().map(|st| {
                    let (row, col) = st.parser.screen().cursor_position();
                    POINT {
                        x: i32::from(col) * st.cell_w,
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
            services_ui::close(hwnd);
            let dir = STATE.with(|s| s.borrow().as_ref().and_then(|st| st.state_dir.clone()));
            if let Some(dir) = dir {
                placement::save(hwnd, &dir);
            }
            DestroyWindow(hwnd);
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as i32;
            let h = ((lparam >> 16) & 0xFFFF) as i32;
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.resize(w, h);
                }
            });
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_PAINT => {
            STATE.with(|s| {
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
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    if let Some(text) = st.surrogates.push(unit) {
                        st.echo_text(&text);
                    }
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let application_cursor = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .is_some_and(|st| st.parser.screen().application_cursor())
            });
            if let Some(seq) = special_key_sequence(vk, application_cursor) {
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.input(seq);
                        InvalidateRect(hwnd, null(), 0);
                    }
                });
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PASTE => {
            do_paste(hwnd);
            0
        }
        WM_RBUTTONUP => {
            do_paste(hwnd);
            0
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ACTIVATE => {
            if msg == WM_KILLFOCUS {
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.surrogates = SurrogateBuffer::default();
                    }
                });
            }
            InvalidateRect(hwnd, null(), 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DESTROY => {
            STATE.with(|s| {
                s.borrow_mut().take();
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn copy_selection(hwnd: HWND) -> bool {
    let text = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.selection.text(st.parser.screen()))
            .unwrap_or_default()
    });
    if text.is_empty() {
        return false;
    }
    let h = clipboard_memory(&text);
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
    let bracketed = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.parser.screen().bracketed_paste())
            .unwrap_or(false)
    });
    let framed = paste_frame(text, bracketed);
    STATE.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.input(framed.as_bytes());
            InvalidateRect(hwnd, null(), 0);
        }
    });
}

// ---------- Tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_text_through_clipboard_memory() {
        unsafe {
            let hwnd = create_window(None);
            assert!(!hwnd.is_null());
            let mut p = Parser::new(4, 40, 0);
            p.process("한글e\u{301}".as_bytes());
            let mut selection = selection::Selection::default();
            selection.begin(0, 1);
            selection.extend(0, 4);
            let h = clipboard_memory(&selection.text(p.screen()));
            let input = clipboard_text(h).unwrap();
            GlobalFree(h);
            STATE.with(|s| s.borrow_mut().as_mut().unwrap().parser = Parser::new(4, 40, 0));
            deliver_paste(hwnd, &input);
            assert_eq!(
                STATE.with(|s| s.borrow().as_ref().unwrap().parser.screen().contents()),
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
            let width = STATE.with(|state| {
                let mut borrowed = state.borrow_mut();
                let st = borrowed.as_mut().unwrap();
                st.parser = Parser::new(4, 40, 0);
                st.feed("한글A".as_bytes());
                st.cell_w
            });
            SendMessageW(hwnd, WM_LBUTTONDOWN, 1, 0);
            SendMessageW(hwnd, WM_LBUTTONUP, 0, (width * 4) as isize);
            STATE.with(|s| s.borrow_mut().as_mut().unwrap().parser = Parser::new(4, 40, 0));
            SendMessageW(hwnd, WM_PASTE, 0, 0);
            assert_eq!(
                STATE.with(|s| s.borrow().as_ref().unwrap().parser.screen().contents()),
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
            STATE.with(|s| s.borrow_mut().as_mut().unwrap().parser = Parser::new(4, 40, 0));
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
            STATE.with(|s| {
                let state = s.borrow();
                let st = state.as_ref().unwrap();
                assert_eq!(st.parser.screen().contents(), "한글e\u{301}😀");
                assert_eq!(st.parser.screen().cursor_position(), (0, 7));
                let display = GetDC(hwnd);
                let dc = CreateCompatibleDC(display);
                let bitmap = CreateCompatibleBitmap(display, 8 * st.cell_w, st.cell_h);
                assert!(!dc.is_null() && !bitmap.is_null());
                let old = SelectObject(dc, bitmap);
                st.draw(dc);
                let pixels = |left| {
                    (0..st.cell_h)
                        .flat_map(|y| (0..2 * st.cell_w).map(move |x| GetPixel(dc, left + x, y)))
                        .collect::<Vec<_>>()
                };
                let first = pixels(0);
                let second = pixels(2 * st.cell_w);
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
            assert!(STATE.with(|s| s
                .borrow()
                .as_ref()
                .unwrap()
                .parser
                .screen()
                .contents()
                .ends_with("e\u{301}😀")));
            SendMessageW(hwnd, WM_SIZE, SIZE_RESTORED as usize, 640 | (320 << 16));
            STATE.with(|s| {
                let state = s.borrow();
                let st = state.as_ref().unwrap();
                assert_eq!(
                    st.parser.screen().size(),
                    ((320 / st.cell_h) as u16, (640 / st.cell_w) as u16)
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
        let mut p = Parser::new(2, 10, 0);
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
        let mut p = Parser::new(2, 10, 0);
        p.process("e\u{0301}".as_bytes());
        assert_eq!(p.screen().cell(0, 0).unwrap().contents(), "e\u{0301}");
    }

    #[test]
    fn cursor_and_hide() {
        let mut p = Parser::new(4, 8, 0);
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
        let mut p = Parser::new(4, 8, 0);
        p.process(b"hello world");
        p.screen_mut().set_size(6, 12);
        assert_eq!(p.screen().size(), (6, 12));
    }

    #[test]
    fn wrap_moves_to_next_row() {
        let mut p = Parser::new(2, 5, 0);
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
        let mut p = Parser::new(2, 10, 0);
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
    fn special_keys_sequences() {
        assert_eq!(special_key_sequence(VK_UP, false), Some(b"\x1b[A" as &[u8]));
        assert_eq!(
            special_key_sequence(VK_LEFT, false),
            Some(b"\x1b[D" as &[u8])
        );
        assert_eq!(special_key_sequence(VK_F1, false), Some(b"\x1bOP" as &[u8]));
        assert!(special_key_sequence(0x41, false).is_none());
    }

    #[test]
    fn fixture_contents_present() {
        let mut p = Parser::new(10, 80, 0);
        seed_preview(&mut p);
        let text = screen_text(&p);
        assert!(text.contains("Harbor SSH"));
        assert!(text.contains("한국어"));
        assert!(text.contains("combining"));
    }

    #[test]
    fn rgb_macro_layout() {
        assert_eq!(rgb(0x11, 0x22, 0x33), 0x00332211);
    }
}

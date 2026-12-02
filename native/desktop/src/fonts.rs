// native/desktop/src/fonts.rs
use std::mem::zeroed;
use std::ptr::null;
use vt100::Cell;
use windows_sys::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateFontIndirectW, DeleteObject, GetObjectW, GetStockObject,
    DEFAULT_CHARSET, DEFAULT_GUI_FONT, FW_BOLD, FW_NORMAL, HFONT, LOGFONTW, SYSTEM_FIXED_FONT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS,
};

fn pretendard_available() -> bool {
    static LOADED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOADED.get_or_init(|| {
        let data = include_bytes!("../resources/Pretendard-Regular.otf");
        let mut faces = 0;
        // GDI copies the font and keeps it private to this process.
        let font = unsafe {
            // windows-sys declares the Win32 output parameter as a const pointer.
            AddFontMemResourceEx(
                data.as_ptr().cast(),
                data.len() as u32,
                null(),
                &raw mut faces,
            )
        };
        !font.is_null() && faces != 0
    })
}

struct MessageFont(HFONT);

impl MessageFont {
    fn load() -> Self {
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        unsafe {
            if SystemParametersInfoW(
                SPI_GETNONCLIENTMETRICS,
                metrics.cbSize,
                (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
                0,
            ) != 0
            {
                let mut font = metrics.lfMessageFont;
                if pretendard_available() {
                    font.lfFaceName.fill(0);
                    for (cell, ch) in font.lfFaceName.iter_mut().zip("Pretendard".encode_utf16()) {
                        *cell = ch;
                    }
                    font.lfCharSet = DEFAULT_CHARSET;
                }
                return Self(CreateFontIndirectW(&font));
            }
        }
        Self(std::ptr::null_mut())
    }
}

impl Drop for MessageFont {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DeleteObject(self.0) };
        }
    }
}

/// Harbor's typeface at the user's Windows menu and dialog text size.
pub fn ui_font() -> HFONT {
    thread_local! { static FONT: MessageFont = MessageFont::load(); }
    FONT.with(|font| {
        if font.0.is_null() {
            unsafe { GetStockObject(DEFAULT_GUI_FONT) }
        } else {
            font.0
        }
    })
}

impl MessageFont {
    fn emphasis(scale_percent: i32) -> Self {
        Self::scaled(scale_percent, FW_BOLD as i32)
    }

    fn scaled(scale_percent: i32, weight: i32) -> Self {
        let mut font = LOGFONTW::default();
        unsafe {
            GetObjectW(
                ui_font(),
                std::mem::size_of::<LOGFONTW>() as i32,
                (&mut font as *mut LOGFONTW).cast(),
            );
            font.lfWeight = weight;
            font.lfHeight = font.lfHeight * scale_percent / 100;
            Self(CreateFontIndirectW(&font))
        }
    }
}

pub fn preset_font(title: bool) -> HFONT {
    thread_local! {
        static NAME: MessageFont = MessageFont::emphasis(140);
        static DESCRIPTION: MessageFont = MessageFont::scaled(118, FW_NORMAL as i32);
    }
    let font = if title {
        NAME.with(|f| f.0)
    } else {
        DESCRIPTION.with(|f| f.0)
    };
    if font.is_null() {
        ui_font()
    } else {
        font
    }
}

pub fn library_font(heading: bool) -> HFONT {
    thread_local! {
        static HEADING: MessageFont = MessageFont::emphasis(205);
        static NAME: MessageFont = MessageFont::emphasis(112);
    }
    let font = if heading {
        HEADING.with(|f| f.0)
    } else {
        NAME.with(|f| f.0)
    };
    if font.is_null() {
        ui_font()
    } else {
        font
    }
}
pub struct Fonts {
    // index bit0 = bold, bit1 = italic, bit2 = underline
    handles: [HFONT; 8],
    owned: [bool; 8],
}

impl Fonts {
    pub fn new() -> Self {
        let mut handles = [std::ptr::null_mut(); 8];
        let mut owned = [false; 8];
        for i in 0..8 {
            let bold = i & 1 != 0;
            let italic = i & 2 != 0;
            let underline = i & 4 != 0;
            let mut lf: LOGFONTW = unsafe { zeroed() };
            lf.lfHeight = -16;
            lf.lfWeight = if bold { FW_BOLD } else { FW_NORMAL } as i32;
            lf.lfItalic = italic as u8;
            lf.lfUnderline = underline as u8;
            lf.lfCharSet = DEFAULT_CHARSET;
            for (dest, ch) in lf.lfFaceName.iter_mut().zip("Consolas".encode_utf16()) {
                *dest = ch;
            }
            let h = unsafe { CreateFontIndirectW(&lf) };
            if !h.is_null() {
                handles[i] = h;
                owned[i] = true;
            } else {
                // fall back to stock font; never delete stock handles
                handles[i] = unsafe { GetStockObject(SYSTEM_FIXED_FONT) as HFONT };
                owned[i] = false;
            }
        }
        Fonts { handles, owned }
    }

    #[inline]
    pub fn normal(&self) -> HFONT {
        self.handles[0]
    }

    #[inline]
    pub fn for_cell(&self, cell: &Cell, bold: bool) -> HFONT {
        let idx =
            (bold as usize) | ((cell.italic() as usize) << 1) | ((cell.underline() as usize) << 2);
        self.handles[idx]
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for i in 0..8 {
            if self.owned[i] {
                unsafe {
                    DeleteObject(self.handles[i] as _);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_font_uses_embedded_pretendard_with_hangul() {
        use windows_sys::Win32::Graphics::Gdi::*;

        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            assert!(!dc.is_null());
            let previous = SelectObject(dc, ui_font());
            let mut name = [0u16; 32];
            let used = GetTextFaceW(dc, name.len() as i32, name.as_mut_ptr());
            let mut glyph = 0;
            let count = GetGlyphIndicesW(
                dc,
                ['한' as u16].as_ptr(),
                1,
                &mut glyph,
                GGI_MARK_NONEXISTING_GLYPHS,
            );
            SelectObject(dc, previous);
            DeleteDC(dc);
            assert!(used > 0);
            let len = name.iter().position(|&u| u == 0).unwrap_or(name.len());
            assert_eq!(String::from_utf16_lossy(&name[..len]), "Pretendard");
            assert_eq!(count, 1);
            assert_ne!(glyph, 0xffff);
        }
    }
    #[test]
    fn ansi_style_uses_matching_gdi_font() {
        let fonts = Fonts::new();
        let mut parser = vt100::Parser::new(1, 10, 0);
        parser.process(b"a\x1b[1;3;4mb");
        for (column, weight, italic, underline) in [(0, FW_NORMAL, 0, 0), (1, FW_BOLD, 1, 1)] {
            let cell = parser.screen().cell(0, column).unwrap();
            let font = fonts.for_cell(cell, cell.bold());
            let mut lf: LOGFONTW = unsafe { zeroed() };
            let size = std::mem::size_of::<LOGFONTW>() as i32;
            assert_eq!(
                unsafe {
                    windows_sys::Win32::Graphics::Gdi::GetObjectW(
                        font,
                        size,
                        (&mut lf as *mut LOGFONTW).cast(),
                    )
                },
                size
            );
            assert_eq!(
                (lf.lfWeight, lf.lfItalic, lf.lfUnderline),
                (weight as i32, italic, underline)
            );
        }
    }
}

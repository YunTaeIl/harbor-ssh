// native/desktop/src/fonts.rs
use std::mem::zeroed;
use vt100::Cell;
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, GetStockObject, DEFAULT_CHARSET, FW_BOLD, FW_NORMAL, HFONT,
    LOGFONTW, SYSTEM_FIXED_FONT,
};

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
    pub fn for_cell(&self, cell: &Cell) -> HFONT {
        let idx = (cell.bold() as usize)
            | ((cell.italic() as usize) << 1)
            | ((cell.underline() as usize) << 2);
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
    fn ansi_style_uses_matching_gdi_font() {
        let fonts = Fonts::new();
        let mut parser = vt100::Parser::new(1, 10, 0);
        parser.process(b"a\x1b[1;3;4mb");
        for (column, weight, italic, underline) in [(0, FW_NORMAL, 0, 0), (1, FW_BOLD, 1, 1)] {
            let font = fonts.for_cell(parser.screen().cell(0, column).unwrap());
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

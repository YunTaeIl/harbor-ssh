use std::cell::Cell;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::COLORREF;

use crate::{rgb, services_preferences};

const MIN_RATIO: f64 = 4.5;

thread_local! {
    static ENABLED: Cell<bool> = Cell::new(services_preferences::terminal_contrast());
}

pub(super) fn enabled() -> bool {
    ENABLED.with(Cell::get)
}

pub(super) fn set_enabled(value: bool) -> Result<(), String> {
    services_preferences::save_terminal_contrast(value)?;
    ENABLED.with(|enabled| enabled.set(value));
    Ok(())
}

fn channels(color: COLORREF) -> [u8; 3] {
    let [r, g, b, _] = color.to_le_bytes();
    [r, g, b]
}

fn luminance(color: COLORREF, srgb: &[f64; 256]) -> f64 {
    let [r, g, b] = channels(color).map(usize::from);
    0.2126 * srgb[r] + 0.7152 * srgb[g] + 0.0722 * srgb[b]
}

fn srgb_table() -> &'static [f64; 256] {
    static TABLE: OnceLock<[f64; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        std::array::from_fn(|code| {
            let value = code as f64 / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        })
    })
}

fn ratio(first: f64, second: f64) -> f64 {
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

fn readable(fg: COLORREF, bg: COLORREF) -> COLORREF {
    let srgb = srgb_table();
    let background = luminance(bg, srgb);
    if ratio(luminance(fg, srgb), background) >= MIN_RATIO {
        return fg;
    }
    let target = if ratio(1., background) > ratio(0., background) {
        255
    } else {
        0
    };
    let start = channels(fg).map(u32::from);
    let blend = |amount: u32| {
        let [r, g, b] =
            start.map(|channel| ((channel * (255 - amount) + target * amount + 127) / 255) as u8);
        rgb(r, g, b)
    };
    let (mut low, mut high) = (1, 255);
    while low < high {
        let amount = (low + high) / 2;
        if ratio(luminance(blend(amount), srgb), background) >= MIN_RATIO {
            high = amount;
        } else {
            low = amount + 1;
        }
    }
    blend(low)
}

pub(super) struct Colors([(u64, COLORREF); 64]);

impl Default for Colors {
    fn default() -> Self {
        Self([(u64::MAX, 0); 64])
    }
}

impl Colors {
    pub fn foreground(&mut self, fg: COLORREF, bg: COLORREF, contents: &str) -> COLORREF {
        // Preserve concealed cells and blocks used for pixel art and powerline separators.
        if fg == bg
            || matches!(
                contents.chars().next(),
                Some('\u{2580}'..='\u{259f}' | '\u{e0b0}'..='\u{e0b3}')
            )
        {
            return fg;
        }
        let key = (u64::from(fg) << 24) | u64::from(bg);
        let index = (key.wrapping_mul(0x9e3779b97f4a7c15) >> 58) as usize;
        let (cached, result) = &mut self.0[index];
        if *cached != key {
            *cached = key;
            *result = readable(fg, bg);
        }
        *result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    #[test]
    fn blue_and_truecolor_text_reach_minimum_on_dark_and_light_backgrounds() {
        let srgb = srgb_table();
        let mut cache = Colors::default();
        for bg in [theme::TERMINAL, rgb(255, 232, 213), rgb(120, 118, 120)] {
            for fg in [
                rgb(0, 0, 128),
                rgb(0, 0, 255),
                rgb(50, 85, 123),
                rgb(188, 85, 144),
            ] {
                let corrected = cache.foreground(fg, bg, "directory");
                assert!(ratio(luminance(corrected, srgb), luminance(bg, srgb)) >= MIN_RATIO);
                assert_eq!(corrected, cache.foreground(fg, bg, "directory"));
            }
        }
        assert_eq!(
            cache.foreground(theme::TERMINAL_TEXT, theme::TERMINAL, "x"),
            theme::TERMINAL_TEXT
        );
        assert_eq!(
            cache.foreground(rgb(0, 0, 128), theme::TERMINAL, "▀"),
            rgb(0, 0, 128)
        );
    }
}

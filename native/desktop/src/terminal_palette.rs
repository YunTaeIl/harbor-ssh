use std::cell::Cell;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::COLORREF;

use crate::{rgb, services_preferences, theme};

pub(super) const FOREGROUND: usize = 16;
pub(super) const BACKGROUND: usize = 17;
pub(super) const CURSOR: usize = 18;
pub(super) const COUNT: usize = 19;
pub(super) type Palette = [COLORREF; COUNT];

const DARK: Palette = [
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
    theme::TERMINAL_TEXT,
    theme::TERMINAL,
    theme::TERMINAL_CURSOR,
];

const LIGHT: Palette = [
    rgb(29, 31, 35),
    rgb(162, 36, 49),
    rgb(28, 107, 69),
    rgb(120, 79, 16),
    rgb(30, 76, 161),
    rgb(128, 60, 145),
    rgb(20, 98, 106),
    rgb(212, 213, 215),
    rgb(99, 103, 108),
    rgb(193, 45, 57),
    rgb(31, 117, 67),
    rgb(137, 83, 15),
    rgb(29, 81, 173),
    rgb(147, 63, 167),
    rgb(25, 109, 120),
    rgb(255, 255, 255),
    rgb(34, 36, 40),
    rgb(247, 245, 239),
    rgb(30, 76, 161),
];

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub light: bool,
    dark: Palette,
    light_colors: Palette,
    bright_bold: [bool; 2],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            light: false,
            dark: DARK,
            light_colors: LIGHT,
            bright_bold: [false; 2],
        }
    }
}

impl Settings {
    fn from_value(data: &Value) -> Self {
        let read = |name: &str, fallback: Palette| {
            let Some(values) = data[name].as_array() else {
                return fallback;
            };
            std::array::from_fn(|index| {
                values
                    .get(index)
                    .and_then(Value::as_u64)
                    .filter(|number| *number <= 0xffffff)
                    .map_or(fallback[index], |number| number as COLORREF)
            })
        };
        Self {
            light: data["active"].as_str() == Some("light"),
            dark: read("dark", DARK),
            light_colors: read("light", LIGHT),
            bright_bold: ["dark", "light"]
                .map(|mode| data["brightBold"][mode].as_bool().unwrap_or(false)),
        }
    }

    pub fn colors(self) -> Palette {
        if self.light {
            self.light_colors
        } else {
            self.dark
        }
    }

    pub fn replace(&mut self, colors: Palette) {
        if self.light {
            self.light_colors = colors
        } else {
            self.dark = colors
        }
    }

    pub fn reset(&mut self) {
        self.replace(if self.light { LIGHT } else { DARK });
        self.set_bright_bold(false);
    }

    pub fn bright_bold(self) -> bool {
        self.bright_bold[usize::from(self.light)]
    }

    pub fn set_bright_bold(&mut self, value: bool) {
        self.bright_bold[usize::from(self.light)] = value;
    }

    pub fn foreground_style(self, color: vt100::Color, bold: bool) -> (vt100::Color, bool) {
        match (self.bright_bold(), bold, color) {
            (true, true, vt100::Color::Idx(index @ 0..=7)) => (vt100::Color::Idx(index + 8), false),
            _ => (color, bold),
        }
    }

    pub fn selection(self) -> COLORREF {
        if self.light {
            rgb(206, 221, 244)
        } else {
            theme::terminal_selection()
        }
    }
}

thread_local! {
    static CURRENT: Cell<Settings> = Cell::new(
        services_preferences::terminal_palette()
            .as_ref().map(Settings::from_value).unwrap_or_default()
    );
}

pub(super) fn current() -> Settings {
    CURRENT.with(Cell::get)
}

pub(super) fn save(settings: Settings) -> Result<(), String> {
    services_preferences::save_terminal_palette(&json!({
        "active": if settings.light { "light" } else { "dark" },
        "dark": settings.dark,
        "light": settings.light_colors,
        "brightBold": {"dark": settings.bright_bold[0], "light": settings.bright_bold[1]},
    }))?;
    CURRENT.with(|current| current.set(settings));
    Ok(())
}

pub(super) fn hex(color: COLORREF) -> String {
    let [r, g, b, _] = color.to_le_bytes();
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub(super) fn parse_hex(value: &str) -> Option<COLORREF> {
    let value = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(value, 16).ok()?.to_be_bytes();
    Some(rgb(r, g, b))
}

fn moba_index(name: &str) -> Option<usize> {
    const NAMES: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        "foregroundcolour" => Some(FOREGROUND),
        "backgroundcolour" => Some(BACKGROUND),
        "cursorcolour" => Some(CURSOR),
        _ => {
            let (base, start) = name
                .strip_prefix("bold")
                .map_or((name.as_str(), 0), |name| (name, 8));
            NAMES
                .iter()
                .position(|color| *color == base)
                .map(|index| index + start)
        }
    }
}

fn moba_rgb(value: &str) -> Option<COLORREF> {
    let mut parts = value
        .split([';', '#'])
        .next()?
        .splitn(3, ',')
        .map(|part| part.trim().parse::<u8>().ok());
    Some(rgb(parts.next()??, parts.next()??, parts.next()??))
}

fn import_moba(text: &str, palette: &mut Palette) -> usize {
    let mut section = None;
    let mut seen = [false; COUNT];
    for line in text.split(['\r', '\n']).map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
        {
            section = Some(name.eq_ignore_ascii_case("colors"));
        } else if section != Some(false) {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some(index) = moba_index(key.trim()) else {
                continue;
            };
            let Some(color) = moba_rgb(value) else {
                continue;
            };
            palette[index] = color;
            seen[index] = true;
        }
    }
    seen.into_iter().filter(|seen| *seen).count()
}

fn moba_bright_bold(text: &str) -> Option<bool> {
    let mut preferences = true;
    let mut by_font = None;
    let mut by_color = None;
    for line in text.split(['\r', '\n']).map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
        {
            preferences = ["Misc", "Terminal", "Colors"]
                .iter()
                .any(|key| name.eq_ignore_ascii_case(key));
        } else if preferences {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let flag = match value.trim().to_ascii_lowercase().as_str() {
                "1" | "yes" | "true" => true,
                "0" | "no" | "false" => false,
                _ => continue,
            };
            match key.trim().to_ascii_lowercase().as_str() {
                "boldasfont" => by_font = Some(!flag),
                "boldascolour" | "boldascolor" => by_color = Some(flag),
                _ => {}
            }
        }
    }
    by_color.or(by_font)
}

pub(super) fn read_moba(path: &Path, settings: &mut Settings) -> Result<usize, String> {
    const MAX: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("색상 파일을 읽을 수 없습니다. {error}"))?;
    if bytes.len() as u64 > MAX {
        return Err("색상 파일이 너무 큽니다. MobaXterm 색상 테마 파일을 선택하세요.".into());
    }
    let text = harbor_session_import::decode_text(&bytes);
    let mut colors = settings.colors();
    let count = import_moba(&text, &mut colors);
    if count == 0 {
        return Err(
            "색상 값을 찾지 못했습니다. MobaXterm.ini 또는 텍스트 색상 테마를 선택하세요.".into(),
        );
    }
    settings.replace(colors);
    if let Some(value) = moba_bright_bold(&text) {
        settings.set_bright_bold(value);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moba_palette_reads_both_blues_and_ignores_unrelated_sections() {
        let mut palette = DARK;
        let count = import_moba(
            "[Colors]\r\nblue=19,93,205\r\nBoldBlue=86,145,221\r\n\
            BackgroundColour=10,20,30\r\nWhite=300,1,2\r\n[Bookmarks]\r\nBlue=1,2,3\r\n",
            &mut palette,
        );
        assert_eq!(count, 3);
        assert_eq!(hex(palette[4]), "#135DCD");
        assert_eq!(palette[12], rgb(86, 145, 221));
        assert_eq!(palette[BACKGROUND], rgb(10, 20, 30));
        assert_eq!(palette[7], DARK[7]);
    }

    #[test]
    fn moba_bold_color_promotes_only_a_bold_standard_foreground() {
        let mut settings = Settings::default();
        assert_eq!(
            moba_bright_bold("[Misc]\nBoldAsFont=0\n[Bookmarks]\nBoldAsColour=no"),
            Some(true)
        );
        assert_eq!(
            moba_bright_bold("[Terminal]\nBoldAsFont=0\nBoldAsColour=no"),
            Some(false)
        );
        settings.set_bright_bold(true);
        for (color, bold, expected) in [
            (vt100::Color::Idx(4), true, (vt100::Color::Idx(12), false)),
            (vt100::Color::Idx(4), false, (vt100::Color::Idx(4), false)),
            (vt100::Color::Idx(12), true, (vt100::Color::Idx(12), true)),
            (
                vt100::Color::Rgb(1, 2, 3),
                true,
                (vt100::Color::Rgb(1, 2, 3), true),
            ),
        ] {
            assert_eq!(settings.foreground_style(color, bold), expected);
        }
        settings.light = true;
        assert!(!settings.bright_bold());
    }
}

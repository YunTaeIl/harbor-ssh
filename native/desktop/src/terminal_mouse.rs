//! Pure encoder for xterm mouse reports in a Win32 VT terminal.
//!
//! The encoder translates a logical [`Action`] into the exact byte sequence
//! expected by the terminal, honouring the negotiated protocol mode and
//! encoding. Coordinates are given zero-based and emitted one-based.
//!
//! Supported protocols:
//! * `None` — nothing is emitted.
//! * `Press` (X10) — press events only, never carries modifiers.
//! * `PressRelease` — press and release events.
//! * `ButtonMotion` — press/release plus motion while a button is held.
//! * `AnyMotion` — press/release plus all motion (with button code 3 when no
//!   button is held).
//!
//! Encodings:
//! * `Default` — legacy `ESC [ M` form, coordinates offset by 32, max 223.
//! * `Utf8` — same framing as `Default` but coordinates up to 2015.
//! * `Sgr` — `ESC [ < Cb ; Cx ; Cy M` (press/move/wheel) or `m` (release).

use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// A single logical mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    /// A button was pressed (0 = left, 1 = middle, 2 = right).
    Press(u8),
    /// A button was released (0 = left, 1 = middle, 2 = right).
    Release(u8),
    /// Pointer moved; the argument is the held button (if any).
    Move(Option<u8>),
    /// Wheel scrolled; `true` = up, `false` = down.
    Wheel(bool),
}

/// Legacy (non-UTF8) framing caps coordinates at 223.
const LEGACY_MAX_COORD: u16 = 223;
/// UTF8 framing caps coordinates at 2015.
const UTF8_MAX_COORD: u16 = 2015;

/// Encode `action` for the given protocol mode/encoding and zero-based `(row, col)`.
///
/// Returns `None` when the event is disallowed by the mode or the coordinate
/// cannot be represented without overflow.
pub(super) fn encode(
    mode: MouseProtocolMode,
    encoding: MouseProtocolEncoding,
    action: Action,
    row: u16,
    col: u16,
    modifiers: u8,
) -> Option<Vec<u8>> {
    use MouseProtocolMode as Mode;
    match (mode, action) {
        (Mode::None, _)
        | (Mode::PressRelease, Action::Move(_))
        | (Mode::ButtonMotion, Action::Move(None)) => return None,
        (Mode::Press, action) if !matches!(action, Action::Press(_)) => return None,
        _ => {}
    }
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    let sgr = encoding == MouseProtocolEncoding::Sgr;
    let button = match action {
        Action::Press(b) => b,
        Action::Release(b) if sgr => b,
        Action::Release(_) => 3,
        Action::Move(held) => 32 + held.unwrap_or(3),
        Action::Wheel(up) => {
            if up {
                64
            } else {
                65
            }
        }
    };
    let code = button
        | if mode == Mode::Press {
            0
        } else {
            modifiers & 0x1c
        };
    if sgr {
        let suffix = if matches!(action, Action::Release(_)) {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{x};{y}{suffix}").into_bytes());
    }
    let unicode = encoding == MouseProtocolEncoding::Utf8;
    let limit = if unicode {
        UTF8_MAX_COORD
    } else {
        LEGACY_MAX_COORD
    };
    if x > u32::from(limit) || y > u32::from(limit) {
        return None;
    }
    let mut out = b"\x1b[M".to_vec();
    for field in [u32::from(code), x, y] {
        if unicode {
            out.extend_from_slice(
                char::from_u32(field + 32)?
                    .encode_utf8(&mut [0; 4])
                    .as_bytes(),
            );
        } else {
            out.push((field + 32) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as M};

    #[test]
    fn none_mode_is_silent() {
        assert_eq!(encode(M::None, E::Sgr, Action::Press(0), 0, 0, 0), None);
        assert_eq!(
            encode(M::None, E::Default, Action::Move(None), 0, 0, 0),
            None
        );
    }

    #[test]
    fn legacy_press_is_one_based_and_offset() {
        // row 0 col 0 -> x=1 y=1 -> bytes 32+1 = 33
        let out = encode(M::PressRelease, E::Default, Action::Press(0), 0, 0, 0).unwrap();
        assert_eq!(out, b"\x1b[M\x20\x21\x21");
        // row 4 col 9 -> x=10 y=5
        let out = encode(M::PressRelease, E::Default, Action::Press(2), 4, 9, 0).unwrap();
        assert_eq!(out, b"\x1b[M\x22\x2a\x25");
    }

    #[test]
    fn legacy_release_is_code_3() {
        let out = encode(M::PressRelease, E::Default, Action::Release(0), 0, 0, 0).unwrap();
        assert_eq!(out[3], 3 + 32);
    }

    #[test]
    fn legacy_wheel() {
        let up = encode(M::PressRelease, E::Default, Action::Wheel(true), 0, 0, 0).unwrap();
        assert_eq!(up[3], 64 + 32);
        let down = encode(M::PressRelease, E::Default, Action::Wheel(false), 0, 0, 0).unwrap();
        assert_eq!(down[3], 65 + 32);
    }

    #[test]
    fn legacy_boundary_accepted_and_rejected() {
        // x = 223 -> col = 222
        assert!(encode(M::PressRelease, E::Default, Action::Press(0), 0, 222, 0).is_some());
        // x = 224 -> col = 223 rejected
        assert_eq!(
            encode(M::PressRelease, E::Default, Action::Press(0), 0, 223, 0),
            None
        );
        // y = 223 -> row = 222
        assert!(encode(M::PressRelease, E::Default, Action::Press(0), 222, 0, 0).is_some());
        assert_eq!(
            encode(M::PressRelease, E::Default, Action::Press(0), 223, 0, 0),
            None
        );
    }

    #[test]
    fn utf8_boundary() {
        assert_eq!(
            encode(M::PressRelease, E::Utf8, Action::Press(0), 0, 299, 0).unwrap(),
            [0x1b, b'[', b'M', 32, 0xc5, 0x8c, 33]
        );
        // x = 2015 -> col = 2014
        assert!(encode(M::PressRelease, E::Utf8, Action::Press(0), 0, 2014, 0).is_some());
        assert_eq!(
            encode(M::PressRelease, E::Utf8, Action::Press(0), 0, 2015, 0),
            None
        );
    }

    #[test]
    fn x10_ignores_modifiers_and_moves() {
        let plain = encode(M::Press, E::Sgr, Action::Press(0), 0, 0, 0).unwrap();
        let modded = encode(M::Press, E::Sgr, Action::Press(0), 0, 0, 0x1C).unwrap();
        assert_eq!(plain, modded);
        assert_eq!(encode(M::Press, E::Sgr, Action::Move(None), 0, 0, 0), None);
        assert_eq!(encode(M::Press, E::Sgr, Action::Release(0), 0, 0, 0), None);
    }

    #[test]
    fn sgr_press_and_release() {
        let press = encode(M::PressRelease, E::Sgr, Action::Press(0), 0, 0, 0).unwrap();
        assert_eq!(press, b"\x1b[<0;1;1M");
        let release = encode(M::PressRelease, E::Sgr, Action::Release(2), 9, 19, 0).unwrap();
        assert_eq!(release, b"\x1b[<2;20;10m");
    }

    #[test]
    fn sgr_modifiers() {
        // shift=4, alt=8, ctrl=16 -> 28
        let out = encode(M::PressRelease, E::Sgr, Action::Press(0), 0, 0, 0x1C).unwrap();
        assert_eq!(out, b"\x1b[<28;1;1M");
    }

    #[test]
    fn sgr_motion_with_and_without_button() {
        let held = encode(M::AnyMotion, E::Sgr, Action::Move(Some(0)), 0, 0, 0).unwrap();
        assert_eq!(held, b"\x1b[<32;1;1M");
        let free = encode(M::AnyMotion, E::Sgr, Action::Move(None), 0, 0, 0).unwrap();
        assert_eq!(free, b"\x1b[<35;1;1M");
    }

    #[test]
    fn button_motion_requires_button() {
        assert!(encode(M::ButtonMotion, E::Sgr, Action::Move(Some(1)), 0, 0, 0).is_some());
        assert_eq!(
            encode(M::ButtonMotion, E::Sgr, Action::Move(None), 0, 0, 0),
            None
        );
    }

    #[test]
    fn sgr_wheel() {
        let up = encode(M::PressRelease, E::Sgr, Action::Wheel(true), 0, 0, 0).unwrap();
        assert_eq!(up, b"\x1b[<64;1;1M");
        let down = encode(M::PressRelease, E::Sgr, Action::Wheel(false), 0, 0, 0).unwrap();
        assert_eq!(down, b"\x1b[<65;1;1M");
    }
}

//! Windows virtual-key -> xterm keyboard sequence translation.
//!
//! This module converts `WM_KEYDOWN`/`WM_SYSKEYDOWN` virtual-key events into
//! the byte sequences expected by xterm.js (default "normal" mode). Keys that
//! should be handled by `WM_CHAR` (printables, plain Tab/Return, control
//! characters) return `None` so the caller does not duplicate them.
//!
//! The public API is pure: no I/O, no globals, no network.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

/// Encode a virtual-key event into an xterm keyboard sequence.
///
/// Returns `None` when the key should be left to `WM_CHAR` (or is not
/// handled here).
///
/// `app_cursor` selects application cursor-key mode (SS3) vs normal (CSI).
/// Modifier bitmask for xterm `CSI 1;M` / `SS3 M` is `1 + shift*1 + alt*2 + ctrl*4`.
pub(super) fn encode(
    vk: u16,
    app_cursor: bool,
    shift: bool,
    alt: bool,
    ctrl: bool,
) -> Option<Vec<u8>> {
    let mods = 1u16 + (shift as u16) + ((alt as u16) << 1) + ((ctrl as u16) << 2);
    let any_mod = shift || alt || ctrl;

    // Helper: build "CSI 1 ; mods <final>" or "SS3 <final>" depending on mode.
    let cursor_seq = |final_byte: u8| -> Vec<u8> {
        if any_mod {
            format!("\x1b[1;{}{}", mods, final_byte as char).into_bytes()
        } else if app_cursor {
            vec![0x1b, b'O', final_byte]
        } else {
            vec![0x1b, b'[', final_byte]
        }
    };

    // Helper: build "CSI <n> ~" or "CSI <n> ; mods ~".
    let tilde_seq = |num: u16| -> Vec<u8> {
        if any_mod {
            format!("\x1b[{};{}~", num, mods).into_bytes()
        } else {
            format!("\x1b[{}~", num).into_bytes()
        }
    };

    // Helper: build "SS3 <final>" plain or "CSI 1 ; mods <final>".
    let ss3_seq = |final_byte: u8| -> Vec<u8> {
        if any_mod {
            format!("\x1b[1;{}{}", mods, final_byte as char).into_bytes()
        } else {
            vec![0x1b, b'O', final_byte]
        }
    };

    match vk {
        // Arrow keys
        VK_UP => Some(cursor_seq(b'A')),
        VK_DOWN => Some(cursor_seq(b'B')),
        VK_RIGHT => Some(cursor_seq(b'C')),
        VK_LEFT => Some(cursor_seq(b'D')),

        // Home / End
        VK_HOME => Some(cursor_seq(b'H')),
        VK_END => Some(cursor_seq(b'F')),

        // Insert / Delete / PageUp / PageDown
        VK_INSERT if !shift && !ctrl => Some(b"\x1b[2~".to_vec()),
        VK_DELETE => Some(tilde_seq(3)),
        VK_PRIOR if !ctrl => Some(b"\x1b[5~".to_vec()),
        VK_PRIOR => Some(tilde_seq(5)), // PageUp
        VK_NEXT if !ctrl => Some(b"\x1b[6~".to_vec()),
        VK_NEXT => Some(tilde_seq(6)), // PageDown

        // F1..F4 -> SS3 P/Q/R/S, modified -> CSI 1;M P..S
        VK_F1 => Some(ss3_seq(b'P')),
        VK_F2 => Some(ss3_seq(b'Q')),
        VK_F3 => Some(ss3_seq(b'R')),
        VK_F4 => Some(ss3_seq(b'S')),

        // F5..F12 -> CSI 15/17/18/19/20/21/23/24 ~
        VK_F5 => Some(tilde_seq(15)),
        VK_F6 => Some(tilde_seq(17)),
        VK_F7 => Some(tilde_seq(18)),
        VK_F8 => Some(tilde_seq(19)),
        VK_F9 => Some(tilde_seq(20)),
        VK_F10 => Some(tilde_seq(21)),
        VK_F11 => Some(tilde_seq(23)),
        VK_F12 => Some(tilde_seq(24)),

        // Backspace: DEL normally, BS with Ctrl, Alt -> ESC prefix.
        VK_RETURN if alt => Some(b"\x1b\r".to_vec()),
        VK_ESCAPE if alt => Some(b"\x1b\x1b".to_vec()),
        VK_BACK => {
            let base: u8 = if ctrl { 0x08 } else { 0x7f };
            let mut out = Vec::with_capacity(2);
            if alt {
                out.push(0x1b);
            }
            out.push(base);
            Some(out)
        }

        // Shift+Tab -> CSI Z. Plain Tab goes to WM_CHAR.
        VK_TAB => {
            if shift {
                Some(b"\x1b[Z".to_vec())
            } else {
                None
            }
        }

        // Return, printables, control chars, IME, etc. -> WM_CHAR.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(vk: u16, app: bool, shift: bool, alt: bool, ctrl: bool) -> Option<String> {
        encode(vk, app, shift, alt, ctrl).map(|v| String::from_utf8(v).unwrap())
    }

    #[test]
    fn arrows_plain_normal() {
        assert_eq!(enc(VK_UP, false, false, false, false).unwrap(), "\x1b[A");
        assert_eq!(enc(VK_DOWN, false, false, false, false).unwrap(), "\x1b[B");
        assert_eq!(enc(VK_RIGHT, false, false, false, false).unwrap(), "\x1b[C");
        assert_eq!(enc(VK_LEFT, false, false, false, false).unwrap(), "\x1b[D");
    }

    #[test]
    fn arrows_plain_application() {
        assert_eq!(enc(VK_UP, true, false, false, false).unwrap(), "\x1bOA");
        assert_eq!(enc(VK_LEFT, true, false, false, false).unwrap(), "\x1bOD");
    }

    #[test]
    fn arrows_modified() {
        // Shift+Up -> CSI 1;2 A
        assert_eq!(enc(VK_UP, false, true, false, false).unwrap(), "\x1b[1;2A");
        assert_eq!(enc(VK_UP, true, true, false, false).unwrap(), "\x1b[1;2A");
        // Alt+Down -> CSI 1;3 B
        assert_eq!(
            enc(VK_DOWN, false, false, true, false).unwrap(),
            "\x1b[1;3B"
        );
        // Ctrl+Right -> CSI 1;5 C
        assert_eq!(
            enc(VK_RIGHT, false, false, false, true).unwrap(),
            "\x1b[1;5C"
        );
        // Ctrl+Shift+Alt+Left -> M = 1+1+2+4 = 8
        assert_eq!(enc(VK_LEFT, false, true, true, true).unwrap(), "\x1b[1;8D");
    }

    #[test]
    fn home_end() {
        assert_eq!(enc(VK_HOME, false, false, false, false).unwrap(), "\x1b[H");
        assert_eq!(enc(VK_END, false, false, false, false).unwrap(), "\x1b[F");
        assert_eq!(enc(VK_HOME, true, false, false, false).unwrap(), "\x1bOH");
        assert_eq!(enc(VK_END, true, false, false, false).unwrap(), "\x1bOF");
        assert_eq!(
            enc(VK_HOME, false, false, false, true).unwrap(),
            "\x1b[1;5H"
        );
    }

    #[test]
    fn tilde_keys_plain() {
        assert_eq!(
            enc(VK_INSERT, false, false, false, false).unwrap(),
            "\x1b[2~"
        );
        assert_eq!(
            enc(VK_DELETE, false, false, false, false).unwrap(),
            "\x1b[3~"
        );
        assert_eq!(
            enc(VK_PRIOR, false, false, false, false).unwrap(),
            "\x1b[5~"
        );
        assert_eq!(enc(VK_NEXT, false, false, false, false).unwrap(), "\x1b[6~");
        assert_eq!(enc(VK_F5, false, false, false, false).unwrap(), "\x1b[15~");
        assert_eq!(enc(VK_F12, false, false, false, false).unwrap(), "\x1b[24~");
    }

    #[test]
    fn tilde_keys_modified() {
        assert_eq!(enc(VK_INSERT, false, true, false, false), None);
        assert_eq!(
            enc(VK_DELETE, false, false, false, true).unwrap(),
            "\x1b[3;5~"
        );
        assert_eq!(enc(VK_F5, false, false, true, false).unwrap(), "\x1b[15;3~");
        assert_eq!(
            enc(VK_F12, false, false, false, true).unwrap(),
            "\x1b[24;5~"
        );
    }

    #[test]
    fn function_keys_f1_f4() {
        assert_eq!(enc(VK_F1, false, false, false, false).unwrap(), "\x1bOP");
        assert_eq!(enc(VK_F2, false, false, false, false).unwrap(), "\x1bOQ");
        assert_eq!(enc(VK_F3, false, false, false, false).unwrap(), "\x1bOR");
        assert_eq!(enc(VK_F4, false, false, false, false).unwrap(), "\x1bOS");
        // App cursor does not affect F1..F4 plain.
        assert_eq!(enc(VK_F1, true, false, false, false).unwrap(), "\x1bOP");
        assert_eq!(enc(VK_F1, false, true, false, false).unwrap(), "\x1b[1;2P");
        assert_eq!(enc(VK_F4, false, false, false, true).unwrap(), "\x1b[1;5S");
    }

    #[test]
    fn f12_and_f5() {
        assert_eq!(enc(VK_F12, false, false, false, false).unwrap(), "\x1b[24~");
        assert_eq!(enc(VK_F5, false, false, false, false).unwrap(), "\x1b[15~");
    }

    #[test]
    fn backspace() {
        assert_eq!(enc(VK_BACK, false, false, false, false).unwrap(), "\x7f");
        assert_eq!(enc(VK_BACK, false, false, false, true).unwrap(), "\x08");
        assert_eq!(enc(VK_BACK, false, false, true, false).unwrap(), "\x1b\x7f");
        assert_eq!(enc(VK_BACK, false, false, true, true).unwrap(), "\x1b\x08");
    }

    #[test]
    fn shift_tab() {
        assert_eq!(enc(VK_TAB, false, true, false, false).unwrap(), "\x1b[Z");
        // Plain Tab is handled by WM_CHAR.
        assert_eq!(enc(VK_TAB, false, false, false, false), None);
    }

    #[test]
    fn ignored_keys() {
        // Return and ordinary printable keys go to WM_CHAR.
        assert_eq!(enc(VK_RETURN, false, false, false, false), None);
        assert_eq!(enc(VK_SPACE, false, false, false, false), None);
        assert_eq!(enc(VK_ESCAPE, false, false, false, false), None);
        assert_eq!(enc(VK_PROCESSKEY, false, false, false, false), None);
        assert_eq!(enc(VK_PACKET, false, false, false, false), None);
    }
}

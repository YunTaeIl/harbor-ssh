//! Reports terminal identity, status, and cursor position using the xterm default profile.

use std::mem;

use vt100::{Callbacks, Parser as VtParser, Screen};

/// Upper bound on buffered reply bytes. Replies are only appended whole.
const MAX_PENDING: usize = 64 * 1024;

pub(super) type Parser = VtParser<Responses>;

pub(super) fn parser(rows: u16, cols: u16, history: usize) -> Parser {
    VtParser::new_with_callbacks(rows, cols, history, Responses::default())
}

/// Collects device-report replies produced by the vt100 parser.
#[derive(Default)]
pub(super) struct Responses {
    pending: Vec<u8>,
    directory: Option<String>,
}

impl Responses {
    fn append(&mut self, bytes: &[u8]) {
        if self.pending.len() + bytes.len() > MAX_PENDING {
            return;
        }
        self.pending.extend_from_slice(bytes);
    }

    /// Drain all buffered replies.
    pub(super) fn take(&mut self) -> Vec<u8> {
        mem::take(&mut self.pending)
    }

    pub(super) fn take_directory(&mut self) -> Option<String> {
        self.directory.take()
    }
}

impl Callbacks for Responses {
    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        let [kind, rest @ ..] = params else { return };
        let Some(value) = rest.first() else { return };
        let path = match *kind {
            b"7" if rest.len() == 1 => std::str::from_utf8(value)
                .ok()
                .and_then(|uri| uri.strip_prefix("file://"))
                .and_then(|uri| uri.find('/').map(|at| &uri[at..]))
                .and_then(decode_path),
            b"1337" => value.strip_prefix(b"CurrentDir=").and_then(|first| {
                let mut path = first.to_vec();
                for part in &rest[1..] {
                    path.push(b';');
                    path.extend_from_slice(part);
                }
                String::from_utf8(path).ok()
            }),
            _ => None,
        };
        if let Some(mut path) = path.filter(|p| p.len() <= 4096 && !p.chars().any(char::is_control))
        {
            if path
                .as_bytes()
                .get(1..3)
                .is_some_and(|mark| matches!(mark, b":/" | b":\\"))
            {
                path = format!("/{}", path.replace('\\', "/"));
            }
            if path.starts_with('/') {
                self.directory = Some(path);
            }
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i2.is_some() {
            return;
        }
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);

        match (i1, c) {
            // Primary DA (CSI 0 c).
            (None, 'c') if first == 0 => {
                self.append(b"\x1b[?1;2c");
            }
            // Secondary DA (CSI > 0 c).
            (Some(b'>'), 'c') if first == 0 => {
                self.append(b"\x1b[>0;276;0c");
            }
            // Status report (CSI 5 n).
            (None, 'n') if first == 5 => {
                self.append(b"\x1b[0n");
            }
            // Cursor position (CSI 6 n and CSI ? 6 n).
            (None, 'n') if first == 6 => {
                self.report_cursor(screen, false);
            }
            (Some(b'?'), 'n') if first == 6 => {
                self.report_cursor(screen, true);
            }
            _ => {}
        }
    }
}

fn decode_path(path: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        let next = if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            ((high << 4) | low) as u8
        } else {
            byte
        };
        decoded.push(next);
    }
    String::from_utf8(decoded).ok()
}

impl Responses {
    fn report_cursor(&mut self, screen: &Screen, private: bool) {
        // vt100 reports zero-based positions and preserves the pending-wrap
        // column, which may exceed the last visible column.
        let (row, col) = screen.cursor_position();
        let reply = if private {
            format!("\x1b[?{};{}R", u32::from(row) + 1, u32::from(col) + 1)
        } else {
            format!("\x1b[{};{}R", u32::from(row) + 1, u32::from(col) + 1)
        };
        self.append(reply.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_reports_support_chunking_and_reject_control_bytes() {
        let mut p = parser(4, 20, 0);
        p.process(b"\x1b]7;file://host/home/fi");
        assert!(p.callbacks_mut().take_directory().is_none());
        p.process(b"rst%20folder/%ED%95%9C\x1b\\");
        assert_eq!(
            p.callbacks_mut().take_directory().as_deref(),
            Some("/home/first folder/한")
        );
        p.process(b"\x1b]7;file:///bad%00name\x07");
        assert!(p.callbacks_mut().take_directory().is_none());
        p.process(b"\x1b]1337;CurrentDir=/remote/a;b\x07");
        assert_eq!(
            p.callbacks_mut().take_directory().as_deref(),
            Some("/remote/a;b")
        );
    }

    fn feed(p: &mut Parser, bytes: &[u8]) -> Vec<u8> {
        p.process(bytes);
        p.callbacks_mut().take()
    }

    #[test]
    fn device_attributes_reports() {
        let mut p = parser(24, 80, 0);
        // Primary DA split across chunks.
        assert!(feed(&mut p, b"\x1b[").is_empty());
        assert_eq!(feed(&mut p, b"0c"), b"\x1b[?1;2c");
        assert_eq!(feed(&mut p, b""), b""); // no leftovers
        assert_eq!(feed(&mut p, b"\x1b[>0c"), b"\x1b[>0;276;0c");
        // Only a zero first parameter requests identification.
        assert!(feed(&mut p, b"\x1b[?1;2c").is_empty());
        assert!(feed(&mut p, b"\x1b[>1c").is_empty());
    }

    #[test]
    fn status_and_cursor_reports() {
        let mut p = parser(24, 80, 0);
        assert_eq!(feed(&mut p, b"\x1b[5n"), b"\x1b[0n");
        assert_eq!(feed(&mut p, b"\x1b[6n"), b"\x1b[1;1R");
        assert_eq!(feed(&mut p, b"\x1b[?6n"), b"\x1b[?1;1R");
        // Fed-back replies are silent.
        assert!(feed(&mut p, b"\x1b[0n").is_empty());
        assert!(feed(&mut p, b"\x1b[1;1R").is_empty());
        assert!(feed(&mut p, b"\x1b[?1;1R").is_empty());
    }

    #[test]
    fn cursor_position_at_query_time() {
        let mut p = parser(24, 80, 0);
        // Several motions in one chunk, then a query.
        let out = feed(&mut p, b"\x1b[3;5H\x1b[2A\x1b[4C\x1b[6n");
        assert_eq!(out, b"\x1b[1;9R");
        // Wide Korean char split across chunks, then query.
        let s = "\x1b[5;10H한\x1b[6n".as_bytes();
        let mut out = Vec::new();
        for b in s {
            out.extend(feed(&mut p, &[*b]));
        }
        assert_eq!(out, b"\x1b[5;12R");
    }

    #[test]
    fn unknown_requests_ignored() {
        let mut p = parser(24, 80, 0);
        // OSC 52 clipboard, unknown private CSI, unknown intermediates.
        assert!(feed(&mut p, b"\x1b]52;c;AAAA\x07").is_empty());
        assert!(feed(&mut p, b"\x1b[?9999n").is_empty());
        assert!(feed(&mut p, b"\x1b[>6n").is_empty());
        assert!(feed(&mut p, b"\x1b[?1;2;0c").is_empty());
        // Still functional afterwards.
        assert_eq!(feed(&mut p, b"\x1b[6n"), b"\x1b[1;1R");
    }

    #[test]
    fn flood_bound_and_release() {
        let mut p = parser(24, 80, 0);
        let expected = b"\x1b[1;1R";
        let count = MAX_PENDING / expected.len();
        let out = feed(&mut p, &b"\x1b[6n".repeat(count + 1));
        assert_eq!(out, expected.repeat(count));
        assert_eq!(feed(&mut p, b"\x1b[6n"), b"\x1b[1;1R");
    }
}

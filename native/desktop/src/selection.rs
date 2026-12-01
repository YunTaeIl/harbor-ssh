//! Mouse selection over the visible vt100 terminal grid.
//!
//! This module has no Win32 dependencies: the caller converts mouse
//! coordinates into grid `(row, col)` pairs.

use vt100::Screen;

/// Inclusive selection between two grid cells.
///
/// Endpoints are stored as screen coordinates. A reverse drag is normalised
/// lexicographically, so `contains` and `text` behave identically regardless
/// of drag direction.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    start: Option<(u16, u16)>,
    end: Option<(u16, u16)>,
}

impl Selection {
    /// Anchor a new selection at `(row, col)`.
    pub fn begin(&mut self, row: u16, col: u16) {
        self.start = Some((row, col));
        self.end = Some((row, col));
    }

    /// Move the active endpoint. No-op without an anchor.
    pub fn extend(&mut self, row: u16, col: u16) {
        if self.start.is_some() {
            self.end = Some((row, col));
        }
    }

    /// Drop the selection.
    pub fn clear(&mut self) {
        self.start = None;
        self.end = None;
    }

    /// `true` when the selection exists and includes `(row, col)`.
    pub fn contains(&self, row: u16, col: u16) -> bool {
        let Some((start, end)) = self.normalized() else {
            return false;
        };
        (start..=end).contains(&(row, col))
    }

    pub fn row_bounds(&self, row: u16, columns: u16) -> Option<(u16, u16)> {
        let ((top, left), (bottom, right)) = self.normalized()?;
        if row < top || row > bottom {
            return None;
        }
        Some((
            if row == top { left } else { 0 },
            if row == bottom {
                right
            } else {
                columns.saturating_sub(1)
            },
        ))
    }

    /// Render the selected region.
    ///
    /// * Soft-wrapped rows are joined into one logical line, no newline.
    /// * Hard line breaks become `\r\n`.
    /// * Trailing blanks at the end of a logical line are stripped.
    /// * Interior empty cells become spaces.
    /// * A wide glyph is emitted once, even when only its continuation half
    ///   is touched.
    /// * Returns `""` when there is no selection or no visible overlap.
    pub fn text(&self, screen: &Screen) -> String {
        let Some((start, end)) = self.normalized() else {
            return String::new();
        };
        let (rows, cols) = screen.size();
        if rows == 0 || cols == 0 {
            return String::new();
        }
        let (top, left) = start;
        let (bottom, right) = end;
        if top >= rows || left >= cols {
            return String::new();
        }
        let bottom = bottom.min(rows - 1);
        let right = right.min(cols - 1);

        let mut out = String::new();
        let mut line = String::new();

        for row in top..=bottom {
            let row_left = if row == top { left } else { 0 };
            let row_right = if row == bottom { right } else { cols - 1 };
            let mut col = row_left;
            while col <= row_right {
                let Some(cell) = screen.cell(row, col) else {
                    line.push(' ');
                    col += 1;
                    continue;
                };
                if cell.is_wide_continuation() {
                    // Recover the lead from the preceding column when the
                    // selection starts on the continuation half.
                    if col > 0 {
                        if let Some(lead) = screen.cell(row, col - 1) {
                            if lead.is_wide() {
                                line.push_str(lead.contents());
                            }
                        }
                    }
                    col += 1;
                } else {
                    if cell.contents().is_empty() {
                        line.push(' ');
                    } else {
                        line.push_str(cell.contents());
                    }
                    col += if cell.is_wide() { 2 } else { 1 };
                }
            }

            if screen.row_wrapped(row) {
                // Continue the logical line; keep interior spaces.
            } else {
                out.push_str(line.trim_end_matches(' '));
                line.clear();
                if row != bottom {
                    out.push_str("\r\n");
                }
            }
        }

        out.push_str(line.trim_end_matches(' '));
        out
    }

    fn normalized(&self) -> Option<((u16, u16), (u16, u16))> {
        let start = self.start?;
        let end = self.end?;
        Some(if start <= end {
            (start, end)
        } else {
            (end, start)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vt100::Parser;

    fn screen(input: &str, rows: u16, cols: u16) -> Screen {
        let mut parser = Parser::new(rows, cols, 0);
        parser.process(input.as_bytes());
        parser.screen().clone()
    }

    #[test]
    fn no_selection_returns_empty() {
        let s = screen("hello", 2, 10);
        let sel = Selection::default();
        assert_eq!(sel.text(&s), "");
        assert!(!sel.contains(0, 0));
    }

    #[test]
    fn equal_endpoint_is_single_char() {
        let s = screen("abcdef", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 2);
        assert_eq!(sel.text(&s), "c");
    }

    #[test]
    fn forward_multirow() {
        let s = screen("abc\r\ndef\r\nghi", 3, 10);
        let mut sel = Selection::default();
        sel.begin(0, 1);
        sel.extend(2, 1);
        assert_eq!(sel.text(&s), "bc\r\ndef\r\ngh");
    }

    #[test]
    fn reverse_multirow() {
        let s = screen("abc\r\ndef\r\nghi", 3, 10);
        let mut sel = Selection::default();
        sel.begin(2, 1);
        sel.extend(0, 1);
        assert_eq!(sel.text(&s), "bc\r\ndef\r\ngh");
        assert!(sel.contains(1, 0));
        assert!(sel.contains(2, 1));
        assert!(!sel.contains(2, 2));
    }

    #[test]
    fn hangul_continuation_only() {
        let s = screen("한x", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 1);
        assert_eq!(sel.text(&s), "한");
    }

    #[test]
    fn wide_glyph_not_duplicated() {
        let s = screen("한x", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(0, 2);
        assert_eq!(sel.text(&s), "한x");
    }

    #[test]
    fn combining_character() {
        let s = screen("e\u{301}xyz", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        assert_eq!(sel.text(&s), "e\u{301}");
        sel.extend(0, 1);
        assert_eq!(sel.text(&s), "e\u{301}x");
    }

    #[test]
    fn trailing_blanks_trimmed() {
        let s = screen("ab", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(0, 9);
        assert_eq!(sel.text(&s), "ab");
    }

    #[test]
    fn soft_wrap_joins_without_newline() {
        let s = screen("abcdefgh", 2, 5);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(1, 2);
        assert_eq!(sel.text(&s), "abcdefgh");
    }

    #[test]
    fn empty_line_between_rows() {
        let s = screen("a\r\n\r\nb", 3, 10);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(2, 0);
        assert_eq!(sel.text(&s), "a\r\n\r\nb");
    }

    #[test]
    fn out_of_bounds_is_guarded() {
        // Fill the last visible cell so a naive clamp would include it.
        let s = screen("abcdefghij", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 10);
        sel.extend(0, 20);
        assert_eq!(sel.text(&s), "");
        assert!(!sel.contains(0, 0));

        sel.begin(5, 0);
        sel.extend(10, 5);
        assert_eq!(sel.text(&s), "");
    }

    #[test]
    fn empty_screen_returns_empty() {
        let parser = Parser::new(1, 1, 0);
        let s = parser.screen().clone();
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(0, 1);
        assert_eq!(sel.text(&s), "");
    }

    #[test]
    fn interior_empty_cells_keep_their_columns() {
        let s = screen("a\x1b[4Gb", 1, 5);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(0, 3);
        assert_eq!(sel.text(&s), "a  b");
    }

    #[test]
    fn clear_resets() {
        let s = screen("abc", 1, 10);
        let mut sel = Selection::default();
        sel.begin(0, 0);
        sel.extend(0, 2);
        assert_eq!(sel.text(&s), "abc");
        sel.clear();
        assert_eq!(sel.text(&s), "");
        assert!(!sel.contains(0, 0));
    }
}

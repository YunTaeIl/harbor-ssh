use serde_json::{json, Value};

use crate::normalize::normalize;
use crate::windterm::{parse_windterm, WindError};

/// Result of composing an import.
pub enum Outcome {
    /// Recognized mode; serialize this JSON envelope on stdout with exit 0.
    Ok(Value),
    /// Recognized mode with a domain-level error string.
    Domain(&'static str),
    /// Unsupported representation, protocol, or I/O error; exit nonzero.
    Fatal,
}

const MAX_ROWS: usize = 1_000_000;
const MAX_NORMALIZED_OUTPUT: u64 = 64 * 1024 * 1024;
const ROW_OVERHEAD: u64 = 256;

/// Returns true when `basename` has extension `.moba` case-insensitively,
/// matching Node's `path.win32.extname(...).toLowerCase() === '.moba'`
/// behavior. Only the final suffix is considered.
///
/// `extname('..moba') === '.moba'` in Node, while `extname('.moba') === ''`.
fn is_moba_extension(basename: &str) -> bool {
    let Some(dot) = basename.rfind('.') else {
        return false;
    };
    if dot == 0 {
        // `.moba` alone is a hidden filename with no extension.
        return false;
    }
    let ext = &basename[dot..];
    ext.eq_ignore_ascii_case(".moba")
}

/// Emulates Node's `path.win32.parse(basename).name`: strips the final
/// extension only when the dot is not the leading character and the basename
/// is not exactly `..`. A hidden file such as `.moba` has stem `.moba`.
fn js_parse_name(basename: &str) -> &str {
    if basename == ".." {
        return basename;
    }
    match basename.rfind('.') {
        Some(dot) if dot > 0 => &basename[..dot],
        _ => basename,
    }
}

fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{FEFF}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Emulates the JS regex `^\\s*\\[Bookmarks(?:_[^\\]]+)?\\]\\s*$` with the
/// `im` flags over CR, LF, JS LS and PS. Returns true when any line matches.
///
/// Single forward pass over `text.char_indices()` with constant state, so the
/// scan is linear. A pending `_` suffix candidate is remembered while the
/// suffix may span lines; a later `]` validates the trailing whitespace.
fn detect_moba(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut line_leading = true;
    let mut pending_suffix_start: Option<usize> = None;

    for (i, ch) in text.char_indices() {
        if ch == ']' {
            if let Some(start) = pending_suffix_start.take() {
                if i > start && trailing_ok(text, i + 1) {
                    return true;
                }
            }
            // A closing bracket ends any candidate; continue scanning.
            line_leading = false;
            continue;
        }
        if is_line_terminator(ch) {
            line_leading = true;
            continue;
        }
        if line_leading {
            if is_js_whitespace(ch) {
                continue;
            }
            if ch == '[' {
                match bytes.get(i..i + 10) {
                    Some(prefix) if prefix.eq_ignore_ascii_case(b"[Bookmarks") => {
                        match text[i + 10..].chars().next() {
                            Some(']') => {
                                if trailing_ok(text, i + 11) {
                                    return true;
                                }
                            }
                            Some('_') => {
                                if pending_suffix_start.is_none() {
                                    pending_suffix_start = Some(i + 11);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            line_leading = false;
        }
    }
    false
}

/// After a closing `]` at byte offset `idx`, requires only JS whitespace up to
/// a line boundary or EOF. Iterates only until the first non-whitespace char.
fn trailing_ok(text: &str, idx: usize) -> bool {
    for ch in text[idx..].chars() {
        if is_js_whitespace(ch) {
            continue;
        }
        return is_line_terminator(ch);
    }
    true
}

/// Converts a six-field raw array into a normalized value; `None` means skip.
fn convert(raw: &[Value; 6]) -> Option<Value> {
    normalize(raw)
}

fn normalized_size(value: &Value) -> Option<u64> {
    serde_json::to_vec(value).ok().map(|v| v.len() as u64)
}

fn convert_all(records: Vec<[Value; 6]>, base_skipped: u64) -> Result<(Vec<Value>, u64), Outcome> {
    let mut rows: Vec<Value> = Vec::new();
    let mut skipped = base_skipped;
    let mut remaining: u64 = MAX_NORMALIZED_OUTPUT;
    for raw in records {
        match convert(&raw) {
            Some(value) => {
                let size = normalized_size(&value).ok_or(Outcome::Fatal)?;
                let cost = size.checked_add(ROW_OVERHEAD).ok_or(Outcome::Fatal)?;
                remaining = remaining.checked_sub(cost).ok_or(Outcome::Fatal)?;
                rows.push(value);
                if rows.len() > MAX_ROWS {
                    return Err(Outcome::Fatal);
                }
            }
            None => {
                skipped = skipped.saturating_add(1);
            }
        }
    }
    Ok((rows, skipped))
}

/// Composes decoding output into a result envelope for the given basename.
pub fn import(text: &str, basename: &str) -> Outcome {
    let single = is_moba_extension(basename);
    let moba = single || detect_moba(text);

    if moba {
        // The MobaXterm branch MUST use the existing Rust library extraction,
        // never the WindTerm parser.
        let stem = js_parse_name(basename).to_string();
        let req = harbor_session_import::Request {
            text: text.to_owned(),
            single,
            stem,
        };
        let Some(mut value) = harbor_session_import::run(&req) else {
            return Outcome::Fatal;
        };
        let skipped = value.get("skipped").and_then(Value::as_u64).unwrap_or(0);
        let records = match value.get_mut("records").map(std::mem::take) {
            Some(Value::Array(arr)) => arr,
            _ => return Outcome::Fatal,
        };
        let mut raw_records: Vec<[Value; 6]> = Vec::with_capacity(records.len());
        for record in records {
            match serde_json::from_value::<[Value; 6]>(record) {
                Ok(fields) => raw_records.push(fields),
                Err(_) => return Outcome::Fatal,
            }
        }
        match convert_all(raw_records, skipped) {
            Ok((rows, skipped)) => Outcome::Ok(json!({
                "result": {
                    "source": "MobaXterm",
                    "rows": rows,
                    "skipped": skipped
                }
            })),
            Err(outcome) => outcome,
        }
    } else {
        match parse_windterm(text) {
            Ok((records, skipped)) => match convert_all(records, skipped) {
                Ok((rows, skipped)) => Outcome::Ok(json!({
                    "result": {
                        "source": "WindTerm",
                        "rows": rows,
                        "skipped": skipped
                    }
                })),
                Err(outcome) => outcome,
            },
            Err(WindError::InvalidFormat) => Outcome::Domain("invalid-format"),
            Err(WindError::MissingSessions) => Outcome::Domain("missing-sessions"),
            Err(WindError::UnsupportedValue) => Outcome::Fatal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_rules() {
        assert!(is_moba_extension("sessions.moba"));
        assert!(is_moba_extension("SESSIONS.MOBA"));
        assert!(is_moba_extension("a.b.moba"));
        assert!(!is_moba_extension(".moba"));
        assert!(is_moba_extension("..moba"));
        assert!(!is_moba_extension("."));
        assert!(!is_moba_extension(".."));
        assert!(!is_moba_extension("sessions.txt"));
        assert!(!is_moba_extension("moba"));
        assert!(!is_moba_extension("file.moba.bak"));
    }

    #[test]
    fn stem_rules() {
        assert_eq!(js_parse_name("sessions.moba"), "sessions");
        assert_eq!(js_parse_name("a.b.moba"), "a.b");
        assert_eq!(js_parse_name(".moba"), ".moba");
        assert_eq!(js_parse_name("..moba"), ".");
        assert_eq!(js_parse_name("."), ".");
        assert_eq!(js_parse_name(".."), "..");
        assert_eq!(js_parse_name("moba"), "moba");
        assert_eq!(js_parse_name("file.moba.bak"), "file.moba");
    }

    #[test]
    fn detection_basic() {
        assert!(detect_moba("[Bookmarks]\n"));
        assert!(detect_moba("  [bookmarks]  \n"));
        assert!(detect_moba("[Bookmarks_x]\n"));
        assert!(detect_moba("junk\r[Bookmarks]\r\nmore"));
        assert!(!detect_moba("[Bookmarks] trailing"));
        assert!(!detect_moba("[Bookmarks_]"));
        assert!(!detect_moba("x[Bookmarks]"));
        assert!(!detect_moba("[Bookmark]"));
    }

    #[test]
    fn detection_multiline_suffix() {
        assert!(detect_moba("[Bookmarks_a\nb]\n"));
        assert!(detect_moba("[Bookmarks_a\r\nb]\n"));
        assert!(detect_moba("[Bookmarks_a\u{2028}b]\n"));
        assert!(detect_moba("[Bookmarks_a\u{2029}b]\u{2028}"));
    }

    #[test]
    fn detection_js_whitespace() {
        assert!(detect_moba("\u{00A0}[Bookmarks]\u{3000}\n"));
        assert!(detect_moba("\u{FEFF}[Bookmarks]\n"));
        assert!(!detect_moba("\u{0085}[Bookmarks]\n"));
    }

    #[test]
    fn detection_linear_on_unterminated() {
        let mut text = String::from("[Bookmarks");
        for _ in 0..10_000 {
            text.push('a');
        }
        assert!(!detect_moba(&text));
    }

    #[test]
    fn detection_repeated_unterminated() {
        let text = "[Bookmarks_\n".repeat(10_000);
        assert!(!detect_moba(&text));
    }

    #[test]
    fn windterm_invalid_format_txt() {
        match import("not json at all", "x.txt") {
            Outcome::Domain("invalid-format") => {}
            _ => panic!("expected invalid-format"),
        }
    }

    #[test]
    fn windterm_missing_sessions_txt() {
        match import("{}", "x.txt") {
            Outcome::Domain("missing-sessions") => {}
            _ => panic!("expected missing-sessions"),
        }
    }

    #[test]
    fn moba_not_a_bookmark_is_empty_success() {
        match import("not json at all", "x.moba") {
            Outcome::Ok(v) => {
                let result = &v["result"];
                assert_eq!(result["source"], "MobaXterm");
                assert_eq!(result["rows"], json!([]));
                assert_eq!(result["skipped"], json!(0));
            }
            _ => panic!("expected ok"),
        }
    }

    #[test]
    fn moba_single_input_produces_row() {
        let text = "Label=#0#0%example.invalid%22%demo\n";
        match import(text, "single.moba") {
            Outcome::Ok(v) => {
                let result = &v["result"];
                assert_eq!(result["source"], "MobaXterm");
                assert_eq!(result["skipped"], json!(0));
                let rows = result["rows"].as_array().unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["name"], "Label");
                assert_eq!(rows[0]["host"], "example.invalid");
                assert_eq!(rows[0]["port"], 22);
                assert_eq!(rows[0]["user"], "demo");
            }
            _ => panic!("expected ok"),
        }
    }

    #[test]
    fn moba_detected_from_text_with_txt_name() {
        let text = "[Bookmarks]\nLabel=#0#0%example.invalid%22%demo\n";
        match import(text, "sessions.txt") {
            Outcome::Ok(v) => {
                let result = &v["result"];
                assert_eq!(result["source"], "MobaXterm");
                assert_eq!(result["rows"].as_array().unwrap().len(), 1);
            }
            _ => panic!("expected ok"),
        }
    }

    #[test]
    fn moba_hidden_dot_moba_stem_is_dot_moba() {
        let text = "[Bookmarks]\n#0#0%host.invalid%22%u\n";
        match import(text, ".moba") {
            Outcome::Ok(v) => {
                let result = &v["result"];
                assert_eq!(result["source"], "MobaXterm");
                let rows = result["rows"].as_array().unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["name"], ".moba");
                assert_eq!(rows[0]["host"], "host.invalid");
                assert_eq!(rows[0]["user"], "u");
            }
            _ => panic!("expected ok"),
        }
    }

    #[test]
    fn moba_dotdot_stem_is_dot() {
        let text = "#0#0%host.invalid%22%u\n";
        match import(text, "..moba") {
            Outcome::Ok(v) => {
                let result = &v["result"];
                assert_eq!(result["source"], "MobaXterm");
                let rows = result["rows"].as_array().unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["name"], ".");
                assert_eq!(rows[0]["host"], "host.invalid");
                assert_eq!(rows[0]["user"], "u");
            }
            _ => panic!("expected ok"),
        }
    }

    #[test]
    fn windterm_empty_is_ok() {
        match import("", "x.txt") {
            Outcome::Ok(v) => {
                let result = &v["result"];
                assert_eq!(result["source"], "WindTerm");
                assert_eq!(result["rows"], json!([]));
                assert_eq!(result["skipped"], json!(0));
            }
            _ => panic!("expected ok"),
        }
    }
}

//! Pure WindTerm raw extraction ported from the frozen JavaScript baseline.
//!
//! This module only performs the raw extraction step. It does not perform any
//! JavaScript-style normalization; that lives in a separate module. The output
//! is a list of six-element JSON value arrays in `add()` order plus the number of
//! skipped records.

use serde_json::Value;

/// Maximum accepted raw request size (64 MiB).
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Errors returned by [`parse_windterm`].
#[derive(Debug, PartialEq, Eq)]
pub enum WindError {
    /// The input is not a supported session format (malformed JSON).
    InvalidFormat,
    /// No session list could be located in the parsed data.
    MissingSessions,
    /// A valid JS value could not be represented (e.g. excessive allocation).
    UnsupportedValue,
}

/// Parses WindTerm session data.
///
/// Returns a vector of six-element arrays `[label, host, port, user, group, key]`
/// in `add()` order, together with the count of parsed records whose
/// `session.protocol` (uppercased via JS `String()`) is not `SSH`.
///
/// # Errors
///
/// * [`WindError::InvalidFormat`] if the text is not valid JSON in any of the
///   accepted shapes (single JSON document or JSON lines).
/// * [`WindError::MissingSessions`] if the parsed structure does not contain a
///   session list.
/// * [`WindError::UnsupportedValue`] for bounded excessive allocations or valid
///   JS values that cannot be represented.
pub fn parse_windterm(text: &str) -> Result<(Vec<[Value; 6]>, u64), WindError> {
    if text.len() > MAX_INPUT_BYTES {
        return Err(WindError::UnsupportedValue);
    }

    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Ok((Vec::new(), 0));
    }

    let normalized = remove_trailing_commas(trimmed);

    let records = match serde_json::from_str::<Value>(&normalized) {
        Ok(value) => value,
        Err(err) => {
            let full_err = err;
            match parse_json_lines(&normalized) {
                Some(value) => value,
                None => {
                    if is_unsupported_js_error(&full_err) {
                        return Err(WindError::UnsupportedValue);
                    }
                    return Err(WindError::InvalidFormat);
                }
            }
        }
    };

    let list = resolve_session_list(records)?;

    let mut rows: Vec<[Value; 6]> = Vec::new();
    let mut skipped: u64 = 0;

    for record in &list {
        let protocol_value = record.get("session.protocol");
        let protocol_string = js_string(protocol_value).to_uppercase();
        if protocol_string != "SSH" {
            skipped += 1;
            continue;
        }

        let label = record.get("session.label").cloned().unwrap_or(Value::Null);

        let target_raw: String = match record.get("session.target") {
            Some(v) if is_js_truthy(v) => js_string(Some(v)),
            _ => String::new(),
        };
        let mut target = js_trim(&target_raw).to_string();

        let user_value: Value = match record
            .get("ssh.userName")
            .filter(|v| is_js_truthy(v))
            .or_else(|| record.get("ssh.user").filter(|v| is_js_truthy(v)))
        {
            Some(v) => v.clone(),
            None => Value::String(String::new()),
        };
        let mut user: Value = user_value;

        if let Some(at) = target.rfind('@') {
            user = Value::String(target[..at].to_string());
            target = target[at + 1..].to_string();
        }

        let endpoint = parse_endpoint(&target);

        let host_value: Value = match &endpoint {
            Some((host, _)) => Value::String(host.clone()),
            None => Value::String(target.clone()),
        };

        let port_value: Value = match record.get("session.port") {
            Some(v) if is_js_truthy(v) => v.clone(),
            _ => match &endpoint {
                Some((_, port)) => Value::String(port.clone()),
                None => Value::Null,
            },
        };

        let group_value: Value = {
            let raw = match record.get("session.group") {
                Some(v) if is_js_truthy(v) => js_string(Some(v)),
                _ => String::new(),
            };
            Value::String(replace_group_separators(&raw))
        };

        let key_value: Value = record
            .get("ssh.identityFilePath.windows")
            .filter(|v| is_js_truthy(v))
            .or_else(|| {
                record
                    .get("ssh.identityFilePath")
                    .filter(|v| is_js_truthy(v))
            })
            .or_else(|| {
                record
                    .get("ssh.identityFilePtah")
                    .filter(|v| is_js_truthy(v))
            })
            .cloned()
            .unwrap_or(Value::Null);

        rows.push([label, host_value, port_value, user, group_value, key_value]);
    }

    Ok((rows, skipped))
}

/// ECMAScript `String.prototype.trim` semantics.
fn js_trim(s: &str) -> &str {
    let trimmed_start = s.trim_start_matches(is_js_whitespace);
    trimmed_start.trim_end_matches(is_js_whitespace)
}

/// Whether a char is considered whitespace by ECMAScript `trim`.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// Removes trailing commas immediately preceding a closing `}` or `]`, but only
/// when the comma is not inside a string token. The whitespace between the comma
/// and the closing bracket is removed together with the comma.
fn remove_trailing_commas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some((idx, c)) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }

        if c == '"' {
            in_string = true;
            out.push(c);
            continue;
        }

        if c == ',' {
            let rest = &input[idx + 1..];
            let trimmed = rest.trim_start_matches(is_js_whitespace);
            if trimmed.starts_with('}') || trimmed.starts_with(']') {
                // Skip comma and the whitespace run before the closing bracket.
                // Consume chars by absolute UTF-8 byte index, stopping strictly
                // before the closing bracket's byte position.
                let closing_byte = idx + 1 + rest.len() - trimmed.len();
                while let Some(&(next_idx, _)) = chars.peek() {
                    if next_idx >= closing_byte {
                        break;
                    }
                    chars.next();
                }
                continue;
            }
        }

        out.push(c);
    }

    out
}

/// Attempts to parse JSON lines (each line trimmed, with a trailing comma
/// removed). Returns `None` if any line fails to parse or the input is empty.
fn parse_json_lines(input: &str) -> Option<Value> {
    let mut values: Vec<Value> = Vec::new();
    for line in input.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = js_trim(line);
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.strip_suffix(',').unwrap_or(trimmed);
        match serde_json::from_str::<Value>(cleaned) {
            Ok(v) => values.push(v),
            Err(_) => return None,
        }
    }
    if values.is_empty() {
        return None;
    }
    Some(Value::Array(values))
}

/// Resolves the session list from parsed records using the JS baseline logic.
fn resolve_session_list(records: Value) -> Result<Vec<Value>, WindError> {
    let list: Vec<Value> = match records {
        Value::Array(arr) => arr,
        Value::Object(ref obj) => match obj.get("sessions") {
            Some(v) if is_js_truthy(v) => match v {
                Value::Array(arr) => arr.clone(),
                _ => return Err(WindError::MissingSessions),
            },
            _ => vec![records.clone()],
        },
        other => vec![other],
    };

    if !list.is_empty() {
        let has_protocol = list
            .iter()
            .any(|r| r.get("session.protocol").map(is_js_truthy).unwrap_or(false));
        if !has_protocol {
            return Err(WindError::MissingSessions);
        }
    }

    Ok(list)
}

/// Parses an endpoint of the form `host:port` or `[ipv6]:port`.
///
/// Returns `(host, port)` when the target matches the JS regex intent:
/// `^(\[[^\]]+\]|[^:]+):(\d+)$`.
fn parse_endpoint(target: &str) -> Option<(String, String)> {
    // Bracketed IPv6 form: `[` `[^\]]+` `]` `:` `\d+`.
    if target.starts_with('[') {
        if let Some(close) = target.find(']') {
            if close > 1 {
                let after = &target[close + 1..];
                if let Some(port_str) = after.strip_prefix(':') {
                    if is_digits(port_str) {
                        return Some((target[..=close].to_string(), port_str.to_string()));
                    }
                }
            }
        }
        // Fall through to non-colon-host alternative when bracket form fails.
    }

    // Non-bracketed form: `[^:]+` host, then `:`, then digits.
    let mut split_at: Option<usize> = None;
    for (idx, ch) in target.char_indices() {
        if ch == ':' {
            split_at = Some(idx);
            break;
        }
    }
    let idx = split_at?;
    let host = &target[..idx];
    if host.is_empty() {
        return None;
    }
    let port = &target[idx + 1..];
    if !is_digits(port) {
        return None;
    }
    Some((host.to_string(), port.to_string()))
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Replaces group separators. Every `>` becomes `/` with adjacent JS whitespace
/// stripped (whitespace adjacent to `>` is removed on both sides).
fn replace_group_separators(input: &str) -> String {
    let parts: Vec<&str> = input.split('>').collect();
    let mut result: Vec<String> = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let mut piece = *part;
        if i != 0 {
            piece = piece.trim_start_matches(is_js_whitespace);
        }
        if i != parts.len() - 1 {
            piece = piece.trim_end_matches(is_js_whitespace);
        }
        result.push(piece.to_string());
    }
    result.join("/")
}

/// JavaScript `String()` conversion for a JSON value.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => js_array_to_string(arr),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

/// JS `Array.prototype.join(',')` semantics for `String()`.
fn js_array_to_string(arr: &[Value]) -> String {
    arr.iter()
        .map(|v| match v {
            Value::Null => String::new(),
            other => js_string(Some(other)),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// JavaScript truthiness for JSON values.
fn is_js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0 && !f.is_nan()).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) => true,
        Value::Object(_) => true,
    }
}

/// Detects serde errors caused by valid JS edge values that cannot be
/// represented (lone surrogates, recursion limit, number out of range).
fn is_unsupported_js_error(err: &serde_json::Error) -> bool {
    let msg = err.to_string();
    msg.contains("surrogate")
        || msg.contains("unexpected end of hex escape")
        || msg.contains("recursion limit")
        || msg.contains("number out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_array_and_skips_non_ssh() {
        let text = r#"[
            {"session.protocol":"SSH","session.label":"a","session.target":"alice@host:22","session.port":22,"session.group":"g1 > g2","ssh.user":"bob"},
            {"session.protocol":"telnet","session.target":"h:23"}
        ]"#;
        let (rows, skipped) = parse_windterm(text).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r[0], Value::String("a".to_string()));
        assert_eq!(r[1], Value::String("host".to_string()));
        assert_eq!(r[2], Value::Number(22.into()));
        assert_eq!(r[3], Value::String("alice".to_string()));
        assert_eq!(r[4], Value::String("g1/g2".to_string()));
        assert_eq!(r[5], Value::Null);
    }

    #[test]
    fn parses_object_sessions_and_bracketed_endpoint() {
        let text = r#"{"sessions":[{"session.protocol":"ssh","session.label":"x","session.target":"[::1]:2222","ssh.userName":"u"}]}"#;
        let (rows, skipped) = parse_windterm(text).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1], Value::String("[::1]".to_string()));
        assert_eq!(rows[0][2], Value::String("2222".to_string()));
        assert_eq!(rows[0][3], Value::String("u".to_string()));
    }

    #[test]
    fn parses_json_lines_with_trailing_comma() {
        let text = "{\"session.protocol\":\"SSH\",\"session.target\":\"h:22\"},\n{\"session.protocol\":\"SSH\",\"session.target\":\"h2:23\"}";
        let (rows, skipped) = parse_windterm(text).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][1], Value::String("h".to_string()));
        assert_eq!(rows[1][2], Value::String("23".to_string()));
    }

    #[test]
    fn invalid_format_vs_missing_sessions() {
        assert_eq!(
            parse_windterm("not json").unwrap_err(),
            WindError::InvalidFormat
        );
        assert_eq!(
            parse_windterm(r#"{"other":1}"#).unwrap_err(),
            WindError::MissingSessions
        );
    }

    #[test]
    fn trailing_comma_not_removed_inside_string() {
        let text = r#"[{"session.protocol":"SSH","session.label":"a,]","session.target":"h:22"}]"#;
        let (rows, _) = parse_windterm(text).unwrap();
        assert_eq!(rows[0][0], Value::String("a,]".to_string()));
    }

    #[test]
    fn last_at_wins_and_group_without_spaces() {
        let text =
            r#"{"session.protocol":"SSH","session.target":"a@b@h:22","session.group":"x>y"}"#;
        let (rows, _) = parse_windterm(text).unwrap();
        assert_eq!(rows[0][3], Value::String("a@b".to_string()));
        assert_eq!(rows[0][1], Value::String("h".to_string()));
        assert_eq!(rows[0][4], Value::String("x/y".to_string()));
    }

    #[test]
    fn bracketed_endpoint_fallback_to_noncolon_host() {
        let text = r#"{"session.protocol":"SSH","session.target":"[ab]junk:432"}"#;
        let (rows, _) = parse_windterm(text).unwrap();
        assert_eq!(rows[0][1], Value::String("[ab]junk".to_string()));
        assert_eq!(rows[0][2], Value::String("432".to_string()));
    }

    #[test]
    fn group_separator_strips_adjacent_whitespace_only() {
        let text = r#"{"session.protocol":"SSH","session.target":"h","session.group":" a > b "}"#;
        let (rows, _) = parse_windterm(text).unwrap();
        assert_eq!(rows[0][4], Value::String(" a/b ".to_string()));
    }

    #[test]
    fn lone_surrogate_target_is_unsupported() {
        let text = r#"[{"session.protocol":"ssh","session.target":"p\ud800"}]"#;
        assert_eq!(
            parse_windterm(text).unwrap_err(),
            WindError::UnsupportedValue
        );
    }

    #[test]
    fn empty_input_is_valid_zero_rows() {
        let (rows, skipped) = parse_windterm("   ").unwrap();
        assert!(rows.is_empty());
        assert_eq!(skipped, 0);
    }

    #[test]
    fn nonempty_list_requires_truthy_protocol_value() {
        let text = r#"[{"session.protocol":""}]"#;
        assert_eq!(
            parse_windterm(text).unwrap_err(),
            WindError::MissingSessions
        );
    }

    #[test]
    fn string_conversion_of_values() {
        assert_eq!(js_string(Some(&Value::Null)), "null");
        assert_eq!(js_string(Some(&Value::Bool(false))), "false");
        assert_eq!(js_string(Some(&Value::Number(0.into()))), "0");
        assert_eq!(
            js_string(Some(&Value::Array(vec![
                Value::String("a".into()),
                Value::Null
            ]))),
            "a,"
        );
    }

    #[test]
    fn rejects_oversized_input() {
        let text = "x".repeat(MAX_INPUT_BYTES + 1);
        assert_eq!(
            parse_windterm(&text).unwrap_err(),
            WindError::UnsupportedValue
        );
    }

    #[test]
    fn non_ascii_preserved() {
        let text = r#"{"session.protocol":"SSH","session.label":"é✓","session.target":"hé:22"}"#;
        let (rows, _) = parse_windterm(text).unwrap();
        assert_eq!(rows[0][0], Value::String("é✓".to_string()));
        assert_eq!(rows[0][1], Value::String("hé".to_string()));
    }
}

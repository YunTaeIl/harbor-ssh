//! Shared row validation and canonicalization boundary for session imports.
//!
//! Mirrors the JavaScript `add()` helper closely enough for common MobaXterm
//! and WindTerm imports. No I/O and no filesystem access; identity paths are
//! only normalized syntactically.

use serde_json::{Map, Value};

/// Normalize one raw import row.
///
/// Fields are `[name, host, port, user, group, identityFile]`. `null` means
/// absent. Returns a typed object with keys `name`, `host`, `port`, `user`,
/// `group`, `keyFile`, `needsKey`, or `None` for invalid rows.
pub fn normalize(raw: &[Value; 6]) -> Option<Value> {
    let name = js_trim(&js_string(first_truthy(&raw[0], &raw[1]))).to_string();
    let host = strip_brackets(js_trim(&js_string(first_truthy(&raw[1], &EMPTY_STRING))));
    let user = js_trim(&js_string(first_truthy(&raw[3], &EMPTY_STRING))).to_string();

    // `port || 22` uses JS truthiness before coercion.
    let port_value = if js_truthy(&raw[2]) {
        js_number(&raw[2])
    } else {
        22.0
    };

    let group_src = js_string(first_truthy(&raw[4], &EMPTY_STRING));
    let group: Vec<String> = group_src
        .split(['\\', '/'])
        .map(|s| js_trim(s).to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if name.is_empty() || host.is_empty() || !valid_host(&host) {
        return None;
    }
    if !(port_value.is_finite() && port_value.fract() == 0.0) {
        return None;
    }
    if !(1.0..=65535.0).contains(&port_value) {
        return None;
    }
    let port = port_value as i64;

    let (key_file, needs_key) = identity(&raw[5]);

    let mut out = Map::new();
    out.insert("name".into(), Value::String(name));
    out.insert("host".into(), Value::String(host));
    out.insert("port".into(), Value::from(port));
    out.insert("user".into(), Value::String(user));
    out.insert(
        "group".into(),
        Value::Array(group.into_iter().map(Value::String).collect()),
    );
    out.insert("keyFile".into(), Value::String(key_file));
    out.insert("needsKey".into(), Value::Bool(needs_key));
    Some(Value::Object(out))
}

/// ECMAScript truthiness for a JSON value.
pub fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            !(f == 0.0 || f.is_nan())
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// ECMAScript `String(value)` conversion.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(n) => js_number_to_string(n),
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let mut parts = Vec::with_capacity(a.len());
            for item in a {
                match item {
                    Value::Null => parts.push(String::new()),
                    other => parts.push(js_string(other)),
                }
            }
            parts.join(",")
        }
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// ECMAScript `String.prototype.trim` over ASCII and Unicode whitespace.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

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

fn first_truthy<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if js_truthy(a) {
        a
    } else if js_truthy(b) {
        b
    } else {
        &EMPTY_STRING
    }
}

static EMPTY_STRING: Value = Value::String(String::new());

fn strip_brackets(s: &str) -> String {
    if let Some(inner) = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        if !inner.is_empty() && !inner.contains(']') {
            return inner.to_string();
        }
    }
    s.to_string()
}

fn valid_host(host: &str) -> bool {
    !host.chars().any(|c| {
        matches!(c, '\u{0000}'..='\u{001F}')
            || c == '@'
            || c == '/'
            || c == '\\'
            || is_js_whitespace(c)
    })
}

/// ECMAScript `Number(value)` conversion. Non-numeric strings produce NaN.
fn js_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(true) => 1.0,
        Value::Bool(false) => 0.0,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_string_to_number(s),
        Value::Array(a) => js_string_to_number(&js_string(&Value::Array(a.clone()))),
        Value::Object(_) => f64::NAN,
    }
}

fn js_string_to_number(s: &str) -> f64 {
    let t = js_trim(s);
    if t.is_empty() {
        return 0.0;
    }
    if t == "Infinity" || t == "+Infinity" {
        return f64::INFINITY;
    }
    if t == "-Infinity" {
        return f64::NEG_INFINITY;
    }
    // Prefixed radix literals are only permitted without a sign in JS.
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return parse_radix(hex, 16);
    }
    if let Some(oct) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        return parse_radix(oct, 8);
    }
    if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        return parse_radix(bin, 2);
    }
    if !valid_decimal(t) {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

fn parse_radix(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value: f64 = 0.0;
    for c in digits.chars() {
        let d = match c.to_digit(radix) {
            Some(d) => d,
            None => return f64::NAN,
        };
        value = value * radix as f64 + d as f64;
    }
    value
}

fn valid_decimal(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut int_digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        int_digits += 1;
    }
    let mut frac_digits = 0;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            frac_digits += 1;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return false;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let mut exp_digits = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            exp_digits += 1;
        }
        if exp_digits == 0 {
            return false;
        }
    }
    i == bytes.len()
}

fn js_number_to_string(n: &serde_json::Number) -> String {
    format_js_number(n.as_f64().unwrap_or(f64::NAN))
}

fn format_js_number(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f == f64::INFINITY {
        return "Infinity".to_string();
    }
    if f == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    if f == 0.0 {
        return "0".to_string();
    }
    let abs = f.abs();
    if (1e-6..1e21).contains(&abs) {
        let s = format!("{}", f);
        return s;
    }
    // Exponential form outside [1e-6, 1e21).
    let s = format!("{:e}", f);
    if let Some(epos) = s.find(['e', 'E']) {
        let (mant, exp) = s.split_at(epos);
        let exp_str = &exp[1..];
        let (sign, digits) = if let Some(rest) = exp_str.strip_prefix('-') {
            ('-', rest)
        } else if let Some(rest) = exp_str.strip_prefix('+') {
            ('+', rest)
        } else {
            ('+', exp_str)
        };
        let trimmed = digits.trim_start_matches('0');
        let digits = if trimmed.is_empty() { "0" } else { trimmed };
        return format!("{}e{}{}", mant, sign, digits);
    }
    s
}

fn identity(v: &Value) -> (String, bool) {
    let truthy = js_truthy(v);
    let key_file = match v {
        Value::String(s) if drive_qualified(s) && !has_control(s) => win32_normalize(s),
        _ => String::new(),
    };
    let needs_key = truthy && key_file.is_empty();
    (key_file, needs_key)
}

fn drive_qualified(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn has_control(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{0000}'..='\u{001F}'))
}

/// Syntactic Win32 path normalization for a drive-qualified path.
fn win32_normalize(s: &str) -> String {
    let drive = &s[..1];
    let rest = &s[2..];
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split(['\\', '/']) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let mut out = String::with_capacity(s.len());
    out.push_str(drive);
    out.push(':');
    out.push('\\');
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push('\\');
        }
        out.push_str(p);
    }
    let had_trailing = s.ends_with('\\') || s.ends_with('/');
    if had_trailing && !parts.is_empty() {
        out.push('\\');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(name: Value, host: Value, port: Value, user: Value, group: Value, key: Value) -> Value {
        normalize(&[name, host, port, user, group, key]).expect("valid row")
    }

    #[test]
    fn defaults_port_and_accepts_basic_row() {
        let v = row(
            json!(null),
            json!("example.invalid"),
            json!(null),
            json!(null),
            json!("Prod/Web"),
            json!(null),
        );
        assert_eq!(v["name"], json!("example.invalid"));
        assert_eq!(v["port"], json!(22));
        assert_eq!(v["group"], json!(["Prod", "Web"]));
        assert_eq!(v["keyFile"], json!(""));
        assert_eq!(v["needsKey"], json!(false));
    }

    #[test]
    fn string_zero_port_rejects_but_number_zero_defaults() {
        let host = json!("h.invalid");
        assert!(normalize(&[
            json!("n"),
            host.clone(),
            json!("0"),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
        assert_eq!(
            row(
                json!("n"),
                host,
                json!(0),
                json!(null),
                json!(null),
                json!(null)
            )["port"],
            json!(22)
        );
        assert_eq!(
            row(
                json!("n"),
                json!("h.invalid"),
                json!(false),
                json!(null),
                json!(null),
                json!(null)
            )["port"],
            json!(22)
        );
    }

    #[test]
    fn numeric_string_forms_and_whitespace_coercion() {
        let host = json!("h.invalid");
        let p = |s: &str| {
            row(
                json!("n"),
                host.clone(),
                json!(s),
                json!(null),
                json!(null),
                json!(null),
            )["port"]
                .clone()
        };
        assert_eq!(p("22"), json!(22));
        assert_eq!(p(" 22 "), json!(22));
        assert_eq!(p("0x16"), json!(22));
        assert_eq!(p("0o26"), json!(22));
        assert_eq!(p("0b10110"), json!(22));
        assert_eq!(p("2.2e1"), json!(22));
        assert_eq!(p("22.0"), json!(22));
        assert!(normalize(&[
            json!("n"),
            host.clone(),
            json!("2.5"),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
        assert!(normalize(&[
            json!("n"),
            host.clone(),
            json!("65536"),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
        assert!(normalize(&[
            json!("n"),
            host.clone(),
            json!("+0x16"),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
        assert!(normalize(&[
            json!("n"),
            host,
            json!("-0x16"),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
    }

    #[test]
    fn host_rules_brackets_and_controls() {
        let v = row(
            json!("n"),
            json!("[h.invalid]"),
            json!(22),
            json!(null),
            json!(null),
            json!(null),
        );
        assert_eq!(v["host"], json!("h.invalid"));
        for bad in [
            json!("a b"),
            json!("a@b"),
            json!("a/b"),
            json!("a\\b"),
            json!("a\u{1}b"),
        ] {
            assert!(normalize(&[
                json!("n"),
                bad,
                json!(22),
                json!(null),
                json!(null),
                json!(null)
            ])
            .is_none());
        }
        let v = row(
            json!("n"),
            json!("a\u{85}b"),
            json!(22),
            json!(null),
            json!(null),
            json!(null),
        );
        assert_eq!(v["host"], json!("a\u{85}b"));
        assert_eq!(js_trim("\u{85}"), "\u{85}");
        assert!(normalize(&[
            json!("n"),
            json!("a\u{FEFF}b"),
            json!(22),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
    }

    #[test]
    fn unicode_whitespace_trim_and_tab_control() {
        assert_eq!(js_trim("\u{00A0} x \u{00A0}"), "x");
        assert_eq!(js_trim("\u{FEFF}y\u{FEFF}"), "y");
        assert_eq!(js_trim("\t z \t"), "z");
        let v = row(
            json!("\u{00A0}name\u{00A0}"),
            json!("h.invalid"),
            json!(22),
            json!("\tuser\t"),
            json!(null),
            json!(null),
        );
        assert_eq!(v["name"], json!("name"));
        assert_eq!(v["user"], json!("user"));
        assert!(normalize(&[
            json!("n"),
            json!("h\u{0000}"),
            json!(22),
            json!(null),
            json!(null),
            json!(null)
        ])
        .is_none());
    }

    #[test]
    fn identity_file_win32_normalization_and_truthiness() {
        let host = json!("h.invalid");
        let v = row(
            json!("n"),
            host.clone(),
            json!(22),
            json!(null),
            json!(null),
            json!("C:/Keys/../id_rsa"),
        );
        assert_eq!(v["keyFile"], json!("C:\\id_rsa"));
        assert_eq!(v["needsKey"], json!(false));

        let v = row(
            json!("n"),
            host.clone(),
            json!(22),
            json!(null),
            json!(null),
            json!("d:\\a\\.\\b\\..\\c\\"),
        );
        assert_eq!(v["keyFile"], json!("d:\\a\\c\\"));

        let v = row(
            json!("n"),
            host.clone(),
            json!(22),
            json!(null),
            json!(null),
            json!("..\\rel"),
        );
        assert_eq!(v["keyFile"], json!(""));
        assert_eq!(v["needsKey"], json!(true));

        let v = row(
            json!("n"),
            host.clone(),
            json!(22),
            json!(null),
            json!(null),
            json!([]),
        );
        assert_eq!(v["needsKey"], json!(true));

        let v = row(
            json!("n"),
            host,
            json!(22),
            json!(null),
            json!(null),
            json!(false),
        );
        assert_eq!(v["needsKey"], json!(false));
    }

    #[test]
    fn shared_fixture_row() {
        let v = normalize(&[
            json!(false),
            json!("a\u{85}b"),
            json!([22]),
            json!([]),
            json!(null),
            json!(true),
        ])
        .expect("fixture accepted");
        assert_eq!(v["name"], json!("a\u{85}b"));
        assert_eq!(v["host"], json!("a\u{85}b"));
        assert_eq!(v["port"], json!(22));
        assert_eq!(v["user"], json!(""));
        assert_eq!(v["group"], json!([]));
        assert_eq!(v["keyFile"], json!(""));
        assert_eq!(v["needsKey"], json!(true));
    }

    #[test]
    fn array_and_object_string_coercion() {
        assert_eq!(js_string(&json!([1, null, true])), "1,,true");
        assert_eq!(js_string(&json!({})), "[object Object]");
        assert_eq!(js_string(&json!(null)), "null");
        assert!(js_truthy(&json!([])));
        assert!(!js_truthy(&json!(null)));
        assert!(!js_truthy(&json!(0)));
        assert!(js_truthy(&json!("0")));
    }

    #[test]
    fn js_number_formatting_conventions() {
        assert_eq!(format_js_number(1e20), "100000000000000000000");
        assert_eq!(format_js_number(1e21), "1e+21");
        assert_eq!(format_js_number(1e-7), "1e-7");
        assert_eq!(format_js_number(1e-6), "0.000001");
        assert_eq!(format_js_number(0.0), "0");
    }
}

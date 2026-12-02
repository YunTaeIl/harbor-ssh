use serde_json::{json, Value};

mod decoding;
mod file;
mod normalize;
mod preview;
mod windterm;

pub use decoding::decode as decode_text;
pub use file::preview_file;
pub use preview::Outcome;

pub fn preview_bytes(bytes: &[u8], basename: &str) -> Outcome {
    preview::import(&decoding::decode(bytes), basename)
}

const BUDGET: u64 = 64 * 1024 * 1024;

/// ECMAScript `\s` character class (without `\u0085`, with `\uFEFF`).
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// ECMAScript `String.prototype.trim`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

fn is_js_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_bookmarks_section(name: &str) -> bool {
    if name.eq_ignore_ascii_case("bookmarks") {
        return true;
    }
    match name.split_once('_') {
        Some((prefix, suffix)) if prefix.eq_ignore_ascii_case("bookmarks") => {
            !suffix.is_empty() && !suffix.chars().any(is_js_line_terminator)
        }
        _ => false,
    }
}

fn is_section_line(line: &str) -> Option<&str> {
    let t = js_trim(line);
    let inner = t.strip_prefix('[')?.strip_suffix(']')?;
    if inner.is_empty() || inner.contains(']') {
        return None;
    }
    Some(inner)
}

fn js_skip_ws(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

fn is_protected_raw(line: &str) -> bool {
    let rest = js_skip_ws(line);
    if let Some(after) = rest.strip_prefix(';') {
        let after = js_skip_ws(after);
        if let Some(after) = after.strip_prefix("logout") {
            let after = js_skip_ws(after);
            return after.starts_with('#');
        }
        return false;
    }
    rest.starts_with('#')
}

fn parse_logout_prefix(value: &str) -> Option<&str> {
    let after = value.strip_prefix(';')?;
    let after = js_skip_ws(after);
    let after = after.strip_prefix("logout")?;
    Some(js_skip_ws(after))
}

/// /^(?:;\s*logout\s*)?#\d+#([^#]+)/ ; only first 15 percent fields retained.
fn extract_fields(value: &str) -> Option<Vec<&str>> {
    let rest = parse_logout_prefix(value).unwrap_or(value);
    let rest = rest.strip_prefix('#')?;
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let rest = &rest[digits_end..];
    let rest = rest.strip_prefix('#')?;
    let end = rest.find('#').unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some(rest[..end].split('%').take(15).collect())
}

/// Matches /^\s*(.*?)\s*=\s*(.*?)\s*$/ returning (group1, group2).
fn match_pair(line: &str) -> Option<(&str, &str)> {
    let s = js_trim(line);

    let first_terminator = s
        .char_indices()
        .find(|(_, c)| is_js_line_terminator(*c))
        .map(|(i, _)| i);
    let last_terminator = s
        .char_indices()
        .filter(|(_, c)| is_js_line_terminator(*c))
        .map(|(i, _)| i)
        .next_back();

    let (left, right): (&str, &str) = match (first_terminator, last_terminator) {
        (None, None) => {
            let (l, r) = s.split_once('=')?;
            return Some((js_trim(l), js_trim(r)));
        }
        (Some(first), Some(last)) => {
            if first > last {
                return None;
            }
            let lower = s[..last]
                .char_indices()
                .filter(|(_, c)| !is_js_whitespace(*c))
                .map(|(i, _)| i)
                .next_back()
                .unwrap_or(0);
            let upper = first
                + s[first..]
                    .char_indices()
                    .find(|(_, c)| !is_js_whitespace(*c))
                    .map(|(i, _)| i)
                    .unwrap_or(s.len() - first);

            if lower > upper {
                return None;
            }
            let found = s[lower..].find('=')?;
            let index = lower + found;
            if index > upper {
                return None;
            }
            (js_trim(&s[..index]), js_trim(&s[index + 1..]))
        }
        _ => return None,
    };

    Some((left, right))
}

fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive('\n').map(|line| {
        line.strip_suffix('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .unwrap_or(line)
    })
}

pub struct Request {
    pub text: String,
    pub single: bool,
    pub stem: String,
}

pub fn parse_request(v: &Value) -> Option<Request> {
    let obj = v.as_object()?;
    let text = obj.get("text")?.as_str()?.to_string();
    let single = obj.get("single")?.as_bool()?;
    let stem = obj.get("stem")?.as_str()?.to_string();
    Some(Request { text, single, stem })
}

fn cost(fields: [&str; 6]) -> Option<u64> {
    let mut sum: u64 = 0;
    for f in fields {
        sum = sum.checked_add(f.len() as u64)?;
    }
    let scaled = sum.checked_mul(6)?;
    256u64.checked_add(scaled)
}

pub fn run(req: &Request) -> Option<Value> {
    let mut records: Vec<Value> = Vec::new();
    let mut skipped = 0u64;
    let mut remaining: u64 = BUDGET;

    let mut bookmarks = req.single;
    let mut group = String::new();
    let stem = req.stem.as_str();

    for line in split_lines(&req.text) {
        if let Some(section) = is_section_line(line) {
            bookmarks = is_bookmarks_section(section);
            group.clear();
            continue;
        }
        if !bookmarks {
            continue;
        }
        let pair = if is_protected_raw(line) {
            None
        } else {
            match_pair(line)
        };
        if let Some((k, v)) = pair {
            if k.eq_ignore_ascii_case("SubRep") {
                group = v.to_string();
                continue;
            }
        }
        let value: &str = match pair {
            Some((_, v)) if !v.is_empty() => v,
            _ => js_trim(line),
        };
        let Some(fields) = extract_fields(value) else {
            continue;
        };
        if fields[0] != "0" {
            skipped += 1;
            continue;
        }
        let get = |i: usize| -> &str { fields.get(i).copied().unwrap_or("") };
        let name_raw = match pair {
            Some((k, _)) if !k.is_empty() => k,
            _ => stem,
        };
        let user_field = get(3);
        let user = if user_field == "<default>" {
            ""
        } else {
            user_field
        };
        let raw = [name_raw, get(1), get(2), user, group.as_str(), get(14)];
        let amount = cost(raw)?;
        remaining = remaining.checked_sub(amount)?;
        records.push(json!(raw));
    }

    Some(json!({ "records": records, "skipped": skipped }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(text: &str, single: bool, stem: &str) -> Request {
        Request {
            text: text.to_string(),
            single,
            stem: stem.to_string(),
        }
    }

    #[test]
    fn single_basic() {
        let out = run(&req(
            "Label=#0#0%example.invalid%22%<default>",
            true,
            "stem",
        ))
        .unwrap();
        assert_eq!(
            out,
            json!({"records": [["Label", "example.invalid", "22", "", "", ""]], "skipped": 0})
        );
    }

    #[test]
    fn unsupported_and_lowercase_logout() {
        let out = run(&req(
            "#0#1%example.invalid\n; logout #0#0%example.invalid%22%demo",
            true,
            "stem",
        ))
        .unwrap();
        let recs = out["records"].as_array().unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0][1], "example.invalid");
        assert_eq!(out["skipped"], 1);
    }

    #[test]
    fn subrep_and_sections() {
        let text = "[Bookmarks]\nSubRep=folder\n#0#0%one.invalid%22%demo\n[Other]\n#0#0%ignored.invalid\n[Bookmarks_x]\n#0#0%two.invalid%22%demo";
        let out = run(&req(text, false, "stem")).unwrap();
        let recs = out["records"].as_array().unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0][1], "one.invalid");
        assert_eq!(recs[0][4], "folder");
        assert_eq!(recs[1][1], "two.invalid");
        assert_eq!(recs[1][4], "");
    }

    #[test]
    fn separator_after_terminator() {
        let out = run(&req(
            "name=value\u{2028}=#0#0%edge.invalid%22%demo",
            true,
            "stem",
        ))
        .unwrap();
        assert_eq!(
            out,
            json!({"records": [["name=value", "edge.invalid", "22", "demo", "", ""]], "skipped": 0})
        );
    }

    #[test]
    fn trim_js_whitespace() {
        assert_eq!(js_trim("\u{FEFF} x \u{00A0}"), "x");
        assert_eq!(js_trim("\u{0085}x\u{0085}"), "\u{0085}x\u{0085}");
    }
}

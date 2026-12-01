use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::process::ExitCode;

use harbor_session_import::{parse_request, run, Request};
use serde_json::Value;

mod decoding;
mod normalize;
mod preview;
mod windterm;

const MAX_LEGACY_INPUT: u64 = 96 * 1024 * 1024;
const MAX_IMPORT_INPUT: u64 = 64 * 1024 * 1024;
const MAX_OUTPUT: usize = 64 * 1024 * 1024;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => legacy(),
        [flag, basename] if flag == "--import" => {
            let Some(basename) = basename.to_str() else {
                return ExitCode::FAILURE;
            };
            import_mode(basename)
        }
        _ => ExitCode::FAILURE,
    }
}

fn read_bounded(limit: u64) -> Option<Vec<u8>> {
    let stdin = io::stdin();
    let mut lock = stdin.lock();
    let mut buf = Vec::new();
    let mut taken = (&mut lock).take(limit + 1);
    if taken.read_to_end(&mut buf).is_err() {
        return None;
    }
    if buf.len() as u64 > limit {
        return None;
    }
    Some(buf)
}

fn write_line(value: &Value) -> bool {
    let mut out = Vec::new();
    if serde_json::to_writer(&mut out, value).is_err() {
        return false;
    }
    if out.len() > MAX_OUTPUT {
        return false;
    }
    out.push(b'\n');
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(&out).is_ok() && lock.flush().is_ok()
}

fn legacy() -> ExitCode {
    let Some(bytes) = read_bounded(MAX_LEGACY_INPUT) else {
        return ExitCode::FAILURE;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return ExitCode::FAILURE;
    };
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return ExitCode::FAILURE;
    };
    let Some(req) = parse_request(&value) else {
        return ExitCode::FAILURE;
    };
    let Some(result) = run(&req) else {
        return ExitCode::FAILURE;
    };
    if write_line(&result) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn import_mode(basename: &str) -> ExitCode {
    let Some(bytes) = read_bounded(MAX_IMPORT_INPUT) else {
        return ExitCode::FAILURE;
    };
    let text = decoding::decode(&bytes);
    match preview::import(&text, basename) {
        preview::Outcome::Ok(value) => {
            if write_line(&value) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        preview::Outcome::Domain(code) => {
            let envelope = serde_json::json!({ "error": code });
            if write_line(&envelope) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        preview::Outcome::Fatal => ExitCode::FAILURE,
    }
}

/// Builds a legacy [`Request`] for the MobaXterm path.
#[allow(dead_code)]
fn build_request(text: String, single: bool, stem: String) -> Request {
    Request { text, single, stem }
}

#[cfg(test)]
mod tests {
    #[test]
    fn request_shape() {
        let req = super::build_request("t".to_string(), true, ".".to_string());
        assert_eq!(req.text, "t");
        assert!(req.single);
        assert_eq!(req.stem, ".");
    }
}

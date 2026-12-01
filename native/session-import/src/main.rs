use std::io::{self, Read, Write};

use harbor_session_import::{parse_request, run};
use serde_json::Value;

const MAX_INPUT: u64 = 96 * 1024 * 1024;

fn main() {
    let mut input = String::new();
    let stdin = io::stdin();
    let lock = stdin.lock();
    if lock.take(MAX_INPUT + 1).read_to_string(&mut input).is_err() {
        std::process::exit(1);
    }
    if input.len() as u64 > MAX_INPUT {
        std::process::exit(1);
    }
    let value: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(_) => std::process::exit(1),
    };
    let req = match parse_request(&value) {
        Some(r) => r,
        None => std::process::exit(1),
    };
    let Some(out) = run(&req) else {
        std::process::exit(1);
    };
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    if serde_json::to_writer(&mut lock, &out).is_err() || lock.write_all(b"\n").is_err() {
        std::process::exit(1);
    }
}

use std::io::{self, BufRead, Write};

use harbor_byte_pilot::{format_bytes, MAX_INPUT};

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => std::process::exit(1),
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: u64 = match trimmed.parse() {
            Ok(v) if v <= MAX_INPUT => v,
            _ => {
                let _ = writeln!(io::stderr(), "invalid input: {trimmed}");
                std::process::exit(1);
            }
        };
        if writeln!(out, "{}", format_bytes(value)).is_err() {
            std::process::exit(1);
        }
    }
}

//! Offline comparison adapter for the VT screen used by the native host.
use serde_json::{json, Value};
use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let cases: Vec<Value> = serde_json::from_str(&input).unwrap();
    let mut result = Vec::new();
    for case in cases {
        let mut parser = vt100::Parser::new(5, 12, 100);
        for op in case["ops"].as_array().unwrap() {
            if let Some(bytes) = op["bytes"].as_array() {
                let bytes: Vec<u8> = bytes.iter().map(|b| b.as_u64().unwrap() as u8).collect();
                parser.process(&bytes);
            } else {
                parser.screen_mut().set_size(
                    op["rows"].as_u64().unwrap() as u16,
                    op["cols"].as_u64().unwrap() as u16,
                );
            }
        }
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        let (r, c) = screen.cursor_position();
        let mut cells = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                let cell = screen.cell(row, col).unwrap();
                if !cell.contents().is_empty() || cell.is_wide_continuation() {
                    let width = if cell.is_wide_continuation() {
                        0
                    } else if cell.is_wide() {
                        2
                    } else {
                        1
                    };
                    cells.push(json!([row, col, cell.contents(), width]));
                }
            }
        }
        result.push(json!({"cursor":[r,c],"cells":cells}));
    }
    println!("{}", json!(result));
}

//! Local session store for Harbor SSH on Windows.
mod disk;
mod library;
mod sessions;
mod tunnels;
mod vault;
pub use disk::HarborStore;
pub use tunnels::{local_forwards, LocalForward};

use ring::rand::{SecureRandom, SystemRandom};
use std::io;

pub fn host_key_id(host: &str, port: u16) -> String {
    // Match the endpoint keys used by the Electron profile store.
    serde_json::json!([host.to_lowercase(), port]).to_string()
}

pub fn monitors_server(profile: &serde_json::Value) -> bool {
    profile.get("monitor").and_then(serde_json::Value::as_bool) != Some(false)
}

fn new_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("Random number generation failed"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut id = String::with_capacity(36);
    for (i, b) in bytes.iter().enumerate() {
        if [4, 6, 8, 10].contains(&i) {
            id.push('-');
        }
        use std::fmt::Write;
        write!(&mut id, "{b:02x}").expect("writing to String");
    }
    Ok(id)
}

#[cfg(test)]
mod tests;

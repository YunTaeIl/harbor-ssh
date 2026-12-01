//! Local session store for Harbor SSH on Windows.
mod disk;
mod library;
mod sessions;
mod vault;
pub use disk::HarborStore;

use ring::rand::{SecureRandom, SystemRandom};
use std::io;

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

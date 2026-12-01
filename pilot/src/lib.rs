//! Byte-size display formatter matching Harbor SSH's JavaScript `bytes` function.
//!
//! The JavaScript implementation is:
//!
//! ```js
//! function bytes(n) {
//!   const units = ['B','KiB','MiB','GiB','TiB','PiB']
//!   let index = 0
//!   while (n >= 1024 && index < units.length - 1) { n /= 1024; index++ }
//!   return n.toFixed(index ? 1 : 0) + ' ' + units[index]
//! }
//! ```
//!
//! The JS value is a float; `toFixed(1)` rounds half-up on the exact binary
//! value. We reproduce that exactly with integer arithmetic: we scale the
//! input by 1024^index and round `(bytes * 10) / scale` half-up.
//!
//! Supported input domain: `0..=9007199254740991` (JavaScript's safe integer
//! limit). Behavior for larger inputs is not defined; the library does not
//! clamp or reject them.

/// Largest input in the supported domain: JavaScript's safe integer limit.
pub const MAX_INPUT: u64 = 9_007_199_254_740_991;

const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

/// Formats a byte count exactly like the JavaScript `bytes` function.
///
/// Behavior is only defined for `bytes <= MAX_INPUT`.
pub fn format_bytes(bytes: u64) -> String {
    let mut index = 0usize;
    let mut scale: u64 = 1;
    while bytes >= scale.saturating_mul(1024) && index < UNITS.len() - 1 {
        scale *= 1024;
        index += 1;
    }

    if index == 0 {
        return format!("{} {}", bytes, UNITS[0]);
    }

    // Round bytes/scale to one decimal place, half-up.
    // tenths = round(bytes * 10 / scale) = floor((bytes*10 + scale/2) / scale).
    // bytes <= MAX_INPUT, so bytes * 10 fits in u64 comfortably.
    let tenths = (bytes * 10 + scale / 2) / scale;
    let whole = tenths / 10;
    let frac = tenths % 10;
    format!("{}.{} {}", whole, frac, UNITS[index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_is_bytes() {
        assert_eq!(format_bytes(0), "0 B");
    }

    #[test]
    fn small_bytes_integer() {
        assert_eq!(format_bytes(1), "1 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1023), "1023 B");
    }

    #[test]
    fn kib_boundary() {
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1025), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(1024 * 1024 - 1), "1024.0 KiB");
    }

    #[test]
    fn mib_boundary() {
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn gib_boundary() {
        assert_eq!(format_bytes(1024u64.pow(3)), "1.0 GiB");
    }

    #[test]
    fn tib_boundary() {
        assert_eq!(format_bytes(1024u64.pow(4)), "1.0 TiB");
    }

    #[test]
    fn pib_boundary() {
        assert_eq!(format_bytes(1024u64.pow(5)), "1.0 PiB");
    }

    #[test]
    fn max_input_format() {
        // Frozen reference: 9007199254740991 -> 8.0 PiB
        assert_eq!(format_bytes(MAX_INPUT), "8.0 PiB");
    }

    #[test]
    fn round_half_up() {
        // 1.45 KiB -> 1.5, 1.44 KiB -> 1.4 (exact binary-ish via integer math).
        assert_eq!(format_bytes(1485), "1.5 KiB"); // 1485/1024 = 1.450195...
        assert_eq!(format_bytes(1474), "1.4 KiB"); // 1474/1024 = 1.439453...
    }

    #[test]
    fn exact_tie_round_half_up() {
        // Frozen reference: 1280 -> 1.3 KiB (exact tie at 1.25)
        assert_eq!(format_bytes(1280), "1.3 KiB");
    }

    #[test]
    fn tie_half_up() {
        // 1.0498046875 = 1075/1024 rounds down to 1.0; 1076/1024 = 1.05078125 rounds up to 1.1.
        assert_eq!(format_bytes(1075), "1.0 KiB");
        assert_eq!(format_bytes(1076), "1.1 KiB");
    }

    #[test]
    fn no_unit_change_on_rounding() {
        // Frozen reference: 1048575 -> 1024.0 KiB (must not roll to MiB)
        assert_eq!(format_bytes(1048575), "1024.0 KiB");
    }
}

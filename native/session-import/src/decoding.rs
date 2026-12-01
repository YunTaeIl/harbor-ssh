//! Pure byte decoding mirroring Electron's WHATWG `TextDecoder` behavior.
//!
//! Order of attempts:
//! 1. If the first two bytes are a UTF-16LE or UTF-16BE BOM, decode as that
//!    encoding with replacement (unpaired surrogates / odd trailing byte become
//!    U+FFFD) and consume exactly the one leading BOM.
//! 2. Otherwise attempt fatal UTF-8; on success, strip exactly one leading UTF-8
//!    BOM if present.
//! 3. Otherwise attempt fatal EUC-KR.
//! 4. Otherwise fall back to Windows-1252 (never fails, maps every byte).
//!
//! No I/O is performed; callers supply the raw bytes.

use encoding_rs::{EUC_KR, UTF_16BE, UTF_16LE, WINDOWS_1252};

const UTF16LE_BOM: [u8; 2] = [0xFF, 0xFE];
const UTF16BE_BOM: [u8; 2] = [0xFE, 0xFF];
#[cfg(test)]
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Decode arbitrary bytes to a `String` using the same algorithm Electron's
/// `TextDecoder` pipeline uses in the session importer.
pub fn decode(bytes: &[u8]) -> String {
    // 1. BOM-directed UTF-16 decoding (replacement mode).
    if bytes.len() >= 2 {
        match [bytes[0], bytes[1]] {
            UTF16LE_BOM => {
                return UTF_16LE
                    .decode_without_bom_handling(&bytes[2..])
                    .0
                    .into_owned()
            }
            UTF16BE_BOM => {
                return UTF_16BE
                    .decode_without_bom_handling(&bytes[2..])
                    .0
                    .into_owned()
            }
            _ => {}
        }
    }

    // 2. Fatal UTF-8, then strip exactly one leading UTF-8 BOM.
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.strip_prefix('\u{FEFF}').unwrap_or(text).to_owned();
    }

    // 3. Fatal EUC-KR.
    if let Some(text) = EUC_KR
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|decoded| decoded.into_owned())
    {
        return text;
    }

    // 4. Windows-1252 final fallback (never fails).
    WINDOWS_1252
        .decode_without_bom_handling(bytes)
        .0
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16le_bom_decodes_and_consumes_one_bom() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16LE_BOM);
        for unit in [0x0041u16, 0xFEFF, 0x0042] {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode(&bytes), "A\u{FEFF}B");
    }

    #[test]
    fn utf16be_bom_decodes_and_consumes_one_bom() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16BE_BOM);
        for unit in [0x0041u16, 0xFEFF, 0x0042] {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode(&bytes), "A\u{FEFF}B");
    }

    #[test]
    fn utf16le_doubled_leading_bom_preserves_second() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16LE_BOM);
        bytes.extend_from_slice(&0xFEFFu16.to_le_bytes());
        bytes.extend_from_slice(&0x0041u16.to_le_bytes());
        assert_eq!(decode(&bytes), "\u{FEFF}A");
    }

    #[test]
    fn utf16be_doubled_leading_bom_preserves_second() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16BE_BOM);
        bytes.extend_from_slice(&0xFEFFu16.to_be_bytes());
        bytes.extend_from_slice(&0x0041u16.to_be_bytes());
        assert_eq!(decode(&bytes), "\u{FEFF}A");
    }

    #[test]
    fn utf16le_opposing_second_bom_is_not_reinterpreted() {
        // Leading LE BOM, then an encoded BE BOM (0xFFFE) as content, then 'A'.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16LE_BOM);
        bytes.extend_from_slice(&0xFFFEu16.to_le_bytes());
        bytes.extend_from_slice(&0x0041u16.to_le_bytes());
        assert_eq!(decode(&bytes), "\u{FFFE}A");
    }

    #[test]
    fn utf16be_opposing_second_bom_is_not_reinterpreted() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16BE_BOM);
        bytes.extend_from_slice(&0xFFFEu16.to_be_bytes());
        bytes.extend_from_slice(&0x0041u16.to_be_bytes());
        assert_eq!(decode(&bytes), "\u{FFFE}A");
    }

    #[test]
    fn utf16le_unpaired_surrogate_becomes_replacement() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16LE_BOM);
        bytes.extend_from_slice(&0xD800u16.to_le_bytes());
        bytes.extend_from_slice(&0x0041u16.to_le_bytes());
        assert_eq!(decode(&bytes), "\u{FFFD}A");
    }

    #[test]
    fn utf16le_odd_final_byte_becomes_replacement() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF16LE_BOM);
        bytes.extend_from_slice(&0x0041u16.to_le_bytes());
        bytes.push(0x00);
        assert_eq!(decode(&bytes), "A\u{FFFD}");
    }

    #[test]
    fn utf8_bom_is_stripped_once() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&UTF8_BOM);
        bytes.extend_from_slice("hello".as_bytes());
        assert_eq!(decode(&bytes), "hello");
    }

    #[test]
    fn utf8_interior_bom_is_preserved() {
        let text = "a\u{FEFF}b";
        assert_eq!(decode(text.as_bytes()), text);
    }

    #[test]
    fn euc_kr_hangul_and_extension_decodes() {
        let bytes: &[u8] = &[0xC7, 0xD1, 0xB1, 0xB9, b'x'];
        assert_eq!(decode(bytes), "한국x");
    }

    #[test]
    fn fallback_windows_1252() {
        // Isolated 0x93 (invalid EUC-KR lead) followed by ASCII space.
        let bytes: &[u8] = &[0x93, b' '];
        assert_eq!(decode(bytes), "\u{201C} ");
    }

    #[test]
    fn empty_input_is_empty() {
        assert_eq!(decode(&[]), "");
    }

    #[test]
    fn lone_high_byte_falls_back_to_windows_1252() {
        assert_eq!(decode(&[0xFF]), "\u{00FF}");
    }

    #[test]
    fn utf16_requires_two_bytes_for_bom() {
        assert_eq!(decode(&[0xFF]), "\u{00FF}");
    }
}

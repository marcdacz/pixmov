//! Platform-specific lossless path byte encoding for index storage.
//!
//! Unix paths are arbitrary byte strings, so they roundtrip through their
//! raw OS bytes. Windows paths are UTF-16 sequences that may contain
//! unpaired surrogate code units for file names that are not valid
//! Unicode; converting them through lossy UTF-8 conversions would corrupt
//! such names. On Windows the path's UTF-16 code units are therefore
//! encoded as WTF-8: standard UTF-8 for valid scalar values, plus a
//! 3-byte form that preserves unpaired surrogate code units losslessly.
//!
//! The destination fingerprint index stores relative paths with this
//! encoding, so this module is the single place where path bytes cross
//! the platform boundary.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Serialize a path to its raw platform bytes.
///
/// On Unix this is the path's raw OS byte string. On Windows this is the
/// WTF-8 encoding of the path's UTF-16 code units (unpaired surrogates are
/// preserved). [`path_from_bytes`] is the inverse operation.
pub(crate) fn path_to_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        wtf8_encode(&path.as_os_str().encode_wide().collect::<Vec<u16>>())
    }
}

/// Reconstruct a path from raw platform bytes produced by [`path_to_bytes`].
pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(bytes.to_vec()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        PathBuf::from(OsString::from_wide(&wtf8_decode(bytes)))
    }
}

/// Rewrite the Windows path separator in `path` to `/`.
///
/// On non-Windows platforms the path is returned unchanged, because Unix
/// filenames may legitimately contain backslashes. On Windows, every UTF-16
/// backslash unit (0x5C) is rewritten to a forward slash (0x2F); all other
/// code units, including unpaired surrogates, are preserved. This keeps the
/// relative paths stored in the index in the portable `/` form.
pub(crate) fn portable_relative_path(path: PathBuf) -> PathBuf {
    #[cfg(not(windows))]
    {
        path
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .map(|unit| if unit == 0x5C { 0x2F } else { unit })
            .collect();
        PathBuf::from(OsString::from_wide(&units))
    }
}

/// Encode UTF-16 code units as WTF-8 bytes.
///
/// Valid surrogate pairs become standard 4-byte UTF-8 scalar encodings.
/// Unpaired surrogate code units (U+D800..=U+DFFF) become the 3-byte
/// sequence `0xE0 | cp >> 12`, `0x80 | (cp >> 6) & 0x3F`,
/// `0x80 | cp & 0x3F`, preserving the code unit losslessly. All other
/// code units become standard UTF-8.
#[cfg_attr(not(windows), allow(dead_code))]
fn wtf8_encode(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        if (0xD800..=0xDBFF).contains(&unit)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            // Valid surrogate pair: encode the paired scalar value as UTF-8.
            let scalar =
                0x1_0000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(units[i + 1]) - 0xDC00);
            push_utf8(&mut out, scalar);
            i += 2;
        } else if (0xD800..=0xDFFF).contains(&unit) {
            // Unpaired surrogate: preserve the code unit with a 3-byte form.
            let cp = u32::from(unit);
            out.push(0xE0 | ((cp >> 12) as u8));
            out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
            out.push(0x80 | (cp & 0x3F) as u8);
            i += 1;
        } else {
            push_utf8(&mut out, u32::from(unit));
            i += 1;
        }
    }
    out
}

/// Decode WTF-8 bytes back into UTF-16 code units.
///
/// Standard UTF-8 sequences decode to the matching code units. 3-byte
/// sequences decoding to U+D800..=U+DFFF are unpaired surrogate code units
/// and are preserved as-is. 4-byte sequences are split into surrogate
/// pairs. Malformed bytes map to U+FFFD and always advance by one byte, so
/// decoding never stalls.
#[cfg_attr(not(windows), allow(dead_code))]
fn wtf8_decode(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let lead = bytes[i];
        let len = if lead < 0x80 {
            1
        } else if (0xC2..=0xDF).contains(&lead) {
            2
        } else if (0xE0..=0xEF).contains(&lead) {
            3
        } else if (0xF0..=0xF4).contains(&lead) {
            4
        } else {
            // Continuation byte as lead, overlong 0xC0/0xC1 lead, or an
            // out-of-range lead: replacement character, advance one byte.
            out.push(0xFFFD);
            i += 1;
            continue;
        };
        let rest = &bytes[i + 1..];
        if rest.len() < len - 1 || !rest[..len - 1].iter().all(|b| b & 0xC0 == 0x80) {
            // Truncated or invalid continuation bytes: replacement character,
            // advance one byte.
            out.push(0xFFFD);
            i += 1;
            continue;
        }
        let cont = &rest[..len - 1];
        let cp = match len {
            1 => u32::from(lead),
            2 => (u32::from(lead & 0x1F) << 6) | u32::from(cont[0] & 0x3F),
            3 => {
                (u32::from(lead & 0x0F) << 12)
                    | (u32::from(cont[0] & 0x3F) << 6)
                    | u32::from(cont[1] & 0x3F)
            }
            _ => {
                (u32::from(lead & 0x07) << 18)
                    | (u32::from(cont[0] & 0x3F) << 12)
                    | (u32::from(cont[1] & 0x3F) << 6)
                    | u32::from(cont[2] & 0x3F)
            }
        };
        let overlong = (len == 2 && cp < 0x80)
            || (len == 3 && cp < 0x800)
            || (len == 4 && !(0x1_0000..=0x10_FFFF).contains(&cp));
        if overlong {
            out.push(0xFFFD);
            i += 1;
            continue;
        }
        if len == 4 {
            // Paired scalar value: split back into a surrogate pair.
            let scalar = cp - 0x1_0000;
            out.push(0xD800 + ((scalar >> 10) as u16));
            out.push(0xDC00 + ((scalar & 0x3FF) as u16));
        } else {
            // ASCII, BMP, or a WTF-8 unpaired surrogate code unit.
            out.push(cp as u16);
        }
        i += len;
    }
    out
}

/// Append a valid Unicode scalar value (never a surrogate) as standard UTF-8.
#[cfg_attr(not(windows), allow(dead_code))]
fn push_utf8(out: &mut Vec<u8>, scalar: u32) {
    if scalar < 0x80 {
        out.push(scalar as u8);
    } else if scalar < 0x800 {
        out.push(0xC0 | ((scalar >> 6) as u8));
        out.push(0x80 | (scalar & 0x3F) as u8);
    } else if scalar < 0x1_0000 {
        out.push(0xE0 | ((scalar >> 12) as u8));
        out.push(0x80 | ((scalar >> 6) & 0x3F) as u8);
        out.push(0x80 | (scalar & 0x3F) as u8);
    } else {
        out.push(0xF0 | ((scalar >> 18) as u8));
        out.push(0x80 | ((scalar >> 12) & 0x3F) as u8);
        out.push(0x80 | ((scalar >> 6) & 0x3F) as u8);
        out.push(0x80 | (scalar & 0x3F) as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::{path_from_bytes, path_to_bytes, portable_relative_path, wtf8_decode, wtf8_encode};
    use std::path::{Path, PathBuf};

    #[test]
    fn portable_relative_path_normalizes_separators() {
        // Unix filenames may contain backslashes, so Unix paths are never
        // rewritten.
        #[cfg(unix)]
        {
            let path = PathBuf::from("a\\b\\c.jpg");
            assert_eq!(portable_relative_path(path.clone()), path);
        }
        // Windows rewrites every backslash unit to `/` and preserves all
        // other units, including unpaired surrogates.
        #[cfg(windows)]
        {
            use std::ffi::OsString;
            use std::os::windows::ffi::{OsStrExt, OsStringExt};
            // "a\b\uD800/c" -> "a/b\uD800/c"
            let units: Vec<u16> = vec![0x61, 0x5C, 0x62, 0xD800, 0x2F, 0x63];
            let path = PathBuf::from(OsString::from_wide(&units));
            let out = portable_relative_path(path);
            let got: Vec<u16> = out.as_os_str().encode_wide().collect();
            assert_eq!(got, vec![0x61, 0x2F, 0x62, 0xD800, 0x2F, 0x63]);
        }
    }

    #[test]
    fn ascii_and_unicode_paths_roundtrip() {
        for text in [
            "a",
            "a/b.jpg",
            "with space/file name.txt",
            "café/über.jpg",
            "日本語/写真.JPG",
            "emoji_🎉_shot.jpg",
        ] {
            let path = Path::new(text);
            let bytes = path_to_bytes(path);
            assert_eq!(
                path_from_bytes(&bytes),
                path,
                "roundtrip failed for {text:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_raw_bytes_roundtrip() {
        use std::ffi::OsString;
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        // Raw byte sequences, valid and invalid UTF-8 alike. Unix paths must
        // roundtrip byte-for-byte through the blob encoding.
        let raw_cases: Vec<Vec<u8>> = vec![
            b"a/b.jpg".to_vec(),
            vec![b'b', 0xff, b'.'],
            vec![0x80, 0x81, 0xfe, 0xff],
            vec![0xc3, 0xa9],       // valid UTF-8 "é"
            vec![0xed, 0xa0, 0x80], // UTF-8-encoded surrogate, invalid as UTF-8
            vec![0x61, 0x00],       // embedded NUL (still a valid OsString)
        ];
        for raw in raw_cases {
            let os = OsString::from_vec(raw.clone());
            let path = PathBuf::from(&os);
            assert_eq!(path.as_os_str().as_bytes(), raw.as_slice());
            assert_eq!(path_to_bytes(&path), raw);
            assert_eq!(path_from_bytes(&raw), path);
        }
    }

    #[test]
    fn wtf8_roundtrips_utf16_code_units() {
        let cases: Vec<Vec<u16>> = vec![
            vec![0x61, 0x62, 0x63], // "abc"
            "café".encode_utf16().collect(),
            vec![0x4e2d, 0x6587],             // "中文"
            vec![0xd83c, 0xdf89],             // valid surrogate pair (U+1F389)
            vec![0xd800],                     // lone high surrogate
            vec![0xdfff],                     // lone low surrogate
            vec![0xd800, 0x61],               // high surrogate, then non-low
            vec![0x61, 0xd800, 0xdf89, 0x62], // pair embedded among BMP units
        ];
        for units in &cases {
            let encoded = wtf8_encode(units);
            assert_eq!(
                wtf8_decode(&encoded),
                *units,
                "roundtrip failed for {units:?}"
            );
        }
    }

    #[test]
    fn wtf8_unpaired_surrogate_uses_three_byte_form() {
        // U+D800 -> 0xE0|cp>>12, 0x80|(cp>>6)&0x3F, 0x80|cp&0x3F.
        assert_eq!(wtf8_encode(&[0xd800]), vec![0xed, 0xa0, 0x80]);
        assert_eq!(wtf8_encode(&[0xdfff]), vec![0xed, 0xbf, 0xbf]);
        // Valid pairs use standard 4-byte UTF-8.
        assert_eq!(wtf8_encode(&[0xd83c, 0xdf89]), "🎉".as_bytes());
        // BMP non-surrogates use standard UTF-8.
        assert_eq!(wtf8_encode(&[0xe9]), vec![0xc3, 0xa9]);
    }

    #[test]
    fn wtf8_decode_maps_malformed_bytes_to_replacement() {
        // Each malformed byte maps to U+FFFD and decoding always advances.
        // A truncated sequence yields one U+FFFD, then its leftover
        // continuation bytes decode as invalid leads (more U+FFFDs).
        assert_eq!(wtf8_decode(&[0x80]), vec![0xfffd]);
        assert_eq!(wtf8_decode(&[0xc0, 0x80]), vec![0xfffd, 0xfffd]);
        assert_eq!(wtf8_decode(&[0xe0]), vec![0xfffd]);
        assert_eq!(wtf8_decode(&[0xf0, 0x9f]), vec![0xfffd, 0xfffd]);
        assert_eq!(wtf8_decode(&[0xed, 0xa0]), vec![0xfffd, 0xfffd]);
        assert_eq!(wtf8_decode(&[0xe0, 0x80, 0x80]), vec![0xfffd; 3]); // overlong NUL
        assert_eq!(wtf8_decode(&[0xf7, 0x80, 0x80, 0x80]), vec![0xfffd; 4]); // out of range
    }

    #[cfg(windows)]
    #[test]
    fn windows_wtf8_path_roundtrip() {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        // Unpaired surrogate code units survive encode/decode losslessly.
        let units: Vec<u16> = vec![0x43, 0x3a, 0xd800, 0x62]; // "C:\uD800b"
        let path = PathBuf::from(OsString::from_wide(&units));
        let bytes = path_to_bytes(&path);
        assert_eq!(bytes, vec![0x43, 0x3a, 0xed, 0xa0, 0x80, 0x62]);
        assert_eq!(path_from_bytes(&bytes), path);

        // Valid surrogate pairs roundtrip as standard UTF-8.
        let pair: Vec<u16> = vec![0xd83c, 0xdf89];
        let path2 = PathBuf::from(OsString::from_wide(&pair));
        let bytes2 = path_to_bytes(&path2);
        assert_eq!(bytes2, "🎉".as_bytes());
        assert_eq!(path_from_bytes(&bytes2), path2);

        // The wide view matches the raw code units.
        assert_eq!(path.as_os_str().encode_wide().collect::<Vec<u16>>(), units);
    }
}

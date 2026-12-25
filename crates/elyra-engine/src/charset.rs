//! `CONVERT(x USING charset)`, `CAST(x AS CHAR(n) [CHARACTER SET charset])`
//! and the bytes a string has in another character set.
//!
//! Every string here is UTF-8. One converted to another character set keeps
//! the characters that set has and gets `?` for the others, as in MySQL, and
//! is still kept as UTF-8. Its bytes in that set are what `HEX`, `LENGTH` and
//! a conversion to binary read ([`encoded`]), so `CONVERT(CAST(CONVERT(c
//! USING latin1) AS BINARY) USING utf8mb4)` mends twice-encoded text.

use std::borrow::Cow;

use elyra_core::{Error, Result, Schema, Value};
use sqlparser::ast::{Expr, ObjectName};

use crate::diag;

/// MySQL's character sets and the default collation of each.
const CHARSETS: &[(&str, &str)] = &[
    ("armscii8", "armscii8_general_ci"),
    ("ascii", "ascii_general_ci"),
    ("big5", "big5_chinese_ci"),
    ("binary", "binary"),
    ("cp1250", "cp1250_general_ci"),
    ("cp1251", "cp1251_general_ci"),
    ("cp1256", "cp1256_general_ci"),
    ("cp1257", "cp1257_general_ci"),
    ("cp850", "cp850_general_ci"),
    ("cp852", "cp852_general_ci"),
    ("cp866", "cp866_general_ci"),
    ("cp932", "cp932_japanese_ci"),
    ("dec8", "dec8_swedish_ci"),
    ("eucjpms", "eucjpms_japanese_ci"),
    ("euckr", "euckr_korean_ci"),
    ("gb18030", "gb18030_chinese_ci"),
    ("gb2312", "gb2312_chinese_ci"),
    ("gbk", "gbk_chinese_ci"),
    ("geostd8", "geostd8_general_ci"),
    ("greek", "greek_general_ci"),
    ("hebrew", "hebrew_general_ci"),
    ("hp8", "hp8_english_ci"),
    ("keybcs2", "keybcs2_general_ci"),
    ("koi8r", "koi8r_general_ci"),
    ("koi8u", "koi8u_general_ci"),
    ("latin1", "latin1_swedish_ci"),
    ("latin2", "latin2_general_ci"),
    ("latin5", "latin5_turkish_ci"),
    ("latin7", "latin7_general_ci"),
    ("macce", "macce_general_ci"),
    ("macroman", "macroman_general_ci"),
    ("sjis", "sjis_japanese_ci"),
    ("swe7", "swe7_swedish_ci"),
    ("tis620", "tis620_thai_ci"),
    ("ucs2", "ucs2_general_ci"),
    ("ujis", "ujis_japanese_ci"),
    ("utf16", "utf16_general_ci"),
    ("utf16le", "utf16le_general_ci"),
    ("utf32", "utf32_general_ci"),
    ("utf8", "utf8mb3_general_ci"),
    ("utf8mb3", "utf8mb3_general_ci"),
    ("utf8mb4", "utf8mb4_0900_ai_ci"),
];

/// The characters of windows-1252's bytes 0x80 to 0x9F, which MySQL's latin1
/// is; the five it leaves open are the control characters.
const LATIN1_HIGH: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// The default collation of the character set `name`; 1115 for one MySQL has
/// not.
pub(crate) fn default_collation(name: &ObjectName) -> Result<&'static str> {
    Ok(find(name)?.1)
}

fn find(name: &ObjectName) -> Result<(&'static str, &'static str)> {
    let name = name.0.last().map_or("", |part| part.value.as_str());
    let of = |(charset, _): &&(&str, &str)| charset.eq_ignore_ascii_case(name);
    CHARSETS
        .iter()
        .find(of)
        .copied()
        .ok_or_else(|| Error::Raised(1115, format!("Unknown character set: '{name}'")))
}

/// The byte `c` is in latin1.
fn latin1(c: char) -> Option<u8> {
    match u32::from(c) {
        n @ (0..=0x7F | 0xA0..=0xFF) => Some(n as u8),
        _ => {
            let at = LATIN1_HIGH.iter().position(|high| *high == c)?;
            Some(0x80 + at as u8)
        }
    }
}

/// Whether the character set has `c`; `None` where that is not known here.
fn has(charset: &str, c: char) -> Option<bool> {
    match charset {
        "utf8mb4" | "utf16" | "utf16le" | "utf32" | "gb18030" => Some(true),
        "utf8" | "utf8mb3" | "ucs2" => Some(u32::from(c) <= 0xFFFF),
        "latin1" => Some(latin1(c).is_some()),
        "ascii" => Some(c.is_ascii()),
        _ if c.is_ascii() && charset != "swe7" => Some(true),
        _ => None,
    }
}

fn unsupported(charset: &str) -> Error {
    Error::Unsupported(format!(
        "characters beyond ASCII in the character set {charset}"
    ))
}

/// `text` with `?` for each character `charset` does not have.
fn within<'t>(text: &'t str, charset: &str) -> Result<Cow<'t, str>> {
    let mut whole = true;
    for c in text.chars().filter(|c| charset == "swe7" || !c.is_ascii()) {
        whole &= has(charset, c).ok_or_else(|| unsupported(charset))?;
    }
    if whole {
        return Ok(Cow::Borrowed(text));
    }
    let or_mark = |c| {
        if has(charset, c) == Some(true) {
            c
        } else {
            '?'
        }
    };
    Ok(Cow::Owned(text.chars().map(or_mark).collect()))
}

/// 1300 for the bytes of `bytes` from the first that is no character on.
fn invalid(charset: &str, bytes: &[u8]) {
    diag::warning(1300, || {
        let charset = if charset == "utf8" {
            "utf8mb3"
        } else {
            charset
        };
        let shown: String = bytes.iter().take(3).map(|b| format!("{b:02X}")).collect();
        format!("Invalid {charset} character string: '{shown}'")
    });
}

/// `bytes` read as UTF-8: NULL with 1300 when they are not.
pub(crate) fn text(bytes: Vec<u8>) -> Value {
    match String::from_utf8(bytes) {
        Ok(text) => Value::Text(text),
        Err(error) => {
            invalid(
                "utf8mb4",
                &error.as_bytes()[error.utf8_error().valid_up_to()..],
            );
            Value::Null
        }
    }
}

/// The string the bytes `bytes` are in `charset`.
fn decoded(bytes: Vec<u8>, charset: &str) -> Result<Value> {
    let wide = |width: usize, unit: fn(&[u8]) -> u32| -> Value {
        // The first character is filled up with zeros.
        let missing = bytes.len().next_multiple_of(width) - bytes.len();
        let mut filled = vec![0; missing];
        filled.extend_from_slice(&bytes);
        let units: Vec<u32> = filled.chunks_exact(width).map(unit).collect();
        let text: Option<String> = match width {
            4 => units.iter().map(|n| char::from_u32(*n)).collect(),
            _ => char::decode_utf16(units.iter().map(|n| *n as u16))
                .collect::<std::result::Result<_, _>>()
                .ok(),
        };
        text.map_or_else(
            || {
                invalid(charset, &bytes);
                Value::Null
            },
            Value::Text,
        )
    };
    Ok(match charset {
        "utf8mb4" => text(bytes),
        "utf8" | "utf8mb3" => {
            let read = std::str::from_utf8(&bytes);
            let end = match read {
                Ok(text) => text
                    .char_indices()
                    .find(|(_, c)| c.len_utf8() > 3)
                    .map(|(i, _)| i),
                Err(error) => Some(error.valid_up_to()),
            };
            match end {
                Some(at) => {
                    invalid(charset, &bytes[at..]);
                    Value::Null
                }
                None => text(bytes),
            }
        }
        "latin1" => Value::Text(
            bytes
                .iter()
                .map(|b| match b {
                    0x80..=0x9F => LATIN1_HIGH[usize::from(b - 0x80)],
                    b => char::from(*b),
                })
                .collect(),
        ),
        "ascii" => {
            for (at, _) in bytes
                .iter()
                .enumerate()
                .filter(|(_, b)| !b.is_ascii())
                .take(1)
            {
                let end = bytes[at..].iter().position(u8::is_ascii);
                invalid(charset, &bytes[at..end.map_or(bytes.len(), |n| at + n)]);
            }
            let or_mark = |b: &u8| if b.is_ascii() { char::from(*b) } else { '?' };
            Value::Text(bytes.iter().map(or_mark).collect())
        }
        "ucs2" | "utf16" => wide(2, |b| u32::from(b[0]) << 8 | u32::from(b[1])),
        "utf16le" => wide(2, |b| u32::from(b[1]) << 8 | u32::from(b[0])),
        "utf32" => wide(4, |b| b.iter().fold(0, |n, b| n << 8 | u32::from(*b))),
        _ if bytes.is_ascii() && charset != "swe7" => text(bytes),
        _ => return Err(unsupported(charset)),
    })
}

/// `CONVERT(value USING charset)`.
pub(crate) fn convert(value: Value, charset: &ObjectName) -> Result<Value> {
    let (charset, _) = find(charset)?;
    Ok(match value {
        Value::Null => Value::Null,
        Value::Bytes(bytes) if charset == "binary" => Value::Bytes(bytes),
        Value::Bytes(bytes) => decoded(bytes, charset)?,
        other => {
            let text = match other {
                Value::Text(text) => text,
                other => other.to_wire_string().unwrap_or_default(),
            };
            match charset {
                "binary" => Value::Bytes(text.into_bytes()),
                "utf8mb4" => Value::Text(text),
                _ => Value::Text(within(&text, charset)?.into_owned()),
            }
        }
    })
}

/// `value` cut to the `length` of a `CHAR(length)`, with MySQL's 1292.
pub(crate) fn cut(text: String, length: Option<u64>) -> Result<String> {
    let Some(length) = length else {
        return Ok(text);
    };
    let end = usize::try_from(length)
        .ok()
        .and_then(|n| text.char_indices().nth(n))
        .map(|(at, _)| at);
    let Some(end) = end else {
        return Ok(text);
    };
    diag::warn_or_fail(1292, || {
        format!("Truncated incorrect CHAR({length}) value: '{text}'")
    })?;
    Ok(text[..end].to_string())
}

/// Whether `function` reads the bytes of its first argument.
pub(crate) fn reads_bytes(function: &str) -> bool {
    matches!(
        function,
        "hex"
            | "length"
            | "octet_length"
            | "bit_length"
            | "ascii"
            | "ord"
            | "md5"
            | "sha"
            | "sha1"
            | "sha2"
            | "crc32"
            | "to_base64"
            | "compress"
            | "aes_encrypt"
            | "aes_decrypt"
    )
}

/// The bytes the string `e` has in the character set it is converted to, when
/// it is converted to one whose bytes are not UTF-8's.
pub(crate) fn encoded(e: &Expr, schema: &Schema, row: &[Value]) -> Option<Result<Value>> {
    let charset = match e {
        Expr::Nested(e) => return encoded(e, schema, row),
        Expr::Convert {
            charset: Some(charset),
            ..
        } => charset,
        _ => return None,
    };
    let charset = match find(charset) {
        Ok((charset, _)) => charset,
        Err(error) => return Some(Err(error)),
    };
    if matches!(charset, "utf8" | "utf8mb3" | "utf8mb4" | "binary" | "ascii") {
        return None;
    }
    let text = match crate::predicate::eval_row(e, schema, row) {
        Ok(Value::Text(text)) => text,
        other => return Some(other),
    };
    let bytes = match charset {
        "latin1" => text.chars().map(|c| latin1(c).unwrap_or(b'?')).collect(),
        "ucs2" | "utf16" => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        "utf16le" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        "utf32" => text
            .chars()
            .flat_map(|c| u32::from(c).to_be_bytes())
            .collect(),
        _ if text.is_ascii() => text.into_bytes(),
        _ => return Some(Err(unsupported(charset))),
    };
    Some(Ok(Value::Bytes(bytes)))
}

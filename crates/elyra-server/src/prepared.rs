//! Prepared-statement support.
//!
//! ElyraSQL implements `COM_STMT_PREPARE`/`EXECUTE` by counting `?`
//! placeholders at prepare time and rendering the bound parameters as SQL
//! literals at execute time. A statement the engine can plan
//! (`Engine::prepare_plan`, given the text with its placeholders numbered by
//! [`number_placeholders`]) is parsed once, and each execution puts the
//! literals into the parsed statement; any other is run with the literals
//! substituted into its text ([`bind`]), quoted and escaped so it stays
//! injection-safe.

use elyra_wire::ValueInner;

pub use elyra_engine::params::{bind, bind_values, count_placeholders, number_placeholders};

/// Render a bound parameter value as a SQL literal.
///
/// A negative number starts with a space. Put after a minus in the text --
/// `SELECT ?-?`, `SELECT -?` -- a bare `-2` made `3--2`, and `--` starts a
/// comment: the statement answered 3 instead of 5, without an error, and
/// `-?` with -4 failed to parse.
pub fn value_to_literal(v: ValueInner<'_>) -> String {
    match v {
        ValueInner::NULL => "NULL".to_string(),
        ValueInner::Int(i) if i < 0 => format!(" {i}"),
        ValueInner::Int(i) => i.to_string(),
        ValueInner::UInt(u) => u.to_string(),
        ValueInner::Double(d) if d.is_sign_negative() => format!(" {d}"),
        ValueInner::Double(d) => d.to_string(),
        ValueInner::Bytes(b) => quote(b),
        // Temporal parameters arrive as MySQL binary encodings; decode them to
        // string literals the engine can coerce.
        ValueInner::Date(b) | ValueInner::Datetime(b) => datetime_literal(b),
        ValueInner::Time(b) => time_literal(b),
    }
}

/// Why a `LIMIT ?` value of `COM_STMT_EXECUTE` is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum LimitValueError {
    /// A negative integer: 1690.
    Negative,
    /// A floating-point number: 1210.
    NotInteger,
    /// A value of another type (a date, a time): left to the evaluation.
    Other,
}

/// A `LIMIT ?` value of `COM_STMT_EXECUTE`, as MySQL 8.4.3 reads it: an
/// integer as it is (a negative one is refused), NULL as 0, and a string by
/// its leading integer, as `strtoull` reads it -- `'2abc'` is 2, `'abc'` 0,
/// `'-1'` the unsigned number of the same bits, one too big the largest.
pub fn limit_value(value: &ValueInner<'_>) -> Result<u64, LimitValueError> {
    match value {
        ValueInner::NULL => Ok(0),
        ValueInner::Int(i) if *i < 0 => Err(LimitValueError::Negative),
        ValueInner::Int(i) => Ok(*i as u64),
        ValueInner::UInt(u) => Ok(*u),
        ValueInner::Double(_) => Err(LimitValueError::NotInteger),
        ValueInner::Bytes(b) => Ok(leading_unsigned(b)),
        _ => Err(LimitValueError::Other),
    }
}

/// The leading integer of `text`, as C's `strtoull` reads it: after white
/// space and a sign, the digits; a negative one wraps, one too big is the
/// largest.
fn leading_unsigned(text: &[u8]) -> u64 {
    let mut at = 0;
    while text.get(at).is_some_and(|c| c.is_ascii_whitespace()) {
        at += 1;
    }
    let negative = match text.get(at) {
        Some(b'-') => {
            at += 1;
            true
        }
        Some(b'+') => {
            at += 1;
            false
        }
        _ => false,
    };
    let mut n: u64 = 0;
    while let Some(digit) = text.get(at).filter(|c| c.is_ascii_digit()) {
        match n
            .checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(digit - b'0')))
        {
            Some(next) => n = next,
            None => return u64::MAX,
        }
        at += 1;
    }
    if negative {
        n.wrapping_neg()
    } else {
        n
    }
}

/// MySQL binary DATE/DATETIME encoding -> `'YYYY-MM-DD[ HH:MM:SS[.ffffff]]'`.
fn datetime_literal(b: &[u8]) -> String {
    if b.len() < 4 {
        return "'0000-00-00'".to_string();
    }
    let y = u16::from_le_bytes([b[0], b[1]]);
    let (mo, d) = (b[2], b[3]);
    let (h, mi, s) = if b.len() >= 7 {
        (b[4], b[5], b[6])
    } else {
        (0, 0, 0)
    };
    let us = if b.len() >= 11 {
        u32::from_le_bytes([b[7], b[8], b[9], b[10]])
    } else {
        0
    };
    if b.len() < 7 {
        format!("'{y:04}-{mo:02}-{d:02}'")
    } else if us > 0 {
        format!("'{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}'")
    } else {
        format!("'{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}'")
    }
}

/// MySQL binary TIME encoding -> `'[-]HH:MM:SS[.ffffff]'`.
fn time_literal(b: &[u8]) -> String {
    if b.len() < 8 {
        return "'00:00:00'".to_string();
    }
    let neg = b[0] != 0;
    let days = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
    let hours = b[5] as u32 + days * 24;
    let (mins, secs) = (b[6], b[7]);
    let us = if b.len() >= 12 {
        u32::from_le_bytes([b[8], b[9], b[10], b[11]])
    } else {
        0
    };
    let sign = if neg { "-" } else { "" };
    if us > 0 {
        format!("'{sign}{hours:02}:{mins:02}:{secs:02}.{us:06}'")
    } else {
        format!("'{sign}{hours:02}:{mins:02}:{secs:02}'")
    }
}

/// Render a byte-string parameter as a SQL literal.
///
/// Text becomes a single-quoted literal. Anything that is not valid UTF-8 becomes
/// a hex literal (`x'..'`), which the engine decodes back to the exact bytes.
///
/// The binary protocol sends strings and BLOBs the same way -- as bytes -- so a
/// driver binding an image, a hash or ciphertext arrives here too. Rendering
/// those through a `String` (as `from_utf8_lossy` did) replaced every non-UTF-8
/// byte with U+FFFD, silently: seven bytes went in, fifteen came back, and no
/// error was raised anywhere. Hex is what the engine itself uses to render
/// `Value::Bytes` as SQL, so the two paths agree.
///
/// Valid UTF-8 keeps the quoted form on purpose: `x'..'` is a *binary* string
/// in MySQL, and turning every text parameter into one would change how
/// `WHERE name = ?` compares under a case-insensitive collation.
fn quote(bytes: &[u8]) -> String {
    let Ok(s) = std::str::from_utf8(bytes) else {
        return hex_literal(bytes);
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// `_binary x'0A1B..'` -- the SQL spelling of exact bytes. Without the
/// introducer it could be read as a number (`WHERE i = x'0A'` is 10).
fn hex_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2 + 11);
    out.push_str("_binary x'");
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use elyra_engine::params::bind;

    #[test]
    fn a_negative_number_after_a_minus_does_not_start_a_comment() {
        let lit = |v| value_to_literal(v);
        let sql = bind(
            "SELECT ?-?, -?, ?-?",
            &[
                lit(ValueInner::Int(3)),
                lit(ValueInner::Int(-2)),
                lit(ValueInner::Int(-4)),
                lit(ValueInner::Double(1.5)),
                lit(ValueInner::Double(-0.5)),
            ],
        )
        .unwrap();
        assert_eq!(sql, "SELECT 3- -2, - -4, 1.5- -0.5");
    }

    #[test]
    fn counts_placeholders_ignoring_quotes() {
        assert_eq!(
            count_placeholders("SELECT * FROM t WHERE a = ? AND b = ?"),
            2
        );
        assert_eq!(count_placeholders("SELECT '?' , a FROM t WHERE a = ?"), 1);
        assert_eq!(
            count_placeholders("SELECT `we?rd`, a FROM t WHERE a = ?"),
            1
        );
    }

    #[test]
    /// Bytes that are not UTF-8 must survive exactly. Through a `String` they
    /// did not: each invalid byte became U+FFFD.
    fn non_utf8_bytes_become_a_hex_literal() {
        assert_eq!(
            quote(&[0x00, 0x80, 0xff, 0xfe, 0x27]),
            "_binary x'0080fffe27'"
        );
        // Valid UTF-8 keeps the text form, with its escaping.
        assert_eq!(quote(b"it's"), "'it''s'");
        assert_eq!(quote(b"a\\b"), "'a\\\\b'");
        assert_eq!(quote("æøå".as_bytes()), "'æøå'");
    }

    #[test]
    fn binds_in_order_and_escapes() {
        let sql = "INSERT INTO t (a,b) VALUES (?, ?)";
        let out = bind(sql, &["1".into(), "'o''brien'".into()]).unwrap();
        assert_eq!(out, "INSERT INTO t (a,b) VALUES (1, 'o''brien')");
    }

    #[test]
    fn placeholder_inside_string_not_bound() {
        let out = bind("SELECT '100%?' , ? FROM t", &["5".into()]).unwrap();
        assert_eq!(out, "SELECT '100%?' , 5 FROM t");
    }

    #[test]
    fn placeholders_inside_comments_are_not_bound() {
        for sql in [
            "SELECT 1 -- ?\n, ?",
            "SELECT 1 # ?\n, ?",
            "SELECT /* ? */ ?",
        ] {
            assert_eq!(count_placeholders(sql), 1, "{sql}");
            let bound = bind(sql, &["7".into()]).expect("bind executable placeholder");
            assert!(bound.ends_with("7"), "{bound}");
        }
    }

    #[test]
    fn comment_placeholder_cannot_activate_bound_sql() {
        let sql = "SELECT 1 -- ?";
        assert_eq!(count_placeholders(sql), 0);
        assert!(bind(sql, &["'\\nDROP TABLE secrets'".into()]).is_err());
    }

    #[test]
    fn count_mismatch_errors() {
        assert!(bind("SELECT ?", &[]).is_err());
        assert!(bind("SELECT ?", &["1".into(), "2".into()]).is_err());
    }

    #[test]
    fn decodes_temporal_params() {
        // DATE 2024-03-15 -> [0xE8,0x07, 3, 15]
        assert_eq!(datetime_literal(&[0xE8, 0x07, 3, 15]), "'2024-03-15'");
        // DATETIME 2024-03-15 13:45:30
        assert_eq!(
            datetime_literal(&[0xE8, 0x07, 3, 15, 13, 45, 30]),
            "'2024-03-15 13:45:30'"
        );
        // DATETIME with microseconds
        assert_eq!(
            datetime_literal(&[0xE8, 0x07, 3, 15, 13, 45, 30, 0xE8, 0x03, 0x00, 0x00]),
            "'2024-03-15 13:45:30.001000'"
        );
        // TIME 02:30:00 (no days)
        assert_eq!(time_literal(&[0, 0, 0, 0, 0, 2, 30, 0]), "'02:30:00'");
        // TIME with a day rolls into hours: 1 day + 02:00:00 -> 26:00:00
        assert_eq!(time_literal(&[0, 1, 0, 0, 0, 2, 0, 0]), "'26:00:00'");
        // Empty encodings.
        assert_eq!(datetime_literal(&[]), "'0000-00-00'");
        assert_eq!(time_literal(&[]), "'00:00:00'");
    }
}

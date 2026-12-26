//! Runtime value model shared across all engines.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

/// Case-fold text for the default case-insensitive collation. Applied at every
/// point text is compared, ordered, indexed, grouped, or de-duplicated, so all
/// paths agree that e.g. `'Foo' = 'foo'`.
/// Append `s` folded as [`fold`] folds it, behind its length (4 bytes, LE),
/// without building the folded `String`.
fn push_folded(out: &mut Vec<u8>, s: &str) {
    let len_at = out.len();
    out.extend_from_slice(&[0; 4]);
    let start = out.len();
    if s.is_ascii() {
        out.extend_from_slice(s.as_bytes());
        out[start..].make_ascii_lowercase();
    } else {
        let mut buf = [0u8; 4];
        for c in s.chars() {
            if c.is_ascii() {
                out.push(c.to_ascii_lowercase() as u8);
            } else if let Some(f) = crate::collfold::fold_char(c) {
                out.extend_from_slice(f.as_bytes());
            } else {
                for l in c.to_lowercase() {
                    out.extend_from_slice(l.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
    }
    let len = (out.len() - start) as u32;
    out[len_at..start].copy_from_slice(&len.to_le_bytes());
}

pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        let mut o = s.to_string();
        o.make_ascii_lowercase();
        o
    } else {
        // Accent-insensitive: fold to the base letters MySQL gives the same primary
        // weight, including the expansions (ae, ss, oe). This is what makes `Ærlig`
        // sort between `ål` and `Ape` rather than after `zz`, and `café` = `cafe`.
        let mut o = String::with_capacity(s.len());
        for c in s.chars() {
            if c.is_ascii() {
                o.push(c.to_ascii_lowercase());
            } else if let Some(f) = crate::collfold::fold_char(c) {
                o.push_str(f);
            } else {
                // No ASCII primary weight (þ, ŋ, ...): case-fold only.
                for l in c.to_lowercase() {
                    o.push(l);
                }
            }
        }
        o
    }
}

/// [`fold`] under `coll`, which is not `Bin`: what text is stored and grouped
/// under.
pub fn fold_coll(s: &str, coll: crate::Collation) -> String {
    match coll {
        crate::Collation::AsCi => crate::collaccent::key(s),
        crate::Collation::UnicodeCi => crate::collunicode::key(s),
        crate::Collation::Ci | crate::Collation::Bin => fold(s),
    }
}

/// [`fold_cmp`] under `coll`, which is not `Bin`: the order of [`fold_coll`].
pub fn fold_cmp_coll(a: &str, b: &str, coll: crate::Collation) -> Ordering {
    use crate::Collation;
    match coll {
        Collation::AsCi if !(crate::collaccent::is_plain(a) && crate::collaccent::is_plain(b)) => {
            crate::collaccent::cmp(a, b)
        }
        Collation::UnicodeCi => crate::collunicode::cmp(a, b),
        _ => fold_cmp(a, b),
    }
}

/// Whether `s` is only ASCII letters, digits and spaces between them: what two
/// such strings compare as under the default collation, they do under each but
/// `Bin`. Other characters `utf8mb4_unicode_ci` sorts in an order of its own.
pub fn is_plain(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ') && !s.ends_with(' ')
}

/// [`fold_like_char`] under `coll`, which is not `Bin`.
pub fn fold_like_char_coll(c: char, coll: crate::Collation) -> char {
    match coll {
        crate::Collation::AsCi => crate::collaccent::like_char(c),
        crate::Collation::UnicodeCi => crate::collunicode::like_char(c),
        crate::Collation::Ci | crate::Collation::Bin => fold_like_char(c),
    }
}

/// One character as `LIKE` compares it under the default collation: lower-cased,
/// and accent-folded where the fold is a single letter (`É` is `e`). MySQL
/// matches `LIKE` a character at a time, so an expansion does not apply there:
/// `'æ' LIKE 'ae'` is false and `'æ' LIKE '_'` true.
pub fn fold_like_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    if let Some(f) = crate::collfold::fold_char(c) {
        let mut chars = f.chars();
        if let (Some(single), None) = (chars.next(), chars.next()) {
            return single;
        }
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

/// Case-insensitive ordering of two strings under the default collation, with
/// an allocation-free fast path for the common all-ASCII case.
pub fn fold_cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        let (ab, bb) = (a.as_bytes(), b.as_bytes());
        let n = ab.len().min(bb.len());
        for i in 0..n {
            let x = ab[i].to_ascii_lowercase();
            let y = bb[i].to_ascii_lowercase();
            if x != y {
                return x.cmp(&y);
            }
        }
        ab.len().cmp(&bb.len())
    } else {
        // Must agree with `fold`, or ordering and equality would disagree.
        fold(a).cmp(&fold(b))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Vector(Vec<f32>),
    /// DATE: days since 1970-01-01.
    Date(i32),
    /// DATETIME/TIMESTAMP: microseconds since the Unix epoch.
    DateTime(i64),
    /// DECIMAL: unscaled integer value and its scale (digits after the point).
    Decimal(i128, u8),
    /// TIME: microseconds since midnight.
    Time(i64),
    /// JSON document (stored as its text form).
    Json(String),
    /// 64-bit **unsigned** integer (MySQL `BIGINT UNSIGNED`). Kept distinct from
    /// `Int` so values above `i64::MAX` (e.g. bitwise results, large unsigned
    /// columns) are represented and displayed correctly. Added last so existing
    /// bincode-encoded rows (which never contain it) still decode.
    UInt(u64),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Numeric view for arithmetic/aggregation (Int/Float/Bool/Decimal).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::UInt(u) => Some(*u as f64),
            Value::Float(f) => Some(*f),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Decimal(u, s) => Some(*u as f64 / 10f64.powi(*s as i32)),
            _ => None,
        }
    }

    /// Numeric view for MySQL expression evaluation.
    ///
    /// In addition to native numeric values, MySQL evaluates text and JSON by
    /// converting their leading numeric prefix. A value with no such prefix is
    /// zero; only SQL `NULL` and values with no numeric representation stay
    /// absent. Keep this separate from [`Self::as_f64`], whose callers need a
    /// native numeric type rather than SQL's implicit conversion.
    pub fn as_mysql_f64(&self) -> Option<f64> {
        match self {
            Value::Text(s) => Some(mysql_numeric_prefix(s)),
            Value::Bytes(b) => Some(mysql_numeric_prefix(&String::from_utf8_lossy(b))),
            Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
                self.temporal_number().and_then(|n| n.as_f64())
            }
            // `true` is 1, `"12"` is 12, a number itself (see `Json::as_f64`).
            Value::Json(s) => Some(match crate::json::parse(s) {
                Some(doc) => doc.as_f64(),
                None => mysql_numeric_prefix(s),
            }),
            _ => self.as_f64(),
        }
    }

    /// A number as MySQL splits it to read it as a date or time: its sign,
    /// whole part and fraction in nanoseconds. `None` for anything else.
    pub fn temporal_parts(&self) -> Option<(bool, u64, u32)> {
        match self {
            Value::Int(i) => Some((*i < 0, i.unsigned_abs(), 0)),
            Value::UInt(u) => Some((false, *u, 0)),
            Value::Bool(b) => Some((false, u64::from(*b), 0)),
            Value::Decimal(units, scale) => {
                let unit = 10u128.checked_pow(u32::from(*scale))?;
                let magnitude = units.unsigned_abs();
                let fraction = magnitude % unit;
                let nanos = if *scale <= 9 {
                    fraction * 10u128.pow(9 - u32::from(*scale))
                } else {
                    fraction / 10u128.pow(u32::from(*scale) - 9)
                };
                Some((
                    *units < 0,
                    u64::try_from(magnitude / unit).ok()?,
                    nanos as u32,
                ))
            }
            Value::Float(f) if f.is_finite() && f.abs() < 1.8e19 => {
                let magnitude = f.abs();
                let nanos = ((magnitude.fract() * 1e9).round() as u32).min(999_999_999);
                Some((*f < 0.0, magnitude.trunc() as u64, nanos))
            }
            _ => None,
        }
    }

    /// This value read as a DATE or DATETIME, as MySQL reads a CAST's operand,
    /// a date function's argument or the other side of a comparison: text as
    /// [`crate::datetime::read_datetime`] reads it (`'20240115'`,
    /// `'2024/01/15'`), a number as `YYYYMMDD[HHMMSS]`. `None` for anything
    /// that is not one, and for a TIME.
    pub fn read_datetime(&self) -> Option<crate::datetime::DateTimeRead> {
        use crate::datetime::{self as dt, DateTimeRead};
        match self {
            Value::Date(d) => Some(DateTimeRead {
                micros: i64::from(*d) * 86_400_000_000,
                has_time: false,
                truncated: false,
            }),
            Value::DateTime(t) => Some(DateTimeRead {
                micros: *t,
                has_time: true,
                truncated: false,
            }),
            Value::Text(s) | Value::Json(s) => dt::read_datetime(s),
            Value::Bytes(b) => std::str::from_utf8(b).ok().and_then(dt::read_datetime),
            _ => {
                let (negative, whole, nanos) = self.temporal_parts()?;
                if negative {
                    return None;
                }
                dt::number_to_datetime(i64::try_from(whole).ok()?, nanos, true)
            }
        }
    }

    /// This value read as a TIME, as MySQL reads a CAST's operand or a time
    /// function's argument: text as [`crate::datetime::read_time`] reads it
    /// (`'10:30'`, `'103000'`), a number as `HHMMSS`, a DATETIME as its time
    /// of day and a DATE as midnight.
    pub fn read_time(&self) -> Option<crate::datetime::TimeRead> {
        use crate::datetime::{self as dt, TimeRead};
        let exact = |micros| {
            Some(TimeRead {
                micros,
                truncated: false,
            })
        };
        match self {
            Value::Time(t) => exact(*t),
            Value::DateTime(t) => exact(t.rem_euclid(86_400_000_000)),
            Value::Date(_) => exact(0),
            Value::Text(s) | Value::Json(s) => dt::read_time(s),
            Value::Bytes(b) => std::str::from_utf8(b).ok().and_then(dt::read_time),
            _ => {
                let (negative, whole, nanos) = self.temporal_parts()?;
                dt::number_to_time(negative, whole, nanos)
            }
        }
    }

    /// This value as a YEAR, by MySQL's rules for one (`Field_year::store`):
    /// a number 1-69 is 2001-2069, 70-99 is 1970-1999, 1901-2155 itself and 0
    /// is 0000; text alike, but `'0'` and `'00'` are 2000 and only `'0000'`
    /// is 0000; a fraction rounds (`'1999.5'` is 2000); a date gives its year.
    /// Returns the year -- 0 for 0000 -- with what MySQL warns of, which
    /// strict mode refuses: then the year is what non-strict mode stores.
    /// `None` for NULL.
    pub fn to_year(&self) -> Option<(i64, Option<YearWarning>)> {
        let (number, keep_zero, warning) = match self {
            Value::Null => return None,
            Value::Date(d) => {
                return Some((crate::datetime::civil_from_days(i64::from(*d)).0, None))
            }
            Value::DateTime(t) => {
                let days = t.div_euclid(86_400_000_000);
                return Some((crate::datetime::civil_from_days(days).0, None));
            }
            Value::Int(i) => (i128::from(*i), true, None),
            Value::UInt(u) => (i128::from(*u), true, None),
            Value::Bool(b) => (i128::from(*b), true, None),
            Value::Decimal(units, scale) => {
                let unit = 10i128.checked_pow(u32::from(*scale)).unwrap_or(i128::MAX);
                let (whole, rest) = (units / unit, units % unit);
                let rounded = if rest.unsigned_abs() * 2 >= unit.unsigned_abs() {
                    whole + units.signum()
                } else {
                    whole
                };
                (rounded, true, None)
            }
            Value::Float(f) if f.is_finite() && f.abs() < 1e30 => {
                (f.round_ties_even() as i128, true, None)
            }
            Value::Float(_) => return Some((0, Some(YearWarning::OutOfRange))),
            Value::Time(_) => match self.temporal_number() {
                Some(Value::Int(n)) => (i128::from(n), true, None),
                _ => return Some((0, Some(YearWarning::OutOfRange))),
            },
            other => {
                let text = match other {
                    Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                    _ => other.to_wire_string().unwrap_or_default(),
                };
                let (number, warning) = year_text_number(&text);
                (number, text.len() == 4, warning)
            }
        };
        if number < 0 || (100..=1900).contains(&number) || number > 2155 {
            return Some((0, Some(YearWarning::OutOfRange)));
        }
        let year = match number as i64 {
            0 if keep_zero => 0,
            n @ 0..=69 => 2000 + n,
            n @ 70..=99 => 1900 + n,
            n => n,
        };
        Some((year, warning))
    }

    /// The number MySQL reads a date or time as where a number is wanted
    /// (`d + 0`, `SUM(d)`, `d = 20240115`): a DATE is `YYYYMMDD`, a DATETIME
    /// `YYYYMMDDHHMMSS` and a TIME `[-]HHMMSS`, an integer -- or a DECIMAL
    /// carrying the fraction of a second, to its last significant digit, when
    /// there is one. `None` for anything else.
    pub fn temporal_number(&self) -> Option<Value> {
        let (whole, micros): (i128, i64) = match self {
            Value::Date(days) => {
                let (y, m, d) = crate::datetime::civil_from_days(i64::from(*days));
                (
                    i128::from(y * 10_000 + i64::from(m) * 100 + i64::from(d)),
                    0,
                )
            }
            Value::DateTime(t) => {
                let secs = t.div_euclid(1_000_000);
                let (y, m, d) = crate::datetime::civil_from_days(secs.div_euclid(86_400));
                let tod = secs.rem_euclid(86_400);
                let date = y * 10_000 + i64::from(m) * 100 + i64::from(d);
                let clock = tod / 3600 * 10_000 + tod / 60 % 60 * 100 + tod % 60;
                (
                    i128::from(date) * 1_000_000 + i128::from(clock),
                    t.rem_euclid(1_000_000),
                )
            }
            Value::Time(t) => {
                let abs = t.unsigned_abs();
                let secs = (abs / 1_000_000) as i64;
                let clock = secs / 3600 * 10_000 + secs / 60 % 60 * 100 + secs % 60;
                let sign = if *t < 0 { -1 } else { 1 };
                let micros = (abs % 1_000_000) as i64;
                if micros == 0 {
                    return Some(Value::Int(sign * clock));
                }
                let mut units = i128::from(clock) * 1_000_000 + i128::from(micros);
                let mut scale = 6u8;
                while units % 10 == 0 {
                    units /= 10;
                    scale -= 1;
                }
                return Some(Value::Decimal(i128::from(sign) * units, scale));
            }
            _ => return None,
        };
        if micros == 0 {
            return Some(Value::Int(whole as i64));
        }
        let mut units = whole * 1_000_000 + i128::from(micros);
        let mut scale = 6u8;
        while units % 10 == 0 {
            units /= 10;
            scale -= 1;
        }
        Some(Value::Decimal(units, scale))
    }

    /// [`Value::temporal_number`] as an integer: rounded to a whole second
    /// first, so that `10:11:59.5` is 101200 and not 101160.
    pub fn temporal_integer(&self) -> Option<Value> {
        const SECOND: i64 = 1_000_000;
        let whole = |t: i64| (t.abs() + SECOND / 2) / SECOND * SECOND * t.signum();
        match self {
            Value::Time(t) => Value::Time(whole(*t)).temporal_number(),
            Value::DateTime(t) => {
                Value::DateTime((t + SECOND / 2).div_euclid(SECOND) * SECOND).temporal_number()
            }
            other => other.temporal_number(),
        }
    }

    /// SQL comparison with implicit cross-type coercion. `None` when either
    /// operand is NULL (three-valued logic) or the types are incomparable.
    pub fn compare(&self, other: &Value) -> Option<Ordering> {
        self.compare_coll(other, crate::Collation::Ci)
    }

    /// Compare under an explicit text collation (`Bin` = case-sensitive, `AsCi` =
    /// accent-sensitive).
    pub fn compare_coll(&self, other: &Value, coll: crate::Collation) -> Option<Ordering> {
        use Value::*;
        if self.is_null() || other.is_null() {
            return None;
        }
        // Two JSON values compare as JSON, whatever the collation: `1` equals
        // `1.0`, `[1, 2]` equals `[1, 2.0]`, and types order as in MySQL.
        if let (Json(a), Json(b)) = (self, other) {
            if let (Some(a), Some(b)) = (crate::json::parse(a), crate::json::parse(b)) {
                return Some(a.compare(&b));
            }
        }
        // Case-sensitive text comparison for the binary collation.
        if coll.is_bin() {
            match (self, other) {
                (Text(a), Text(b))
                | (Json(a), Json(b))
                | (Json(a), Text(b))
                | (Text(b), Json(a)) => {
                    return Some(a.cmp(b));
                }
                _ => {}
            }
        }
        match (self, other) {
            // A date or time against a number compares as numbers, as in
            // MySQL: `d = 20240115` holds for 2024-01-15, and `t > 100000`
            // for 10:30:00. The number was read as days or microseconds
            // since 1970, so neither matched.
            (
                Date(_) | DateTime(_) | Time(_),
                Int(_) | UInt(_) | Float(_) | Decimal(..) | Bool(_),
            ) => self
                .temporal_number()
                .and_then(|n| n.compare_coll(other, coll)),
            (
                Int(_) | UInt(_) | Float(_) | Decimal(..) | Bool(_),
                Date(_) | DateTime(_) | Time(_),
            ) => other
                .temporal_number()
                .and_then(|n| self.compare_coll(&n, coll)),
            // Against text, a date compares as a datetime when the text has a
            // time of day, as in MySQL: `d = '2024-01-15 10:00:00'` does not
            // hold for 2024-01-15.
            (Date(_), Text(_)) | (Text(_), Date(_)) => to_micros(self)
                .zip(to_micros(other))
                .map(|(a, b)| a.cmp(&b)),
            // A date against a datetime compares as datetimes, as in MySQL:
            // 2024-01-15 is 2024-01-15 00:00:00, not equal to 10:00 that day.
            (Date(_), DateTime(_)) | (DateTime(_), Date(_)) => to_micros(self)
                .zip(to_micros(other))
                .map(|(a, b)| a.cmp(&b)),
            (Date(_), _) | (_, Date(_)) => {
                to_days(self).zip(to_days(other)).map(|(a, b)| a.cmp(&b))
            }
            (DateTime(_), _) | (_, DateTime(_)) => to_micros(self)
                .zip(to_micros(other))
                .map(|(a, b)| a.cmp(&b)),
            (Decimal(au, asc), Decimal(bu, bsc)) => Some(cmp_decimal(*au, *asc, *bu, *bsc)),
            // An integer against a decimal compares as decimals, as in MySQL --
            // exactly. Through `f64`, `9007199254740993 = 9007199254740992.0`
            // held, and a BIGINT column matched its neighbour's DECIMAL.
            (Int(a), Decimal(bu, bsc)) => Some(cmp_int_decimal(i128::from(*a), *bu, *bsc)),
            (UInt(a), Decimal(bu, bsc)) => Some(cmp_int_decimal(i128::from(*a), *bu, *bsc)),
            (Decimal(au, asc), Int(b)) => {
                Some(cmp_int_decimal(i128::from(*b), *au, *asc).reverse())
            }
            (Decimal(au, asc), UInt(b)) => {
                Some(cmp_int_decimal(i128::from(*b), *au, *asc).reverse())
            }
            (Decimal(..), _) | (_, Decimal(..)) => self
                .as_mysql_f64()
                .zip(other.as_mysql_f64())
                .and_then(|(a, b)| a.partial_cmp(&b)),
            (Time(_), _) | (_, Time(_)) => to_micros_of_day(self)
                .zip(to_micros_of_day(other))
                .map(|(a, b)| a.cmp(&b)),
            (Text(a), Text(b)) => Some(fold_cmp_coll(a, b, coll)),
            (Json(a), Json(b)) => Some(fold_cmp_coll(a, b, coll)),
            (Json(a), Text(b)) | (Text(b), Json(a)) => Some(fold_cmp_coll(a, b, coll)),
            (Bool(a), Bool(b)) => Some(a.cmp(b)),
            (Bytes(a), Bytes(b)) => Some(a.cmp(b)),
            // A binary string against a text one compares as bytes, as in MySQL
            // (`CAST(s AS BINARY) = 'cafe'` is an exact match), unless the
            // text's collation outranks the bytes: `s = x'41'` over a column
            // compares as text.
            (Bytes(a), Text(b) | Json(b)) => Some(match std::str::from_utf8(a) {
                Ok(a) if !coll.is_bin() => fold_cmp_coll(a, b, coll),
                _ => a.as_slice().cmp(b.as_bytes()),
            }),
            (Text(a) | Json(a), Bytes(b)) => Some(match std::str::from_utf8(b) {
                Ok(b) if !coll.is_bin() => fold_cmp_coll(a, b, coll),
                _ => a.as_bytes().cmp(b.as_slice()),
            }),
            // Exact integer comparisons (avoid f64 precision loss above 2^53).
            (UInt(a), UInt(b)) => Some(a.cmp(b)),
            (Int(a), Int(b)) => Some(a.cmp(b)),
            (UInt(a), Int(b)) => Some(cmp_u64_i64(*a, *b)),
            (Int(a), UInt(b)) => Some(cmp_u64_i64(*b, *a).reverse()),
            // Mixed numeric/string comparison coerces the string to a number
            // (MySQL implicit conversion), so `int_col = '5'` and bound
            // parameters rendered as string literals match numeric columns.
            _ => self
                .as_mysql_f64()
                .zip(other.as_mysql_f64())
                .and_then(|(a, b)| a.partial_cmp(&b)),
        }
    }

    /// Compare as MySQL's comparison operators do (`=`, `<>`, `<`, `<=`, `>`,
    /// `>=`, `<=>`, `IN`). The same as [`Self::compare_coll`] unless one side
    /// is JSON and the other is not: then the other side is converted to JSON
    /// and the two compare as JSON. A string becomes a JSON string (so
    /// `doc->'$.name' = 'abc'` matches `"abc"`, case-sensitively), a number a
    /// JSON number, `TRUE`/`FALSE` a JSON boolean. A date or time sorts above
    /// every JSON value ElyraSQL stores, as MySQL's temporal JSON types do.
    /// `BETWEEN`, `CASE` and the functions keep [`Self::compare_coll`], as in
    /// MySQL.
    pub fn compare_sql(&self, other: &Value, coll: crate::Collation) -> Option<Ordering> {
        match (self, other) {
            (Value::Json(doc), v) if !matches!(v, Value::Json(_) | Value::Null) => {
                json_against(doc, v).or_else(|| self.compare_coll(other, coll))
            }
            (v, Value::Json(doc)) if !matches!(v, Value::Null) => json_against(doc, v)
                .map(Ordering::reverse)
                .or_else(|| self.compare_coll(other, coll)),
            _ => self.compare_coll(other, coll),
        }
    }

    /// A canonical, type-tagged, collation-folded key for grouping, DISTINCT,
    /// hash joins, and set-operation de-duplication. Two values that compare
    /// equal under the default collation produce the same key; values of
    /// different types never collide.
    pub fn collation_key(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.push_collation_key(&mut out);
        out
    }

    /// Append this value's collation key to `out` (self-delimiting).
    pub fn push_collation_key(&self, out: &mut Vec<u8>) {
        match self {
            Value::Null => out.push(0),
            Value::Int(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes());
            }
            Value::Bool(b) => {
                out.push(2);
                out.push(*b as u8);
            }
            Value::Float(f) => {
                out.push(3);
                out.extend_from_slice(&canonical_f64_bits(*f).to_le_bytes());
            }
            Value::Text(s) => {
                out.push(4);
                push_folded(out, s);
            }
            // JSON keys on its value (see `Json::push_key`): `1` and `1.0` in
            // one group, `"a"` and `"A"` in two, whatever the collation.
            Value::Json(s) => {
                out.push(13);
                match crate::json::parse(s) {
                    Some(doc) => doc.push_key(out),
                    None => push_folded(out, s),
                }
            }
            // UInt that fits in i64 keys identically to Int (so 5 == 5 across
            // signedness for GROUP BY/DISTINCT); larger values get their own tag.
            Value::UInt(u) if *u <= i64::MAX as u64 => {
                out.push(1);
                out.extend_from_slice(&(*u as i64).to_le_bytes());
            }
            Value::UInt(u) => {
                out.push(6);
                out.extend_from_slice(&u.to_le_bytes());
            }
            // DECIMAL keys on its *numeric* value, not its representation:
            // 1.0 is `Decimal(10, 1)` and 1.00 is `Decimal(100, 2)`, and both
            // must land in the same GROUP BY group and collapse under DISTINCT.
            // Stripping trailing zeros gives one canonical (unscaled, scale)
            // pair per number, so the key stays exact for any i128 magnitude.
            Value::Decimal(unscaled, scale) => {
                let (mut unscaled, mut scale) = (*unscaled, *scale);
                while scale > 0 && unscaled % 10 == 0 {
                    unscaled /= 10;
                    scale -= 1;
                }
                out.push(7);
                out.extend_from_slice(&unscaled.to_le_bytes());
                out.push(scale);
            }
            // The rest used to key on their `Debug` text, a new `String` per
            // value. Each has a tag of its own, so values of different types
            // still never share a key, and equal values still do.
            Value::Date(days) => {
                out.push(8);
                out.extend_from_slice(&days.to_le_bytes());
            }
            Value::DateTime(micros) => {
                out.push(9);
                out.extend_from_slice(&micros.to_le_bytes());
            }
            Value::Time(micros) => {
                out.push(10);
                out.extend_from_slice(&micros.to_le_bytes());
            }
            Value::Bytes(b) => {
                out.push(11);
                out.extend_from_slice(&(b.len() as u32).to_le_bytes());
                out.extend_from_slice(b);
            }
            Value::Vector(v) => {
                out.push(12);
                out.extend_from_slice(&(v.len() as u32).to_le_bytes());
                for x in v {
                    // As `Debug` keyed them: every NaN alike, -0.0 apart from 0.0.
                    let bits = if x.is_nan() {
                        f32::NAN.to_bits()
                    } else {
                        x.to_bits()
                    };
                    out.extend_from_slice(&bits.to_le_bytes());
                }
            }
        }
    }

    /// Collation key for a whole row (self-delimiting concatenation).
    pub fn row_collation_key(row: &[Value]) -> Vec<u8> {
        let mut out = Vec::with_capacity(row.len() * 9);
        for v in row {
            v.push_collation_key(&mut out);
        }
        out
    }

    /// Append this value's collation key under an explicit text collation. Under
    /// `Bin`, text/JSON is keyed by its exact bytes (case-sensitive) instead of
    /// case-folded, so `GROUP BY`/`DISTINCT` on a `_bin` column distinguishes
    /// case; the others have a key of their own, see [`fold_coll`]. Non-text values are
    /// unaffected. The tag bytes match
    /// [`push_collation_key`], so keys are only ever compared within one column
    /// (which uses a single collation), never across.
    pub fn push_collation_key_coll(&self, out: &mut Vec<u8>, coll: crate::Collation) {
        match self {
            Value::Text(s) if coll.is_bin() => {
                out.push(4);
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            Value::Text(s)
                if coll == crate::Collation::UnicodeCi
                    || (coll == crate::Collation::AsCi && !crate::collaccent::is_plain(s)) =>
            {
                let key = fold_coll(s, coll);
                out.push(4);
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key.as_bytes());
            }
            _ => self.push_collation_key(out),
        }
    }

    /// Collation key for a single value under an explicit collation.
    pub fn collation_key_coll(&self, coll: crate::Collation) -> Vec<u8> {
        let mut out = Vec::new();
        self.push_collation_key_coll(&mut out, coll);
        out
    }

    /// Collation key for a whole row, one collation per column (missing entries
    /// default to case-insensitive).
    pub fn row_collation_key_coll(row: &[Value], colls: &[crate::Collation]) -> Vec<u8> {
        let mut out = Vec::with_capacity(row.len() * 9);
        for (i, v) in row.iter().enumerate() {
            let c = colls.get(i).copied().unwrap_or(crate::Collation::Ci);
            v.push_collation_key_coll(&mut out, c);
        }
        out
    }

    /// Total order under an explicit text collation (NULL sorts first, then
    /// `compare_coll`). Under `Bin`, text compares case-sensitively.
    pub fn total_cmp_coll(&self, other: &Value, coll: crate::Collation) -> Ordering {
        match (self.is_null(), other.is_null()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => self.compare_coll(other, coll).unwrap_or_else(|| {
                match (self.as_f64(), other.as_f64()) {
                    (Some(a), Some(b)) => a.total_cmp(&b),
                    _ => self.type_rank().cmp(&other.type_rank()),
                }
            }),
        }
    }

    /// Total order for sorting/extremes: NULL sorts first, then `compare`.
    pub fn total_cmp(&self, other: &Value) -> Ordering {
        match (self.is_null(), other.is_null()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => self.compare(other).unwrap_or_else(|| {
                // Incomparable under `compare` (e.g. NaN, or two unrelated
                // types). Use a deterministic, allocation-free total order
                // rather than comparing Debug strings (which allocated on every
                // comparison and sorted numbers lexicographically, e.g. 10 < 2).
                match (self.as_f64(), other.as_f64()) {
                    // Both numeric (covers NaN via IEEE total order).
                    (Some(a), Some(b)) => a.total_cmp(&b),
                    // Otherwise order by a stable per-variant rank.
                    _ => self.type_rank().cmp(&other.type_rank()),
                }
            }),
        }
    }

    /// Stable ordering rank per value variant, used only as the final tiebreak
    /// in `total_cmp` for otherwise-incomparable values.
    fn type_rank(&self) -> u8 {
        match self {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Int(_) => 2,
            Value::UInt(_) => 2,
            Value::Decimal(..) => 3,
            Value::Float(_) => 4,
            Value::Date(_) => 5,
            Value::Time(_) => 6,
            Value::DateTime(_) => 7,
            Value::Text(_) => 8,
            Value::Json(_) => 9,
            Value::Bytes(_) => 10,
            Value::Vector(_) => 11,
        }
    }

    /// Render as a MySQL text-protocol column value.
    pub fn to_wire_string(&self) -> Option<String> {
        match self {
            Value::Null => None,
            Value::Bool(b) => Some(if *b { "1".into() } else { "0".into() }),
            Value::Int(i) => Some(i.to_string()),
            Value::UInt(u) => Some(u.to_string()),
            Value::Float(f) => Some(double_text(*f)),
            Value::Text(s) => Some(s.clone()),
            Value::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
            Value::Vector(v) => {
                let inner = v
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                Some(format!("[{inner}]"))
            }
            Value::Date(d) => Some(crate::datetime::format_date(*d)),
            Value::DateTime(t) => Some(crate::datetime::format_datetime(*t)),
            Value::Decimal(units, scale) => Some(format_decimal(*units, *scale)),
            Value::Time(t) => Some(crate::datetime::format_time(*t)),
            Value::Json(s) => Some(s.clone()),
        }
    }
}

/// A DOUBLE as MySQL writes it: its shortest digits, in full where the point
/// falls within 15 places of them and with an exponent beyond (`1e15`,
/// `1.5e-16`).
pub fn double_text(f: f64) -> String {
    let size = f.abs();
    if f == 0.0 || (1e-15..1e15).contains(&size) || !f.is_finite() {
        f.to_string()
    } else {
        format!("{f:e}")
    }
}

/// `doc` against a non-JSON SQL value, as MySQL's comparison operators
/// compare them: the value converted to JSON. `None` if `doc` is not JSON or
/// the value has no JSON form.
fn json_against(doc: &str, v: &Value) -> Option<Ordering> {
    use crate::json::Json;
    let doc = crate::json::parse(doc)?;
    let v = match v {
        Value::Text(s) => Json::Str(s.clone()),
        Value::Bytes(b) => Json::Str(String::from_utf8_lossy(b).into_owned()),
        Value::Int(_) | Value::UInt(_) | Value::Decimal(..) | Value::Bool(_) => Json::from_value(v),
        Value::Float(f) if f.is_finite() => Json::from_value(v),
        // MySQL's DATE, TIME and DATETIME JSON types sort above every type a
        // stored document holds, so a JSON string is never equal to a date.
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) => return Some(Ordering::Less),
        _ => return None,
    };
    Some(doc.compare(&v))
}

/// Canonical bit pattern of an `f64` for hashing/grouping keys. Collapses
/// `-0.0` and `+0.0` (which have different sign bits but compare equal in SQL)
/// to the same key, and maps every NaN to one canonical NaN so that grouping,
/// DISTINCT, and hash joins treat equal floats as equal.
pub fn canonical_f64_bits(f: f64) -> u64 {
    if f == 0.0 {
        0 // both +0.0 and -0.0
    } else if f.is_nan() {
        f64::NAN.to_bits() // canonical quiet NaN
    } else {
        f.to_bits()
    }
}

/// MySQL converts the leading numeric portion of a string in numeric context.
/// A string with no numeric prefix converts to zero.
pub(crate) fn mysql_numeric_prefix(value: &str) -> f64 {
    let value = value.trim_start();
    let bytes = value.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+') | Some(b'-')));
    let mut digits = 0usize;

    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
        digits += 1;
    }
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return 0.0;
    }

    if matches!(bytes.get(end), Some(b'e') | Some(b'E')) {
        let exponent = end;
        end += 1;
        if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
            end += 1;
        }
        let exponent_digits = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if exponent_digits == end {
            end = exponent;
        }
    }

    value[..end].parse().unwrap_or(0.0)
}

/// What MySQL warns of when it writes a value to a YEAR; strict mode
/// refuses the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YearWarning {
    /// Not a year MySQL keeps (1900, 2156, -1): 1264.
    OutOfRange,
    /// Text with no number (`'abc'`): 1366.
    NotANumber,
    /// Text after the number (`'2024x'`): 1265.
    Truncated,
}

/// The integer MySQL reads text as for a YEAR (`strntoull10rnd`): leading
/// space, a sign, digits, a fraction that rounds half up, an exponent.
fn year_text_number(text: &str) -> (i128, Option<YearWarning>) {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let negative = i < b.len() && b[i] == b'-';
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        i += 1;
    }
    let mut mantissa = String::new();
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        mantissa.push(char::from(b[i]));
        digits += 1;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if digits > 0 || j > i + 1 {
            digits += j - i - 1;
            mantissa.push_str(&text[i..j]);
            i = j;
        }
    }
    if digits == 0 {
        return (0, Some(YearWarning::NotANumber));
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'-' || b[j] == b'+') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            mantissa.push_str(&text[i..j]);
            i = j;
        }
    }
    let value: f64 = mantissa.parse().unwrap_or(0.0);
    // Half up, as MySQL rounds a number written as text.
    let magnitude = (value + 0.5).floor().min(1e30) as i128;
    let number = if negative { -magnitude } else { magnitude };
    let truncated = b[i..].iter().any(|c| !c.is_ascii_whitespace());
    (number, truncated.then_some(YearWarning::Truncated))
}

/// Exact ordering of a `u64` against an `i64` (no f64 rounding).
fn cmp_u64_i64(a: u64, b: i64) -> Ordering {
    if b < 0 {
        Ordering::Greater // any u64 >= 0 > any negative i64
    } else {
        a.cmp(&(b as u64))
    }
}

// Text against a date or time is read as MySQL reads it (`'20240115'`,
// `'2024/01/15'`, `'103000'`), text after the value dropped with it.
fn to_days(v: &Value) -> Option<i64> {
    match v {
        Value::Date(d) => Some(*d as i64),
        Value::DateTime(m) => Some(m.div_euclid(86_400_000_000)),
        Value::Int(i) => Some(*i),
        Value::Text(s) => {
            crate::datetime::read_datetime(s).map(|r| r.micros.div_euclid(86_400_000_000))
        }
        _ => None,
    }
}

fn to_micros(v: &Value) -> Option<i64> {
    match v {
        Value::DateTime(t) => Some(*t),
        Value::Date(d) => Some(*d as i64 * 86_400 * 1_000_000),
        Value::Int(i) => Some(*i),
        Value::Text(s) => crate::datetime::read_datetime(s).map(|r| r.micros),
        _ => None,
    }
}

fn to_micros_of_day(v: &Value) -> Option<i64> {
    match v {
        Value::Time(t) => Some(*t),
        Value::Text(s) => crate::datetime::read_time(s).map(|r| r.micros),
        _ => None,
    }
}

/// An integer against a decimal (`units` scaled by 10^`scale`), exactly: the
/// integer is compared with the decimal's whole part, and a remainder breaks a
/// tie. Scaling the integer up instead could overflow `i128` and saturate.
fn cmp_int_decimal(a: i128, units: i128, scale: u8) -> Ordering {
    let Some(unit) = 10i128.checked_pow(u32::from(scale)) else {
        return cmp_decimal(a, 0, units, scale);
    };
    let (whole, rest) = (units.div_euclid(unit), units.rem_euclid(unit));
    match a.cmp(&whole) {
        Ordering::Equal if rest != 0 => Ordering::Less,
        other => other,
    }
}

fn cmp_decimal(au: i128, asc: u8, bu: i128, bsc: u8) -> Ordering {
    let s = asc.max(bsc);
    let a = au.saturating_mul(10i128.saturating_pow((s - asc) as u32));
    let b = bu.saturating_mul(10i128.saturating_pow((s - bsc) as u32));
    a.cmp(&b)
}

/// Maximum JSON nesting depth accepted by the validator. Bounds recursion so
/// pathologically nested input (`[[[[...]]]]`) is rejected instead of
/// overflowing the thread stack. Comfortably above MySQL's documented depth
/// limit (100).
const MAX_JSON_DEPTH: u32 = 200;

/// Minimal JSON validator (structure only, no dependency).
pub fn is_valid_json(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut pos = 0;
    skip_ws(bytes, &mut pos);
    if !parse_json_value(bytes, &mut pos, 0) {
        return false;
    }
    skip_ws(bytes, &mut pos);
    pos == bytes.len()
}

fn skip_ws(b: &[u8], p: &mut usize) {
    while *p < b.len() && matches!(b[*p], b' ' | b'\t' | b'\n' | b'\r') {
        *p += 1;
    }
}

fn parse_json_value(b: &[u8], p: &mut usize, depth: u32) -> bool {
    skip_ws(b, p);
    if *p >= b.len() {
        return false;
    }
    match b[*p] {
        b'{' => parse_json_object(b, p, depth),
        b'[' => parse_json_array(b, p, depth),
        b'"' => parse_json_string(b, p),
        b't' => consume(b, p, "true"),
        b'f' => consume(b, p, "false"),
        b'n' => consume(b, p, "null"),
        _ => parse_json_number(b, p),
    }
}

fn consume(b: &[u8], p: &mut usize, lit: &str) -> bool {
    if b[*p..].starts_with(lit.as_bytes()) {
        *p += lit.len();
        true
    } else {
        false
    }
}

fn parse_json_string(b: &[u8], p: &mut usize) -> bool {
    if b.get(*p) != Some(&b'"') {
        return false;
    }
    *p += 1;
    while *p < b.len() {
        match b[*p] {
            b'"' => {
                *p += 1;
                return true;
            }
            b'\\' => *p += 2,
            _ => *p += 1,
        }
    }
    false
}

/// A JSON number as `json::parse` reads one (see `json::number_end`).
fn parse_json_number(b: &[u8], p: &mut usize) -> bool {
    match crate::json::number_end(b, *p) {
        Some(end) => {
            *p = end;
            true
        }
        None => false,
    }
}

fn parse_json_array(b: &[u8], p: &mut usize, depth: u32) -> bool {
    if depth >= MAX_JSON_DEPTH {
        return false;
    }
    *p += 1; // [
    skip_ws(b, p);
    if b.get(*p) == Some(&b']') {
        *p += 1;
        return true;
    }
    loop {
        if !parse_json_value(b, p, depth + 1) {
            return false;
        }
        skip_ws(b, p);
        match b.get(*p) {
            Some(b',') => {
                *p += 1;
            }
            Some(b']') => {
                *p += 1;
                return true;
            }
            _ => return false,
        }
    }
}

fn parse_json_object(b: &[u8], p: &mut usize, depth: u32) -> bool {
    if depth >= MAX_JSON_DEPTH {
        return false;
    }
    *p += 1; // {
    skip_ws(b, p);
    if b.get(*p) == Some(&b'}') {
        *p += 1;
        return true;
    }
    loop {
        skip_ws(b, p);
        if !parse_json_string(b, p) {
            return false;
        }
        skip_ws(b, p);
        if b.get(*p) != Some(&b':') {
            return false;
        }
        *p += 1;
        if !parse_json_value(b, p, depth + 1) {
            return false;
        }
        skip_ws(b, p);
        match b.get(*p) {
            Some(b',') => {
                *p += 1;
            }
            Some(b'}') => {
                *p += 1;
                return true;
            }
            _ => return false,
        }
    }
}

/// Render an unscaled decimal with its scale, e.g. `(12345, 2)` -> `123.45`.
pub fn format_decimal(units: i128, scale: u8) -> String {
    if scale == 0 {
        return units.to_string();
    }
    let neg = units < 0;
    let digits = units.unsigned_abs().to_string();
    let scale = scale as usize;
    let s = if digits.len() <= scale {
        format!("0.{:0>width$}", digits, width = scale)
    } else {
        let point = digits.len() - scale;
        format!("{}.{}", &digits[..point], &digits[point..])
    };
    if neg {
        format!("-{s}")
    } else {
        s
    }
}

/// Parse a decimal string into `(unscaled, scale)` at the given target scale.
pub fn parse_decimal(s: &str, target_scale: u8) -> Option<(i128, u8)> {
    let s = s.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int_part, frac_part) = match s.split_once('.') {
        Some((a, b)) => (a, b),
        None => (s, ""),
    };
    if !int_part.chars().all(|c| c.is_ascii_digit())
        || !frac_part.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let ts = target_scale as usize;
    let round_up = frac_part
        .as_bytes()
        .get(ts)
        .is_some_and(|digit| *digit >= b'5');
    let frac = if frac_part.len() >= ts {
        frac_part[..ts].to_string()
    } else {
        format!("{:0<width$}", frac_part, width = ts)
    };
    let combined = format!("{}{}", int_part, frac);
    let mut v: i128 = combined.parse().ok()?;
    if round_up {
        v = v.checked_add(1)?;
    }
    if neg {
        v = -v;
    }
    Some((v, target_scale))
}

/// Change a decimal's scale, rounding half away from zero when digits are
/// discarded. Returns `None` if increasing the scale would overflow `i128`.
/// Digits MySQL adds to the dividend's scale when dividing DECIMAL
/// (`div_precision_increment`; the server default is 4).
pub const DIV_SCALE_INCREMENT: u8 = 4;

/// `numerator / divisor`, rounding half away from zero rather than truncating
/// toward it — what MySQL does to the last digit it keeps, so `2 / 3` is 0.6667
/// and not 0.6666.
///
/// Shared by the expression evaluator and the aggregation kernel: they must
/// agree, or `SUM(x) / COUNT(*)` and `AVG(x)` would answer differently.
pub fn div_round_half_away(numerator: i128, divisor: i128) -> Option<i128> {
    let quotient = numerator.checked_div(divisor)?;
    let remainder = numerator.checked_rem(divisor)?;
    if remainder == 0 {
        return Some(quotient);
    }
    // Compare |remainder| * 2 against |divisor| without overflowing the
    // doubling: the numerator has already been scaled up by the increment.
    let rounds_away = match remainder.checked_abs()?.checked_mul(2) {
        Some(twice) => twice >= divisor.checked_abs()?,
        None => true, // too large to be under half of anything representable
    };
    if !rounds_away {
        return Some(quotient);
    }
    let step = if (numerator < 0) == (divisor < 0) {
        1
    } else {
        -1
    };
    quotient.checked_add(step)
}

pub fn rescale_decimal(units: i128, from_scale: u8, to_scale: u8) -> Option<i128> {
    if from_scale <= to_scale {
        let factor = 10i128.checked_pow((to_scale - from_scale) as u32)?;
        return units.checked_mul(factor);
    }

    let divisor = 10i128.checked_pow((from_scale - to_scale) as u32)?;
    let quotient = units / divisor;
    let remainder = units % divisor;
    if remainder.unsigned_abs() >= (divisor / 2) as u128 {
        quotient.checked_add(if units.is_negative() { -1 } else { 1 })
    } else {
        Some(quotient)
    }
}

#[cfg(test)]
mod decimal_tests {
    use super::{parse_decimal, rescale_decimal};

    #[test]
    fn parsing_rounds_half_away_from_zero() {
        assert_eq!(parse_decimal("8.876543211", 2), Some((888, 2)));
        assert_eq!(parse_decimal("-8.876543211", 2), Some((-888, 2)));
        assert_eq!(parse_decimal("1.234", 2), Some((123, 2)));
        assert_eq!(parse_decimal("1.235", 2), Some((124, 2)));
    }

    #[test]
    fn rescaling_rounds_when_digits_are_discarded() {
        assert_eq!(rescale_decimal(8_876_543_211, 9, 2), Some(888));
        assert_eq!(rescale_decimal(-8_876_543_211, 9, 2), Some(-888));
        assert_eq!(rescale_decimal(1234, 3, 2), Some(123));
        assert_eq!(rescale_decimal(1235, 3, 2), Some(124));
        assert_eq!(rescale_decimal(123, 2, 4), Some(12_300));
    }
}

#[cfg(test)]
mod year_tests {
    use super::*;

    // MySQL 8.4's answers for a value written to a YEAR column.
    #[test]
    fn values_become_years_as_in_mysql() {
        let text = |s: &str| Value::Text(s.into()).to_year();
        let ok = |y| Some((y, None));
        assert_eq!(Value::Int(2024).to_year(), ok(2024));
        assert_eq!(Value::Int(24).to_year(), ok(2024));
        assert_eq!(Value::Int(69).to_year(), ok(2069));
        assert_eq!(Value::Int(70).to_year(), ok(1970));
        assert_eq!(Value::Int(0).to_year(), ok(0));
        assert_eq!(Value::Int(1901).to_year(), ok(1901));
        assert_eq!(Value::Int(2155).to_year(), ok(2155));
        assert_eq!(Value::Decimal(20246, 1).to_year(), ok(2025));
        assert_eq!(Value::Date(19483).to_year(), ok(2023));
        assert_eq!(text("2024"), ok(2024));
        assert_eq!(text("24"), ok(2024));
        assert_eq!(text("0"), ok(2000));
        assert_eq!(text("00"), ok(2000));
        assert_eq!(text("0000"), ok(0));
        assert_eq!(text("1999.5"), ok(2000));
        assert_eq!(Value::Null.to_year(), None);
        for v in [
            Value::Int(1900),
            Value::Int(2156),
            Value::Int(-1),
            Value::Int(100),
            Value::Decimal(995, 1),
        ] {
            assert_eq!(
                v.to_year(),
                Some((0, Some(YearWarning::OutOfRange))),
                "{v:?}"
            );
        }
        assert_eq!(text("abc").unwrap().1, Some(YearWarning::NotANumber));
        assert_eq!(text("2024x"), Some((2024, Some(YearWarning::Truncated))));
    }
}

#[cfg(test)]
mod collation_tests {
    use super::*;

    #[test]
    fn text_compares_case_insensitively() {
        assert_eq!(
            Value::Text("Foo".into()).compare(&Value::Text("foo".into())),
            Some(Ordering::Equal)
        );
        assert_eq!(fold_cmp("Apple", "apple"), Ordering::Equal);
        assert_eq!(fold_cmp("apple", "Banana"), Ordering::Less);
        assert_eq!(fold_cmp("ÆØÅ", "æøå"), Ordering::Equal);
    }

    #[test]
    fn mixed_numeric_text_comparisons_use_leading_numeric_prefix() {
        for (text, number) in [
            ("Channel1", 0.0),
            ("123tail", 123.0),
            (" -12.5e2suffix", -1250.0),
            (".5remaining", 0.5),
            ("1e+suffix", 1.0),
        ] {
            assert_eq!(
                Value::Text(text.into()).compare(&Value::Float(number)),
                Some(Ordering::Equal),
                "{text}"
            );
        }
    }

    #[test]
    fn numeric_evaluation_uses_mysql_numeric_prefixes() {
        for (text, number) in [
            ("  -12.5e2suffix", -1250.0),
            (".5remaining", 0.5),
            ("1e+suffix", 1.0),
            ("not a number", 0.0),
            ("+.", 0.0),
        ] {
            assert_eq!(
                Value::Text(text.into()).as_mysql_f64(),
                Some(number),
                "{text}"
            );
        }
        assert_eq!(Value::Null.as_mysql_f64(), None);
    }

    #[test]
    fn collation_key_folds_and_tags() {
        assert_eq!(
            Value::Text("Foo".into()).collation_key(),
            Value::Text("foo".into()).collation_key()
        );
        assert_ne!(
            Value::Text("5".into()).collation_key(),
            Value::Int(5).collation_key()
        );
    }

    #[test]
    fn decimal_keys_ignore_trailing_zero_scale() {
        // 1.0 and 1.00 are the same number; DISTINCT and GROUP BY must treat
        // them as one value even when the scales differ, as they do after a
        // UNION of differently-declared DECIMAL columns.
        assert_eq!(
            Value::Decimal(10, 1).collation_key(),
            Value::Decimal(100, 2).collation_key()
        );
        assert_eq!(
            Value::Decimal(0, 0).collation_key(),
            Value::Decimal(0, 4).collation_key()
        );
        // Genuinely different numbers keep different keys.
        assert_ne!(
            Value::Decimal(10, 1).collation_key(),
            Value::Decimal(10, 2).collation_key()
        );
        assert_ne!(
            Value::Decimal(1, 0).collation_key(),
            Value::Decimal(-1, 0).collation_key()
        );
        // Exact past 2^53, where keying through an f64 would collapse them.
        assert_ne!(
            Value::Decimal(9_007_199_254_740_993, 0).collation_key(),
            Value::Decimal(9_007_199_254_740_992, 0).collation_key()
        );
    }

    #[test]
    fn signed_zero_floats_group_together() {
        // -0.0 and +0.0 are equal in SQL and must produce the same group key.
        assert_eq!(
            Value::Float(-0.0).collation_key(),
            Value::Float(0.0).collation_key()
        );
        assert_eq!(canonical_f64_bits(-0.0), canonical_f64_bits(0.0));
        // Distinct NaNs collapse to one key.
        let nan1 = f64::from_bits(0x7ff8_0000_0000_0001);
        let nan2 = f64::from_bits(0x7ff8_0000_0000_0002);
        assert!(nan1.is_nan() && nan2.is_nan());
        assert_eq!(
            Value::Float(nan1).collation_key(),
            Value::Float(nan2).collation_key()
        );
    }

    #[test]
    fn total_cmp_orders_numbers_numerically_not_lexically() {
        // The old Debug-string fallback sorted 10.0 before 2.0. Ensure numeric
        // order holds even for NaN (which makes `compare` return None).
        let nan = f64::NAN;
        let mut v = [
            Value::Float(10.0),
            Value::Float(2.0),
            Value::Float(nan),
            Value::Float(1.5),
        ];
        v.sort_by(|a, b| a.total_cmp(b));
        let nums: Vec<f64> = v
            .iter()
            .map(|x| if let Value::Float(f) = x { *f } else { 0.0 })
            .collect();
        assert_eq!(&nums[..3], &[1.5, 2.0, 10.0]);
        assert!(nums[3].is_nan()); // NaN sorts last, deterministically
    }

    #[test]
    fn deeply_nested_json_is_rejected_not_crashing() {
        // 10k levels would overflow a recursive parser without the depth guard.
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(!is_valid_json(&deep));
        // Reasonable nesting still validates.
        assert!(is_valid_json(&format!(
            "{}1{}",
            "[".repeat(50),
            "]".repeat(50)
        )));
        assert!(is_valid_json(r#"{"a":[1,2,{"b":true}],"c":null}"#));
    }
}

#[cfg(test)]
mod value_props {
    use super::*;
    use crate::Collation;
    use proptest::prelude::*;

    /// A strategy generating an arbitrary `Value` across all variants.
    fn any_value() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::Int),
            any::<u64>().prop_map(Value::UInt),
            any::<f64>()
                .prop_filter("no NaN", |f| !f.is_nan())
                .prop_map(Value::Float),
            ".*".prop_map(Value::Text),
            proptest::collection::vec(any::<u8>(), 0..32).prop_map(Value::Bytes),
            proptest::collection::vec(any::<f32>().prop_filter("finite", |f| f.is_finite()), 0..8)
                .prop_map(Value::Vector),
            any::<i32>().prop_map(Value::Date),
            any::<i64>().prop_map(Value::DateTime),
            (any::<i128>(), 0u8..=18).prop_map(|(u, s)| Value::Decimal(u, s)),
            any::<i64>().prop_map(Value::Time),
            ".*".prop_map(Value::Json),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(3000))]

        /// bincode round-trips every Value variant losslessly -- the on-disk row
        /// codec must be exact.
        #[test]
        fn bincode_roundtrip(v in any_value()) {
            let bytes = bincode::serialize(&v).unwrap();
            let back: Value = bincode::deserialize(&bytes).unwrap();
            prop_assert_eq!(v, back);
        }

        /// A whole row round-trips too.
        #[test]
        fn row_bincode_roundtrip(row in proptest::collection::vec(any_value(), 0..12)) {
            let bytes = bincode::serialize(&row).unwrap();
            let back: Vec<Value> = bincode::deserialize(&bytes).unwrap();
            prop_assert_eq!(row, back);
        }

        /// total_cmp is reflexive (a value equals itself).
        #[test]
        fn total_cmp_reflexive(v in any_value()) {
            prop_assert_eq!(v.total_cmp(&v), std::cmp::Ordering::Equal);
        }

        /// Equal collation keys are consistent with equality under the same
        /// collation: two texts differing only in case share a Ci key but not a
        /// Bin key (when they actually differ in case).
        #[test]
        fn collation_key_case_folding(s in "[a-zA-Z]{1,16}") {
            let lower = Value::Text(s.to_lowercase());
            let upper = Value::Text(s.to_uppercase());
            // Ci: folded keys match.
            prop_assert_eq!(
                lower.collation_key_coll(Collation::Ci),
                upper.collation_key_coll(Collation::Ci)
            );
            // Bin: keys match iff the strings are byte-identical.
            let bin_eq = lower.collation_key_coll(Collation::Bin)
                == upper.collation_key_coll(Collation::Bin);
            prop_assert_eq!(bin_eq, s.to_lowercase() == s.to_uppercase());
        }

        /// A value keyed twice yields identical bytes (determinism).
        #[test]
        fn collation_key_deterministic(v in any_value()) {
            prop_assert_eq!(v.collation_key(), v.collation_key());
        }
    }
}

#[cfg(test)]
mod integer_decimal_tests {
    use super::Value;
    use std::cmp::Ordering;

    /// An integer against a decimal compares as decimals, exactly, as in MySQL:
    /// through `f64` 9007199254740993 equalled 9007199254740992.00.
    #[test]
    fn an_integer_and_a_decimal_compare_exactly() {
        let n = 9_007_199_254_740_993i64;
        let dec = |units: i128, scale: u8| Value::Decimal(units, scale);
        assert_eq!(
            Value::Int(n).compare(&dec(900_719_925_474_099_200, 2)),
            Some(Ordering::Greater)
        );
        assert_eq!(
            Value::Int(n).compare(&dec(900_719_925_474_099_300, 2)),
            Some(Ordering::Equal)
        );
        assert_eq!(
            Value::Int(n).compare(&dec(90_071_992_547_409_925, 1)),
            Some(Ordering::Greater)
        );
        assert_eq!(
            Value::Int(n).compare(&dec(90_071_992_547_409_935, 1)),
            Some(Ordering::Less)
        );
        assert_eq!(
            dec(90_071_992_547_409_935, 1).compare(&Value::Int(n)),
            Some(Ordering::Greater)
        );
        assert_eq!(Value::Int(-3).compare(&dec(-25, 1)), Some(Ordering::Less));
        assert_eq!(
            Value::Int(-2).compare(&dec(-25, 1)),
            Some(Ordering::Greater)
        );
        assert_eq!(
            Value::UInt(u64::MAX).compare(&dec(i128::from(u64::MAX) * 10, 1)),
            Some(Ordering::Equal)
        );
        // A scale too large to scale the integer up still compares correctly.
        assert_eq!(
            Value::Int(i64::MAX).compare(&dec(1, 30)),
            Some(Ordering::Greater)
        );
    }
}

#[cfg(test)]
mod collation_ai_tests {
    use super::{fold, fold_cmp};
    use std::cmp::Ordering;

    // Every expectation here was measured from a real utf8mb4_0900_ai_ci column
    // rather than assumed; the first reading was taken through a latin1 connection
    // and was wrong, which is why these are pinned.
    #[test]
    fn folds_accents_and_expansions_like_mysql() {
        for (a, b) in [
            ("Æ", "æ"),
            ("a", "á"),
            ("e", "é"),
            ("o", "ø"),
            ("a", "å"),
            ("ae", "æ"),
            ("ss", "ß"),
            ("u", "ü"),
            ("cafe", "café"),
            ("Strasse", "Straße"),
            ("oe", "œ"),
        ] {
            assert_eq!(fold(a), fold(b), "{a} and {b} must fold equal");
            assert_eq!(fold_cmp(a, b), Ordering::Equal, "{a} vs {b}");
        }
    }

    #[test]
    fn orders_non_ascii_by_base_letter() {
        // MySQL's order for this exact set: Ærlig folds to "aerlig", ål to "al",
        // øl to "ol", Straße to "strasse" -- so they interleave with ASCII words
        // instead of sorting after z.
        let mut v = vec![
            "zz", "Ape", "Ærlig", "cat", "øl", "ål", "cafe", "Straße", "ape",
        ];
        v.sort_by(|a, b| fold_cmp(a, b).then_with(|| a.cmp(b)));
        assert_eq!(
            v,
            vec!["Ærlig", "ål", "Ape", "ape", "cafe", "cat", "øl", "Straße", "zz"]
        );
    }

    #[test]
    fn letters_with_their_own_weight_are_not_folded_to_ascii() {
        // MySQL gives þ its own primary weight, so folding it to "th" would be
        // wrong. It case-folds only.
        assert_eq!(fold("Þ"), fold("þ"));
        assert_ne!(fold("þ"), fold("th"));
    }

    #[test]
    fn ascii_is_unchanged_so_existing_keys_keep_their_bytes() {
        // The migration relies on this: pure-ASCII keys fold identically, so those
        // databases need no data rewritten.
        for s in ["Ape", "cat", "ZZ_9", "a-b_c"] {
            assert_eq!(fold(s), s.to_ascii_lowercase());
        }
    }
}

#[cfg(test)]
mod collation_key_encoding_tests {
    use super::{fold, Value};

    /// The keys as they were built before: text via `fold`, the rest via
    /// their `Debug` text.
    fn old_key(v: &Value) -> Vec<u8> {
        let mut out = Vec::new();
        match v {
            Value::Text(s) | Value::Json(s) => {
                out.push(4);
                let f = fold(s);
                out.extend_from_slice(&(f.len() as u32).to_le_bytes());
                out.extend_from_slice(f.as_bytes());
            }
            Value::Date(_)
            | Value::DateTime(_)
            | Value::Time(_)
            | Value::Bytes(_)
            | Value::Vector(_) => {
                out.push(5);
                let s = format!("{v:?}");
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            other => other.push_collation_key(&mut out),
        }
        out
    }

    fn key(v: &Value) -> Vec<u8> {
        let mut out = Vec::new();
        v.push_collation_key(&mut out);
        out
    }

    #[test]
    fn text_keys_are_the_folded_text_as_before() {
        for s in [
            "",
            "abc",
            "ABC",
            "MiXeD 123",
            "Ærlig",
            "ål",
            "café",
            "CAFÉ",
            "Straße",
            "İstanbul",
            "þorn",
            "ŋ",
            "日本語",
            "emoji 🦀",
            "Ölçü",
            "œuvre",
            "ﬁ",
        ] {
            assert_eq!(
                key(&Value::Text(s.into())),
                old_key(&Value::Text(s.into())),
                "{s}"
            );
        }
    }

    #[test]
    fn json_keys_are_equal_exactly_when_the_values_compare_equal() {
        let json = |s: &str| key(&Value::Json(s.into()));
        for (a, b) in [
            ("1", "1.0"),
            ("1", "1e0"),
            ("1.5", "1.50"),
            ("0", "-0.0"),
            ("[1, 2]", "[1.0, 2]"),
            (r#"{"a": 1, "bb": [2]}"#, r#"{"bb": [2.0], "a": 1.0}"#),
            ("null", "null"),
        ] {
            assert_eq!(json(a), json(b), "{a} = {b}");
        }
        for (a, b) in [
            (r#""a""#, r#""A""#),
            (r#""1""#, "1"),
            ("true", "1"),
            ("[1, 2]", "[2, 1]"),
            ("[1]", "1"),
            ("9007199254740993", "9007199254740992"),
            (r#"{"a": 1}"#, r#"{"a": 1, "b": 2}"#),
        ] {
            assert_ne!(json(a), json(b), "{a} <> {b}");
        }
        // JSON never shares a key with text of the same spelling.
        assert_ne!(json(r#""a""#), key(&Value::Text(r#""a""#.into())));
    }

    #[test]
    fn other_keys_are_equal_exactly_when_they_were() {
        let values = vec![
            Value::Null,
            Value::Int(0),
            Value::Int(19000),
            Value::Float(0.0),
            Value::Text("2022-01-01".into()),
            Value::Date(0),
            Value::Date(19000),
            Value::Date(-1),
            Value::DateTime(0),
            Value::DateTime(19000),
            Value::DateTime(1_641_000_000_000_000),
            Value::Time(0),
            Value::Time(19000),
            Value::Time(-3_600_000_000),
            Value::Bytes(vec![]),
            Value::Bytes(vec![0]),
            Value::Bytes(vec![0, 0]),
            Value::Bytes(vec![1, 2, 3]),
            Value::Bytes(b"abc".to_vec()),
            Value::Vector(vec![]),
            Value::Vector(vec![0.0]),
            Value::Vector(vec![-0.0]),
            Value::Vector(vec![1.5, 2.0]),
            Value::Vector(vec![f32::NAN]),
            Value::Vector(vec![-f32::NAN]),
            Value::Decimal(19000, 0),
            Value::UInt(19000),
        ];
        for a in &values {
            for b in &values {
                assert_eq!(
                    key(a) == key(b),
                    old_key(a) == old_key(b),
                    "{a:?} and {b:?}"
                );
            }
        }
        // Equal values from separate allocations still share a key.
        assert_eq!(
            key(&Value::Bytes(vec![7, 8])),
            key(&Value::Bytes(vec![7, 8]))
        );
        // A row's key stays self-delimiting: the split between two values
        // cannot move.
        let ab = Value::row_collation_key(&[Value::Bytes(vec![1]), Value::Bytes(vec![2, 3])]);
        let ba = Value::row_collation_key(&[Value::Bytes(vec![1, 2]), Value::Bytes(vec![3])]);
        assert_ne!(ab, ba);
    }
}

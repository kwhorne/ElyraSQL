//! MySQL's conversions of a string to a number, with the conditions they
//! raise: `CAST('12abc' AS SIGNED)` is 12 with 1292 `Truncated incorrect
//! INTEGER value: '12abc'`, `'1x' = 1` holds with the same warning for a
//! DOUBLE. In a strict INSERT, UPDATE or DELETE the 1292 is an error, as in
//! MySQL (see [`crate::diag::warn_or_fail`]).

use elyra_core::Result;

/// 1292 for text read as a number only up to where it stops being one.
/// `kind` is MySQL's word for the target: `INTEGER`, `DECIMAL`, `DOUBLE`.
pub(crate) fn truncated(kind: &str, text: &str) -> Result<()> {
    crate::diag::warn_or_fail(1292, || {
        format!("Truncated incorrect {kind} value: '{text}'")
    })
}

/// MySQL's `my_isspace`.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Only spaces from `at` to the end.
fn rest_is_space(bytes: &[u8], at: usize) -> bool {
    bytes[at.min(bytes.len())..].iter().all(|&b| is_space(b))
}

/// Text read as an integer the way MySQL's `my_strtoll10` reads it, and
/// what `CAST(... AS SIGNED|UNSIGNED)` makes of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IntegerText {
    /// The value's 64 bits: a negative number as `i64`, a positive one as
    /// `u64` (up to `u64::MAX`, which an overflow saturates at; a negative
    /// overflow saturates at `i64::MIN`).
    pub bits: u64,
    /// A minus sign was read, and the number did not overflow.
    pub negative: bool,
    /// No digits, an overflow, or text after the number other than spaces.
    pub truncated: bool,
}

/// Read `text` as `my_strtoll10` does: spaces and tabs, a sign, digits.
pub(crate) fn integer_text(text: &str) -> IntegerText {
    let b = text.as_bytes();
    let mut at = 0;
    while at < b.len() && matches!(b[at], b' ' | b'\t') {
        at += 1;
    }
    let negative = b.get(at) == Some(&b'-');
    if matches!(b.get(at), Some(b'-' | b'+')) {
        at += 1;
    }
    let start = at;
    let mut magnitude: u128 = 0;
    while at < b.len() && b[at].is_ascii_digit() {
        magnitude = (magnitude * 10 + u128::from(b[at] - b'0')).min(u128::from(u64::MAX) + 1);
        at += 1;
    }
    if at == start {
        return IntegerText {
            bits: 0,
            negative: false,
            truncated: true,
        };
    }
    let trailing = !rest_is_space(b, at);
    if negative {
        if magnitude > 1u128 << 63 {
            return IntegerText {
                bits: i64::MIN as u64,
                negative: false,
                truncated: true,
            };
        }
        return IntegerText {
            bits: (magnitude as u64).wrapping_neg(),
            negative: true,
            truncated: trailing,
        };
    }
    if magnitude > u128::from(u64::MAX) {
        return IntegerText {
            bits: u64::MAX,
            negative: false,
            truncated: true,
        };
    }
    IntegerText {
        bits: magnitude as u64,
        negative: false,
        truncated: trailing,
    }
}

/// `CAST(text AS SIGNED)`, as MySQL casts it and warns.
pub(crate) fn cast_text_signed(text: &str) -> Result<i64> {
    let read = integer_text(text);
    if read.truncated {
        truncated("INTEGER", text)?;
    } else if !read.negative && read.bits > i64::MAX as u64 {
        crate::diag::warning(1105, || {
            "Cast to signed converted positive out-of-range integer to its negative complement"
                .into()
        });
    }
    Ok(read.bits as i64)
}

/// `CAST(text AS UNSIGNED)`, as MySQL casts it and warns.
pub(crate) fn cast_text_unsigned(text: &str) -> Result<u64> {
    let read = integer_text(text);
    if read.truncated {
        truncated("INTEGER", text)?;
    }
    if read.negative {
        crate::diag::warning(1105, || {
            "Cast to unsigned converted negative integer to its positive complement".into()
        });
    }
    Ok(read.bits)
}

/// Whether `text` is all a number, as MySQL reads a string as a DOUBLE:
/// spaces around it, a sign, digits with a point, an exponent. Empty text
/// is 0 without a warning; `'.'`, `'1e'`, `'0x10'` and `'12abc'` are not.
pub(crate) fn is_double_text(text: &str) -> bool {
    let bytes = text
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .as_bytes();
    if bytes.is_empty() {
        return true;
    }
    let mut at = usize::from(matches!(bytes[0], b'+' | b'-'));
    let digits = |at: &mut usize| {
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        *at - start
    };
    let mut mantissa = digits(&mut at);
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        mantissa += digits(&mut at);
    }
    if mantissa == 0 {
        return false;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        if digits(&mut at) == 0 {
            return false;
        }
    }
    at == bytes.len()
}

/// 1292 for text a DOUBLE is read from, unless it is all a number.
pub(crate) fn check_double_text(text: &str) -> Result<()> {
    if is_double_text(text) {
        return Ok(());
    }
    truncated("DOUBLE", text)
}

/// 1292 for a string `DIV` reads a DECIMAL from; an empty one is none either.
pub(crate) fn check_decimal(value: &elyra_core::Value) -> Result<()> {
    match string_text(value) {
        Some(text) if text.trim().is_empty() || !is_double_text(&text) => {
            truncated("DECIMAL", &text)
        }
        _ => Ok(()),
    }
}

/// The text of a string a number is read from, a binary one's too. MySQL's
/// messages write a byte that is no character as `\xFF`.
pub(crate) fn string_text(value: &elyra_core::Value) -> Option<std::borrow::Cow<'_, str>> {
    match value {
        elyra_core::Value::Text(text) => Some(text.as_str().into()),
        elyra_core::Value::Bytes(bytes) => Some(match std::str::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => text.into(),
            _ => escaped(bytes).into(),
        }),
        _ => None,
    }
}

fn escaped(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\0' => out.push_str("\\x00"),
                c => out.push(c),
            }
        }
        for byte in chunk.invalid() {
            out.push_str(&format!("\\x{byte:02X}"));
        }
    }
    out
}

/// [`check_double_text`] for a value: only strings are checked.
pub(crate) fn check_double(value: &elyra_core::Value) -> Result<()> {
    string_text(value).map_or(Ok(()), |text| check_double_text(&text))
}

/// A string compared with a number is read as a DOUBLE, as in MySQL: 1292
/// when it is not all a number (`'1x' = 1`). Two strings, or a string and
/// a date, are not.
pub(crate) fn check_comparison(l: &elyra_core::Value, r: &elyra_core::Value) -> Result<()> {
    use elyra_core::Value::*;
    let numeric =
        |v: &elyra_core::Value| matches!(v, Int(_) | UInt(_) | Float(_) | Decimal(..) | Bool(_));
    match (l, r) {
        (string @ (Text(_) | Bytes(_)), other) | (other, string @ (Text(_) | Bytes(_)))
            if numeric(other) =>
        {
            check_double(string)
        }
        // A string that is no date, against a date (`d = s`), is read as
        // none with 1292. A constant one was refused before (1525).
        (Text(text), Date(_) | DateTime(_)) | (Date(_) | DateTime(_), Text(text)) => {
            if temporal_constant(text) == TemporalConstant::Invalid {
                crate::diag::warn_or_fail(1292, || format!("Incorrect datetime value: '{text}'"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Text read for its truth (`IF('1x', ...)`, `WHERE 'abc'`, `NOT 'abc'`)
/// is a DOUBLE, as in MySQL: 1292 when it is not all a number. A warning
/// only: the readers cannot fail.
pub(crate) fn note_truth_text(value: &elyra_core::Value) {
    if let Some(text) = string_text(value) {
        if !is_double_text(&text) {
            crate::diag::warning(1292, || {
                format!("Truncated incorrect DOUBLE value: '{text}'")
            });
        }
    }
}

/// How a constant string compared with a DATE or DATETIME reads as one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TemporalConstant {
    /// All a date: compared as it is.
    Whole,
    /// A date with text after it (`'2024-01-15x'`): compared as the date,
    /// with 1292. The date's microseconds.
    Truncated(i64),
    /// No date (`'garbage'`, `'2024-02-30'`, a zero date `sql_mode`
    /// refuses): MySQL refuses the statement with 1525.
    Invalid,
}

/// Read `text` as the constant compared with a DATE or DATETIME.
pub(crate) fn temporal_constant(text: &str) -> TemporalConstant {
    use elyra_core::datetime::{self as dt, NotADate};
    match dt::check_datetime(text) {
        Ok(read) if read.truncated => TemporalConstant::Truncated(read.micros),
        Ok(_) => TemporalConstant::Whole,
        Err(why) => {
            let modes = crate::diag::modes();
            match why {
                NotADate::Zero if !modes.no_zero_date => TemporalConstant::Whole,
                NotADate::ZeroInDate if !modes.no_zero_in_date => TemporalConstant::Whole,
                _ => TemporalConstant::Invalid,
            }
        }
    }
}

/// The conditions MySQL raises for a constant string compared with a DATE
/// or DATETIME (`datetime`): 1292 for one that is not all a date --
/// `Incorrect date value: 'x' for column 'd' at row 1` against a column
/// (`column`), `Truncated incorrect date value: 'x'` against anything else
/// -- and then 1525 `Incorrect DATE value: 'x'` for one that is no date.
pub(crate) fn check_temporal_constant(
    text: &str,
    datetime: bool,
    column: Option<&str>,
) -> Result<()> {
    let read = temporal_constant(text);
    if read == TemporalConstant::Whole {
        return Ok(());
    }
    let kind = if datetime { "datetime" } else { "date" };
    crate::diag::warn_or_fail(1292, || match column {
        Some(column) => format!("Incorrect {kind} value: '{text}' for column '{column}' at row 1"),
        None => format!("Truncated incorrect {kind} value: '{text}'"),
    })?;
    if read == TemporalConstant::Invalid {
        return Err(elyra_core::Error::WrongValue(format!(
            "Incorrect {} value: '{text}'",
            kind.to_ascii_uppercase()
        )));
    }
    Ok(())
}

/// A number read from text as MySQL's `str2my_decimal` reads it: spaces, a
/// sign, digits with a point, an exponent, spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecimalText {
    pub negative: bool,
    /// The mantissa's digits, leading zeros dropped.
    pub digits: Vec<u8>,
    /// Where the point falls in `digits`, the exponent applied: 2 for 12.5
    /// (`digits` 125), -1 for 0.05 (`digits` 5).
    pub point: i64,
    /// No digits, or text after the number.
    pub truncated: bool,
}

pub(crate) fn decimal_text(text: &str) -> DecimalText {
    let b = text.as_bytes();
    let mut at = 0;
    while at < b.len() && is_space(b[at]) {
        at += 1;
    }
    let negative = b.get(at) == Some(&b'-');
    if matches!(b.get(at), Some(b'-' | b'+')) {
        at += 1;
    }
    let mut digits = Vec::new();
    let mut point: i64 = 0;
    let mut any = false;
    while at < b.len() && b[at].is_ascii_digit() {
        any = true;
        if !(digits.is_empty() && b[at] == b'0') {
            digits.push(b[at] - b'0');
            point += 1;
        }
        at += 1;
    }
    if b.get(at) == Some(&b'.') {
        at += 1;
        while at < b.len() && b[at].is_ascii_digit() {
            any = true;
            if digits.is_empty() && b[at] == b'0' {
                point -= 1;
            } else {
                digits.push(b[at] - b'0');
            }
            at += 1;
        }
    }
    if !any {
        return DecimalText {
            negative: false,
            digits: Vec::new(),
            point: 0,
            truncated: true,
        };
    }
    if matches!(b.get(at), Some(b'e' | b'E')) {
        let mut e = at + 1;
        let minus = b.get(e) == Some(&b'-');
        if matches!(b.get(e), Some(b'-' | b'+')) {
            e += 1;
        }
        let start = e;
        let mut exponent: i64 = 0;
        while e < b.len() && b[e].is_ascii_digit() {
            exponent = (exponent * 10 + i64::from(b[e] - b'0')).min(100_000);
            e += 1;
        }
        if e > start {
            point += if minus { -exponent } else { exponent };
            at = e;
        }
    }
    DecimalText {
        negative,
        digits,
        point,
        truncated: !rest_is_space(b, at),
    }
}

/// The largest unscaled value of a `DECIMAL(precision, scale)` ElyraSQL
/// holds (its decimals are 128-bit, so at most 38 digits).
fn decimal_max(precision: u8) -> i128 {
    10i128.pow(u32::from(precision.min(38))) - 1
}

impl DecimalText {
    /// The value at `scale`, rounded half away from zero, and whether it
    /// was clamped into `DECIMAL(precision, scale)`.
    pub(crate) fn to_units(&self, precision: u8, scale: u8) -> (i128, bool) {
        let max = decimal_max(precision);
        // Digits before the point beyond the precision overflow.
        let whole_digits = self.point.max(0);
        if self.digits.is_empty() {
            return (0, false);
        }
        if whole_digits > i64::from(precision.min(38)) {
            return (if self.negative { -max } else { max }, true);
        }
        let keep = self.point + i64::from(scale);
        let mut units: i128 = 0;
        for i in 0..keep.max(0) {
            let digit = self.digits.get(i as usize).copied().unwrap_or(0);
            units = units
                .saturating_mul(10)
                .saturating_add(i128::from(digit))
                .min(max + 1);
        }
        let next = if keep < 0 {
            0
        } else {
            self.digits.get(keep as usize).copied().unwrap_or(0)
        };
        if next >= 5 {
            units += 1;
        }
        let clamped = units > max;
        let units = units.min(max);
        (if self.negative { -units } else { units }, clamped)
    }
}

/// `v` cast to `DECIMAL(precision, scale)` from text, with MySQL's
/// warnings: 1292 for text that is not all a number, 1264 for a value
/// clamped into the type (`name` is the expression, as MySQL names it).
pub(crate) fn cast_text_decimal(
    text: &str,
    precision: u8,
    scale: u8,
    name: &dyn Fn() -> String,
) -> Result<i128> {
    let read = decimal_text(text);
    if read.truncated {
        truncated("DECIMAL", text)?;
    }
    let (units, clamped) = read.to_units(precision, scale);
    if clamped {
        decimal_out_of_range(name)?;
    }
    Ok(units)
}

/// 1264 for a value clamped into a DECIMAL by CAST.
pub(crate) fn decimal_out_of_range(name: &dyn Fn() -> String) -> Result<()> {
    crate::diag::warn_or_fail(1264, || {
        format!("Out of range value for column '{}' at row 1", name())
    })
}

/// An unscaled decimal clamped into `DECIMAL(precision, _)`, and whether it
/// was.
pub(crate) fn clamp_decimal(units: i128, precision: u8) -> (i128, bool) {
    let max = decimal_max(precision);
    if units > max {
        (max, true)
    } else if units < -max {
        (-max, true)
    } else {
        (units, false)
    }
}

/// The precision and scale `DECIMAL(...)` declares, as MySQL reads them:
/// `DECIMAL` is (10,0), `DECIMAL(p)` (p,0), and a precision of 0 is 10.
pub(crate) fn decimal_precision(info: &sqlparser::ast::ExactNumberInfo) -> (u64, u64) {
    use sqlparser::ast::ExactNumberInfo;
    let (precision, scale) = match info {
        ExactNumberInfo::None => (10, 0),
        ExactNumberInfo::Precision(p) => (*p, 0),
        ExactNumberInfo::PrecisionAndScale(p, s) => (*p, *s),
    };
    (if precision == 0 { 10 } else { precision }, scale)
}

fn too_big_precision(precision: u64, max: u64, name: &str) -> elyra_core::Error {
    elyra_core::Error::Raised(
        1426,
        format!("Too-big precision {precision} specified for '{name}'. Maximum is {max}."),
    )
}

fn too_big_scale(scale: u64, name: &str) -> elyra_core::Error {
    elyra_core::Error::Raised(
        1425,
        format!("Too big scale {scale} specified for column '{name}'. Maximum is 30."),
    )
}

fn scale_over_precision(column: &str) -> elyra_core::Error {
    elyra_core::Error::Raised(
        1427,
        format!("For float(M,D), double(M,D) or decimal(M,D), M must be >= D (column '{column}')."),
    )
}

/// MySQL's 1439 for an integer's, a BIT's or a FLOAT's width.
pub(crate) fn width_out_of_range(max: u64, column: &str) -> elyra_core::Error {
    elyra_core::Error::Raised(
        1439,
        format!("Display width out of range for column '{column}' (max = {max})"),
    )
}

/// MySQL's errors for the `(precision, scale)` a DECIMAL (up to 65 digits), a
/// FLOAT or a DOUBLE (up to 255) named `column` is declared with: 1425 past
/// 30 places, then 1426 or 1439 past its digits, then 1427 for more places
/// than digits.
pub(crate) fn check_digits(precision: u64, scale: u64, max: u64, column: &str) -> Result<()> {
    if scale > 30 {
        return Err(too_big_scale(scale, column));
    }
    if precision > max {
        return Err(match max {
            255 => width_out_of_range(255, column),
            _ => too_big_precision(precision, max, column),
        });
    }
    if scale > precision {
        return Err(scale_over_precision(column));
    }
    Ok(())
}

/// `CAST(x AS DECIMAL(...))`'s precision and scale, refused as MySQL refuses
/// them: 1426 past 65 digits, then 1425 past 30 places, then 1427 for more
/// places than digits. `name` is the expression cast, as the errors name it.
pub(crate) fn check_cast_decimal(
    ty: &sqlparser::ast::DataType,
    name: &dyn Fn() -> String,
) -> Result<()> {
    use sqlparser::ast::DataType as D;
    let (D::Decimal(info) | D::Numeric(info) | D::Dec(info)) = ty else {
        return Ok(());
    };
    let (precision, scale) = decimal_precision(info);
    if precision > 65 {
        return Err(too_big_precision(precision, 65, &name()));
    }
    if scale > 30 {
        return Err(too_big_scale(scale, &name()));
    }
    if scale > precision {
        return Err(scale_over_precision(""));
    }
    Ok(())
}

/// A numeric column's declared type, refused as MySQL refuses it (see
/// [`check_digits`]). Any other type passes.
pub(crate) fn check_number_column(column: &str, ty: &sqlparser::ast::DataType) -> Result<()> {
    use sqlparser::ast::DataType as D;
    if let Some(number) = crate::numtype::NumberType::of(ty) {
        return number.check(column);
    }
    if let D::Bit(width) | D::BitVarying(width) = ty {
        return match width.unwrap_or(1) {
            0 => Err(elyra_core::Error::Raised(
                3013,
                format!("Invalid size for column '{column}'."),
            )),
            1..=64 => Ok(()),
            _ => Err(width_out_of_range(64, column)),
        };
    }
    let (D::Decimal(info) | D::Numeric(info) | D::Dec(info)) = ty else {
        return Ok(());
    };
    let (precision, scale) = decimal_precision(info);
    check_digits(precision, scale, 65, column)
}

/// `units / 10^from` as a `DECIMAL(precision, scale)`, rounded half away from
/// zero, and whether digits were lost to that. `None` when it is out of the
/// type's range, or too long to be computed with here.
pub(crate) fn fit_decimal(
    units: i128,
    from: u8,
    precision: u8,
    scale: u8,
    unsigned: bool,
) -> Option<(i128, bool)> {
    if unsigned && units < 0 {
        return None;
    }
    let fitted = elyra_core::value::rescale_decimal(units, from, scale)?;
    if fitted.unsigned_abs() > decimal_max(precision).unsigned_abs() {
        return None;
    }
    let rounded = from > scale && units % 10i128.pow(u32::from(from - scale)) != 0;
    Some((fitted, rounded))
}

#[cfg(test)]
mod tests {
    use super::*;

    // MySQL 8.4.3's `CAST(text AS SIGNED|UNSIGNED)`.
    #[test]
    fn integers_read_as_my_strtoll10_reads_them() {
        let read = |s: &str| {
            let r = integer_text(s);
            (r.bits as i64, r.negative, r.truncated)
        };
        assert_eq!(read("12abc"), (12, false, true));
        assert_eq!(read(" 12 "), (12, false, false));
        assert_eq!(read("\t12\n"), (12, false, false));
        assert_eq!(read("\n12"), (0, false, true));
        assert_eq!(read(""), (0, false, true));
        assert_eq!(read("-"), (0, false, true));
        assert_eq!(read("+5"), (5, false, false));
        assert_eq!(read("-0"), (0, true, false));
        assert_eq!(read("12.5"), (12, false, true));
        assert_eq!(read("1e3"), (1, false, true));
        assert_eq!(read("99999999999999999999"), (-1, false, true));
        assert_eq!(read("-9223372036854775809"), (i64::MIN, false, true));
        assert_eq!(read("9223372036854775808"), (i64::MIN, false, false));
        assert_eq!(read("-12abc"), (-12, true, true));
    }

    // MySQL 8.4.3's `CAST(text AS DECIMAL(5,2))`.
    #[test]
    fn decimals_read_as_str2my_decimal_reads_them() {
        let cast = |s: &str| {
            let r = decimal_text(s);
            let (units, clamped) = r.to_units(5, 2);
            (units, clamped, r.truncated)
        };
        assert_eq!(cast("12abc"), (1200, false, true));
        assert_eq!(cast(""), (0, false, true));
        assert_eq!(cast("."), (0, false, true));
        assert_eq!(cast("-"), (0, false, true));
        assert_eq!(cast("1.005"), (101, false, false));
        assert_eq!(cast("1e2"), (10000, false, false));
        assert_eq!(cast("1e-1"), (10, false, false));
        assert_eq!(cast("1e"), (100, false, true));
        assert_eq!(cast("1e9"), (99999, true, false));
        assert_eq!(cast("-1e9"), (-99999, true, false));
        assert_eq!(cast("12.5.6"), (1250, false, true));
        assert_eq!(cast("\t1.5\n"), (150, false, false));
        assert_eq!(cast("-.5"), (-50, false, false));
        assert_eq!(cast("+.5x"), (50, false, true));
        assert_eq!(cast("0.001"), (0, false, false));
        assert_eq!(cast("999.995"), (99999, true, false));
        assert_eq!(decimal_text("-0.0001").to_units(3, 1), (0, false));
    }

    #[test]
    fn double_text_is_all_a_number() {
        for text in ["", " ", "1", " 1e3 ", "1.", ".5", "-1.5e-3", "12 "] {
            assert!(is_double_text(text), "{text:?}");
        }
        for text in ["1x", "1e", "-", ".", "0x10", "1 2", "abc"] {
            assert!(!is_double_text(text), "{text:?}");
        }
    }
}

//! MySQL's compound interval units: `MINUTE_SECOND`, `DAY_HOUR`,
//! `YEAR_MONTH` and the rest.
//!
//! `DATE_ADD(d, INTERVAL '1:30' MINUTE_SECOND)`, `d + INTERVAL '1 2' DAY_HOUR`
//! and `EXTRACT(HOUR_MINUTE FROM t)` were syntax errors: sqlparser knows only
//! the single units. [`parse_prefix`] reads them for the dialect as
//! [`DateTimeField::Custom`] fields named in upper case, so a view's text
//! prints them back as written; [`amount`] reads an interval's value the way
//! MySQL's `get_interval_value` does, and [`extract`] gives `EXTRACT`'s number.
//!
//! The value of a compound interval is text: a string, or a number read as
//! its text (`1.30 MINUTE_SECOND` is one minute and thirty seconds). Leading
//! white space and one `-` (the interval's sign) are skipped, then runs of
//! digits are the fields, most significant first, and anything that is not a
//! digit separates them: `'1:30'`, `'1 30'`, `'1x30'` and `'1::30'` are all
//! one minute thirty. Fewer runs than fields fill the least significant
//! (`'5' MINUTE_SECOND` is five seconds). More runs than fields, or a run
//! too long for a 64-bit number, make the result NULL. A microsecond field
//! is a fraction: its digits are scaled to six (`'1.5' SECOND_MICROSECOND` is
//! 1.5 seconds), as are those of whatever run fills it.

use sqlparser::ast::{DateTimeField, Expr, ExtractSyntax, Ident, Interval};
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

use elyra_core::Value;

/// One of MySQL's compound interval units.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Compound {
    SecondMicrosecond,
    MinuteMicrosecond,
    MinuteSecond,
    HourMicrosecond,
    HourSecond,
    HourMinute,
    DayMicrosecond,
    DaySecond,
    DayMinute,
    DayHour,
    YearMonth,
}

/// A field of an interval or of a temporal value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Microsecond,
}

const UNITS: [(&str, Compound); 11] = [
    ("SECOND_MICROSECOND", Compound::SecondMicrosecond),
    ("MINUTE_MICROSECOND", Compound::MinuteMicrosecond),
    ("MINUTE_SECOND", Compound::MinuteSecond),
    ("HOUR_MICROSECOND", Compound::HourMicrosecond),
    ("HOUR_SECOND", Compound::HourSecond),
    ("HOUR_MINUTE", Compound::HourMinute),
    ("DAY_MICROSECOND", Compound::DayMicrosecond),
    ("DAY_SECOND", Compound::DaySecond),
    ("DAY_MINUTE", Compound::DayMinute),
    ("DAY_HOUR", Compound::DayHour),
    ("YEAR_MONTH", Compound::YearMonth),
];

impl Compound {
    /// The unit `name` spells, in any case.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        UNITS
            .iter()
            .find(|(unit, _)| unit.eq_ignore_ascii_case(name))
            .map(|&(_, unit)| unit)
    }

    /// The unit of an interval or `EXTRACT` field, if it is a compound one.
    pub(crate) fn of_field(field: &DateTimeField) -> Option<Self> {
        match field {
            DateTimeField::Custom(ident) if ident.quote_style.is_none() => {
                Self::from_name(&ident.value)
            }
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        UNITS
            .iter()
            .find(|&&(_, unit)| unit == self)
            .map_or("", |&(name, _)| name)
    }

    /// The fields the unit's value gives, most significant first.
    fn fields(self) -> &'static [Field] {
        use Field::*;
        match self {
            Compound::SecondMicrosecond => &[Second, Microsecond],
            Compound::MinuteMicrosecond => &[Minute, Second, Microsecond],
            Compound::MinuteSecond => &[Minute, Second],
            Compound::HourMicrosecond => &[Hour, Minute, Second, Microsecond],
            Compound::HourSecond => &[Hour, Minute, Second],
            Compound::HourMinute => &[Hour, Minute],
            Compound::DayMicrosecond => &[Day, Hour, Minute, Second, Microsecond],
            Compound::DaySecond => &[Day, Hour, Minute, Second],
            Compound::DayMinute => &[Day, Hour, Minute],
            Compound::DayHour => &[Day, Hour],
            Compound::YearMonth => &[Year, Month],
        }
    }
}

/// How far a compound interval moves a date: whole months (`YEAR_MONTH`), or
/// microseconds (every other unit). Signed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Amount {
    Months(i128),
    Micros(i128),
}

/// The interval `value` `unit` stands for, as MySQL reads it, or `None` when
/// the result is NULL: a NULL value, more numbers than the unit has fields,
/// or a number too large. MySQL warns 1441 for the last two (see
/// [`Compound::step`]).
pub(crate) fn amount(unit: Compound, value: &Value) -> Option<Amount> {
    let text = value.to_wire_string()?;
    let bytes = text.as_bytes();
    // MySQL's `my_isspace`: space, tab, newline, vertical tab, form feed and
    // carriage return.
    let start = bytes
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .unwrap_or(bytes.len());
    let (negative, rest) = match &bytes[start..] {
        [b'-', rest @ ..] => (true, rest),
        rest => (false, rest),
    };
    let fields = unit.fields();
    let values = interval_fields(
        rest,
        fields.len(),
        fields.last() == Some(&Field::Microsecond),
    )?;
    let sign: i128 = if negative { -1 } else { 1 };
    let mut months = 0i128;
    let mut micros = 0i128;
    for (field, value) in fields.iter().zip(values) {
        let value = i128::from(value);
        match field {
            Field::Year => months += value * 12,
            Field::Month => months += value,
            Field::Day => micros += value * 86_400_000_000,
            Field::Hour => micros += value * 3_600_000_000,
            Field::Minute => micros += value * 60_000_000,
            Field::Second => micros += value * 1_000_000,
            Field::Microsecond => micros += value,
        }
    }
    Some(if unit == Compound::YearMonth {
        Amount::Months(sign * months)
    } else {
        Amount::Micros(sign * micros)
    })
}

/// MySQL's `get_interval_info`: `count` numbers from `text`. Non-digits
/// before the first number and between numbers are skipped; when the text
/// ends early the numbers read fill the last fields. A final microsecond
/// field is scaled to six digits by the length of the last number read.
/// `None` when digits remain after `count` numbers, or a number overflows.
fn interval_fields(text: &[u8], count: usize, microseconds: bool) -> Option<Vec<u64>> {
    let mut values = vec![0u64; count];
    let mut i = 0;
    let skip = |i: &mut usize| {
        while *i < text.len() && !text[*i].is_ascii_digit() {
            *i += 1;
        }
    };
    skip(&mut i);
    let mut last_digits = 0usize;
    let mut field = 0;
    while field < count {
        let start = i;
        let mut value: u64 = 0;
        while i < text.len() && text[i].is_ascii_digit() {
            if value > (i64::MAX as u64 - 10) / 10 {
                return None;
            }
            value = value * 10 + u64::from(text[i] - b'0');
            i += 1;
        }
        last_digits = i - start;
        values[field] = value;
        skip(&mut i);
        if i == text.len() && field != count - 1 {
            // Too few numbers: the ones read are the least significant.
            let read = field + 1;
            values.rotate_left(read);
            for value in &mut values[..count - read] {
                *value = 0;
            }
            break;
        }
        field += 1;
    }
    if microseconds && last_digits < 6 {
        values[count - 1] = values[count - 1].checked_mul(10u64.pow((6 - last_digits) as u32))?;
    }
    (i == text.len()).then_some(values)
}

/// `EXTRACT(unit FROM v)` for a compound unit, as MySQL computes it: the
/// fields side by side as decimal digits (`HOUR_MINUTE` of 12:34:56 is 1234).
/// `YEAR_MONTH` reads `v` as a date (see
/// [`crate::predicate::extract_year_month`]); the others read it as a time,
/// so a TIME gives its hours whole and its sign (`DAY_HOUR` of `-38:00:00` is
/// -38), a DATETIME its time of day, and text or a number that holds a date
/// and a time its day of the month too. NULL for NULL or what is no such
/// value, with MySQL's warning.
pub(crate) fn extract(unit: Compound, v: &Value) -> elyra_core::Result<Value> {
    if unit == Compound::YearMonth {
        return crate::predicate::extract_year_month(v);
    }
    let Some((negative, day, micros)) = time_fields(v)? else {
        return Ok(Value::Null);
    };
    let micros = micros as i64;
    let (seconds, fraction) = (micros / 1_000_000, micros % 1_000_000);
    let (h, mi, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let value = match unit {
        Compound::DayHour => day * 100 + h,
        Compound::DayMinute => day * 10_000 + h * 100 + mi,
        Compound::DaySecond => day * 1_000_000 + h * 10_000 + mi * 100 + s,
        Compound::DayMicrosecond => {
            (day * 1_000_000 + h * 10_000 + mi * 100 + s) * 1_000_000 + fraction
        }
        Compound::HourMinute => h * 100 + mi,
        Compound::HourSecond => h * 10_000 + mi * 100 + s,
        Compound::HourMicrosecond => (h * 10_000 + mi * 100 + s) * 1_000_000 + fraction,
        Compound::MinuteSecond => mi * 100 + s,
        Compound::MinuteMicrosecond => (mi * 100 + s) * 1_000_000 + fraction,
        Compound::SecondMicrosecond => s * 1_000_000 + fraction,
        Compound::YearMonth => unreachable!("read as a date above"),
    };
    Ok(Value::Int(if negative { -value } else { value }))
}

/// `v` as MySQL's `get_time` reads it for `EXTRACT`: the sign, the day of the
/// month (0 for a TIME or a DATETIME, whose time is read alone), and the
/// magnitude of the time in microseconds. Text that is no time, or has more
/// after it, warns `Truncated incorrect time value` -- an error in a strict
/// write -- as in MySQL.
fn time_fields(v: &Value) -> elyra_core::Result<Option<(bool, i64, u64)>> {
    const DAY: i64 = 86_400_000_000;
    let fields = match v {
        Value::Null => None,
        Value::Time(t) => Some((*t < 0, 0, t.unsigned_abs())),
        Value::DateTime(t) => Some((false, 0, t.rem_euclid(DAY) as u64)),
        Value::Date(_) => Some((false, 0, 0)),
        _ => {
            let (fields, truncated) = match v.read_datetime() {
                Some(read) if read.has_time => {
                    let (_, _, day) =
                        elyra_core::datetime::civil_from_days(read.micros.div_euclid(DAY));
                    (
                        Some((false, i64::from(day), read.micros.rem_euclid(DAY) as u64)),
                        read.truncated,
                    )
                }
                _ => match v.read_time() {
                    Some(t) => (
                        Some((t.micros < 0, 0, t.micros.unsigned_abs())),
                        t.truncated,
                    ),
                    None => (None, true),
                },
            };
            if let Value::Text(text) = v {
                if truncated {
                    crate::diag::warn_or_fail(1292, || {
                        format!("Truncated incorrect time value: '{text}'")
                    })?;
                }
            }
            fields
        }
    };
    Ok(fields)
}

/// The compound unit the parser is at, if it is at one: an unquoted word.
fn compound_at(token: &Token) -> Option<Compound> {
    match token {
        Token::Word(word) if word.quote_style.is_none() => Compound::from_name(&word.value),
        _ => None,
    }
}

/// `INTERVAL expr unit` with any unit MySQL has, and `EXTRACT(unit FROM
/// expr)` with a compound one, for the dialect's `parse_prefix`. `None` when
/// the parser is at neither, and for `EXTRACT` with a single unit, which
/// sqlparser reads as before.
pub(crate) fn parse_prefix(parser: &mut Parser) -> Option<Result<Expr, ParserError>> {
    let Token::Word(word) = parser.peek_token().token else {
        return None;
    };
    match word.keyword {
        Keyword::INTERVAL => Some(parse_interval(parser)),
        Keyword::EXTRACT
            if parser.peek_nth_token(1).token == Token::LParen
                && compound_at(&parser.peek_nth_token(2).token).is_some()
                && matches!(
                    &parser.peek_nth_token(3).token,
                    Token::Word(w) if w.keyword == Keyword::FROM
                ) =>
        {
            Some(parse_extract(parser))
        }
        _ => None,
    }
}

/// Whether the parser is at one of MySQL's single interval units. sqlparser
/// takes PostgreSQL's too (`CENTURY`, `EPOCH`, ...), which MySQL refuses.
fn single_unit_at(token: &Token) -> bool {
    matches!(
        token,
        Token::Word(w) if matches!(
            w.keyword,
            Keyword::YEAR
                | Keyword::QUARTER
                | Keyword::MONTH
                | Keyword::WEEK
                | Keyword::DAY
                | Keyword::HOUR
                | Keyword::MINUTE
                | Keyword::SECOND
                | Keyword::MICROSECOND
        )
    )
}

/// `INTERVAL expr unit`. The value is a whole expression (`INTERVAL 1 + 1
/// DAY`), as in MySQL, and a unit is required: one of MySQL's, without
/// sqlparser's precision or `TO` field, which MySQL does not have.
fn parse_interval(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.expect_keyword(Keyword::INTERVAL)?;
    let value = match crate::callform::parse_interval(parser)? {
        Ok(call) => return Ok(call),
        Err(value) => value,
    };
    let leading_field = if let Some(unit) = compound_at(&parser.peek_token().token) {
        parser.next_token();
        DateTimeField::Custom(Ident::new(unit.name()))
    } else if single_unit_at(&parser.peek_token().token) {
        parser.parse_date_time_field()?
    } else {
        return parser.expected("an interval unit", parser.peek_token());
    };
    Ok(Expr::Interval(Interval {
        value: Box::new(value),
        leading_field: Some(leading_field),
        leading_precision: None,
        last_field: None,
        fractional_seconds_precision: None,
    }))
}

/// `EXTRACT(unit FROM expr)` with a compound unit.
fn parse_extract(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.expect_keyword(Keyword::EXTRACT)?;
    parser.expect_token(&Token::LParen)?;
    let unit = compound_at(&parser.next_token().token).expect("checked by parse_prefix");
    parser.expect_keyword(Keyword::FROM)?;
    let expr = parser.parse_expr()?;
    parser.expect_token(&Token::RParen)?;
    Ok(Expr::Extract {
        field: DateTimeField::Custom(Ident::new(unit.name())),
        syntax: ExtractSyntax::From,
        expr: Box::new(expr),
    })
}

/// What a unit can move: a DATE stays a DATE for [`UnitKind::Date`] units
/// (`YEAR`, `QUARTER`, `MONTH`, `WEEK`, `DAY`, `YEAR_MONTH`), and a TIME stays
/// a TIME for [`UnitKind::Time`] units (`HOUR` through `MICROSECOND`, the
/// compound units without a day, and `DAY_MICROSECOND`). `DAY_HOUR`,
/// `DAY_MINUTE` and `DAY_SECOND` are neither: either operand gives a
/// DATETIME. This is how MySQL's `Item_date_add_interval`
/// types its result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnitKind {
    Date,
    DayTime,
    Time,
}

/// How far an interval moves a value: `n` of `unit`, one of `MICROSECOND`,
/// `SECOND`, `MINUTE`, `HOUR`, `DAY`, `WEEK`, `MONTH`, `QUARTER` and `YEAR`,
/// and the kind of the unit the interval was written in (a compound unit is
/// given in microseconds or months).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Step {
    pub(crate) n: i128,
    pub(crate) unit: &'static str,
    pub(crate) kind: UnitKind,
}

impl Step {
    /// The step in microseconds, for a unit that has a fixed length.
    pub(crate) fn micros(self) -> Option<i128> {
        const SECOND: i128 = 1_000_000;
        Some(match self.unit {
            "MICROSECOND" => self.n,
            "SECOND" => self.n * SECOND,
            "MINUTE" => self.n * 60 * SECOND,
            "HOUR" => self.n * 3600 * SECOND,
            "DAY" => self.n * 86_400 * SECOND,
            "WEEK" => self.n * 7 * 86_400 * SECOND,
            _ => return None,
        })
    }

    /// The step negated, for `DATE_SUB` and `-`.
    pub(crate) fn negated(self) -> Self {
        Self { n: -self.n, ..self }
    }
}

/// A single unit by its name (`DAY`, `day`), with its kind. `None` for any
/// other name.
pub(crate) fn single_unit(name: &str) -> Option<(&'static str, UnitKind)> {
    const SINGLE: [(&str, UnitKind); 9] = [
        ("YEAR", UnitKind::Date),
        ("QUARTER", UnitKind::Date),
        ("MONTH", UnitKind::Date),
        ("WEEK", UnitKind::Date),
        ("DAY", UnitKind::Date),
        ("HOUR", UnitKind::Time),
        ("MINUTE", UnitKind::Time),
        ("SECOND", UnitKind::Time),
        ("MICROSECOND", UnitKind::Time),
    ];
    SINGLE
        .iter()
        .find(|(unit, _)| unit.eq_ignore_ascii_case(name))
        .copied()
}

impl Compound {
    /// The kind of the unit (see [`UnitKind`]).
    pub(crate) fn kind(self) -> UnitKind {
        match self {
            Compound::YearMonth => UnitKind::Date,
            // `DAY_MICROSECOND` keeps a TIME a TIME, unlike the other `DAY_*`
            // units: MySQL tests for a time unit by its position in
            // `interval_type`, and `DAY_MICROSECOND` sits among
            // `HOUR_MINUTE` ... `SECOND_MICROSECOND` there. `TIME '10:00' +
            // INTERVAL '1 1:1:1.5' DAY_MICROSECOND` is `35:01:01.500000`.
            Compound::DaySecond | Compound::DayMinute | Compound::DayHour => UnitKind::DayTime,
            _ => UnitKind::Time,
        }
    }

    /// Whether the unit ends in microseconds, which gives a result six
    /// fractional digits.
    pub(crate) fn has_microseconds(self) -> bool {
        self.fields().last() == Some(&Field::Microsecond)
    }

    /// The step `value` of this unit moves a value by, or `None` for NULL
    /// (see [`amount`]): a NULL value, or one MySQL cannot read, with its
    /// warning 1441 (`date_add_interval field overflow`).
    pub(crate) fn step(self, value: &Value) -> elyra_core::Result<Option<Step>> {
        let kind = self.kind();
        let Some(amount) = amount(self, value) else {
            if !value.is_null() {
                interval_overflow()?;
            }
            return Ok(None);
        };
        Ok(Some(match amount {
            Amount::Months(n) => Step {
                n,
                unit: "MONTH",
                kind,
            },
            Amount::Micros(n) => Step {
                n,
                unit: "MICROSECOND",
                kind,
            },
        }))
    }
}

/// The step of `INTERVAL value unit` for a single unit, as MySQL's
/// `get_interval_value` reads the value: `SECOND` takes a value with a
/// fraction as a decimal, to the microsecond, cut toward zero (`1.5 SECOND`,
/// `'1.6' SECOND`, `1.5e0 SECOND`); every other unit, and `SECOND` of an
/// integer, takes the value as an integer the way `val_int` makes one -- a
/// DECIMAL rounded half away from zero (`1.5 DAY` is two days), a DOUBLE to
/// the nearest even (`2.5e0 DAY` is two), and text by its leading digits
/// (`'1.6' DAY` is one, with warning 1292). `Ok(None)` for NULL, and for a
/// value MySQL cannot take, with warning 1441.
pub(crate) fn single_step(unit: &str, value: &Value) -> elyra_core::Result<Option<Step>> {
    let Some((unit, kind)) = single_unit(unit) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if unit == "SECOND" && has_fraction_digits(value) {
        return Ok(match decimal_micros(value)? {
            Some(n) => Some(Step {
                n,
                unit: "MICROSECOND",
                kind,
            }),
            None => {
                interval_overflow()?;
                None
            }
        });
    }
    match interval_int(value)? {
        Some(n) if n != i64::MIN => Ok(Some(Step {
            n: i128::from(n),
            unit,
            kind,
        })),
        Some(_) => {
            // MySQL cannot negate LLONG_MIN, so it refuses it.
            interval_overflow()?;
            Ok(None)
        }
        None => Ok(None),
    }
}

fn interval_overflow() -> elyra_core::Result<()> {
    crate::diag::warn_or_fail(1441, || {
        "Datetime function: date_add_interval field overflow".into()
    })
}

/// Whether MySQL gives `value` decimals: everything but an integer (and a
/// DECIMAL, DATE or temporal value without a fraction, which read the same
/// either way).
fn has_fraction_digits(value: &Value) -> bool {
    match value {
        Value::Int(_) | Value::UInt(_) | Value::Bool(_) | Value::Date(_) => false,
        Value::Decimal(_, scale) => *scale > 0,
        Value::DateTime(_) | Value::Time(_) => value
            .temporal_number()
            .is_some_and(|n| matches!(n, Value::Decimal(_, scale) if scale > 0)),
        _ => true,
    }
}

/// `value` as MySQL's `val_int` gives it for an interval. `None` for NULL.
/// Text that is not all a number warns 1292 -- an error in a strict write.
pub(crate) fn interval_int(value: &Value) -> elyra_core::Result<Option<i64>> {
    Ok(match value {
        Value::Null => None,
        Value::Int(i) => Some(*i),
        // A BIGINT UNSIGNED is taken as signed, as MySQL takes it.
        Value::UInt(u) => Some(*u as i64),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Decimal(units, scale) => {
            let Some(unit) = 10i128.checked_pow(u32::from(*scale)) else {
                return Ok(None);
            };
            let (quotient, remainder) = (units / unit, units % unit);
            let rounded = if remainder.unsigned_abs() * 2 >= unit.unsigned_abs() {
                quotient + units.signum()
            } else {
                quotient
            };
            Some(rounded.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
        }
        Value::Float(f) => Some(double_int(*f)),
        Value::Text(s) | Value::Json(s) => Some(text_int(s)?),
        // A binary string is read as its text, as MySQL reads one: a
        // VARBINARY `'2'` is 2. It was read as a DOUBLE, 0.
        Value::Bytes(b) => Some(text_int(&String::from_utf8_lossy(b))?),
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) => match value.temporal_number() {
            Some(number) => return interval_int(&number),
            None => None,
        },
        other => Some(double_int(other.as_mysql_f64().unwrap_or(0.0))),
    })
}

/// A DOUBLE as `Item_float::val_int` makes it an integer: `rint`, so to the
/// nearest even, and clamped to the 64-bit range.
fn double_int(f: f64) -> i64 {
    if f.is_nan() {
        0
    } else if f <= i64::MIN as f64 {
        i64::MIN
    } else if f >= i64::MAX as f64 {
        i64::MAX
    } else {
        f.round_ties_even() as i64
    }
}

/// Text as MySQL's `my_strtoll10` reads an integer from it: leading spaces,
/// a sign, digits; anything after the digits but spaces is cut with warning
/// 1292, as is text with no digits (0). A positive number up to 2^64 - 1
/// wraps to a signed one, as MySQL's does; beyond that it is 2^64 - 1, and a
/// negative one beyond -2^63 is -2^63, both with the warning.
fn text_int(s: &str) -> elyra_core::Result<i64> {
    let bytes = s.as_bytes();
    let mut i = bytes
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    let negative = match bytes.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let start = i;
    let mut magnitude: u128 = 0;
    while let Some(digit) = bytes.get(i).filter(|b| b.is_ascii_digit()) {
        magnitude = (magnitude * 10 + u128::from(digit - b'0')).min(u128::MAX / 100);
        i += 1;
    }
    let clean = i > start && bytes[i..].iter().all(|&b| b == b' ');
    let (value, overflow) = if negative {
        match u128::from(i64::MIN.unsigned_abs()) {
            limit if magnitude > limit => (i64::MIN, true),
            _ => ((magnitude as i128).wrapping_neg() as i64, false),
        }
    } else if magnitude > u128::from(u64::MAX) {
        (u64::MAX as i64, true)
    } else {
        (magnitude as u64 as i64, false)
    };
    if !clean || overflow {
        crate::diag::warn_or_fail(1292, || format!("Truncated incorrect INTEGER value: '{s}'"))?;
    }
    Ok(value)
}

/// `value` as a decimal, in microseconds cut toward zero, as MySQL reads a
/// `SECOND` interval with a fraction. Text is read as `str2my_decimal` reads
/// it (with warning 1292 for what follows the number), a DOUBLE by its
/// shortest digits. `None` when the whole seconds have more than 18 digits,
/// with warning 1292, as in MySQL.
fn decimal_micros(value: &Value) -> elyra_core::Result<Option<i128>> {
    let (negative, digits, point) = match value {
        Value::Decimal(units, scale) => {
            let text = units.unsigned_abs().to_string();
            let point = text.len() as i64 - i64::from(*scale);
            (*units < 0, text.into_bytes(), point)
        }
        Value::Float(f) => {
            let (negative, digits, point, _) = read_decimal(&format!("{f}"));
            (negative, digits, point)
        }
        // A binary string is read as its text.
        Value::Bytes(b) => {
            return decimal_micros(&Value::Text(String::from_utf8_lossy(b).into_owned()))
        }
        Value::Text(s) | Value::Json(s) => {
            let (negative, digits, point, clean) = read_decimal(s);
            if !clean {
                crate::diag::warn_or_fail(1292, || {
                    format!("Truncated incorrect DECIMAL value: '{s}'")
                })?;
            }
            (negative, digits, point)
        }
        Value::DateTime(_) | Value::Time(_) => match value.temporal_number() {
            Some(number) => return decimal_micros(&number),
            None => return Ok(None),
        },
        other => {
            let (negative, digits, point, _) =
                read_decimal(&format!("{}", other.as_mysql_f64().unwrap_or(0.0)));
            (negative, digits, point)
        }
    };
    // The digits up to six places after the point, as one number; those
    // before the first digit (a negative `point`) are zeros.
    if digits.is_empty() {
        return Ok(Some(0));
    }
    // MySQL's `decimal2lldiv_t` takes at most two nine-digit words of whole
    // seconds: 19 digits or more overflow, though 10^18 fits in 64 bits.
    if point > 18 {
        let text = decimal_text(negative, &digits, point);
        crate::diag::warn_or_fail(1292, || {
            format!("Truncated incorrect DECIMAL value: '{text}'")
        })?;
        return Ok(None);
    }
    let mut micros: i128 = 0;
    for index in 0..(point + 6).max(0) {
        let digit = digits
            .get(index as usize)
            .map_or(0, |d| i128::from(d - b'0'));
        micros = micros * 10 + digit;
    }
    Ok(Some(if negative { -micros } else { micros }))
}

/// A decimal's digits and point as MySQL writes it in a warning.
fn decimal_text(negative: bool, digits: &[u8], point: i64) -> String {
    let mut text = String::from(if negative { "-" } else { "" });
    let point = point.max(0) as usize;
    for (i, d) in digits.iter().enumerate() {
        if i == point {
            text.push('.');
        }
        text.push(char::from(*d));
    }
    for _ in digits.len()..point {
        text.push('0');
    }
    text
}

/// Text read as a decimal number the way `str2my_decimal` reads it: leading
/// white space, a sign, digits with one point, and an exponent. Returns the
/// sign, the digits without leading zeros, the place of the point among them
/// (0 is before the first; it may be past them, or negative), and whether
/// nothing but spaces followed the number.
fn read_decimal(s: &str) -> (bool, Vec<u8>, i64, bool) {
    let bytes = s.as_bytes();
    let mut i = bytes
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .unwrap_or(bytes.len());
    let negative = match bytes.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let mut digits = Vec::new();
    let mut point: Option<i64> = None;
    let mut any = false;
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_digit() {
            any = true;
            // Leading zeros of the whole part say nothing.
            if !(b == b'0' && digits.is_empty() && point.is_none()) {
                digits.push(b);
            }
        } else if b == b'.' && point.is_none() {
            point = Some(digits.len() as i64);
        } else {
            break;
        }
        i += 1;
    }
    let mut point = point.unwrap_or(digits.len() as i64);
    if any && matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        let exponent_negative = match bytes.get(j) {
            Some(b'-') => {
                j += 1;
                true
            }
            Some(b'+') => {
                j += 1;
                false
            }
            _ => false,
        };
        let start = j;
        let mut exponent: i64 = 0;
        while let Some(d) = bytes.get(j).filter(|b| b.is_ascii_digit()) {
            exponent = (exponent * 10 + i64::from(d - b'0')).min(1_000_000);
            j += 1;
        }
        if j > start {
            point += if exponent_negative {
                -exponent
            } else {
                exponent
            };
            i = j;
        }
    }
    let clean = any && bytes[i..].iter().all(|&b| b == b' ');
    (negative, digits, point, clean)
}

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
/// or a number too large. MySQL warns 1441 for the last two; this server
/// keeps no warnings.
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
/// `YEAR_MONTH` reads `v` as a date; the others read it as a time, so a TIME
/// gives its hours whole and its sign (`DAY_HOUR` of `-38:00:00` is -38), a
/// DATETIME its time of day, and text or a number that holds a date and a
/// time its day of the month too. `None` for NULL or what is no such value.
pub(crate) fn extract(unit: Compound, v: &Value) -> Option<i64> {
    if unit == Compound::YearMonth {
        let micros = match v {
            Value::Time(t) => *t,
            Value::Null => return None,
            _ => v.read_datetime()?.micros,
        };
        let (year, month, _) =
            elyra_core::datetime::civil_from_days(micros.div_euclid(86_400_000_000));
        return Some(year * 100 + i64::from(month));
    }
    let (negative, day, micros) = time_fields(v)?;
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
    Some(if negative { -value } else { value })
}

/// `v` as MySQL's `get_time` reads it for `EXTRACT`: the sign, the day of the
/// month (0 for a TIME or a DATETIME, whose time is read alone), and the
/// magnitude of the time in microseconds.
fn time_fields(v: &Value) -> Option<(bool, i64, u64)> {
    const DAY: i64 = 86_400_000_000;
    match v {
        Value::Null => None,
        Value::Time(t) => Some((*t < 0, 0, t.unsigned_abs())),
        Value::DateTime(t) => Some((false, 0, t.rem_euclid(DAY) as u64)),
        Value::Date(_) => Some((false, 0, 0)),
        _ => match v.read_datetime() {
            Some(read) if read.has_time => {
                let (_, _, day) =
                    elyra_core::datetime::civil_from_days(read.micros.div_euclid(DAY));
                Some((false, i64::from(day), read.micros.rem_euclid(DAY) as u64))
            }
            _ => {
                let t = v.read_time()?.micros;
                Some((t < 0, 0, t.unsigned_abs()))
            }
        },
    }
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
    let value = parser.parse_expr()?;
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

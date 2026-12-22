//! MySQL's smaller built-in functions: trigonometry, IP addresses, UUIDs,
//! periods, base64, compression, the formatting of numbers, bytes and times.

use std::fmt::Write as _;

use elyra_core::{Error, Result, Value};

use crate::predicate::{arg_time, calc_week, dnum, week_mode};
use crate::strfn;

const SECOND: i64 = 1_000_000;
const DAY: i64 = 86_400 * SECOND;
/// The last second FROM_UNIXTIME takes: 3001-01-18 23:59:59.
const LAST_UNIX_SECOND: i64 = 32_536_771_199;
/// The largest TIME, 838:59:59.
const LARGEST_TIME: i64 = (838 * 3600 + 59 * 60 + 59) * SECOND;

/// What is asked of `arg_text`: how an argument is written, for a message.
pub(crate) type Written<'a> = &'a dyn Fn(usize) -> String;

/// The function `name` of `a`; `None` when it is not one of these.
pub(crate) fn eval(name: &str, a: &[Value], written: Written<'_>) -> Result<Option<Value>> {
    let text = |i: usize| a.get(i).and_then(strfn::string);
    Ok(Some(match name {
        "acos" => real(a, f64::acos),
        "asin" => real(a, f64::asin),
        "cos" => real(a, f64::cos),
        "sin" => real(a, f64::sin),
        "tan" => real(a, f64::tan),
        "cot" => match dnum(a, 0) {
            Some(x) => {
                let y = 1.0 / x.tan();
                if y.is_infinite() {
                    return Err(Error::ValueOutOfRange(format!(
                        "DOUBLE value is out of range in 'cot({})'",
                        written(0)
                    )));
                }
                Value::Float(y)
            }
            None => Value::Null,
        },
        "atan" | "atan2" if a.len() == 1 => real(a, f64::atan),
        "atan" | "atan2" => match (dnum(a, 0), dnum(a, 1)) {
            (Some(y), Some(x)) => Value::Float(y.atan2(x)),
            _ => Value::Null,
        },
        "ln" | "log2" | "log10" => match dnum(a, 0) {
            Some(x) => logarithm(x, |x| match name {
                "ln" => x.ln(),
                "log2" => x.log2(),
                _ => x.log10(),
            }),
            None => Value::Null,
        },
        "log" if a.len() == 1 => {
            dnum(a, 0).map_or(Value::Null, |x| logarithm(x, f64::ln))
        }
        // The logarithm of the second to the base of the first.
        "log" => match (dnum(a, 0), dnum(a, 1)) {
            (Some(base), Some(x)) => match logarithm(base, f64::ln) {
                Value::Float(b) if b == 0.0 => {
                    logarithm(0.0, f64::ln);
                    Value::Null
                }
                Value::Null => Value::Null,
                Value::Float(_) => logarithm(x, |x| match base {
                    b if b == 2.0 => x.log2(),
                    b if b == 10.0 => x.log10(),
                    b => x.ln() / b.ln(),
                }),
                other => other,
            },
            _ => Value::Null,
        },
        "interval" => interval(a),
        "weekofyear" => match crate::predicate::to_micros(&a[0])? {
            Some(m) => Value::Int(calc_week(m.div_euclid(DAY), week_mode(3)).1),
            None => Value::Null,
        },
        "maketime" => make_time(a)?,
        "sec_to_time" => match micros(&a[0], "DECIMAL") {
            Some(t) => Value::Time(clipped(t, || number_text(&a[0]))?),
            None => Value::Null,
        },
        "time_to_sec" => match arg_time(&a[0])? {
            Some(t) => Value::Int(t.micros / SECOND),
            None => {
                if matches!(
                    a[0],
                    Value::Int(_) | Value::UInt(_) | Value::Decimal(..) | Value::Float(_)
                ) {
                    truncated_time(&number_text(&a[0]))?;
                }
                Value::Null
            }
        },
        // In UTC: `sessfn` moves it to the session's time zone.
        "from_unixtime" => match micros(&a[0], "DECIMAL") {
            Some(m) if (0..=LAST_UNIX_SECOND * SECOND + SECOND - 1).contains(&m) => {
                match a.get(1) {
                    None => Value::DateTime(m),
                    Some(format) => match strfn::beside_text(format)? {
                        Some(format) => date_format(m, &format),
                        None => Value::Null,
                    },
                }
            }
            _ => Value::Null,
        },
        "time_format" => {
            let time = arg_time(&a[0])?;
            match (time, text(1)) {
                (Some(t), Some(format)) => {
                    let format = String::from_utf8_lossy(&format.bytes).into_owned();
                    formatted(&format, &Moment::of_time(t.micros))
                }
                _ => Value::Null,
            }
        }
        "get_format" => match (text(0), text(1)) {
            (Some(kind), Some(standard)) => get_format(&kind.bytes, &standard.bytes),
            _ => Value::Null,
        },
        "period_add" => match (strfn::integer(&a[0]), strfn::integer(&a[1])) {
            (Some(period), Some(n)) => {
                let months = months_of(period, name)?.wrapping_add(n as i64 as u64);
                Value::Int(period_of(months))
            }
            _ => Value::Null,
        },
        "period_diff" => match (strfn::integer(&a[0]), strfn::integer(&a[1])) {
            (Some(x), Some(y)) => {
                let (x, y) = (months_of(x, name)?, months_of(y, name)?);
                Value::Int(x.wrapping_sub(y) as i64)
            }
            _ => Value::Null,
        },
        "inet_aton" => match text(0) {
            Some(s) => match inet_aton(&s.bytes) {
                Some(n) => Value::UInt(n),
                None => refused_argument("string", name, written)?,
            },
            None => Value::Null,
        },
        "inet_ntoa" => match strfn::integer(&a[0]) {
            Some(n) => match u32::try_from(n) {
                Ok(n) => Value::Text(std::net::Ipv4Addr::from(n).to_string()),
                Err(_) => refused_argument("integer", name, written)?,
            },
            None => Value::Null,
        },
        "inet6_aton" => match text(0) {
            Some(s) => match ipv4(&s.bytes) {
                Some(address) => Value::Bytes(address.to_vec()),
                None => match ipv6(&s.bytes) {
                    Some(address) => Value::Bytes(address.to_vec()),
                    None => refused_argument("string", name, written)?,
                },
            },
            None => Value::Null,
        },
        "inet6_ntoa" => match &a[0] {
            Value::Null => Value::Null,
            Value::Bytes(b) if b.len() == 4 => {
                Value::Text(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]))
            }
            Value::Bytes(b) if b.len() == 16 => Value::Text(ipv6_text(b)),
            _ => refused_argument("string", name, written)?,
        },
        "is_ipv4" => truth(text(0).map(|s| ipv4(&s.bytes).is_some())),
        "is_ipv6" => truth(text(0).map(|s| ipv6(&s.bytes).is_some())),
        // The low 32 bits being 0 and 1 are the addresses `::` and `::1`.
        "is_ipv4_compat" => truth(address(&a[0]).map(|b| {
            b.is_some_and(|b| b[..12] == [0; 12] && b[12..] != [0; 4] && b[12..] != [0, 0, 0, 1])
        })),
        "is_ipv4_mapped" => truth(address(&a[0]).map(|b| {
            b.is_some_and(|b| b[..10] == [0; 10] && b[10..12] == [0xFF, 0xFF])
        })),
        "is_uuid" => truth(text(0).map(|s| uuid(&s.bytes).is_some())),
        "uuid_to_bin" => match text(0) {
            Some(s) => {
                let Some(mut b) = uuid(&s.bytes) else {
                    return Err(no_uuid(&s.bytes, name));
                };
                if swapped(a) {
                    b = [
                        b[6], b[7], b[4], b[5], b[0], b[1], b[2], b[3], b[8], b[9], b[10], b[11],
                        b[12], b[13], b[14], b[15],
                    ];
                }
                Value::Bytes(b.to_vec())
            }
            None => Value::Null,
        },
        "bin_to_uuid" => match text(0) {
            Some(s) => {
                let Ok(mut b) = <[u8; 16]>::try_from(&*s.bytes) else {
                    return Err(no_uuid(&s.bytes, name));
                };
                if swapped(a) {
                    b = [
                        b[4], b[5], b[6], b[7], b[2], b[3], b[0], b[1], b[8], b[9], b[10], b[11],
                        b[12], b[13], b[14], b[15],
                    ];
                }
                let mut out = String::with_capacity(36);
                for (i, b) in b.iter().enumerate() {
                    if matches!(i, 4 | 6 | 8 | 10) {
                        out.push('-');
                    }
                    let _ = write!(out, "{b:02x}");
                }
                Value::Text(out)
            }
            None => Value::Null,
        },
        "unhex" => match text(0) {
            Some(s) => match unhex(&s.bytes) {
                Some(bytes) => Value::Bytes(bytes),
                None => refused_argument("string", name, written)?,
            },
            None => Value::Null,
        },
        "uuid_short" => Value::UInt(uuid_short()),
        "random_bytes" => match strfn::integer(&a[0]) {
            Some(n) if (1..=1024).contains(&n) => {
                let mut bytes = vec![0u8; n as usize];
                getrandom::getrandom(&mut bytes)
                    .map_err(|e| Error::Query(format!("no random bytes: {e}")))?;
                Value::Bytes(bytes)
            }
            Some(_) => {
                return Err(Error::ValueOutOfRange(
                    "length value is out of range in 'random_bytes'".into(),
                ))
            }
            None => Value::Null,
        },
        "to_base64" => text(0).map_or(Value::Null, |s| Value::Text(to_base64(&s.bytes))),
        "from_base64" => text(0)
            .and_then(|s| from_base64(&s.bytes))
            .map_or(Value::Null, Value::Bytes),
        "compress" => text(0).map_or(Value::Null, |s| Value::Bytes(compress(&s.bytes))),
        "uncompress" => match text(0) {
            Some(s) => uncompress(&s.bytes),
            None => Value::Null,
        },
        "uncompressed_length" => match text(0) {
            Some(s) if s.bytes.is_empty() => Value::Int(0),
            Some(s) => match s.bytes.get(..4) {
                Some(length) if s.bytes.len() > 4 => Value::Int(i64::from(length_of(length))),
                _ => {
                    bad_data();
                    Value::Int(0)
                }
            },
            None => Value::Null,
        },
        "format" => return format(a).map(Some),
        "format_bytes" => match dnum(a, 0) {
            Some(n) => Value::Text(scaled(
                n,
                &[
                    (1.0, "bytes"),
                    (1024.0, "KiB"),
                    (1024f64.powi(2), "MiB"),
                    (1024f64.powi(3), "GiB"),
                    (1024f64.powi(4), "TiB"),
                    (1024f64.powi(5), "PiB"),
                    (1024f64.powi(6), "EiB"),
                ],
                4,
            )),
            None => Value::Null,
        },
        "format_pico_time" => match dnum(a, 0) {
            Some(n) => Value::Text(scaled(
                n,
                &[
                    (1.0, "ps"),
                    (1e3, "ns"),
                    (1e6, "us"),
                    (1e9, "ms"),
                    (1e12, "s"),
                    (60e12, "min"),
                    (3600e12, "h"),
                    (86_400e12, "d"),
                ],
                3,
            )),
            None => Value::Null,
        },
        _ => return Ok(None),
    }))
}

fn truth(is: Option<bool>) -> Value {
    is.map_or(Value::Null, |is| Value::Int(i64::from(is)))
}

/// `f` of the first argument as a DOUBLE; NULL outside of where it is one.
fn real(a: &[Value], f: impl Fn(f64) -> f64) -> Value {
    match dnum(a, 0).map(f) {
        Some(y) if y.is_finite() => Value::Float(y),
        _ => Value::Null,
    }
}

/// `f` of `x`; NULL with 3020 where there is no logarithm.
fn logarithm(x: f64, f: impl Fn(f64) -> f64) -> Value {
    if x <= 0.0 {
        crate::diag::warning(3020, || "Invalid argument for logarithm".into());
        return Value::Null;
    }
    Value::Float(f(x))
}

/// `INTERVAL(n, a, b, ...)`: how many of the ascending numbers are at most
/// `n`, a NULL among them being passed over; -1 for a NULL `n`.
fn interval(a: &[Value]) -> Value {
    if a[0].is_null() {
        return Value::Int(-1);
    }
    let exact = |v: &Value| matches!(v, Value::Int(_) | Value::UInt(_) | Value::Decimal(..));
    let n = dnum(a, 0);
    let above = (1..a.len()).find(|&i| match &a[i] {
        Value::Null => false,
        v if exact(v) && exact(&a[0]) => a[0]
            .compare_sql(v, elyra_core::Collation::Ci)
            .is_some_and(|o| o.is_lt()),
        _ => n < dnum(a, i),
    });
    Value::Int(above.unwrap_or(a.len()) as i64 - 1)
}

/// 1411 and NULL for an argument the function cannot read.
fn refused_argument(kind: &str, name: &str, written: Written<'_>) -> Result<Value> {
    crate::diag::warn_or_fail(1411, || {
        format!(
            "Incorrect {kind} value: '{}' for function {name}",
            written(0)
        )
    })?;
    Ok(Value::Null)
}

// ---- times ----

/// A number of seconds in microseconds: a DECIMAL's exactly, text up to where
/// it stops being a number, with 1292.
fn micros(v: &Value, kind: &str) -> Option<i64> {
    let whole = |n: i128| {
        let n = n.checked_mul(i128::from(SECOND)).unwrap_or(i128::MAX);
        n.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    };
    Some(match v {
        Value::Null => return None,
        Value::Int(i) => whole(i128::from(*i)),
        Value::UInt(u) => whole(i128::from(*u)),
        Value::Bool(b) => whole(i128::from(*b)),
        Value::Decimal(units, scale) => elyra_core::value::rescale_decimal(*units, *scale, 6)
            .unwrap_or(if *units < 0 { i128::MIN } else { i128::MAX })
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
        other => {
            if let Value::Text(s) = other {
                if !crate::convert::is_double_text(s) {
                    crate::diag::warning(1292, || {
                        format!("Truncated incorrect {kind} value: '{s}'")
                    });
                }
            }
            (other.as_mysql_f64()? * SECOND as f64).round() as i64
        }
    })
}

fn number_text(v: &Value) -> String {
    v.to_wire_string().unwrap_or_default()
}

fn truncated_time(text: &str) -> Result<()> {
    crate::diag::warn_or_fail(1292, || {
        format!("Truncated incorrect time value: '{text}'")
    })
}

/// `t` within what a TIME holds, with 1292 when it was not.
fn clipped(t: i64, text: impl Fn() -> String) -> Result<i64> {
    if t.unsigned_abs() <= LARGEST_TIME as u64 {
        return Ok(t);
    }
    truncated_time(&text())?;
    Ok(if t < 0 { -LARGEST_TIME } else { LARGEST_TIME })
}

/// `MAKETIME(hour, minute, second)`; NULL for a minute or second out of range.
fn make_time(a: &[Value]) -> Result<Value> {
    let (Some(hour), Some(minute), Some(second)) = (
        strfn::integer(&a[0]),
        strfn::integer(&a[1]),
        micros(&a[2], "DECIMAL"),
    ) else {
        return Ok(Value::Null);
    };
    if !(0..=59).contains(&minute) || !(0..60 * SECOND).contains(&second) {
        return Ok(Value::Null);
    }
    let rest = minute as i64 * 60 * SECOND + second;
    let hours = hour.unsigned_abs().min(1_000_000) as i64;
    let t = hours * 3600 * SECOND + rest;
    let text = || {
        let sign = if hour < 0 { "-" } else { "" };
        let seconds = second / SECOND;
        let mut text = format!(
            "{sign}{:02}:{minute:02}:{seconds:02}",
            hour.unsigned_abs()
        );
        if second % SECOND != 0 {
            let fraction = format!("{:06}", second % SECOND);
            let _ = write!(text, ".{}", fraction.trim_end_matches('0'));
        }
        text
    };
    let t = if hour < 0 { -t } else { t };
    Ok(Value::Time(clipped(t, text)?))
}

/// A date and time, or a time alone, taken apart for a format.
struct Moment {
    /// Days since 1970, and the year, month and day; `None` for a TIME.
    date: Option<(i64, i64, u32, u32)>,
    negative: bool,
    hour: i64,
    minute: i64,
    second: i64,
    micro: i64,
}

impl Moment {
    fn of_datetime(m: i64) -> Self {
        let days = m.div_euclid(DAY);
        let (y, mo, d) = elyra_core::datetime::civil_from_days(days);
        Moment {
            date: Some((days, y, mo, d)),
            ..Moment::of_time(m.rem_euclid(DAY))
        }
    }

    fn of_time(t: i64) -> Self {
        let size = t.unsigned_abs() as i64;
        let seconds = size / SECOND;
        Moment {
            date: None,
            negative: t < 0,
            hour: seconds / 3600,
            minute: seconds / 60 % 60,
            second: seconds % 60,
            micro: size % SECOND,
        }
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// `DATE_FORMAT` of the instant `m`.
pub(crate) fn date_format(m: i64, format: &str) -> Value {
    formatted(format, &Moment::of_datetime(m))
}

/// `at` written as `format` says; NULL for an empty format, and for one that
/// asks a TIME for what only a date has.
fn formatted(format: &str, at: &Moment) -> Value {
    if format.is_empty() {
        return Value::Null;
    }
    let mut out = String::with_capacity(format.len() + 16);
    if at.negative {
        out.push('-');
    }
    match write_moment(&mut out, format, at) {
        Some(()) => Value::Text(out),
        None => Value::Null,
    }
}

fn write_moment(out: &mut String, format: &str, at: &Moment) -> Option<()> {
    let (_, year, month, day) = at.date.unwrap_or((0, 0, 0, 0));
    let hour12 = (at.hour + 11) % 12 + 1;
    let half = if at.hour % 24 < 12 { "AM" } else { "PM" };
    let weekday = |days: i64| (days.rem_euclid(7) + 4) as usize % 7;
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        // Writing to a string does not fail.
        let _ = match chars.next() {
            None => {
                out.push('%');
                break;
            }
            Some('Y') => write!(out, "{year:04}"),
            Some('y') => write!(out, "{:02}", year.rem_euclid(100)),
            Some('m') => write!(out, "{month:02}"),
            Some('c') => write!(out, "{month}"),
            Some('d') => write!(out, "{day:02}"),
            Some('e') => write!(out, "{day}"),
            Some('H') => write!(out, "{:02}", at.hour),
            Some('k') => write!(out, "{}", at.hour),
            Some('h' | 'I') => write!(out, "{hour12:02}"),
            Some('l') => write!(out, "{hour12}"),
            Some('i') => write!(out, "{:02}", at.minute),
            Some('s' | 'S') => write!(out, "{:02}", at.second),
            Some('f') => write!(out, "{:06}", at.micro),
            Some('p') => write!(out, "{half}"),
            Some('T') => write!(out, "{:02}:{:02}:{:02}", at.hour, at.minute, at.second),
            Some('r') => write!(
                out,
                "{hour12:02}:{:02}:{:02} {half}",
                at.minute, at.second
            ),
            // The rest of a date alone.
            Some('M') => {
                at.date?;
                write!(out, "{}", MONTHS[month as usize - 1])
            }
            Some('b') => {
                at.date?;
                write!(out, "{}", &MONTHS[month as usize - 1][..3])
            }
            Some('D') => {
                at.date?;
                let suffix = match (day / 10, day % 10) {
                    (1, _) => "th",
                    (_, 1) => "st",
                    (_, 2) => "nd",
                    (_, 3) => "rd",
                    _ => "th",
                };
                write!(out, "{day}{suffix}")
            }
            Some('W') => write!(out, "{}", DAYS[weekday(at.date?.0)]),
            Some('a') => write!(out, "{}", &DAYS[weekday(at.date?.0)][..3]),
            Some('w') => write!(out, "{}", weekday(at.date?.0)),
            Some('j') => {
                let first = elyra_core::datetime::days_from_civil(year, 1, 1);
                write!(out, "{:03}", at.date?.0 - first + 1)
            }
            Some(c @ ('U' | 'u' | 'V' | 'v')) => {
                let mode = match c {
                    'U' => 0,
                    'u' => 1,
                    'V' => 2,
                    _ => 3,
                };
                write!(out, "{:02}", calc_week(at.date?.0, week_mode(mode)).1)
            }
            Some(c @ ('X' | 'x')) => {
                let mode = if c == 'X' { 2 } else { 3 };
                write!(out, "{:04}", calc_week(at.date?.0, week_mode(mode)).0)
            }
            Some(other) => {
                out.push(other);
                Ok(())
            }
        };
    }
    Some(())
}

/// `GET_FORMAT(DATE | TIME | DATETIME, standard)`.
fn get_format(kind: &[u8], standard: &[u8]) -> Value {
    let formats = match kind.to_ascii_uppercase().as_slice() {
        b"DATE" => ["%m.%d.%Y", "%Y-%m-%d", "%Y-%m-%d", "%d.%m.%Y", "%Y%m%d"],
        b"TIME" => ["%h:%i:%s %p", "%H:%i:%s", "%H:%i:%s", "%H.%i.%s", "%H%i%s"],
        _ => [
            "%Y-%m-%d %H.%i.%s",
            "%Y-%m-%d %H:%i:%s",
            "%Y-%m-%d %H:%i:%s",
            "%Y-%m-%d %H.%i.%s",
            "%Y%m%d%H%i%s",
        ],
    };
    let standards = ["USA", "JIS", "ISO", "EUR", "INTERNAL"];
    standards
        .iter()
        .position(|s| s.as_bytes().eq_ignore_ascii_case(standard))
        .map_or(Value::Null, |i| Value::Text(formats[i].into()))
}

/// The months of a period `YYYYMM` or `YYMM`; 1210 for one that is none.
fn months_of(period: i128, name: &str) -> Result<u64> {
    let period = u64::try_from(period)
        .ok()
        .filter(|p| (1..=12).contains(&(p % 100)))
        .ok_or_else(|| Error::Raised(1210, format!("Incorrect arguments to {name}")))?;
    let year = match period / 100 {
        y if y < 70 => y + 2000,
        y if y < 100 => y + 1900,
        y => y,
    };
    Ok(year * 12 + period % 100 - 1)
}

/// The period of `months`, as MySQL's unsigned arithmetic has it.
fn period_of(months: u64) -> i64 {
    if months == 0 {
        return 0;
    }
    let year = match months / 12 {
        y if y < 70 => y + 2000,
        y if y < 100 => y + 1900,
        y => y,
    };
    year.wrapping_mul(100).wrapping_add(months % 12 + 1) as i64
}

// ---- addresses ----

/// `INET_ATON`: up to four numbers with dots between them; with fewer, the
/// last is the lowest byte and the ones before it the highest.
fn inet_aton(s: &[u8]) -> Option<u64> {
    let (mut address, mut byte, mut dots) = (0u64, 0u64, 0);
    for c in s {
        match c {
            b'0'..=b'9' => {
                byte = byte * 10 + u64::from(c - b'0');
                if byte > 255 {
                    return None;
                }
            }
            b'.' => {
                dots += 1;
                address = (address << 8) + byte;
                byte = 0;
            }
            _ => return None,
        }
    }
    if dots > 3 || !s.last()?.is_ascii_digit() {
        return None;
    }
    match dots {
        1 => address <<= 16,
        2 => address <<= 8,
        _ => {}
    }
    Some((address << 8) + byte)
}

/// Four numbers of one to three digits.
fn ipv4(s: &[u8]) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = s.split(|b| *b == b'.');
    for byte in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let n = part.iter().fold(0u32, |n, b| n * 10 + u32::from(b - b'0'));
        *byte = u8::try_from(n).ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn ipv6(s: &[u8]) -> Option<[u8; 16]> {
    let text = std::str::from_utf8(s).ok()?;
    // An IPv4 address at the end takes the leading zeros MySQL's do.
    let Some((front, last)) = text.rsplit_once(':').filter(|(_, last)| last.contains('.')) else {
        return text.parse::<std::net::Ipv6Addr>().ok().map(|a| a.octets());
    };
    let [a, b, c, d] = ipv4(last.as_bytes())?;
    let text = format!("{front}:{:x}:{:x}", u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    text.parse::<std::net::Ipv6Addr>().ok().map(|a| a.octets())
}

/// The address `b` as MySQL writes it: the first longest run of zero groups
/// left out, even one of a single group, and an IPv4 address in it as one.
fn ipv6_text(b: &[u8]) -> String {
    let groups: Vec<u16> = b
        .chunks_exact(2)
        .map(|g| u16::from_be_bytes([g[0], g[1]]))
        .collect();
    let (mut gap, mut gap_length) = (0, 0);
    let mut at = 0;
    while at < groups.len() {
        let run = groups[at..].iter().take_while(|g| **g == 0).count();
        if run > gap_length {
            (gap, gap_length) = (at, run);
        }
        at += run.max(1);
    }
    let mut out = String::with_capacity(39);
    let mut at = 0;
    while at < groups.len() {
        if gap_length > 0 && at == gap {
            out.push_str("::");
            at += gap_length;
            continue;
        }
        if at == 6 && gap == 0 && (gap_length == 6 || (gap_length == 5 && groups[5] == 0xFFFF)) {
            if !out.ends_with(':') {
                out.push(':');
            }
            let _ = write!(out, "{}.{}.{}.{}", b[12], b[13], b[14], b[15]);
            break;
        }
        if !out.is_empty() && !out.ends_with(':') {
            out.push(':');
        }
        let _ = write!(out, "{:x}", groups[at]);
        at += 1;
    }
    out
}

/// `None` for NULL, `Some(None)` for what is no 16 byte address.
fn address(v: &Value) -> Option<Option<&[u8]>> {
    match v {
        Value::Null => None,
        Value::Bytes(b) if b.len() == 16 => Some(Some(b)),
        _ => Some(None),
    }
}

// ---- UUIDs ----

/// A UUID in one of its three forms: with dashes, with braces around that,
/// and the bare 32 digits.
fn uuid(s: &[u8]) -> Option<[u8; 16]> {
    let s = match s.len() {
        38 => s.strip_prefix(b"{")?.strip_suffix(b"}")?,
        _ => s,
    };
    let dashes: &[usize] = match s.len() {
        36 => &[8, 13, 18, 23],
        32 => &[],
        _ => return None,
    };
    let mut out = [0u8; 16];
    let mut digits = 0;
    for (i, c) in s.iter().enumerate() {
        if dashes.contains(&i) {
            if *c != b'-' {
                return None;
            }
            continue;
        }
        let digit = (*c as char).to_digit(16)? as u8;
        out[digits / 2] = out[digits / 2] << 4 | digit;
        digits += 1;
    }
    Some(out)
}

/// Whether the second argument asks for the time parts to be swapped.
fn swapped(a: &[Value]) -> bool {
    a.get(1).is_some_and(|v| dnum(std::slice::from_ref(v), 0).is_some_and(|n| n != 0.0))
}

fn no_uuid(s: &[u8], name: &str) -> Error {
    let mut text = String::new();
    for b in s {
        match b {
            0x20..=0x7E => text.push(*b as char),
            _ => {
                let _ = write!(text, "\\x{b:02X}");
            }
        }
    }
    Error::Raised(
        1411,
        format!("Incorrect string value: '{text}' for function {name}"),
    )
}

/// A number no other call gives: the second the server started, and a count
/// from there.
fn uuid_short() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    const SERVER_ID: u64 = 1;
    NEXT.get_or_init(|| {
        let started = (crate::predicate::wall_micros() / SECOND) as u64 & 0xFFFF_FFFF;
        AtomicU64::new(SERVER_ID << 56 | started << 24)
    })
    .fetch_add(1, Ordering::Relaxed)
}

// ---- encodings ----

/// Two digits a byte, the first one of an odd number of them alone.
fn unhex(digits: &[u8]) -> Option<Vec<u8>> {
    let digit = |b: &u8| (*b as char).to_digit(16).map(|d| d as u8);
    let (first, rest) = digits.split_at(digits.len() % 2);
    let mut out = Vec::with_capacity(digits.len().div_ceil(2));
    for b in first {
        out.push(digit(b)?);
    }
    for pair in rest.chunks_exact(2) {
        out.push(digit(&pair[0])? << 4 | digit(&pair[1])?);
    }
    Some(out)
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 in lines of 76 characters, as MySQL breaks them.
fn to_base64(bytes: &[u8]) -> String {
    const LINE: usize = 76;
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4 + bytes.len() / 57);
    for (i, part) in bytes.chunks(3).enumerate() {
        if i > 0 && i * 4 % LINE == 0 {
            out.push('\n');
        }
        let n = part
            .iter()
            .chain([0, 0].iter())
            .take(3)
            .fold(0u32, |n, b| n << 8 | u32::from(*b));
        for digit in 0..4 {
            match digit <= part.len() {
                true => out.push(BASE64[(n >> (18 - 6 * digit) & 63) as usize] as char),
                false => out.push('='),
            }
        }
    }
    out
}

/// `None` for what is no base64; white space in it is passed over.
fn from_base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut n, mut digits, mut padding) = (0u32, 0, 0);
    for c in text.iter().filter(|c| !c.is_ascii_whitespace()) {
        // Nothing comes after the padded group.
        if padding > 0 && digits == 0 {
            return None;
        }
        let digit = match c {
            b'=' if digits >= 2 => {
                padding += 1;
                0
            }
            _ if padding > 0 => return None,
            _ => BASE64.iter().position(|d| d == c)? as u32,
        };
        n = n << 6 | digit;
        digits += 1;
        if digits == 4 {
            out.extend_from_slice(&n.to_be_bytes()[1..4 - padding]);
            (n, digits) = (0, 0);
        }
    }
    (digits == 0).then_some(out)
}

/// The length as four bytes, lowest first, and the string as zlib has it. A
/// space at the end, which a CHAR column would lose, has a dot after it.
fn compress(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut out = (bytes.len() as u32 & 0x3FFF_FFFF).to_le_bytes().to_vec();
    let mut encoder =
        flate2::write::ZlibEncoder::new(&mut out, flate2::Compression::default());
    // Writing to memory does not fail.
    let _ = encoder.write_all(bytes);
    let _ = encoder.finish();
    if out.last() == Some(&b' ') {
        out.push(b'.');
    }
    out
}

fn length_of(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .rev()
        .fold(0, |n, b| n << 8 | u32::from(*b))
        & 0x3FFF_FFFF
}

fn bad_data() {
    crate::diag::warning(1259, || "ZLIB: Input data corrupted".into());
}

fn uncompress(bytes: &[u8]) -> Value {
    use std::io::Read;
    if bytes.is_empty() {
        return Value::Bytes(Vec::new());
    }
    if bytes.len() <= 4 {
        bad_data();
        return Value::Null;
    }
    let length = length_of(&bytes[..4]) as usize;
    let most = crate::predicate::max_string_bytes();
    if length > most {
        crate::diag::warning(1256, || {
            format!(
                "Uncompressed data size too large; the maximum size is {most} (probably, length of uncompressed data was corrupted)"
            )
        });
        return Value::Null;
    }
    let mut out = Vec::new();
    let read = flate2::read::ZlibDecoder::new(&bytes[4..])
        .take(length as u64 + 1)
        .read_to_end(&mut out);
    match read {
        Ok(_) if out.len() <= length => Value::Bytes(out),
        Ok(_) => {
            crate::diag::warning(1258, || {
                "ZLIB: Not enough room in the output buffer (probably, length of uncompressed data was corrupted)".into()
            });
            Value::Null
        }
        Err(_) => {
            bad_data();
            Value::Null
        }
    }
}

// ---- numbers as text ----

/// `n` in the largest of `units` it reaches: the smallest unit as a whole
/// number `width` wide, the others with two decimals, and an exponent from
/// 100000 on.
fn scaled(n: f64, units: &[(f64, &str)], width: usize) -> String {
    let (size, unit) = units
        .iter()
        .rev()
        .find(|(size, _)| n.abs() >= *size)
        .unwrap_or(&units[0]);
    let n = n / size;
    if *size == 1.0 {
        return format!("{:width$} {unit}", n.trunc() as i64);
    }
    if n.abs() < 100_000.0 {
        return format!("{n:.2} {unit}");
    }
    let text = format!("{n:.2e}");
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    format!("{digits}e+{:0>2} {unit}", exponent)
}

/// How a locale writes a number: its decimal point, what is between groups
/// of digits, and whether the groups past the first are of two digits.
struct Punctuation {
    point: char,
    between: Option<char>,
    pairs: bool,
}

/// The punctuation of `locale`, as MySQL's locales have it; `None` for one
/// it does not know.
fn punctuation(locale: &str) -> Option<Punctuation> {
    let of = |point, between, pairs| {
        Some(Punctuation {
            point,
            between,
            pairs,
        })
    };
    match locale.to_ascii_lowercase().as_str() {
        "ar_ae" | "ar_bh" | "ar_dz" | "ar_eg" | "ar_in" | "ar_iq" | "ar_jo" | "ar_kw" | "ar_lb"
        | "ar_ly" | "ar_ma" | "ar_om" | "ar_qa" | "ar_sd" | "ar_sy" | "ar_tn" | "ar_ye"
        | "en_au" | "en_ca" | "en_gb" | "en_nz" | "en_ph" | "en_us" | "en_za" | "en_zw"
        | "es_do" | "es_gt" | "es_hn" | "es_mx" | "es_ni" | "es_pa" | "es_pe" | "es_pr"
        | "es_sv" | "es_us" | "gu_in" | "he_il" | "hi_in" | "ja_jp" | "ko_kr" | "ms_my"
        | "th_th" | "ur_pk" | "zh_cn" | "zh_hk" | "zh_tw" => of('.', Some(','), false),
        "ar_sa" | "sr_rs" => of('.', None, false),
        "be_by" | "da_dk" | "de_be" | "de_de" | "de_lu" | "es_ar" | "es_bo" | "es_cl" | "es_co"
        | "es_ec" | "es_es" | "es_py" | "es_uy" | "es_ve" | "fo_fo" | "hu_hu" | "id_id"
        | "is_is" | "lt_lt" | "mn_mn" | "nb_no" | "no_no" | "ro_ro" | "ru_ua" | "sq_al"
        | "tr_tr" | "uk_ua" | "vi_vn" => of(',', Some('.'), false),
        "bg_bg" => of(',', Some('\0'), false),
        "ca_es" | "de_at" | "el_gr" | "eu_es" | "fr_be" | "fr_ca" | "fr_ch" | "fr_fr" | "fr_lu"
        | "gl_es" | "hr_hr" | "it_it" | "nl_be" | "nl_nl" | "pl_pl" | "pt_br" | "pt_pt"
        | "sl_si" => of(',', None, false),
        "cs_cz" | "es_cr" | "et_ee" | "fi_fi" | "lv_lv" | "mk_mk" | "ru_ru" | "sk_sk" | "sv_fi"
        | "sv_se" => of(',', Some(' '), false),
        "de_ch" => of('.', Some('\''), false),
        "it_ch" | "rm_ch" => of(',', Some('\''), false),
        "en_in" | "ta_in" | "te_in" => of('.', Some(','), true),
        _ => None,
    }
}

/// `FORMAT(n, digits[, locale])`: an exact number rounded half away from
/// zero, a DOUBLE half to even.
fn format(a: &[Value]) -> Result<Value> {
    const MOST_DIGITS: i128 = 30;
    let Some(digits) = strfn::integer(&a[1]) else {
        return Ok(Value::Null);
    };
    let digits = digits.clamp(0, MOST_DIGITS) as usize;
    let number = match &a[0] {
        Value::Null => return Ok(Value::Null),
        v @ (Value::Int(_) | Value::UInt(_) | Value::Bool(_)) => {
            fixed(strfn::integer(v).unwrap_or(0), 0, digits)
        }
        Value::Decimal(units, scale) => fixed(*units, *scale, digits),
        _ => {
            let Some(n) = dnum(a, 0) else {
                return Ok(Value::Null);
            };
            let unit = 10f64.powi(digits as i32);
            let rounded = (n * unit).round_ties_even() / unit;
            let n = if rounded.is_finite() { rounded } else { n };
            format!("{n:.digits$}")
        }
    };
    let mut english = Punctuation {
        point: '.',
        between: Some(','),
        pairs: false,
    };
    if let Some(locale) = a.get(2) {
        let name = strfn::beside_text(locale)?;
        let name = name.as_deref().unwrap_or("NULL");
        match punctuation(name) {
            Some(own) => english = own,
            None => crate::diag::warning(1649, || format!("Unknown locale: '{name}'")),
        }
    }
    let own = english;
    let (sign, size) = match number.strip_prefix('-') {
        // A number that is 0 when rounded has no sign.
        Some(size) if size.bytes().any(|b| (b'1'..=b'9').contains(&b)) => ("-", size),
        Some(size) => ("", size),
        None => ("", number.as_str()),
    };
    let (whole, fraction) = size.split_once('.').unwrap_or((size, ""));
    let mut out = String::with_capacity(size.len() + size.len() / 3 + 1);
    out.push_str(sign);
    for (i, digit) in whole.chars().enumerate() {
        let left = whole.len() - i;
        let boundary = match own.pairs {
            true => left == 3 || (left > 3 && left % 2 == 1),
            false => left.is_multiple_of(3),
        };
        if i > 0 && boundary {
            out.extend(own.between);
        }
        out.push(digit);
    }
    if !fraction.is_empty() {
        out.push(own.point);
        out.push_str(fraction);
    }
    Ok(Value::Text(out))
}

/// `units` of `scale` decimals, written with `digits` of them.
fn fixed(units: i128, scale: u8, digits: usize) -> String {
    let have = usize::from(scale);
    let (units, have) = match have > digits {
        true => (
            elyra_core::value::rescale_decimal(units, scale, digits as u8).unwrap_or(units),
            digits,
        ),
        false => (units, have),
    };
    let mut text = units.unsigned_abs().to_string();
    if text.len() <= have {
        text.insert_str(0, &"0".repeat(have + 1 - text.len()));
    }
    if digits > 0 {
        text.insert(text.len() - have, '.');
        text.push_str(&"0".repeat(digits - have));
    }
    match units < 0 {
        true => format!("-{text}"),
        false => text,
    }
}

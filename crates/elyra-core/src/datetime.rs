//! Minimal, dependency-free date/time helpers for ElyraSQL.
//!
//! `DATE` is stored as days since 1970-01-01; `DATETIME`/`TIMESTAMP` as
//! microseconds since the Unix epoch. Conversions use Howard Hinnant's
//! proleptic-Gregorian algorithms (valid across the full range).

/// Days from civil date (proleptic Gregorian). 1970-01-01 -> 0.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146097 + doe - 719468
}

/// Civil date from days since epoch. Returns `(year, month, day)`.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Days in `month` (1-12) of `year`.
fn days_in_month(year: u64, month: u64) -> u64 {
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A date or datetime read from text or a number by [`read_datetime`] or
/// [`number_to_datetime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeRead {
    /// Microseconds since 1970-01-01 00:00:00.
    pub micros: i64,
    /// A time of day was given (`'2024-01-15 10:30'`, `20240115103000`), so
    /// MySQL reads the value as a DATETIME rather than a DATE.
    pub has_time: bool,
    /// Something was dropped: text after the value (`'2024-01-15x'`), or a
    /// number's fraction where it has no place. MySQL keeps the value with a
    /// warning, and a strict INSERT or UPDATE refuses it.
    pub truncated: bool,
}

/// A time read from text or a number by [`read_time`] or [`number_to_time`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRead {
    /// Signed microseconds, within ±838:59:59.
    pub micros: i64,
    /// Text followed the value, or it was beyond ±838:59:59 and was clipped
    /// to it. MySQL keeps the value with a warning, and a strict INSERT or
    /// UPDATE refuses it.
    pub truncated: bool,
}

/// The largest TIME, 838:59:59, in microseconds.
pub const TIME_MAX_MICROS: i64 = (838 * 3600 + 59 * 60 + 59) * 1_000_000;

/// Fields of a date or datetime as `str_to_datetime` in MySQL's
/// `my_time.cc` reads them.
struct Fields {
    year: u64,
    month: u64,
    day: u64,
    hour: u64,
    minute: u64,
    second: u64,
    micros: u64,
    /// The digit after the sixth of the fraction is 5 or more.
    round_up: bool,
    /// Digits of the fraction as written, at most 6.
    digits: u8,
    has_time: bool,
    truncated: bool,
}

/// Why text is not a date or datetime.
enum NotRead {
    /// It does not have a date's shape. Read as a TIME, it may still be one.
    Shape,
    /// It has one, but a part is out of range (`'2024-13-01'`).
    Invalid,
    /// A day beyond its month (`'2024-02-30'`).
    DayOutOfRange,
    /// A zero date or one with a zero month or day (`'2024-00-15'`), which
    /// MySQL reads only where it allows a fuzzy date. The fraction's digits,
    /// and whether it is the zero date at midnight (`'0000-00-00'`).
    ZeroPart(u8, bool),
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// MySQL's `str_to_datetime`, for the default SQL mode: a run of digits is
/// read with fixed widths (`YYYYMMDD`, `YYMMDDHHMMSS`, ...), anything else
/// as parts between delimiters, which may be any punctuation (`2024/01/15`,
/// `2024.1.5`, `2024-01-15T10:30`). A two-digit year is 2000-2069 or
/// 1970-1999. `time_context`: read on behalf of a TIME (MySQL's
/// `TIME_FUZZY_DATE | TIME_DATETIME_ONLY`), which takes a zero date and only
/// a datetime with a space before its time.
fn str_to_datetime(b: &[u8], time_context: bool) -> Result<Fields, NotRead> {
    str_to_datetime_with(b, time_context, false)
}

/// [`str_to_datetime`]; `fuzzy` takes a zero date or part as it is.
fn str_to_datetime_with(b: &[u8], time_context: bool, fuzzy: bool) -> Result<Fields, NotRead> {
    let end = b.len();
    let mut s = 0;
    while s < end && is_space(b[s]) {
        s += 1;
    }
    if s == end || !b[s].is_ascii_digit() {
        return Err(NotRead::Shape);
    }
    let mut pos = s;
    while pos < end && (b[pos].is_ascii_digit() || b[pos] == b'T') {
        pos += 1;
    }
    let digits = pos - s;
    // Only digits (and a fraction): the fixed-width form.
    let internal = pos == end || b[pos] == b'.';
    let mut year_length = 0;
    let mut field_length: usize = if internal {
        year_length = if digits == 4 || digits == 8 || digits >= 14 {
            4
        } else {
            2
        };
        year_length
    } else {
        4
    };
    let mut date = [0u64; 7];
    let mut date_len = [0usize; 7];
    let mut not_zero = false;
    let mut found_delimiter = false;
    let mut found_space = false;
    let mut last_field_pos = s;
    let mut i = 0;
    while i < 7 && s < end && b[s].is_ascii_digit() {
        let start = s;
        let mut value = u64::from(b[s] - b'0');
        s += 1;
        // Delimited parts run to the next delimiter; fixed-width ones, and
        // the fraction, have their width.
        let scan_until_delimiter = !internal && i != 6;
        while s < end && b[s].is_ascii_digit() {
            if !scan_until_delimiter {
                field_length = field_length.wrapping_sub(1);
                if field_length == 0 {
                    break;
                }
            }
            value = value
                .saturating_mul(10)
                .saturating_add(u64::from(b[s] - b'0'));
            s += 1;
        }
        date_len[i] = s - start;
        if value > 999_999 {
            return Err(NotRead::Shape);
        }
        date[i] = value;
        not_zero |= value != 0;
        field_length = 2;
        last_field_pos = s;
        if s == end {
            i += 1;
            break;
        }
        // `20240115T103000`.
        if i == 2 && b[s] == b'T' {
            s += 1;
            i += 1;
            continue;
        }
        if i == 5 {
            if b[s] == b'.' {
                s += 1;
                last_field_pos = s;
                field_length = 6;
            } else if b[s].is_ascii_digit() {
                i += 1;
                break;
            }
            i += 1;
            continue;
        }
        while s < end && (b[s].is_ascii_punctuation() || is_space(b[s])) {
            if is_space(b[s]) {
                // Only between the date and the time.
                if i != 2 && i != 6 {
                    return Err(NotRead::Shape);
                }
                found_space = true;
            }
            s += 1;
            found_delimiter = true;
        }
        i += 1;
    }
    if found_delimiter && !found_space && time_context {
        return Err(NotRead::Shape);
    }
    let mut s = last_field_pos;
    // A seventh digit of the fraction rounds it; the rest are dropped.
    let mut round_up = false;
    if i == 7 && date_len[6] == 6 && s < end && b[s].is_ascii_digit() {
        round_up = b[s] >= b'5';
        while s < end && b[s].is_ascii_digit() {
            s += 1;
        }
    }
    let fields = i;
    if !internal {
        year_length = date_len[0];
    }
    if date_len[6] > 0 && date_len[6] < 6 {
        date[6] *= 10u64.pow(6 - date_len[6] as u32);
    }
    let mut year = date[0];
    if year_length == 2 && not_zero {
        year += if year < 70 { 2000 } else { 1900 };
    }
    let (month, day, hour, minute, second) = (date[1], date[2], date[3], date[4], date[5]);
    if fields < 3
        || year > 9999
        || month > 12
        || day > 31
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(NotRead::Invalid);
    }
    let midnight = date[3..7].iter().all(|&part| part == 0);
    let zero_part = NotRead::ZeroPart(date_len[6].min(6) as u8, !not_zero && midnight);
    if not_zero {
        if month != 0 && day > days_in_month(year, month) {
            return Err(NotRead::DayOutOfRange);
        }
        if !time_context && !fuzzy && (month == 0 || day == 0) {
            return Err(zero_part);
        }
    } else if !time_context && !fuzzy {
        return Err(zero_part);
    }
    Ok(Fields {
        year,
        month,
        day,
        hour,
        minute,
        second,
        micros: date[6],
        round_up,
        digits: date_len[6].min(6) as u8,
        has_time: fields > 3,
        truncated: b[s..].iter().any(|&c| !is_space(c)),
    })
}

impl Fields {
    /// Microseconds into the day, a seventh fraction digit rounded in.
    fn time_of_day(&self) -> i64 {
        ((self.hour * 3600 + self.minute * 60 + self.second) * 1_000_000 + self.micros) as i64
            + i64::from(self.round_up)
    }

    fn read(&self) -> DateTimeRead {
        let days = days_from_civil(self.year as i64, self.month as u32, self.day as u32);
        DateTimeRead {
            micros: days * 86_400_000_000 + self.time_of_day(),
            has_time: self.has_time,
            truncated: self.truncated,
        }
    }
}

/// Text read as a DATE or DATETIME the way MySQL reads it: `'2024-01-15'`,
/// `'20240115'`, `'240115'`, `'2024/1/15 10.30'`, `'2024-01-15T10:30:00'`.
/// `None` when it is not one (`'abc'`, `'2024-13-01'`, `'2024-02-30'`, or a
/// zero date). Text after the value is dropped and noted in `truncated`.
pub fn read_datetime(s: &str) -> Option<DateTimeRead> {
    str_to_datetime(s.as_bytes(), false).ok().map(|f| f.read())
}

/// Why text or a number is not a date MySQL stores, as the condition it
/// raises tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotADate {
    /// No date (`'abc'`), or a part beyond its range (`'2024-13-01'`):
    /// "Data truncated" (1265) where MySQL stores the zero date instead.
    Invalid,
    /// A day beyond its month (`'2024-02-30'`): "Out of range" (1264).
    OutOfRange,
    /// The zero date, `'0000-00-00'` or `0`, which `NO_ZERO_DATE` refuses.
    Zero,
    /// A zero month or day (`'2024-00-15'`), which `NO_ZERO_IN_DATE`
    /// refuses; the zero date with a time of day (`'0000-00-00 10:00:00'`)
    /// is one too here. ElyraSQL stores neither.
    ZeroInDate,
}

impl From<NotRead> for NotADate {
    fn from(not_read: NotRead) -> Self {
        match not_read {
            NotRead::Shape | NotRead::Invalid => NotADate::Invalid,
            NotRead::DayOutOfRange => NotADate::OutOfRange,
            NotRead::ZeroPart(_, true) => NotADate::Zero,
            NotRead::ZeroPart(_, false) => NotADate::ZeroInDate,
        }
    }
}

/// The year, month and day of text MySQL reads as a fuzzy date (YEAR,
/// MONTH and DAY do): a zero date or part is taken as it is, so
/// `'2024-00-15'` is (2024, 0, 15). `None` for what is no date.
pub fn read_fuzzy_date(s: &str) -> Option<(i64, u32, u32)> {
    str_to_datetime_with(s.as_bytes(), false, true)
        .ok()
        .map(|f| (f.year as i64, f.month as u32, f.day as u32))
}

/// [`read_fuzzy_date`] for a number (`0`, `20240015`).
pub fn number_fuzzy_date(number: i64) -> Option<(i64, u32, u32)> {
    if number == 0 {
        return Some((0, 0, 0));
    }
    let digits = number.checked_abs().map_or(20, |n| n.to_string().len());
    let date = match digits {
        5 | 6 => {
            number % 1_000_000
                + if number % 1_000_000 / 10_000 < 70 {
                    20_000_000
                } else {
                    19_000_000
                }
        }
        7 | 8 => number,
        11 | 12 => {
            number / 1_000_000
                + if number / 10_000_000_000 < 70 {
                    20_000_000
                } else {
                    19_000_000
                }
        }
        13 | 14 => number / 1_000_000,
        _ => return None,
    };
    let (year, month, day) = (
        date / 10_000,
        (date / 100 % 100) as u32,
        (date % 100) as u32,
    );
    if number < 0 || year > 9999 || month > 12 || day > 31 {
        return None;
    }
    if month != 0 && u64::from(day) > days_in_month(year as u64, u64::from(month)) {
        return None;
    }
    Some((year, month, day))
}

/// [`read_datetime`], telling why text is no date.
pub fn check_datetime(s: &str) -> Result<DateTimeRead, NotADate> {
    str_to_datetime(s.as_bytes(), false)
        .map(|f| f.read())
        .map_err(NotADate::from)
}

/// [`number_to_datetime`], telling why a number is no date: `0` is the zero
/// date, `20240015` has a zero day.
pub fn check_number_datetime(
    number: i64,
    nanos: u32,
    fuzzy: bool,
) -> Result<DateTimeRead, NotADate> {
    if let Some(read) = number_to_datetime(number, nanos, fuzzy) {
        return Ok(read);
    }
    if number == 0 {
        return Err(if nanos == 0 {
            NotADate::Zero
        } else {
            NotADate::ZeroInDate
        });
    }
    // The fields as `number_to_datetime` splits them, to tell a zero or
    // overlong day from no date at all.
    let digits = number.checked_abs().map_or(20, |n| n.to_string().len());
    let date = match digits {
        5 | 6 => {
            number % 1_000_000
                + if number % 1_000_000 / 10_000 < 70 {
                    20_000_000
                } else {
                    19_000_000
                }
        }
        7 | 8 => number,
        11 | 12 => {
            number / 1_000_000
                + if number / 10_000_000_000 < 70 {
                    20_000_000
                } else {
                    19_000_000
                }
        }
        13 | 14 => number / 1_000_000,
        _ => return Err(NotADate::Invalid),
    };
    let (year, month, day) = (
        date / 10_000,
        (date / 100 % 100) as u64,
        (date % 100) as u64,
    );
    if number < 0 || year > 9999 || month > 12 || day > 31 {
        Err(NotADate::Invalid)
    } else if month == 0 || day == 0 {
        Err(NotADate::ZeroInDate)
    } else if day > days_in_month(year as u64, month) {
        Err(NotADate::OutOfRange)
    } else {
        Err(NotADate::Invalid)
    }
}

/// The digits of the fraction of text that [`read_datetime`] reads, as
/// written and at most 6: what MySQL types a constant's precision by
/// (`'2024-01-15 10:30:00.25'` has 2), a date with a zero part included.
/// `None` for text that is no date.
pub fn datetime_text_digits(s: &str) -> Option<u8> {
    match str_to_datetime(s.as_bytes(), false) {
        Ok(f) => Some(f.digits),
        // MySQL types it as a fuzzy date, which this is (`'0000-00-00'`).
        Err(NotRead::ZeroPart(digits, _)) => Some(digits),
        Err(_) => None,
    }
}

/// Text read as a TIME the way MySQL's `str_to_time` reads it:
/// `'[-][D ]HH:MM:SS[.f]'` and its shorter forms (`'10:30'` is 10:30:00),
/// one number as `HHMMSS` (`'1030'` is 00:10:30), or a datetime's time of
/// day (`'2024-01-15 10:30:00'`). A value beyond ±838:59:59 is clipped to it.
pub fn read_time(s: &str) -> Option<TimeRead> {
    read_time_text(s).map(|(read, _)| match read {
        TimeText::Time(time) | TimeText::DateTime { time, .. } => time,
    })
}

/// What MySQL's `str_to_time` makes of text: a TIME, or a whole datetime,
/// which `ADDTIME` keeps as one (`ADDTIME('2024-01-15 10:30:00', '1:00')`
/// is a datetime) and other readers take the time of day of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeText {
    Time(TimeRead),
    DateTime {
        /// `None` for a date with a zero part (`'0000-00-00 10:30:00'`),
        /// which still has a time of day.
        datetime: Option<DateTimeRead>,
        /// Its time of day.
        time: TimeRead,
    },
}

/// [`read_time`], telling a datetime from a time, with the digits of the
/// fraction as written (at most 6): what MySQL types a constant's precision
/// by (`'10:30:00.25'` has 2).
pub fn read_time_text(s: &str) -> Option<(TimeText, u8)> {
    let b = s.as_bytes();
    let end = b.len();
    let mut s = 0;
    while s < end && is_space(b[s]) {
        s += 1;
    }
    let negative = s < end && b[s] == b'-';
    if negative {
        s += 1;
    }
    if s == end {
        return None;
    }
    if end - s >= 12 {
        match str_to_datetime(&b[s..], true) {
            Ok(f) => {
                let time = TimeRead {
                    micros: f.time_of_day(),
                    truncated: f.truncated,
                };
                let whole = f.year != 0 && f.month != 0 && f.day != 0;
                let datetime = TimeText::DateTime {
                    datetime: whole.then(|| f.read()),
                    time,
                };
                return Some((datetime, f.digits));
            }
            Err(NotRead::Invalid | NotRead::DayOutOfRange | NotRead::ZeroPart(..)) => return None,
            Err(NotRead::Shape) => {}
        }
    }
    let digit = |c: u8| u64::from(c - b'0');
    let mut any_digit = false;
    let mut value: u64 = 0;
    while s < end && b[s].is_ascii_digit() {
        value = value * 10 + digit(b[s]);
        if value > u64::from(u32::MAX) {
            return None;
        }
        any_digit = true;
        s += 1;
    }
    let end_of_days = s;
    while s < end && is_space(b[s]) {
        s += 1;
    }
    // Days, hours, minutes, seconds.
    let mut date = [0u64; 4];
    if end - s > 1 && s != end_of_days && b[s].is_ascii_digit()
        || end - s > 1 && b[s] == b':' && b[s + 1].is_ascii_digit()
    {
        let mut state = if b[s] == b':' {
            date[1] = value;
            s += 1;
            2
        } else {
            date[0] = value;
            1
        };
        loop {
            value = 0;
            while s < end && b[s].is_ascii_digit() {
                value = value * 10 + digit(b[s]);
                if value > u64::from(u32::MAX) {
                    return None;
                }
                any_digit = true;
                s += 1;
            }
            date[state] = value;
            state += 1;
            if state == 4 || end - s < 2 || b[s] != b':' || !b[s + 1].is_ascii_digit() {
                break;
            }
            s += 1;
        }
    } else {
        // One number: HHMMSS.
        date = [0, value / 10_000, value / 100 % 100, value % 100];
    }
    let mut fraction = 0u64;
    let mut round_up = false;
    let mut digits = 0;
    if end - s >= 2 && b[s] == b'.' && b[s + 1].is_ascii_digit() {
        s += 1;
        let mut width = 0;
        while s < end && b[s].is_ascii_digit() {
            if width < 6 {
                fraction = fraction * 10 + digit(b[s]);
            }
            width += 1;
            s += 1;
        }
        digits = width.min(6) as u8;
        if width < 6 {
            fraction *= 10u64.pow(6 - width);
        } else if width > 6 {
            // MySQL rounds on the fraction's last digit, not its seventh.
            round_up = b[s - 1] >= b'5';
        }
        any_digit = true;
    } else if end - s == 1 && b[s] == b'.' {
        s += 1;
    }
    // An exponent (`1e3`) is not a time.
    if end - s > 1
        && (b[s] == b'e' || b[s] == b'E')
        && (b[s + 1].is_ascii_digit()
            || (b[s + 1] == b'-' || b[s + 1] == b'+') && end - s > 2 && b[s + 2].is_ascii_digit())
    {
        return None;
    }
    let truncated = b[s..].iter().any(|&c| !is_space(c));
    if truncated && !any_digit {
        return None;
    }
    let [days, hours, minutes, seconds] = date;
    if minutes > 59 || seconds > 59 {
        return None;
    }
    let total = ((days * 24 + hours) as i128 * 3600 + (minutes * 60 + seconds) as i128) * 1_000_000
        + i128::from(fraction)
        + i128::from(round_up);
    let clipped = total > i128::from(TIME_MAX_MICROS);
    let magnitude = total.min(i128::from(TIME_MAX_MICROS)) as i64;
    let time = TimeRead {
        micros: if negative { -magnitude } else { magnitude },
        truncated: truncated || clipped,
    };
    Some((TimeText::Time(time), digits))
}

/// A number read as a DATE or DATETIME, as MySQL's `number_to_datetime`
/// reads it: `YYYYMMDD`, `YYMMDD`, `YYYYMMDDHHMMSS` or `YYMMDDHHMMSS`, a
/// two-digit year being 2000-2069 or 1970-1999. `nanos`: the number's
/// fraction, which counts only toward a DATETIME. `fuzzy`: as CAST and a
/// function's argument read it, where a date before year 1000 may be written
/// short (`1000101` is 0100-01-01); an INSERT does not.
pub fn number_to_datetime(number: i64, nanos: u32, fuzzy: bool) -> Option<DateTimeRead> {
    let mut nr = number;
    let mut has_time = false;
    if nr == 0 || nr >= 10_000_101_000_000 {
        if nr > 99_999_999_999_999 {
            return None;
        }
        has_time = true;
    } else if nr < 101 {
        return None;
    } else if nr <= 691_231 {
        nr = (nr + 20_000_000) * 1_000_000;
    } else if nr < 700_101 {
        return None;
    } else if nr <= 991_231 {
        nr = (nr + 19_000_000) * 1_000_000;
    } else if nr < 10_000_101 && !fuzzy {
        return None;
    } else if nr <= 99_991_231 {
        nr *= 1_000_000;
    } else if nr < 101_000_000 {
        return None;
    } else {
        has_time = true;
        if nr <= 691_231_235_959 {
            nr += 20_000_000_000_000;
        } else if nr < 700_101_000_000 {
            return None;
        } else if nr <= 991_231_235_959 {
            nr += 19_000_000_000_000;
        }
    }
    let (date, time) = (nr / 1_000_000, nr % 1_000_000);
    let fields = Fields {
        year: (date / 10_000) as u64,
        month: (date / 100 % 100) as u64,
        day: (date % 100) as u64,
        hour: (time / 10_000) as u64,
        minute: (time / 100 % 100) as u64,
        second: (time % 100) as u64,
        micros: if has_time { u64::from(nanos / 1000) } else { 0 },
        round_up: has_time && nanos % 1000 >= 500,
        digits: 0,
        has_time,
        truncated: !has_time && nanos != 0,
    };
    if fields.year > 9999
        || fields.month > 12
        || fields.day > 31
        || fields.hour > 23
        || fields.minute > 59
        || fields.second > 59
        || fields.month == 0
        || fields.day == 0
        || fields.day > days_in_month(fields.year, fields.month)
    {
        return None;
    }
    Some(fields.read())
}

/// A number read as a TIME, as MySQL's `number_to_time` reads it: `HHMMSS`,
/// or a datetime's time of day for a number of 11 digits or more
/// (`20240115103000` is 10:30:00). `None` for one beyond ±838:59:59.
pub fn number_to_time(negative: bool, number: u64, nanos: u32) -> Option<TimeRead> {
    let magnitude = if number > 8_385_959 {
        if negative || number < 10_000_000_000 {
            return None;
        }
        let dt = number_to_datetime(i64::try_from(number).ok()?, nanos, true)?;
        return Some(TimeRead {
            micros: dt.micros.rem_euclid(86_400_000_000),
            truncated: false,
        });
    } else {
        let (hours, minutes, seconds) = (number / 10_000, number / 100 % 100, number % 100);
        if minutes > 59 || seconds > 59 {
            return None;
        }
        (((hours * 3600 + minutes * 60 + seconds) * 1_000_000 + u64::from(nanos / 1000)) as i64
            + i64::from(nanos % 1000 >= 500))
        .min(TIME_MAX_MICROS)
    };
    Some(TimeRead {
        micros: if negative { -magnitude } else { magnitude },
        truncated: false,
    })
}

/// Text as a DATE, days since 1970-01-01, for a value stored in a DATE
/// column: what [`read_datetime`] reads, with nothing after it. A datetime
/// gives its date.
pub fn parse_date(s: &str) -> Option<i32> {
    parse_datetime(s).and_then(|micros| i32::try_from(micros.div_euclid(86_400_000_000)).ok())
}

/// Text as a DATETIME, microseconds since 1970-01-01, for a value stored in
/// a DATETIME column: what [`read_datetime`] reads, with nothing after it.
pub fn parse_datetime(s: &str) -> Option<i64> {
    read_datetime(s).filter(|r| !r.truncated).map(|r| r.micros)
}

/// Text as a TIME, signed microseconds, for a value stored in a TIME column:
/// what [`read_time`] reads, with nothing after it and not clipped.
pub fn parse_time(s: &str) -> Option<i64> {
    read_time(s).filter(|r| !r.truncated).map(|r| r.micros)
}

/// Format microseconds-since-midnight as `[-]HH:MM:SS[.ffffff]`. A negative
/// TIME carries one sign for the whole value, as MySQL prints it
/// (`-10:30:00`); each part used to carry its own (`-10:-30:00`).
pub fn format_time(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let micros = micros.unsigned_abs();
    let secs = micros / 1_000_000;
    let frac = micros % 1_000_000;
    let (h, mi, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if frac == 0 {
        format!("{sign}{h:02}:{mi:02}:{s:02}")
    } else {
        format!("{sign}{h:02}:{mi:02}:{s:02}.{frac:06}")
    }
}

/// Round microseconds to `digits` fractional-second digits, half away from
/// zero, as MySQL does when a value is stored in a `DATETIME(n)`/`TIME(n)` or
/// cast to one: 10:30:00.5 in a `DATETIME` is 10:30:01. A DATETIME rounds its
/// fraction of the second (so a date before 1970 does too); a TIME rounds
/// its magnitude.
pub fn round_fraction(micros: i64, digits: u8, signed_span: bool) -> i64 {
    let unit = 10i64.pow(6 - u32::from(digits.min(6)));
    if unit == 1 {
        return micros;
    }
    if signed_span {
        let magnitude = micros.unsigned_abs() as i64;
        let rounded = (magnitude + unit / 2) / unit * unit;
        return if micros < 0 { -rounded } else { rounded };
    }
    let fraction = micros.rem_euclid(1_000_000);
    let whole = micros - fraction;
    whole + (fraction + unit / 2) / unit * unit
}

/// The `.f…` of a value at exactly `digits` digits (none for 0).
fn fraction_digits(micros_of_second: u64, digits: u8) -> String {
    if digits == 0 {
        return String::new();
    }
    let all = format!("{micros_of_second:06}");
    format!(".{}", &all[..usize::from(digits.min(6))])
}

/// `format_datetime` with exactly `digits` fractional digits, as MySQL sends
/// a `DATETIME(n)`: `2024-01-15 10:30:00.000` for `DATETIME(3)`.
pub fn format_datetime_digits(micros: i64, digits: u8) -> String {
    let secs = micros.div_euclid(1_000_000);
    let frac = micros.rem_euclid(1_000_000) as u64;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let tod = secs.rem_euclid(86_400);
    let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    format!(
        "{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}{}",
        fraction_digits(frac, digits)
    )
}

/// `format_time` with exactly `digits` fractional digits, as MySQL sends a
/// `TIME(n)`.
pub fn format_time_digits(micros: i64, digits: u8) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let magnitude = micros.unsigned_abs();
    let secs = magnitude / 1_000_000;
    let (h, mi, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    format!(
        "{sign}{h:02}:{mi:02}:{s:02}{}",
        fraction_digits(magnitude % 1_000_000, digits)
    )
}

/// Format days-since-epoch as `YYYY-MM-DD`.
pub fn format_date(days: i32) -> String {
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Format micros-since-epoch as `YYYY-MM-DD HH:MM:SS[.ffffff]`.
pub fn format_datetime(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let frac = micros.rem_euclid(1_000_000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    if frac == 0 {
        format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    } else {
        format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:06}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_roundtrip() {
        for s in ["1970-01-01", "2000-02-29", "2024-12-31", "1999-07-08"] {
            let d = parse_date(s).unwrap();
            assert_eq!(format_date(d), s);
        }
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(parse_date("1970-01-02"), Some(1));
    }

    #[test]
    fn datetime_roundtrip() {
        let s = "2024-06-15 13:45:30";
        let t = parse_datetime(s).unwrap();
        assert_eq!(format_datetime(t), s);
    }

    // Expected values are MySQL 8.4's `CAST(x AS DATETIME(6))` and
    // `CAST(x AS TIME(6))`.
    #[test]
    fn reads_text_as_mysql_does() {
        let dt = |s: &str| read_datetime(s).map(|r| format_datetime(r.micros));
        for (text, want) in [
            ("20240115", "2024-01-15 00:00:00"),
            ("240115", "2024-01-15 00:00:00"),
            ("2024/01/15", "2024-01-15 00:00:00"),
            ("2024-1-5", "2024-01-05 00:00:00"),
            ("24-01-15", "2024-01-15 00:00:00"),
            ("70-01-15", "1970-01-15 00:00:00"),
            ("69-01-15", "2069-01-15 00:00:00"),
            ("0024-01-30", "0024-01-30 00:00:00"),
            ("20240115103000", "2024-01-15 10:30:00"),
            ("2024/01/15 10.30.00", "2024-01-15 10:30:00"),
            ("2024-01-15T10:30", "2024-01-15 10:30:00"),
            ("20240115T103000", "2024-01-15 10:30:00"),
            ("2024-01-15 10", "2024-01-15 10:00:00"),
            ("2024-01-15.5", "2024-01-15 05:00:00"),
            ("1:2:3", "0001-02-03 00:00:00"),
            ("2024-01-15 10:30:00.1234567", "2024-01-15 10:30:00.123457"),
            ("2024-01-15 10:30:00.12345649", "2024-01-15 10:30:00.123456"),
        ] {
            assert_eq!(dt(text).as_deref(), Some(want), "{text}");
        }
        for text in [
            "2024011",
            "2024-13-01",
            "2024-02-30",
            "2023-02-29",
            "2024-01",
            "2024",
            "",
            "abc",
            "2024 01 15",
            "2024-01 15",
            "0000-00-00",
            "2024-00-15",
            "2024-01-15 24:00:00",
        ] {
            assert_eq!(dt(text), None, "{text}");
        }
        // Text after the value is dropped, and noted.
        let read = read_datetime("2024-01-15x").unwrap();
        assert!(read.truncated && !read.has_time);
        assert!(!read_datetime(" 2024-01-15  ").unwrap().truncated);
        assert!(read_datetime("2024-01-15 10:30").unwrap().has_time);
        assert_eq!(parse_date("2024-01-15x"), None);
        assert_eq!(parse_date("2024-01-15 10:30:00"), parse_date("2024-01-15"));

        let time = |s: &str| read_time(s).map(|r| format_time(r.micros));
        for (text, want) in [
            ("103000", "10:30:00"),
            ("1030", "00:10:30"),
            ("30", "00:00:30"),
            ("10:30", "10:30:00"),
            ("1 10:30:00", "34:30:00"),
            ("2 3:4", "51:04:00"),
            ("2 3", "00:00:02"),
            ("-103000", "-10:30:00"),
            ("- 10:30", "-10:30:00"),
            (":30", "00:30:00"),
            ("10.30", "00:00:10.300000"),
            (".5", "00:00:00.500000"),
            ("12x", "00:00:12"),
            ("2024-01-15", "00:20:24"),
            ("2024-01-15 10:30:00", "10:30:00"),
            ("2024-01-15T10:30:00", "00:20:24"),
            ("20240115", "838:59:59"),
            ("839:00:00", "838:59:59"),
            ("-839:00:00", "-838:59:59"),
            ("10:30:00.12345649", "10:30:00.123457"),
            ("10:30:00.9999995", "10:30:01"),
            ("100000000000", "00:00:00"),
        ] {
            assert_eq!(time(text).as_deref(), Some(want), "{text}");
        }
        for text in [
            "10:60:00",
            "1234567",
            "1e3",
            "10:30:00e1",
            "x",
            "--10:30",
            "-",
            ":",
            "123456789012",
        ] {
            assert_eq!(time(text), None, "{text}");
        }
        assert!(read_time("839:00:00").unwrap().truncated);
        assert_eq!(parse_time("839:00:00"), None);
        assert_eq!(parse_time("103000"), Some(37_800_000_000));
    }

    #[test]
    fn tells_a_datetime_from_a_time_and_counts_digits() {
        let time = |s| match read_time_text(s) {
            Some((TimeText::Time(t), digits)) => Some((t.micros, digits)),
            _ => None,
        };
        assert_eq!(time("10:30:00.25"), Some((37_800_250_000, 2)));
        assert_eq!(time("-1 01:00"), Some((-90_000_000_000, 0)));
        assert_eq!(time("10.1234567"), Some((10_123_457, 6)));
        // A datetime, with its time of day for a TIME.
        let Some((
            TimeText::DateTime {
                datetime,
                time: of_day,
            },
            digits,
        )) = read_time_text("2024-01-15 10:30:00.5")
        else {
            panic!("a datetime");
        };
        assert_eq!(
            datetime.map(|d| format_datetime(d.micros)),
            Some("2024-01-15 10:30:00.500000".into())
        );
        assert_eq!((of_day.micros, digits), (37_800_500_000, 1));
        // A zero date has a time of day, but is no datetime.
        assert!(matches!(
            read_time_text("0000-00-00 10:30:00"),
            Some((TimeText::DateTime { datetime: None, .. }, 0))
        ));
        // '2024-01-15' is short of a datetime, so a time: 00:20:24.
        assert_eq!(time("2024-01-15"), Some((1_224_000_000, 0)));
        assert_eq!(
            read_time("2024-01-15 10:30:00").map(|t| t.micros),
            Some(37_800_000_000)
        );

        assert_eq!(datetime_text_digits("2024-01-15 10:30:00.123"), Some(3));
        assert_eq!(datetime_text_digits("2024-01-15"), Some(0));
        assert_eq!(datetime_text_digits("20240115103000.1234567"), Some(6));
        // MySQL types a date with a zero part too.
        assert_eq!(datetime_text_digits("0000-00-00"), Some(0));
        assert_eq!(datetime_text_digits("2024-01-00 10:00:00.5"), Some(1));
        assert_eq!(datetime_text_digits("2024-02-30"), None);
        assert_eq!(datetime_text_digits("abc"), None);
    }

    #[test]
    fn reads_numbers_as_mysql_does() {
        let date = |n: i64| number_to_datetime(n, 0, true).map(|r| format_datetime(r.micros));
        assert_eq!(date(20240115).as_deref(), Some("2024-01-15 00:00:00"));
        assert_eq!(date(240115).as_deref(), Some("2024-01-15 00:00:00"));
        assert_eq!(date(101).as_deref(), Some("2000-01-01 00:00:00"));
        assert_eq!(date(700101).as_deref(), Some("1970-01-01 00:00:00"));
        assert_eq!(date(1000101).as_deref(), Some("0100-01-01 00:00:00"));
        assert_eq!(date(1231235959).as_deref(), Some("2000-12-31 23:59:59"));
        assert_eq!(date(20240115103000).as_deref(), Some("2024-01-15 10:30:00"));
        for n in [0, 99, 20241301, 99999999999999] {
            assert_eq!(date(n), None, "{n}");
        }
        // Only CAST and functions take a short date before year 1000.
        assert_eq!(number_to_datetime(1000101, 0, false), None);
        // A fraction counts toward a DATETIME, and is dropped from a DATE.
        let read = number_to_datetime(20240115103000, 250_000_000, false).unwrap();
        assert_eq!(format_datetime(read.micros), "2024-01-15 10:30:00.250000");
        assert!(
            number_to_datetime(20240115, 500_000_000, false)
                .unwrap()
                .truncated
        );

        let time = |neg: bool, n: u64, nanos: u32| {
            number_to_time(neg, n, nanos).map(|r| format_time(r.micros))
        };
        assert_eq!(time(false, 103000, 0).as_deref(), Some("10:30:00"));
        assert_eq!(
            time(false, 1030, 700_000_000).as_deref(),
            Some("00:10:30.700000")
        );
        assert_eq!(time(true, 1030, 0).as_deref(), Some("-00:10:30"));
        assert_eq!(time(false, 8385959, 0).as_deref(), Some("838:59:59"));
        assert_eq!(time(false, 20240115103000, 0).as_deref(), Some("10:30:00"));
        for n in [8390000, 1060, 20240115] {
            assert_eq!(time(false, n, 0), None, "{n}");
        }
    }

    #[test]
    fn parsers_reject_out_of_range_and_overflowing_values() {
        assert_eq!(parse_time("11111160:0041111160:0041111116111116"), None);
        assert_eq!(parse_time("839:00:00"), None);
        assert_eq!(parse_datetime("2024-01-01 24:00:00"), None);
        assert_eq!(parse_date("999999999999999999-01-01"), None);
    }
}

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

/// Parse `YYYY-MM-DD` into days since epoch.
pub fn parse_date(s: &str) -> Option<i32> {
    let s = s.trim();
    let mut it = s.splitn(3, '-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    if !(0..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    // Reject a day that doesn't exist in the month (e.g. 2024-02-30, 2023-02-29,
    // 2024-04-31) rather than silently rolling it over.
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ][(m - 1) as usize];
    if d > dim {
        return None;
    }
    days_from_civil(y, m, d).try_into().ok()
}

/// Parse `YYYY-MM-DD[ HH:MM:SS[.ffffff]]` into microseconds since epoch.
pub fn parse_datetime(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date_part, time_part) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let days = parse_date(date_part)? as i64;
    let mut micros = days.checked_mul(86_400)?.checked_mul(1_000_000)?;
    if let Some(t) = time_part {
        let (hms, frac) = match t.split_once('.') {
            Some((a, b)) => (a, Some(b)),
            None => (t, None),
        };
        let mut it = hms.splitn(3, ':');
        let h: i64 = it.next()?.parse().ok()?;
        let mi: i64 = it.next().unwrap_or("0").parse().ok()?;
        let se: i64 = it.next().unwrap_or("0").parse().ok()?;
        if !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=59).contains(&se) {
            return None;
        }
        let seconds = h
            .checked_mul(3_600)?
            .checked_add(mi.checked_mul(60)?)?
            .checked_add(se)?;
        micros = micros.checked_add(seconds.checked_mul(1_000_000)?)?;
        if let Some(f) = frac {
            let f = format!("{:0<6}", &f[..f.len().min(6)]);
            micros = micros.checked_add(f.parse::<i64>().ok()?)?;
        }
    }
    Some(micros)
}

/// Parse `[-]HH:MM:SS[.ffffff]` into microseconds since midnight.
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    // The sign belongs to the whole value: `-00:30:00` is half an hour
    // before midnight, which reading the hours as `-0` lost.
    if let Some(rest) = s.strip_prefix('-') {
        if rest.starts_with('-') {
            return None;
        }
        return parse_time(rest).map(|micros| -micros);
    }
    let (hms, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let mut it = hms.splitn(3, ':');
    let h: i64 = it.next()?.parse().ok()?;
    let mi: i64 = it.next()?.parse().ok()?;
    let se: i64 = it.next().unwrap_or("0").parse().ok()?;
    if !(-838..=838).contains(&h) || !(0..=59).contains(&mi) || !(0..=59).contains(&se) {
        return None;
    }
    let seconds = h
        .checked_mul(3_600)?
        .checked_add(if h < 0 {
            mi.checked_mul(-60)?
        } else {
            mi.checked_mul(60)?
        })?
        .checked_add(if h < 0 { -se } else { se })?;
    let mut micros = seconds.checked_mul(1_000_000)?;
    if let Some(f) = frac {
        let f = format!("{:0<6}", &f[..f.len().min(6)]);
        let fraction = f.parse::<i64>().ok()?;
        micros = micros.checked_add(if h < 0 { -fraction } else { fraction })?;
    }
    Some(micros)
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

    #[test]
    fn parsers_reject_out_of_range_and_overflowing_values() {
        assert_eq!(parse_time("11111160:0041111160:0041111116111116"), None);
        assert_eq!(parse_time("839:00:00"), None);
        assert_eq!(parse_datetime("2024-01-01 24:00:00"), None);
        assert_eq!(parse_date("999999999999999999-01-01"), None);
    }
}

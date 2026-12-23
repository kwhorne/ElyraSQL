//! The string functions, on the bytes their arguments are.
//!
//! MySQL counts and cuts a string by the characters of its character set,
//! and those of a binary string are its bytes: `LEFT(x'C3A9', 1)` is `C3`,
//! `REVERSE` of a VARBINARY turns its bytes around, `UPPER` leaves it as it
//! is. The first argument says which a function works on, except for those
//! that put their arguments together (`CONCAT`), where one binary argument
//! makes the result binary.

use std::borrow::Cow;

use elyra_core::{Error, Result, Value};

use crate::convert;

/// A string argument.
pub(crate) struct Str<'a> {
    pub bytes: Cow<'a, [u8]>,
    pub binary: bool,
}

/// `v` as a string; `None` for NULL.
pub(crate) fn string(v: &Value) -> Option<Str<'_>> {
    let (bytes, binary) = match v {
        Value::Null => return None,
        Value::Text(s) => (Cow::Borrowed(s.as_bytes()), false),
        Value::Bytes(b) => (Cow::Borrowed(b.as_slice()), true),
        other => (Cow::Owned(other.to_wire_string()?.into_bytes()), false),
    };
    Some(Str { bytes, binary })
}

impl Str<'_> {
    /// The string as a value again.
    fn value(bytes: Vec<u8>, binary: bool) -> Value {
        if binary {
            return Value::Bytes(bytes);
        }
        match String::from_utf8(bytes) {
            Ok(s) => Value::Text(s),
            Err(e) => Value::Bytes(e.into_bytes()),
        }
    }

    fn into_value(self) -> Value {
        Str::value(self.bytes.into_owned(), self.binary)
    }

    /// How many characters.
    pub(crate) fn len(&self) -> usize {
        match self.binary {
            true => self.bytes.len(),
            false => self.bytes.iter().filter(|b| starts_char(**b)).count(),
        }
    }

    /// The byte the character `n` (from 0) starts at, the end past the last.
    fn offset(&self, n: usize) -> usize {
        if self.binary {
            return n.min(self.bytes.len());
        }
        // Every character is a byte at least.
        if n >= self.bytes.len() {
            return self.bytes.len();
        }
        self.bytes
            .iter()
            .enumerate()
            .filter(|(_, b)| starts_char(**b))
            .nth(n)
            .map_or(self.bytes.len(), |(at, _)| at)
    }

    /// Itself for a function that works on `subject`: a binary string beside
    /// text is read as text, which it may not be (3854).
    fn beside(self, subject: &Str<'_>) -> Result<Self> {
        if self.binary && !subject.binary && std::str::from_utf8(&self.bytes).is_err() {
            return Err(not_text(&self.bytes));
        }
        Ok(self)
    }
}

/// Whether `b` is the first byte of a UTF-8 character.
fn starts_char(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// MySQL's 3854 for bytes that are no text.
fn not_text(bytes: &[u8]) -> Error {
    const SHOWN: usize = 6;
    let mut text = String::new();
    for b in bytes.iter().take(SHOWN) {
        match b {
            0x20..=0x7E => text.push(*b as char),
            _ => text.push_str(&format!("\\x{b:02X}")),
        }
    }
    if bytes.len() > SHOWN {
        text.push_str("...");
    }
    Error::Raised(
        3854,
        format!("Cannot convert string '{text}' from binary to utf8mb4"),
    )
}

/// `v`, an operand of a search in `subject`, as text; bytes as they are when
/// `subject` is binary too.
pub(crate) fn beside_text(v: &Value) -> Result<Option<Cow<'_, str>>> {
    Ok(match v {
        Value::Null => None,
        Value::Text(s) => Some(Cow::Borrowed(s)),
        Value::Bytes(b) => Some(Cow::Borrowed(
            std::str::from_utf8(b).map_err(|_| not_text(b))?,
        )),
        other => other.to_wire_string().map(Cow::Owned),
    })
}

/// `v` as a function that takes an integer reads it: a DECIMAL rounded half
/// away from zero, a DOUBLE half to even, a string up to where it stops being
/// an integer, with 1292. `None` for NULL.
pub(crate) fn integer(v: &Value) -> Option<i128> {
    let text = |s: &str| {
        let read = convert::integer_text(s);
        if read.truncated {
            crate::diag::warning(1292, || format!("Truncated incorrect INTEGER value: '{s}'"));
        }
        match read.negative || read.bits == i64::MIN as u64 && s.contains('-') {
            true => i128::from(read.bits as i64),
            false => i128::from(read.bits),
        }
    };
    Some(match v {
        Value::Null => return None,
        Value::Int(i) => i128::from(*i),
        Value::UInt(u) => i128::from(*u),
        Value::Bool(b) => i128::from(*b),
        Value::Decimal(units, scale) => {
            let whole = elyra_core::value::rescale_decimal(*units, *scale, 0).unwrap_or(*units);
            let within = whole.clamp(i128::from(i64::MIN), i128::from(u64::MAX));
            if whole != within {
                let text = v.to_wire_string().unwrap_or_default();
                crate::diag::warning(1292, || {
                    format!("Truncated incorrect DECIMAL value: '{text}'")
                });
                return Some(whole.clamp(i128::from(i64::MIN), i128::from(i64::MAX)));
            }
            within
        }
        Value::Float(f) => i128::from(f.round_ties_even() as i64),
        Value::Text(s) => text(s),
        Value::Bytes(b) => text(&String::from_utf8_lossy(b)),
        // A time or a date is its number, `HHMMSS` or `YYYYMMDD`.
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
            return integer(&v.temporal_integer()?)
        }
        other => i128::from(other.as_mysql_f64()?.round() as i64),
    })
}

/// [`integer`], within what counts characters.
fn count(v: &Value) -> Option<i64> {
    integer(v).map(|n| n.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

/// Whether a result of `bytes` bytes may be made: MySQL gives NULL for one
/// over `max_allowed_packet`, with 1301.
fn fits(name: &str, bytes: Option<usize>) -> bool {
    let most = crate::predicate::max_string_bytes();
    if bytes.is_some_and(|n| n <= most) {
        return true;
    }
    crate::diag::warning(1301, || {
        format!("Result of {name}() was larger than max_allowed_packet ({most}) - truncated")
    });
    false
}

/// The string function `name` of `a`; `None` when it is not one of these.
pub(crate) fn eval(name: &str, a: &[Value]) -> Result<Option<Value>> {
    Ok(Some(match name {
        "concat" => concat(a),
        "concat_ws" => concat_ws(a),
        "upper" | "ucase" => cased(&a[0], str::to_uppercase),
        "lower" | "lcase" => cased(&a[0], str::to_lowercase),
        "length" | "octet_length" => number(&a[0], |s| s.bytes.len() as i64),
        "bit_length" => number(&a[0], |s| s.bytes.len() as i64 * 8),
        "char_length" | "character_length" => number(&a[0], |s| s.len() as i64),
        "ascii" => number(&a[0], |s| i64::from(s.bytes.first().copied().unwrap_or(0))),
        // The first character's bytes as one number.
        "ord" => number(&a[0], |s| {
            s.bytes[..s.offset(1)]
                .iter()
                .fold(0, |n, b| n * 256 + i64::from(*b))
        }),
        "reverse" => match string(&a[0]) {
            Some(s) => reverse(s),
            None => Value::Null,
        },
        "left" => match (string(&a[0]), count(&a[1])) {
            (Some(s), Some(n)) => cut(s, 0, usize::try_from(n).unwrap_or(0)),
            _ => Value::Null,
        },
        "right" => match (string(&a[0]), count(&a[1])) {
            (Some(s), Some(n)) => {
                let n = usize::try_from(n).unwrap_or(0);
                let from = s.len().saturating_sub(n);
                cut(s, from, usize::MAX)
            }
            _ => Value::Null,
        },
        "substr" | "substring" | "mid" => substring(a),
        "substring_index" => return substring_index(a).map(Some),
        "trim" => trim(&a[0], None, true, true)?,
        "ltrim" => trim(&a[0], None, true, false)?,
        "rtrim" => trim(&a[0], None, false, true)?,
        "space" => match count(&a[0]) {
            Some(n) => match usize::try_from(n).unwrap_or(0) {
                n if fits(name, Some(n)) => Value::Text(" ".repeat(n)),
                _ => Value::Null,
            },
            None => Value::Null,
        },
        "repeat" => match (string(&a[0]), count(&a[1])) {
            (Some(s), Some(n)) => {
                let n = usize::try_from(n).unwrap_or(0);
                match s.bytes.is_empty() {
                    true => s.into_value(),
                    false if fits(name, s.bytes.len().checked_mul(n)) => {
                        Str::value(s.bytes.repeat(n), s.binary)
                    }
                    false => Value::Null,
                }
            }
            _ => Value::Null,
        },
        "replace" => replace(a)?,
        "insert" => insert(a)?,
        "lpad" | "rpad" => pad(name, a)?,
        "elt" => {
            let n = integer(&a[0]).and_then(|n| usize::try_from(n).ok());
            match n.filter(|n| *n >= 1).and_then(|n| a.get(n)) {
                None | Some(Value::Null) => Value::Null,
                Some(v) => match string(v) {
                    Some(s) => Str::value(s.bytes.into_owned(), any_binary(&a[1..])),
                    None => Value::Null,
                },
            }
        }
        "make_set" => make_set(a),
        "export_set" => export_set(a),
        "quote" => match string(&a[0]) {
            Some(s) => {
                let text = Str {
                    bytes: Cow::Borrowed(b""),
                    binary: false,
                };
                quote(&s.beside(&text)?)
            }
            None => Value::Text("NULL".into()),
        },
        _ => return Ok(None),
    }))
}

fn any_binary(a: &[Value]) -> bool {
    a.iter().any(|v| matches!(v, Value::Bytes(_)))
}

fn number(v: &Value, of: impl Fn(&Str<'_>) -> i64) -> Value {
    string(v).map_or(Value::Null, |s| Value::Int(of(&s)))
}

/// `UPPER` and `LOWER`, which change no binary string.
fn cased(v: &Value, to: impl Fn(&str) -> String) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::Bytes(b) => Value::Bytes(b.clone()),
        Value::Text(s) => Value::Text(to(s)),
        other => other
            .to_wire_string()
            .map_or(Value::Null, |s| Value::Text(to(&s))),
    }
}

fn concat(a: &[Value]) -> Value {
    let mut out = Vec::new();
    let mut binary = false;
    for v in a {
        let Some(s) = string(v) else {
            return Value::Null;
        };
        binary |= s.binary;
        out.extend_from_slice(&s.bytes);
    }
    Str::value(out, binary)
}

/// The strings that are not NULL, between them the separator.
fn concat_ws(a: &[Value]) -> Value {
    let Some(separator) = a.first().and_then(string) else {
        return Value::Null;
    };
    joined(a[1..].iter(), &separator, any_binary(a))
}

fn joined<'v>(parts: impl Iterator<Item = &'v Value>, separator: &Str<'_>, binary: bool) -> Value {
    let mut out = Vec::new();
    for (i, s) in parts.filter_map(string).enumerate() {
        if i > 0 {
            out.extend_from_slice(&separator.bytes);
        }
        out.extend_from_slice(&s.bytes);
    }
    Str::value(out, binary)
}

fn reverse(s: Str<'_>) -> Value {
    if s.binary {
        return Value::Bytes(s.bytes.iter().rev().copied().collect());
    }
    match std::str::from_utf8(&s.bytes) {
        Ok(text) => Value::Text(text.chars().rev().collect()),
        Err(_) => Value::Null,
    }
}

/// At most `take` characters of `s` from the character `from` (from 0).
fn cut(s: Str<'_>, from: usize, take: usize) -> Value {
    let start = s.offset(from);
    let rest = Str {
        bytes: Cow::Borrowed(&s.bytes[start..]),
        binary: s.binary,
    };
    let end = start + rest.offset(take);
    Str::value(s.bytes[start..end].to_vec(), s.binary)
}

/// `SUBSTRING(s, from[, length])`: from 1, or from the end for a negative
/// position; nothing for 0 and for one outside the string.
pub(crate) fn substring(a: &[Value]) -> Value {
    let (Some(s), Some(from)) = (string(&a[0]), count(&a[1])) else {
        return Value::Null;
    };
    let take = match a.get(2) {
        None => usize::MAX,
        Some(v) => match count(v) {
            Some(n) => usize::try_from(n).unwrap_or(0),
            None => return Value::Null,
        },
    };
    let start = match from {
        0 => None,
        1.. => usize::try_from(from.saturating_sub(1)).ok(),
        _ => usize::try_from(from.unsigned_abs())
            .ok()
            .and_then(|back| s.len().checked_sub(back)),
    };
    match start {
        Some(start) if take > 0 => cut(s, start, take),
        _ => Str::value(Vec::new(), s.binary),
    }
}

/// Where `part` is in `bytes` at `from` or after.
pub(crate) fn find(bytes: &[u8], part: &[u8], from: usize) -> Option<usize> {
    if part.is_empty() || bytes.len() < part.len() {
        return None;
    }
    (from..=bytes.len() - part.len()).find(|&at| &bytes[at..at + part.len()] == part)
}

fn substring_index(a: &[Value]) -> Result<Value> {
    let (Some(s), Some(delimiter), Some(n)) = (string(&a[0]), string(&a[1]), count(&a[2])) else {
        return Ok(Value::Null);
    };
    let delimiter = delimiter.beside(&s)?;
    if delimiter.bytes.is_empty() || n == 0 {
        return Ok(Str::value(Vec::new(), s.binary));
    }
    // Where the delimiters are, from the left.
    let mut found = Vec::new();
    let mut at = 0;
    let wanted = usize::try_from(n).unwrap_or(usize::MAX);
    while found.len() < wanted {
        let Some(next) = find(&s.bytes, &delimiter.bytes, at) else {
            break;
        };
        found.push(next);
        at = next + delimiter.bytes.len();
    }
    let part = if n > 0 {
        match found.get(wanted - 1) {
            Some(end) => &s.bytes[..*end],
            None => &s.bytes[..],
        }
    } else {
        let back = usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX);
        match found.len().checked_sub(back).and_then(|i| found.get(i)) {
            Some(start) => &s.bytes[start + delimiter.bytes.len()..],
            None => &s.bytes[..],
        }
    };
    Ok(Str::value(part.to_vec(), s.binary))
}

/// `TRIM([BOTH|LEADING|TRAILING] [what] FROM v)`: spaces, or as often as it is
/// there the string `what`.
pub(crate) fn trim(v: &Value, what: Option<&Value>, front: bool, back: bool) -> Result<Value> {
    let Some(s) = string(v) else {
        return Ok(Value::Null);
    };
    let what = match what {
        None => Cow::Borrowed(&b" "[..]),
        Some(what) => match string(what) {
            Some(what) => what.beside(&s)?.bytes,
            None => return Ok(Value::Null),
        },
    };
    let mut rest = &s.bytes[..];
    if !what.is_empty() {
        while front && rest.starts_with(&what) {
            rest = &rest[what.len()..];
        }
        while back && rest.ends_with(&what) {
            rest = &rest[..rest.len() - what.len()];
        }
    }
    Ok(Str::value(rest.to_vec(), s.binary))
}

fn replace(a: &[Value]) -> Result<Value> {
    let (Some(s), Some(from), Some(to)) = (string(&a[0]), string(&a[1]), string(&a[2])) else {
        return Ok(Value::Null);
    };
    let (from, to) = (from.beside(&s)?, to.beside(&s)?);
    let mut out = Vec::with_capacity(s.bytes.len());
    let mut at = 0;
    while let Some(next) = find(&s.bytes, &from.bytes, at) {
        out.extend_from_slice(&s.bytes[at..next]);
        out.extend_from_slice(&to.bytes);
        at = next + from.bytes.len();
    }
    out.extend_from_slice(&s.bytes[at..]);
    Ok(Str::value(out, s.binary))
}

/// `INSERT(s, from, length, new)`: `s` as it is for a position outside it.
fn insert(a: &[Value]) -> Result<Value> {
    let (Some(s), Some(from), Some(length), Some(new)) =
        (string(&a[0]), count(&a[1]), count(&a[2]), string(&a[3]))
    else {
        return Ok(Value::Null);
    };
    let new = new.beside(&s)?;
    let chars = s.len();
    let from = match usize::try_from(from) {
        Ok(from) if (1..=chars).contains(&from) => from - 1,
        _ => return Ok(s.into_value()),
    };
    // A negative length is all that is left.
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    let start = s.offset(from);
    let end = s.offset(from.saturating_add(length));
    let mut out = s.bytes[..start].to_vec();
    out.extend_from_slice(&new.bytes);
    out.extend_from_slice(&s.bytes[end..]);
    Ok(Str::value(out, s.binary))
}

/// `LPAD` and `RPAD`: NULL for a negative length, and nothing when there is
/// something to fill and nothing to fill it with.
fn pad(name: &str, a: &[Value]) -> Result<Value> {
    let (Some(s), Some(length), Some(fill)) = (string(&a[0]), count(&a[1]), string(&a[2])) else {
        return Ok(Value::Null);
    };
    let fill = fill.beside(&s)?;
    let Ok(length) = usize::try_from(length) else {
        return Ok(Value::Null);
    };
    let have = s.len();
    if have >= length {
        return Ok(cut(s, 0, length));
    }
    let per = fill.len();
    if per == 0 {
        return Ok(Str::value(Vec::new(), s.binary));
    }
    let need = length - have;
    let part = Str {
        bytes: fill.bytes,
        binary: s.binary,
    };
    // The fill cut for a binary string is so by its bytes.
    let per = if s.binary { part.bytes.len() } else { per };
    let rest = part.offset(need % per);
    let bytes = (need / per)
        .checked_mul(part.bytes.len())
        .and_then(|n| n.checked_add(rest + s.bytes.len()));
    // MySQL reckons with the widest character.
    let widest = length.saturating_mul(if s.binary { 1 } else { 4 });
    if !fits(name, bytes.map(|n| n.max(widest))) {
        return Ok(Value::Null);
    }
    let mut filling = part.bytes.repeat(need / per);
    filling.extend_from_slice(&part.bytes[..rest]);
    let out = match name {
        "lpad" => {
            filling.extend_from_slice(&s.bytes);
            filling
        }
        _ => {
            let mut out = s.bytes.into_owned();
            out.extend_from_slice(&filling);
            out
        }
    };
    Ok(Str::value(out, s.binary))
}

/// `MAKE_SET(bits, a, b, ...)`: those of the strings whose bit is set.
fn make_set(a: &[Value]) -> Value {
    let Some(bits) = integer(&a[0]) else {
        return Value::Null;
    };
    let bits = bits as u64;
    let comma = Str {
        bytes: Cow::Borrowed(b","),
        binary: false,
    };
    let set = a[1..]
        .iter()
        .enumerate()
        .filter(|(i, _)| *i < 64 && bits >> i & 1 == 1)
        .map(|(_, v)| v);
    joined(set, &comma, any_binary(&a[1..]))
}

/// `EXPORT_SET(bits, on, off[, separator[, count]])`, from the lowest bit.
fn export_set(a: &[Value]) -> Value {
    let comma = Value::Text(",".into());
    let (Some(bits), Some(on), Some(off), Some(separator)) = (
        integer(&a[0]),
        string(&a[1]),
        string(&a[2]),
        string(a.get(3).unwrap_or(&comma)),
    ) else {
        return Value::Null;
    };
    let digits = match a.get(4) {
        None => 64,
        Some(v) => match integer(v) {
            Some(n) => u32::try_from(n).map_or(64, |n| n.min(64)),
            None => return Value::Null,
        },
    };
    let bits = bits as u64;
    let mut out = Vec::new();
    for i in 0..digits {
        if i > 0 {
            out.extend_from_slice(&separator.bytes);
        }
        let set = bits >> i & 1 == 1;
        out.extend_from_slice(if set { &on.bytes } else { &off.bytes });
    }
    let binary = on.binary || off.binary || separator.binary;
    if !fits("export_set", Some(out.len())) {
        return Value::Null;
    }
    Str::value(out, binary)
}

/// `QUOTE(s)`: a literal that gives `s` back.
fn quote(s: &Str<'_>) -> Value {
    let mut out = Vec::with_capacity(s.bytes.len() + 2);
    out.push(b'\'');
    for b in s.bytes.iter() {
        match b {
            0 => out.extend_from_slice(b"\\0"),
            0x1A => out.extend_from_slice(b"\\Z"),
            b'\'' | b'\\' => out.extend_from_slice(&[b'\\', *b]),
            _ => out.push(*b),
        }
    }
    out.push(b'\'');
    Str::value(out, false)
}

/// `SOUNDEX(s)`: the first letter, then the codes of the consonants after it,
/// one for each run of a code, whatever vowels are in between. Letters beyond
/// ASCII are ones without a code.
pub(crate) fn soundex(s: &str) -> String {
    let code = |c: char| match c.to_ascii_uppercase() {
        'B' | 'F' | 'P' | 'V' => '1',
        'C' | 'G' | 'J' | 'K' | 'Q' | 'S' | 'X' | 'Z' => '2',
        'D' | 'T' => '3',
        'L' => '4',
        'M' | 'N' => '5',
        'R' => '6',
        _ => '0',
    };
    let mut letters = s
        .chars()
        .filter(|c| c.is_ascii_alphabetic() || *c as u32 >= 0xC0);
    let Some(first) = letters.next() else {
        return String::new();
    };
    let mut out = String::new();
    out.push(first.to_ascii_uppercase());
    let mut last = code(first);
    let mut codes = 0;
    for c in letters {
        let own = code(c);
        if own != '0' && own != last {
            out.push(own);
            codes += 1;
            last = own;
        }
    }
    for _ in codes..3 {
        out.push('0');
    }
    out
}

/// Where `part` is in `s`, in characters from 1, or 0: `LOCATE(part, s[,
/// from])` and `INSTR`. In a binary string its bytes are looked for, in text
/// what is the same under `collation`.
pub(crate) fn position(
    s: &Value,
    part: &Value,
    from: Option<&Value>,
    collation: &dyn Fn() -> elyra_core::Collation,
) -> Result<Value> {
    let from = match from {
        None => 1,
        Some(v) => match count(v) {
            Some(n) => n,
            None => return Ok(Value::Null),
        },
    };
    let (Some(s), Some(part)) = (string(s), string(part)) else {
        return Ok(Value::Null);
    };
    let part = part.beside(&s)?;
    let skipped = match usize::try_from(from.saturating_sub(1)) {
        Ok(skipped) if from == 1 || skipped <= s.len() => skipped,
        _ => return Ok(Value::Int(0)),
    };
    let start = s.offset(skipped);
    let rest = &s.bytes[start..];
    let at = if part.bytes.is_empty() {
        1
    } else if s.binary {
        find(rest, &part.bytes, 0).map_or(0, |at| at as i64 + 1)
    } else {
        let text = |b| std::str::from_utf8(b).unwrap_or_default();
        crate::predicate::position_of(text(rest), text(&part.bytes), collation)
    };
    Ok(Value::Int(if at == 0 { 0 } else { at + skipped as i64 }))
}

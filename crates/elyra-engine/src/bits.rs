//! MySQL's bit operators: on 64-bit unsigned integers, or, between binary
//! strings, on their bytes.

use elyra_core::{Error, Result, Value};
use sqlparser::ast::BinaryOperator;

/// The 64 bits of `v`, a negative number's in two's complement.
fn bits(v: &Value) -> Option<u64> {
    let n = crate::strfn::integer(v)?;
    let within = n.clamp(i128::from(i64::MIN), i128::from(u64::MAX));
    Some(within as u64)
}

pub(crate) fn is_bitwise(op: &BinaryOperator) -> bool {
    use BinaryOperator::*;
    matches!(
        op,
        BitwiseAnd | BitwiseOr | BitwiseXor | PGBitwiseShiftLeft | PGBitwiseShiftRight
    )
}

/// `a op b`, for `&`, `|`, `^`, `<<` and `>>`.
pub(crate) fn binary(a: Value, op: &BinaryOperator, b: Value) -> Result<Value> {
    use BinaryOperator::*;
    let shift = matches!(op, PGBitwiseShiftLeft | PGBitwiseShiftRight);
    match (&a, &b) {
        (Value::Null, _) | (_, Value::Null) => return Ok(Value::Null),
        (Value::Bytes(a), Value::Bytes(b)) if !shift => {
            if a.len() != b.len() {
                return Err(Error::Raised(
                    3513,
                    "Binary operands of bitwise operators must be of equal length".into(),
                ));
            }
            let each = |f: fn(u8, u8) -> u8| a.iter().zip(b).map(|(a, b)| f(*a, *b)).collect();
            return Ok(Value::Bytes(match op {
                BitwiseAnd => each(|a, b| a & b),
                BitwiseOr => each(|a, b| a | b),
                _ => each(|a, b| a ^ b),
            }));
        }
        (Value::Bytes(a), b) if shift => {
            let count = bits(b).unwrap_or(0);
            return Ok(Value::Bytes(shifted(a, count, *op == PGBitwiseShiftLeft)));
        }
        _ => {}
    }
    let (Some(a), Some(b)) = (bits(&a), bits(&b)) else {
        return Ok(Value::Null);
    };
    // A shift by the width or more empties the value, where Rust's shift
    // would take the count modulo 64: `1 << 64` is 0, not 1.
    let count = u32::try_from(b).unwrap_or(u32::MAX);
    Ok(Value::UInt(match op {
        BitwiseAnd => a & b,
        BitwiseOr => a | b,
        BitwiseXor => a ^ b,
        PGBitwiseShiftLeft => a.checked_shl(count).unwrap_or(0),
        PGBitwiseShiftRight => a.checked_shr(count).unwrap_or(0),
        _ => return Err(Error::Unsupported(format!("operator not supported: {op}"))),
    }))
}

/// `bytes`, one number with its first byte the highest, moved `count` bits.
fn shifted(bytes: &[u8], count: u64, left: bool) -> Vec<u8> {
    let mut out = vec![0; bytes.len()];
    let whole = usize::try_from(count / 8).unwrap_or(usize::MAX);
    let part = (count % 8) as u32;
    for (i, out) in out.iter_mut().enumerate() {
        let at = |n: Option<usize>| n.and_then(|n| bytes.get(n)).map_or(0, |b| u32::from(*b));
        *out = if left {
            let from = i.checked_add(whole);
            (at(from) << part | at(from.and_then(|n| n.checked_add(1))) << part >> 8) as u8
        } else {
            let from = i.checked_sub(whole);
            ((at(from.and_then(|n| n.checked_sub(1))) << 8 | at(from)) >> part) as u8
        };
    }
    out
}

/// `~v`.
pub(crate) fn not(v: &Value) -> Value {
    match v {
        Value::Bytes(bytes) => Value::Bytes(bytes.iter().map(|b| !b).collect()),
        v => bits(v).map_or(Value::Null, |n| Value::UInt(!n)),
    }
}

/// `BIT_COUNT(v)`.
pub(crate) fn count(v: &Value) -> Value {
    let ones = match v {
        Value::Bytes(bytes) => bytes.iter().map(|b| i64::from(b.count_ones())).sum(),
        v => match bits(v) {
            Some(n) => i64::from(n.count_ones()),
            None => return Value::Null,
        },
    };
    Value::Int(ones)
}

#[cfg(test)]
mod tests {
    use super::shifted;

    #[test]
    fn a_binary_string_shifts_as_one_number() {
        // Measured on MySQL 8.4.3 for `_binary 'ab'`.
        for (count, left, want) in [
            (9, true, [0xC4, 0x00]),
            (100, true, [0, 0]),
            (1, false, [0x30, 0xB1]),
            (0, true, *b"ab"),
            (8, false, [0, b'a']),
        ] {
            assert_eq!(shifted(b"ab", count, left), want, "{count} {left}");
        }
    }
}

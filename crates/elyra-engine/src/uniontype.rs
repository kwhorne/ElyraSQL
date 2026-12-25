//! The column types of a `UNION`, `INTERSECT` or `EXCEPT`, and its values
//! converted to them, as MySQL aggregates the types of its branches.
//!
//! The result used to take the first branch's types and keep every other
//! branch's values as they were: `SELECT b ... UNION ALL SELECT 7` over a BOOL
//! sent 7 as 1, and `SELECT 1 UNION ALL SELECT 'abc'` described an integer
//! column holding text, which the wire could not encode, and the connection
//! was closed.

use elyra_core::{ColumnDef, ColumnType, ResultColumnMetadata, Schema, Value};
use sqlparser::ast::{Expr, SelectItem, SetExpr};

/// The most digits a DECIMAL can have.
const MAX_DECIMAL_PRECISION: u8 = 65;

const MICROS_PER_DAY: i64 = 86_400_000_000;

/// For each column a branch selects, whether it is a bare `NULL`: MySQL leaves
/// such a column out when it aggregates the types, so `SELECT NULL UNION
/// SELECT 5` is a BIGINT. Empty when the branch is not a plain SELECT.
pub(crate) fn null_literal_columns(branch: &SetExpr) -> Vec<bool> {
    let SetExpr::Select(select) = branch else {
        return Vec::new();
    };
    select
        .projection
        .iter()
        .map(|item| match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                is_null_literal(e)
            }
            _ => false,
        })
        .collect()
}

fn is_null_literal(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => is_null_literal(inner),
        Expr::Value(sqlparser::ast::Value::Null) => true,
        _ => false,
    }
}

/// The result columns of a set operation over `branches`: named as the first
/// branch names them, typed by aggregating every branch's type, and nullable
/// when any branch is. Each branch is its schema and its bare-NULL columns.
pub(crate) fn set_operation_schema(branches: &[(&Schema, Vec<bool>)]) -> Schema {
    let (first, _) = branches[0];
    let mut schema = first.clone();
    for (index, column) in schema.columns.iter_mut().enumerate() {
        let typed: Vec<&ColumnDef> = branches
            .iter()
            .filter(|(_, nulls)| !nulls.get(index).copied().unwrap_or(false))
            .filter_map(|(schema, _)| schema.columns.get(index))
            .collect();
        let nullable = branches.iter().any(|(schema, nulls)| {
            nulls.get(index).copied().unwrap_or(false)
                || schema.columns.get(index).is_none_or(|c| c.nullable)
        });
        column.nullable = nullable;
        let Some((head, rest)) = typed.split_first() else {
            // Every branch selects NULL here: the first branch's type stands.
            continue;
        };
        let ty = rest
            .iter()
            .fold(head.ty.clone(), |ty, c| merge_types(&ty, &c.ty));
        let same = typed.iter().all(|c| c.ty == ty);
        let metadata = if same {
            merged_metadata(head.result_metadata, rest)
        } else {
            ResultColumnMetadata {
                fractional_digits: max_digits(&typed),
                ..Default::default()
            }
        };
        column.ty = ty;
        column.result_metadata = metadata;
        // Every branch's collation decides, not the first one's.
        crate::collationfn::describe_merged(column, typed.iter().copied());
    }
    schema
}

/// One type for two branches' columns, as MySQL aggregates them: the wider
/// number, a DATETIME for mixed dates and times, and text for anything that
/// mixes a number or a date with text, or a JSON with anything but JSON.
pub(crate) fn merge_types(a: &ColumnType, b: &ColumnType) -> ColumnType {
    use ColumnType as T;
    if a == b {
        return a.clone();
    }
    // Digits before the point an integer type needs.
    let int_digits = |t: &T| match t {
        T::Bool => Some(1),
        T::Int => Some(19),
        T::UInt => Some(20),
        _ => None,
    };
    match (a, b) {
        (T::Bool, T::Int) | (T::Int, T::Bool) => T::Int,
        (T::Bool | T::Int, T::UInt) | (T::UInt, T::Bool | T::Int) => T::Decimal(20, 0),
        (T::Decimal(p1, s1), T::Decimal(p2, s2)) => {
            let scale = (*s1).max(*s2);
            let integer = (p1.saturating_sub(*s1)).max(p2.saturating_sub(*s2));
            T::Decimal(
                integer.saturating_add(scale).min(MAX_DECIMAL_PRECISION),
                scale,
            )
        }
        (T::Decimal(p, s), other) | (other, T::Decimal(p, s)) if int_digits(other).is_some() => {
            let integer = p.saturating_sub(*s).max(int_digits(other).unwrap_or(0));
            T::Decimal(integer.saturating_add(*s).min(MAX_DECIMAL_PRECISION), *s)
        }
        (T::Float, other) | (other, T::Float)
            if int_digits(other).is_some() || matches!(other, T::Decimal(..)) =>
        {
            T::Float
        }
        (T::Date | T::DateTime | T::Time, T::Date | T::DateTime | T::Time) => T::DateTime,
        (T::Bytes, _) | (_, T::Bytes) => T::Bytes,
        _ => T::Text,
    }
}

/// A column every branch gives the same type: the first branch's metadata,
/// widened to the longest text and the most fractional digits of any branch.
fn merged_metadata(head: ResultColumnMetadata, rest: &[&ColumnDef]) -> ResultColumnMetadata {
    // Two ENUMs, even of the same members, are text, as long as the longest.
    let plain = |about: ResultColumnMetadata| ResultColumnMetadata {
        members: None,
        character_max_length: about.character_max_length.or_else(|| {
            let lengths = about.members?.names.iter().map(|name| name.chars().count());
            let longest = match about.members?.set {
                true => (lengths.clone().sum::<usize>() + lengths.len()).saturating_sub(1),
                false => lengths.max()?,
            };
            u32::try_from(longest).ok()
        }),
        ..about
    };
    let mut metadata = match rest {
        [] => head,
        _ => plain(head),
    };
    for column in rest {
        let other = plain(column.result_metadata);
        metadata.character_max_length = metadata
            .character_max_length
            .zip(other.character_max_length)
            .map(|(a, b)| a.max(b));
        metadata.fractional_digits = metadata
            .fractional_digits
            .zip(other.fractional_digits)
            .map(|(a, b)| a.max(b));
        metadata.primary_key &= other.primary_key;
        metadata.unique_key &= other.unique_key;
        metadata.auto_increment &= other.auto_increment;
        metadata.hybrid |= other.hybrid;
        // A YEAR (or ZEROFILL) column only when every branch's is: `SELECT y
        // ... UNION SELECT 100000` was sent as a YEAR, which 100000 cannot be,
        // and the binary protocol dropped the connection mid-result.
        metadata.year &= other.year;
        metadata.bit = metadata
            .bit_width()
            .zip(other.bit_width())
            .map(|(a, b)| a.max(b));
        metadata.bit_item = None;
        metadata.zerofill &= other.zerofill;
        // An interval's text only when every branch's is, and then the
        // text MySQL writes to the set operation's temporary table.
        metadata.interval_text = metadata
            .interval_text
            .zip(other.interval_text)
            .map(|_| elyra_core::IntervalText::Stored);
        // Two FLOATs of the same `(M,D)` keep it; the sign and the zeros are
        // the columns' own.
        metadata.number = metadata
            .number
            .zip(other.number)
            .filter(|(a, b)| a.digits == b.digits && a.digits.is_some())
            .map(|(a, b)| elyra_core::DeclaredNumber {
                single: a.single && b.single,
                digits: a.digits,
                ..Default::default()
            });
        // An INT and a SMALLINT are an INT, as MySQL widens them; with a
        // BIGINT, a BIGINT.
        metadata.declared_int = metadata
            .declared_int
            .zip(other.declared_int)
            .map(|(a, b)| a.max(b));
    }
    metadata
}

fn max_digits(columns: &[&ColumnDef]) -> Option<u8> {
    columns
        .iter()
        .filter(|c| matches!(c.ty, ColumnType::DateTime | ColumnType::Time))
        .filter_map(|c| c.result_metadata.fractional_digits)
        .max()
}

/// Convert every value of `rows`, from a branch whose columns are `from`, to
/// the set operation's column types.
pub(crate) fn convert_rows(rows: &mut [Vec<Value>], from: &Schema, to: &Schema) {
    let changed: Vec<usize> = to
        .columns
        .iter()
        .enumerate()
        .filter(|(i, c)| from.columns.get(*i).is_none_or(|f| f.ty != c.ty))
        .map(|(i, _)| i)
        .collect();
    if changed.is_empty() {
        return;
    }
    for row in rows {
        for &i in &changed {
            if let Some(value) = row.get_mut(i) {
                let v = std::mem::replace(value, Value::Null);
                *value = convert(v, &to.columns[i].ty);
            }
        }
    }
}

/// `v` as a value of `ty`. A value that is already one stays as it is.
pub(crate) fn convert(v: Value, ty: &ColumnType) -> Value {
    use ColumnType as T;
    match (ty, v) {
        (_, Value::Null) => Value::Null,
        (T::Int, Value::Bool(b)) => Value::Int(i64::from(b)),
        (T::Decimal(_, scale), v) => rescale(
            match v {
                Value::Bool(b) => Value::Decimal(i128::from(b), 0),
                Value::Int(i) => Value::Decimal(i128::from(i), 0),
                Value::UInt(u) => Value::Decimal(i128::from(u), 0),
                other => other,
            },
            *scale,
        ),
        (T::Float, v @ (Value::Bool(_) | Value::Int(_) | Value::UInt(_) | Value::Decimal(..))) => {
            v.as_f64().map_or(v, Value::Float)
        }
        (T::DateTime, Value::Date(days)) => Value::DateTime(i64::from(days) * MICROS_PER_DAY),
        // A TIME is today at that time, as MySQL makes it a DATETIME.
        (T::DateTime, Value::Time(t)) => Value::DateTime(crate::predicate::today_micros() + t),
        (T::Text, Value::Text(s)) => Value::Text(s),
        (T::Text, Value::Json(s)) => Value::Text(s),
        (T::Text, v) => match v.to_wire_string() {
            Some(s) => Value::Text(s),
            None => v,
        },
        (T::Bytes, Value::Bytes(b)) => Value::Bytes(b),
        (T::Bytes, Value::Text(s) | Value::Json(s)) => Value::Bytes(s.into_bytes()),
        (T::Bytes, v) => match v.to_wire_string() {
            Some(s) => Value::Bytes(s.into_bytes()),
            None => v,
        },
        (_, v) => v,
    }
}

/// A DECIMAL with `scale` digits after the point: `5` is `5.00` in a
/// DECIMAL(10,2).
fn rescale(v: Value, scale: u8) -> Value {
    match v {
        Value::Decimal(units, from) if from != scale => {
            match elyra_core::value::rescale_decimal(units, from, scale) {
                Some(units) => Value::Decimal(units, scale),
                None => Value::Decimal(units, from),
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ColumnType as T;

    #[test]
    fn types_aggregate_as_mysql_aggregates_them() {
        assert_eq!(merge_types(&T::Bool, &T::Int), T::Int);
        assert_eq!(merge_types(&T::Int, &T::UInt), T::Decimal(20, 0));
        assert_eq!(merge_types(&T::Int, &T::Decimal(10, 2)), T::Decimal(21, 2));
        assert_eq!(
            merge_types(&T::Decimal(10, 2), &T::Decimal(20, 5)),
            T::Decimal(20, 5)
        );
        assert_eq!(merge_types(&T::Decimal(10, 2), &T::Float), T::Float);
        assert_eq!(merge_types(&T::Int, &T::Text), T::Text);
        assert_eq!(merge_types(&T::Date, &T::Time), T::DateTime);
        assert_eq!(merge_types(&T::Date, &T::Int), T::Text);
        assert_eq!(merge_types(&T::Json, &T::Text), T::Text);
        assert_eq!(merge_types(&T::Bytes, &T::Int), T::Bytes);
    }

    #[test]
    fn values_convert_to_the_aggregated_type() {
        assert_eq!(convert(Value::Bool(true), &T::Int), Value::Int(1));
        assert_eq!(convert(Value::Int(7), &T::Int), Value::Int(7));
        assert_eq!(
            convert(Value::Int(5), &T::Decimal(21, 2)),
            Value::Decimal(500, 2)
        );
        assert_eq!(
            convert(Value::Decimal(15, 1), &T::Decimal(21, 2)),
            Value::Decimal(150, 2)
        );
        assert_eq!(convert(Value::Int(5), &T::Text), Value::Text("5".into()));
        assert_eq!(
            convert(Value::Decimal(150, 2), &T::Text),
            Value::Text("1.50".into())
        );
        assert_eq!(
            convert(Value::Date(1), &T::DateTime),
            Value::DateTime(MICROS_PER_DAY)
        );
        assert_eq!(convert(Value::Null, &T::Text), Value::Null);
    }
}

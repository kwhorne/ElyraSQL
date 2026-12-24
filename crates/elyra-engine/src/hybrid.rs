//! The one type `COALESCE`, `IFNULL`, `IF`, `CASE`, `GREATEST` and `LEAST`
//! give their result, whichever argument it comes from.
//!
//! MySQL aggregates the types of the values such a function may return before
//! it runs, and converts the one it returns: `COALESCE(d, dt)` over a DATE and
//! a DATETIME is a DATETIME, `COALESCE(n, 'none')` text. ElyraSQL returned the
//! argument as it was and typed the column by the first value, so the next row
//! could hold a value its column cannot, and sending it ended the connection.
//!
//! The rules for two types are a set operation's (`uniontype`), which MySQL
//! aggregates the same way. What an argument's type is, is read off the
//! expression ([`static_type`]); where that is not known, the result is left
//! as it is and the column is typed by all of its values ([`settle`]).

use elyra_core::datetime as dt;
use elyra_core::{
    BitItem, ColumnDef, ColumnType, DeclaredInt, ResultColumnMetadata, Schema, Value,
};
use sqlparser::ast::{BinaryOperator, DataType, Expr, UnaryOperator, Value as SqlValue};

use crate::predicate::{self, function_arg_exprs};
use crate::uniontype;

/// How deep an expression is read for its type. An operand below it is of no
/// known type, so a row of nested `IF`s costs a bounded look at each level.
const MAX_DEPTH: usize = 32;

/// The largest precision of a DECIMAL.
const MAX_PRECISION: u8 = 65;

/// A type an expression has before it runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Typed {
    pub ty: ColumnType,
    /// Fractional digits of a DATETIME or TIME; `None` where not known.
    pub digits: Option<u8>,
    pub year: bool,
    pub declared_int: Option<DeclaredInt>,
    /// The width of a BIT: a number, and a binary string where text is read.
    pub bit: Option<u8>,
    /// The width of the BIT whose number it gives, which text shows as digits.
    pub bit_digits: Option<u8>,
}

impl Typed {
    fn new(ty: ColumnType) -> Self {
        Typed {
            ty,
            digits: None,
            year: false,
            declared_int: None,
            bit: None,
            bit_digits: None,
        }
    }

    fn of_column(ty: &ColumnType, metadata: &ResultColumnMetadata) -> Self {
        // An interval's text is text, though its value may still be a date.
        Typed {
            ty: ty.clone(),
            digits: metadata.fractional_digits,
            year: metadata.year,
            declared_int: metadata.declared_int,
            bit: match metadata.bit_item {
                Some(BitItem::Bytes(width)) => Some(width),
                _ => metadata.bit,
            },
            bit_digits: match metadata.bit_item {
                Some(BitItem::Digits(width)) => Some(width),
                _ => None,
            },
        }
    }

    /// Whether a reader of text gets a binary string.
    fn is_binary(&self) -> bool {
        self.ty == ColumnType::Bytes || self.bit.is_some()
    }

    fn is_date(&self) -> bool {
        matches!(self.ty, ColumnType::Date | ColumnType::DateTime)
    }

    /// Fractional digits, with none for a type that has none.
    fn precision(&self) -> Option<u8> {
        match self.ty {
            ColumnType::DateTime | ColumnType::Time => self.digits,
            _ => Some(0),
        }
    }

    /// The common type of a value of this type or of `other`.
    fn merge(self, other: &Typed) -> Typed {
        let same = self.ty == other.ty;
        let digits = self
            .precision()
            .zip(other.precision())
            .map(|(a, b)| a.max(b));
        let ty = match uniontype::merge_types(&self.ty, &other.ty) {
            ColumnType::Text if self.bit.or(other.bit).is_some() => ColumnType::Bytes,
            ty => ty,
        };
        Typed {
            ty,
            digits,
            bit: self.bit.zip(other.bit).map(|(a, b)| a.max(b)),
            bit_digits: match self.bit.zip(other.bit) {
                Some(_) => None,
                None => (self.bit.or(self.bit_digits))
                    .zip(other.bit.or(other.bit_digits))
                    .map(|(a, b)| a.max(b)),
            },
            year: same && self.year && other.year,
            declared_int: self
                .declared_int
                .zip(other.declared_int)
                .filter(|_| same)
                .map(|(a, b)| a.max(b)),
        }
    }
}

/// How a column an expression names is looked up.
type TypeOf<'a> = &'a dyn Fn(&Expr) -> Option<Typed>;

/// What an operand is to the common type.
enum Operand {
    /// A bare `NULL`, which has no say in it.
    Null,
    Of(Typed),
}

/// The expressions whose value `expr` may return, for one of the functions
/// whose result has a common type; `None` for anything else. `NULLIF` returns
/// only its first argument.
fn branches(expr: &Expr) -> Option<Vec<&Expr>> {
    match expr {
        Expr::Nested(e) => branches(e),
        Expr::Case {
            results,
            else_result,
            ..
        } => Some(results.iter().chain(else_result.as_deref()).collect()),
        Expr::Function(f) if f.name.0.len() == 1 => {
            let name = &f.name.0[0].value;
            let is = |n: &str| name.eq_ignore_ascii_case(n);
            let mut args = function_arg_exprs(f).ok()?;
            if is("coalesce") || is("ifnull") || is("nvl") || is("greatest") || is("least") {
                Some(args)
            } else if is("if") && args.len() == 3 {
                args.remove(0);
                Some(args)
            } else if is("nullif") && args.len() == 2 {
                args.truncate(1);
                Some(args)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether the function `expr` gives a BIT as MySQL's `IF`, `CASE` and
/// `NULLIF` do, which is still the BIT to a reader of text. `COALESCE`,
/// `IFNULL`, `GREATEST` and `LEAST` give its number.
fn keeps_bit(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(e) => keeps_bit(e),
        Expr::Case { .. } => true,
        Expr::Function(f) => {
            let is = |n: &str| f.name.0[0].value.eq_ignore_ascii_case(n);
            is("if") || is("nullif")
        }
        _ => false,
    }
}

/// The common type of `exprs`, `NULL`s aside. `None` when one is not known.
fn common<'e>(
    exprs: impl IntoIterator<Item = &'e Expr>,
    column: TypeOf<'_>,
    depth: usize,
) -> Option<Operand> {
    let mut merged: Option<Typed> = None;
    for e in exprs {
        let Operand::Of(typed) = operand(e, column, depth)? else {
            continue;
        };
        merged = Some(match merged {
            None => typed,
            Some(m) => m.merge(&typed),
        });
    }
    Some(merged.map_or(Operand::Null, Operand::Of))
}

fn static_type(expr: &Expr, column: TypeOf<'_>, depth: usize) -> Option<Typed> {
    match operand(expr, column, depth)? {
        Operand::Of(typed) => Some(typed),
        Operand::Null => None,
    }
}

/// The type of `expr` before it runs, by MySQL's rules; `None` where they are
/// not covered here.
fn operand(expr: &Expr, column: TypeOf<'_>, depth: usize) -> Option<Operand> {
    use ColumnType as T;
    let depth = depth.checked_sub(1)?;
    let known = |ty| Some(Operand::Of(Typed::new(ty)));
    match expr {
        // What `fullgroup::strip_any_value` leaves of `ANY_VALUE(b)`.
        Expr::Nested(e) if matches!(e.as_ref(), Expr::Nested(_)) => {
            return Some(match operand(e, column, depth)? {
                Operand::Of(typed) if typed.bit.is_some() => Operand::Of(Typed {
                    bit: None,
                    bit_digits: typed.bit,
                    ..typed
                }),
                operand => operand,
            });
        }
        Expr::Nested(e) => return operand(e, column, depth),
        // `+b` is `b`.
        Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr: e,
        } if static_type(e, column, depth).is_some_and(|typed| typed.bit.is_some()) => {
            return operand(e, column, depth)
        }
        Expr::Collate { expr: e, .. } => {
            let field = predicate::field(expr);
            if let Some(predicate::Field::Bit(width) | predicate::Field::BitItem(width)) = field {
                return Some(Operand::Of(Typed {
                    bit: Some(width),
                    ..Typed::new(T::UInt)
                }));
            }
            return operand(e, column, depth);
        }
        Expr::Value(value) => {
            return match value {
                SqlValue::Null => Some(Operand::Null),
                SqlValue::Number(n, _) => known(number_type(n)),
                SqlValue::Boolean(_) => known(T::Int),
                SqlValue::SingleQuotedString(_) | SqlValue::DoubleQuotedString(_) => known(T::Text),
                SqlValue::HexStringLiteral(_) => known(T::Bytes),
                _ => None,
            }
        }
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => return column(expr).map(Operand::Of),
        _ => {}
    }
    if let Expr::Function(f) = expr {
        if let Some(value) = crate::uservar::typed_as(f) {
            return Some(match operand(value, column, depth)? {
                // Assigned as its text.
                Operand::Of(typed) if matches!(typed.ty, T::Date | T::DateTime | T::Time) => {
                    Operand::Of(Typed::new(T::Text))
                }
                // A BIT as its number.
                Operand::Of(typed) if typed.bit.is_some() => Operand::Of(Typed::new(typed.ty)),
                operand => operand,
            });
        }
    }
    if let Some(branches) = branches(expr) {
        return Some(match common(branches, column, depth)? {
            // Their value is a number's, not the column's own.
            Operand::Of(typed) if typed.bit.is_some() && !keeps_bit(expr) => Operand::Of(Typed {
                bit: None,
                bit_digits: typed.bit,
                ..typed
            }),
            operand => operand,
        });
    }
    // A date, a time or an interval, where `predicate` types one.
    let as_column = |e: &Expr| {
        column(e).map(|t| {
            let mut c = ColumnDef::new(String::new(), t.ty, true);
            c.result_metadata.fractional_digits = t.digits;
            c
        })
    };
    if predicate::is_interval_text(expr, &as_column) {
        return known(T::Text);
    }
    if let Some((ty, digits)) = predicate::static_temporal_type(expr, &as_column) {
        return Some(Operand::Of(Typed {
            digits: Some(digits),
            ..Typed::new(ty)
        }));
    }
    if crate::aggregate::is_predicate(expr) {
        return known(T::Int);
    }
    match expr {
        Expr::Cast { data_type, .. }
        | Expr::Convert {
            data_type: Some(data_type),
            ..
        } => {
            let ty = cast_type(data_type)?;
            let year = matches!(data_type, DataType::Custom(name, _)
                if crate::exec::is_year_type(name));
            Some(Operand::Of(Typed {
                year,
                ..Typed::new(ty)
            }))
        }
        Expr::Substring { expr, .. } | Expr::Trim { expr, .. } => {
            let binary = static_type(expr, column, depth).is_some_and(|t| t.is_binary());
            known(if binary { T::Bytes } else { T::Text })
        }
        Expr::Convert {
            charset: Some(charset),
            ..
        } => known(match charset.0.last() {
            Some(name) if name.value.eq_ignore_ascii_case("binary") => T::Bytes,
            _ => T::Text,
        }),
        Expr::Extract { .. } | Expr::Position { .. } => known(T::Int),
        Expr::Ceil { expr, .. } | Expr::Floor { expr, .. } => {
            known(match number(expr, column, depth)? {
                T::Decimal(p, s) if p.saturating_sub(s) > 18 => T::Decimal(p - s, 0),
                T::Decimal(..) | T::Bool => T::Int,
                ty => ty,
            })
        }
        Expr::UnaryOp {
            op: UnaryOperator::Minus | UnaryOperator::Plus,
            expr,
        } => known(match number(expr, column, depth)? {
            T::UInt | T::Bool => T::Int,
            ty => ty,
        }),
        Expr::BinaryOp { left, op, right } if makes_bytes(left, op, right, column, depth) => {
            known(T::Bytes)
        }
        Expr::UnaryOp {
            op: UnaryOperator::PGBitwiseNot,
            expr,
        } => known(match operand(expr, column, depth)? {
            Operand::Of(typed) if typed.ty == T::Bytes => T::Bytes,
            _ => T::UInt,
        }),
        Expr::BinaryOp { left, op, right } => {
            let number = |e: &Expr| number(e, column, depth);
            // `NULL DIV 1` is an integer.
            if *op == BinaryOperator::MyIntegerDivide {
                let unsigned = |e: &Expr| number(e) == Some(T::UInt);
                return known(match unsigned(left) || unsigned(right) {
                    true => T::UInt,
                    false => T::Int,
                });
            }
            known(arithmetic(op, number(left)?, number(right)?)?)
        }
        Expr::Function(f) if crate::storedfn::return_column(f).is_some() => {
            let column = crate::storedfn::return_column(f)?;
            Some(Operand::Of(Typed::of_column(
                &column.ty,
                &column.result_metadata,
            )))
        }
        Expr::Function(f) if f.name.0.len() == 1 => {
            let name = f.name.0[0].value.to_ascii_lowercase();
            if let Some(read) = binary_with(&name) {
                let args = function_arg_exprs(f).ok()?;
                let read = args.get(read.start..read.end.min(args.len()));
                if read
                    .unwrap_or(&[])
                    .iter()
                    .any(|e| static_type(e, column, depth).is_some_and(|typed| typed.is_binary()))
                {
                    return known(T::Bytes);
                }
            }
            if let Some(ty) = function_type(&name) {
                return known(ty);
            }
            let args = function_arg_exprs(f).ok()?;
            if let ("mod", [a, b]) = (name.as_str(), args.as_slice()) {
                let number = |e: &Expr| number(e, column, depth);
                return known(arithmetic(&BinaryOperator::Modulo, number(a)?, number(b)?)?);
            }
            if name == "unix_timestamp" {
                let Some(arg) = args.first() else {
                    return known(T::Int);
                };
                return known(match predicate::unix_digits(arg, &as_column)? {
                    0 => T::Int,
                    n => T::Decimal(11 + n, n),
                });
            }
            let first = match operand(args.first()?, column, depth) {
                Some(Operand::Of(typed)) => Some(typed),
                Some(Operand::Null) if !matches!(name.as_str(), "min" | "max" | "any_value") => {
                    Some(Typed::new(T::Float))
                }
                _ => None,
            };
            match name.as_str() {
                "min" | "max" | "any_value" => first.map(Operand::Of),
                "abs" => known(numeric(first?)),
                "ceil" | "ceiling" | "floor" => known(match numeric(first?) {
                    T::Decimal(p, s) if p.saturating_sub(s) > 18 => T::Decimal(p - s, 0),
                    T::Decimal(..) => T::Int,
                    ty => ty,
                }),
                "round" | "truncate" => match (numeric(first?), args.get(1)) {
                    (T::Decimal(p, s), None) => known(T::Decimal(p.saturating_sub(s).max(1), 0)),
                    (T::Decimal(p, s), Some(Expr::Value(SqlValue::Number(n, _)))) => {
                        let n = n.parse::<u8>().ok()?.min(s);
                        known(T::Decimal(p.saturating_sub(s - n).max(1), n))
                    }
                    (T::Decimal(..), Some(_)) => None,
                    (ty, _) => known(ty),
                },
                _ => None,
            }
        }
        _ => None,
    }
}

/// The type `expr` has as a number; a bare NULL is a DOUBLE.
fn number(expr: &Expr, column: TypeOf<'_>, depth: usize) -> Option<ColumnType> {
    Some(match operand(expr, column, depth)? {
        Operand::Of(typed) => numeric(typed),
        Operand::Null => ColumnType::Float,
    })
}

/// The type of a number as written: an integer, a DECIMAL with a point, a
/// DOUBLE with an exponent.
fn number_type(n: &str) -> ColumnType {
    if n.contains(['e', 'E']) {
        return ColumnType::Float;
    }
    match n.split_once('.') {
        Some((whole, fraction)) => {
            let scale = fraction.len().min(30) as u8;
            let whole = whole.len().min(usize::from(MAX_PRECISION - scale)) as u8;
            ColumnType::Decimal((whole + scale).max(1), scale)
        }
        None if n.parse::<i64>().is_ok() => ColumnType::Int,
        None if n.parse::<u64>().is_ok() => ColumnType::UInt,
        None => ColumnType::Decimal(n.len().min(usize::from(MAX_PRECISION)) as u8, 0),
    }
}

pub(crate) fn cast_type(ty: &DataType) -> Option<ColumnType> {
    use sqlparser::ast::ExactNumberInfo as N;
    use DataType as D;
    let small = |n: &u64| u8::try_from(*n).ok();
    Some(match ty {
        D::Char(_) | D::Varchar(_) | D::Text | D::Nvarchar(_) | D::Character(_) => ColumnType::Text,
        D::Binary(_) | D::Varbinary(_) | D::Blob(_) => ColumnType::Bytes,
        D::Decimal(info) | D::Dec(info) | D::Numeric(info) => match info {
            N::None => ColumnType::Decimal(10, 0),
            N::Precision(p) => ColumnType::Decimal(small(p)?, 0),
            N::PrecisionAndScale(p, s) => ColumnType::Decimal(small(p)?, small(s)?),
        },
        D::Double | D::DoublePrecision | D::Float(_) | D::Real => ColumnType::Float,
        D::JSON => ColumnType::Json,
        D::Custom(name, _) if crate::exec::is_year_type(name) => ColumnType::Int,
        D::Custom(name, _) => {
            let name = name.0.last()?.value.to_ascii_lowercase();
            match name.as_str() {
                "signed" => ColumnType::Int,
                "unsigned" => ColumnType::UInt,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// What a type is to arithmetic: text a DOUBLE, a date the number it reads as.
fn numeric(typed: Typed) -> ColumnType {
    use ColumnType as T;
    match typed.ty {
        T::Text | T::Bytes | T::Json | T::Vector(_) => T::Float,
        T::Date => T::Int,
        T::DateTime | T::Time => match typed.digits {
            Some(0) => T::Int,
            digits => T::Decimal(20, digits.unwrap_or(6)),
        },
        ty => ty,
    }
}

/// Whether a bit operator works on the bytes of its operands.
fn makes_bytes(
    left: &Expr,
    op: &BinaryOperator,
    right: &Expr,
    column: &dyn Fn(&Expr) -> Option<Typed>,
    depth: usize,
) -> bool {
    use BinaryOperator as B;
    let bytes =
        |e: &Expr| static_type(e, column, depth).is_some_and(|typed| typed.ty == ColumnType::Bytes);
    match op {
        B::BitwiseAnd | B::BitwiseOr | B::BitwiseXor => bytes(left) && bytes(right),
        B::PGBitwiseShiftLeft | B::PGBitwiseShiftRight => bytes(left),
        _ => false,
    }
}

fn arithmetic(op: &BinaryOperator, a: ColumnType, b: ColumnType) -> Option<ColumnType> {
    use BinaryOperator as B;
    use ColumnType as T;
    let unsigned = a == T::UInt || b == T::UInt;
    let integer = if unsigned { T::UInt } else { T::Int };
    if crate::bits::is_bitwise(op) {
        return Some(T::UInt);
    }
    if !predicate::is_arithmetic(op) {
        return None;
    }
    if matches!(op, B::MyIntegerDivide) {
        return Some(integer);
    }
    if a == T::Float || b == T::Float {
        return Some(T::Float);
    }
    let parts = |t: &T| match t {
        T::Decimal(p, s) => (*p, *s),
        T::UInt => (20, 0),
        _ => (19, 0),
    };
    let ((p1, s1), (p2, s2)) = (parts(&a), parts(&b));
    let exact = |whole: u8, scale: u8| {
        let scale = scale.min(30);
        T::Decimal(whole.saturating_add(scale).clamp(1, MAX_PRECISION), scale)
    };
    let (w1, w2) = (p1.saturating_sub(s1), p2.saturating_sub(s2));
    let decimal = matches!(a, T::Decimal(..)) || matches!(b, T::Decimal(..));
    Some(match op {
        // `div_precision_increment`, 4.
        B::Divide => exact(w1.saturating_add(s2), s1.saturating_add(4)),
        _ if !decimal => integer,
        B::Multiply => exact(w1.saturating_add(w2), s1.saturating_add(s2)),
        _ => exact(w1.max(w2).saturating_add(1), s1.max(s2)),
    })
}

/// A function whose type does not depend on its arguments. Those that give a
/// date or time are `predicate`'s to type.
fn function_type(name: &str) -> Option<ColumnType> {
    Some(match name {
        "concat" | "concat_ws" | "lower" | "lcase" | "upper" | "ucase" | "substring" | "substr"
        | "mid" | "left" | "right" | "trim" | "ltrim" | "rtrim" | "replace" | "reverse"
        | "repeat" | "lpad" | "rpad" | "space" | "elt" | "date_format" | "time_format"
        | "format" | "hex" | "bin" | "oct" | "conv" | "md5" | "sha" | "sha1" | "sha2" | "quote"
        | "dayname" | "monthname" | "json_unquote" | "json_type" | "json_quote" | "uuid"
        | "user" | "current_user" | "session_user" | "system_user" | "database" | "schema"
        | "version" | "group_concat" | "substring_index" | "soundex" | "inet_ntoa"
        | "inet6_ntoa" | "insert" | "make_set" | "export_set" | "bin_to_uuid" | "to_base64"
        | "format_bytes" | "format_pico_time" | "get_format" | "regexp_substr"
        | "regexp_replace" | "collation" | "charset" => ColumnType::Text,
        "unhex" | "char" | "inet6_aton" | "uuid_to_bin" | "random_bytes" | "from_base64"
        | "compress" | "uncompress" | "aes_encrypt" | "aes_decrypt" => ColumnType::Bytes,
        "inet_aton" | "uuid_short" | "crc32" => ColumnType::UInt,
        "length"
        | "char_length"
        | "character_length"
        | "octet_length"
        | "bit_length"
        | "ascii"
        | "ord"
        | "locate"
        | "instr"
        | "position"
        | "field"
        | "find_in_set"
        | "strcmp"
        | "month"
        | "day"
        | "dayofmonth"
        | "dayofweek"
        | "dayofyear"
        | "hour"
        | "minute"
        | "second"
        | "microsecond"
        | "week"
        | "weekday"
        | "weekofyear"
        | "quarter"
        | "yearweek"
        | "datediff"
        | "timestampdiff"
        | "to_days"
        | "to_seconds"
        | "sign"
        | "count"
        | "isnull"
        | "json_length"
        | "json_depth"
        | "json_valid"
        | "json_contains"
        | "json_overlaps"
        | "json_contains_path"
        | "coercibility"
        | "bit_count"
        | "time_to_sec"
        | "period_add"
        | "period_diff"
        | "is_ipv4"
        | "is_ipv6"
        | "is_ipv4_compat"
        | "is_ipv4_mapped"
        | "is_uuid"
        | "regexp_like"
        | "regexp_instr"
        | "interval"
        | "sleep"
        | "benchmark"
        | "uncompressed_length" => ColumnType::Int,
        "sqrt" | "exp" | "ln" | "log" | "log2" | "log10" | "pow" | "power" | "sin" | "cos"
        | "tan" | "asin" | "acos" | "atan" | "atan2" | "cot" | "pi" | "rand" | "radians"
        | "degrees" => ColumnType::Float,
        "json_extract"
        | "json_object"
        | "json_array"
        | "json_set"
        | "json_insert"
        | "json_replace"
        | "json_remove"
        | "json_merge_patch"
        | "json_merge_preserve"
        | "json_arrayagg"
        | "json_objectagg"
        | "json_array_append"
        | "json_array_insert"
        | "json_search"
        | "json_keys" => ColumnType::Json,
        _ => return None,
    })
}

/// The arguments of the string function `name` of which a binary one makes the
/// result binary; `None` for a function whose result is never.
fn binary_with(name: &str) -> Option<std::ops::Range<usize>> {
    Some(match name {
        "concat" | "concat_ws" => 0..usize::MAX,
        "elt" | "make_set" => 1..usize::MAX,
        "export_set" => 1..4,
        "lower" | "lcase" | "upper" | "ucase" | "substring" | "substr" | "mid" | "left"
        | "right" | "trim" | "ltrim" | "rtrim" | "replace" | "reverse" | "repeat" | "lpad"
        | "rpad" | "insert" | "substring_index" | "soundex" => 0..1,
        _ => return None,
    })
}

/// The type of a column of `schema`, as the row evaluator resolves it.
fn in_schema(expr: &Expr, schema: &Schema) -> Option<Typed> {
    let index = predicate::column_index(expr, schema)?;
    let column = schema.columns.get(index)?;
    Some(Typed::of_column(&column.ty, &column.result_metadata))
}

/// `v`, the value of `from`, one of the `branches` a function may return, as
/// a value of their common type. As it is where that is not known.
///
/// Runs for every row; see [`is_settled`] for the shapes that return first.
#[inline]
pub(crate) fn unify(v: Value, from: &Expr, branches: &[&Expr], schema: &Schema) -> Value {
    if is_settled(&v, from, branches.iter().copied(), schema) {
        return v;
    }
    unify_unsettled(v, from, branches, schema)
}

/// Whether `v`, the value of `from`, is of the branches' common type as it
/// is, by a look that costs no more than finding a column: text among
/// anything but bytes, a number beside integer literals (`COALESCE(n, 0)`),
/// and a column beside columns of its type.
#[inline]
pub(crate) fn is_settled<'e>(
    v: &Value,
    from: &Expr,
    mut branches: impl Iterator<Item = &'e Expr>,
    schema: &Schema,
) -> bool {
    match v {
        Value::Null | Value::Text(_) | Value::Bytes(_) | Value::Vector(_) => return true,
        Value::Json(_) | Value::Bool(_) => return false,
        _ => {}
    }
    branches.all(|e| {
        std::ptr::eq(e, from)
            || match e {
                Expr::Value(SqlValue::Null) => true,
                Expr::Value(SqlValue::Number(n, _)) => {
                    matches!(v, Value::Int(_) | Value::Decimal(..) | Value::Float(_))
                        && n.len() < 19
                        && n.bytes().all(|b| b.is_ascii_digit())
                }
                Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
                    predicate::column_index(e, schema)
                        .and_then(|i| schema.columns.get(i))
                        .is_some_and(|c| is_native(&c.ty, v))
                }
                _ => false,
            }
    })
}

/// Whether `v` is what a column of type `ty` holds.
fn is_native(ty: &ColumnType, v: &Value) -> bool {
    use ColumnType as T;
    match (ty, v) {
        (T::Decimal(_, scale), Value::Decimal(_, own)) => scale == own,
        (T::Int, Value::Int(_))
        | (T::UInt, Value::UInt(_))
        | (T::Float, Value::Float(_))
        | (T::Date, Value::Date(_))
        | (T::DateTime, Value::DateTime(_))
        | (T::Time, Value::Time(_)) => true,
        _ => false,
    }
}

#[inline(never)]
fn unify_unsettled(v: Value, from: &Expr, branches: &[&Expr], schema: &Schema) -> Value {
    let column = |e: &Expr| in_schema(e, schema);
    let Some(Operand::Of(target)) = common(branches.iter().copied(), &column, MAX_DEPTH) else {
        return v;
    };
    let own = match target.ty {
        // Only text shows its own digits, or a year's four.
        ColumnType::Text | ColumnType::Bytes => static_type(from, &column, MAX_DEPTH),
        _ => None,
    };
    convert(v, own.as_ref(), &target.ty)
}

/// [`unify`] for a branch of `IF` or `CASE`, which MySQL converts to the
/// common type but for a DECIMAL's scale: `IF(c, 1, 2.50)` is `1`, where
/// `COALESCE(1, 2.50)` is `1.00`.
pub(crate) fn unify_branch(v: Value, from: &Expr, branches: &[&Expr], schema: &Schema) -> Value {
    let scale = match &v {
        Value::Int(_) | Value::UInt(_) | Value::Bool(_) => 0,
        Value::Decimal(_, scale) => *scale,
        _ => return unify(v, from, branches, schema),
    };
    if is_settled(&v, from, branches.iter().copied(), schema) {
        return v;
    }
    match unify_unsettled(v, from, branches, schema) {
        Value::Decimal(units, wider) if wider > scale => {
            Value::Decimal(units / 10_i128.pow(u32::from(wider - scale)), scale)
        }
        v => v,
    }
}

/// Whether `ty` is text.
pub(crate) fn is_text_type(ty: &DataType) -> bool {
    cast_type(ty) == Some(ColumnType::Text)
}

/// Whether a cast to `ty` makes a number.
pub(crate) fn is_number_type(ty: &DataType) -> bool {
    matches!(
        cast_type(ty),
        Some(ColumnType::Int | ColumnType::UInt | ColumnType::Float | ColumnType::Decimal(..))
    )
}

/// The functions that read their arguments as text.
pub(crate) fn reads_text(name: &str) -> bool {
    matches!(
        name,
        "concat"
            | "concat_ws"
            | "lower"
            | "lcase"
            | "upper"
            | "ucase"
            | "substring"
            | "substr"
            | "mid"
            | "left"
            | "right"
            | "trim"
            | "ltrim"
            | "rtrim"
            | "replace"
            | "reverse"
            | "repeat"
            | "lpad"
            | "rpad"
            | "substring_index"
            | "length"
            | "char_length"
            | "character_length"
            | "octet_length"
            | "bit_length"
            | "instr"
            | "locate"
            | "hex"
            | "md5"
            | "sha"
            | "sha1"
            | "sha2"
            | "crc32"
            | "quote"
            | "insert"
            | "elt"
            | "make_set"
            | "export_set"
            | "soundex"
            | "to_base64"
            | "compress"
            | "aes_encrypt"
            | "aes_decrypt"
            | "regexp_like"
            | "regexp_instr"
            | "regexp_substr"
            | "regexp_replace"
    )
}

/// `v`, the value of `expr`, for a reader of text: a DATETIME(3) is written
/// with its three digits. Any other value is as it was.
pub(crate) fn temporal_text(v: Value, expr: &Expr, schema: &Schema) -> Value {
    if !matches!(v, Value::DateTime(_) | Value::Time(_)) {
        return v;
    }
    match static_type(expr, &|e| in_schema(e, schema), MAX_DEPTH) {
        Some(own) if own.digits.is_some_and(|n| n > 0) => convert(v, Some(&own), &ColumnType::Text),
        _ => v,
    }
}

/// The bytes of a BIT of `width` bits: as many as hold it.
pub(crate) fn bit_bytes(bits: u64, width: u8) -> Vec<u8> {
    let from = 8 - usize::from(width.div_ceil(8).clamp(1, 8));
    bits.to_be_bytes()[from..].to_vec()
}

/// The width of the BIT that `expr` is; `None` for anything else.
pub(crate) fn bit_width(expr: &Expr, schema: &Schema) -> Option<u8> {
    bit_type(expr, schema)?.bit
}

/// Whether `expr` is a BIT, or gives the number of one (`COALESCE(b, c)`).
pub(crate) fn is_bit(expr: &Expr, schema: &Schema) -> bool {
    bit_type(expr, schema).is_some_and(|typed| bit_item(&typed).is_some())
}

/// The type of `expr`, unless it is plain that it is no BIT.
fn bit_type(expr: &Expr, schema: &Schema) -> Option<Typed> {
    let bit = |c: &ColumnDef| c.result_metadata.bit_width().is_some();
    if !schema.columns.iter().any(bit) && !holds_bit(expr) {
        return None;
    }
    static_type(expr, &|e| in_schema(e, schema), MAX_DEPTH)
}

/// [`bit_text`] for a document, in which `COALESCE(b, c)` is a BIT of its
/// digits.
pub(crate) fn bit_json(v: Value, expr: &Expr, schema: &Schema, row: &[Value]) -> Value {
    match bit_text(v, expr, schema, row) {
        Value::UInt(bits) if is_bit(expr, schema) => Value::Bytes(bits.to_string().into_bytes()),
        v => v,
    }
}

/// Whether `GROUP_CONCAT` joins the bytes of the BIT `expr` is: not of one
/// that `IF` or `COALESCE` gives, whose digits it joins.
pub(crate) fn joins_bytes(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(e) => joins_bytes(e),
        e => branches(e).is_none(),
    }
}

/// Whether a value put in the place of a subquery or a variable in `expr` is
/// a BIT.
fn holds_bit(expr: &Expr) -> bool {
    use std::ops::ControlFlow;
    match expr {
        Expr::Nested(e) => holds_bit(e),
        Expr::Collate { .. } => predicate::is_bit_field(expr),
        Expr::Function(_) | Expr::Case { .. } => {
            sqlparser::ast::visit_expressions(expr, |e| match predicate::is_bit_field(e) {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            })
            .is_break()
        }
        _ => false,
    }
}

/// A BIT's value (`v`, of `expr` over `row`) as the binary string it is to a
/// reader of text: `CONCAT(b)` over 65 is `A`. Any other value is as it was.
pub(crate) fn bit_text(v: Value, expr: &Expr, schema: &Schema, row: &[Value]) -> Value {
    match v {
        Value::UInt(bits) => match bit_width(expr, schema) {
            Some(width) => match own_width(expr, schema, row) {
                Own::Bytes(width) => Value::Bytes(bit_bytes(bits, width)),
                Own::Digits => v,
                Own::Unknown => Value::Bytes(bit_bytes(bits, width)),
            },
            None => v,
        },
        v => v,
    }
}

/// How the branch of an `IF` or `CASE` that gives its value shows a BIT.
enum Own {
    Bytes(u8),
    Digits,
    Unknown,
}

/// `IF(c, b8, b16)` is the bytes of the one it gives, not those of the wider.
fn own_width(expr: &Expr, schema: &Schema, row: &[Value]) -> Own {
    let mut expr = expr;
    while let Some(branch) = chosen(expr, schema, row) {
        expr = branch;
    }
    match static_type(expr, &|e| in_schema(e, schema), MAX_DEPTH) {
        Some(Typed {
            bit: Some(width), ..
        }) => Own::Bytes(width),
        Some(Typed {
            bit_digits: Some(_),
            ..
        }) => Own::Digits,
        _ => Own::Unknown,
    }
}

/// The branch `expr` gives the value of over `row`, when it is an `IF`, `CASE`
/// or `NULLIF`.
fn chosen<'e>(expr: &'e Expr, schema: &Schema, row: &[Value]) -> Option<&'e Expr> {
    let holds = |e: &Expr| predicate::matches(e, schema, row).unwrap_or(false);
    match expr {
        Expr::Nested(e) => Some(e),
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            let met = conditions.iter().position(|condition| match operand {
                None => holds(condition),
                Some(operand) => holds(&Expr::BinaryOp {
                    left: operand.clone(),
                    op: BinaryOperator::Eq,
                    right: Box::new(condition.clone()),
                }),
            });
            met.map_or(else_result.as_deref(), |at| results.get(at))
        }
        Expr::Function(_) if keeps_bit(expr) => {
            let Expr::Function(f) = expr else { return None };
            match function_arg_exprs(f).ok()?.as_slice() {
                [condition, yes, no] => Some(if holds(condition) { *yes } else { *no }),
                [first, _] => Some(*first),
                _ => None,
            }
        }
        _ => None,
    }
}

/// [`bit_text`] for a regular expression, which takes a BIT with text where it
/// refuses any other binary string.
pub(crate) fn bit_pattern(v: Value, expr: &Expr, schema: &Schema, row: &[Value]) -> Value {
    match bit_text(v, expr, schema, row) {
        Value::Bytes(bytes) if bit_width(expr, schema).is_some() => {
            Value::Text(String::from_utf8_lossy(&bytes).into_owned())
        }
        v => v,
    }
}

/// `v`, the value of `expr`, as a reader of text gets it (see
/// [`temporal_text`] and [`bit_text`]).
pub(crate) fn text_value(v: Value, expr: &Expr, schema: &Schema, row: &[Value]) -> Value {
    temporal_text(bit_text(v, expr, schema, row), expr, schema)
}

/// `v`, of type `own` where known, as a value of `ty`.
fn convert(v: Value, own: Option<&Typed>, ty: &ColumnType) -> Value {
    if let (ColumnType::Bytes, Value::UInt(bits), Some(Typed { bit: Some(n), .. })) = (ty, &v, own)
    {
        return Value::Bytes(bit_bytes(*bits, *n));
    }
    if matches!(ty, ColumnType::Text | ColumnType::Bytes) {
        let text = match (&v, own) {
            (
                Value::DateTime(t),
                Some(Typed {
                    digits: Some(n), ..
                }),
            ) => Some(dt::format_datetime_digits(*t, *n)),
            (
                Value::Time(t),
                Some(Typed {
                    digits: Some(n), ..
                }),
            ) => Some(dt::format_time_digits(*t, *n)),
            (Value::Int(y), Some(Typed { year: true, .. })) => Some(format!("{y:04}")),
            _ => None,
        };
        if let Some(text) = text {
            return uniontype::convert(Value::Text(text), ty);
        }
    }
    uniontype::convert(v, ty)
}

/// `GREATEST` (or `LEAST`) of `values`, the values of `args`: the one MySQL
/// picks, of their common type. `None` when a type is not known, which leaves
/// the values to compare as they are.
///
/// With a DATE or DATETIME among the arguments MySQL compares them as dates
/// (see [`extreme_date`]), with a string among them as strings
/// (`GREATEST(2, '10')` is `2`), and as numbers else.
pub(crate) fn extreme(
    greatest: bool,
    values: &[Value],
    args: &[&Expr],
    schema: &Schema,
) -> Option<Value> {
    if values.iter().any(Value::is_null) {
        return Some(Value::Null);
    }
    // Integers are of one type and compare as they are.
    if values.iter().all(|v| matches!(v, Value::Int(_))) && !args.iter().any(|e| may_differ(e)) {
        return None;
    }
    let column = |e: &Expr| in_schema(e, schema);
    let types = args
        .iter()
        .map(|e| static_type(e, &column, MAX_DEPTH))
        .collect::<Option<Vec<_>>>()?;
    let target = types.iter().skip(1).fold(types[0].clone(), Typed::merge);
    if types.iter().any(Typed::is_date)
        && !matches!(target.ty, ColumnType::Date | ColumnType::DateTime)
    {
        return Some(extreme_date(greatest, values, &types, &target.ty));
    }
    let keys: Vec<Value> = values
        .iter()
        .zip(&types)
        .map(|(v, own)| {
            // JSON compares as its text: GREATEST('"a"', '1') is '1'.
            let ty = match target.ty {
                ColumnType::Json => &ColumnType::Text,
                ref ty => ty,
            };
            convert(v.clone(), Some(own), ty)
        })
        .collect();
    let best = pick(greatest, keys.len(), |i, j| {
        predicate::compare_under(&keys[i], &keys[j], || {
            crate::collationfn::among(args.iter().copied(), schema)
        })
    });
    Some(convert(
        values[best].clone(),
        Some(&types[best]),
        &target.ty,
    ))
}

/// The index of the greatest of `n` values, the last of equals, or of the
/// least, the first of them.
fn pick(
    greatest: bool,
    n: usize,
    compare: impl Fn(usize, usize) -> Option<std::cmp::Ordering>,
) -> usize {
    use std::cmp::Ordering;
    (1..n).fold(0, |best, i| match compare(i, best) {
        Some(Ordering::Less) if !greatest => i,
        Some(Ordering::Equal | Ordering::Greater) if greatest => i,
        _ => best,
    })
}

/// `GREATEST` or `LEAST` of a DATE or DATETIME and values of other types, as
/// MySQL picks one: by the date each reads as, given in a date's own form
/// (`LEAST(d, '2024-1-5')` is `2024-01-05`). What reads as no date is never
/// the greatest, and makes `LEAST` compare them all as text.
fn extreme_date(greatest: bool, values: &[Value], types: &[Typed], ty: &ColumnType) -> Value {
    let read: Vec<Option<i64>> = values
        .iter()
        .map(|v| match v {
            Value::Time(t) => Some(predicate::today_micros().saturating_add(*t)),
            Value::Text(s) => dt::read_datetime(s).map(|r| r.micros),
            Value::Date(_) | Value::DateTime(_) => v.read_datetime().map(|r| r.micros),
            // A number is read as its text: 20240105 is a date, 101 is not.
            other => other
                .to_wire_string()
                .and_then(|s| dt::read_datetime(&s))
                .map(|r| r.micros),
        })
        .collect();
    if !greatest && read.contains(&None) {
        let texts: Vec<Value> = values
            .iter()
            .zip(types)
            .map(|(v, own)| convert(v.clone(), Some(own), &ColumnType::Text))
            .collect();
        let best = pick(false, texts.len(), |i, j| texts[i].compare(&texts[j]));
        return uniontype::convert(texts[best].clone(), ty);
    }
    let best = pick(greatest, read.len(), |i, j| Some(read[i].cmp(&read[j])));
    let micros = read[best].unwrap_or(0);
    let text = if types.iter().any(|t| t.ty == ColumnType::DateTime) {
        // A DATETIME is written with the most digits any of them may have:
        // six for text.
        let digits = types.iter().map(|t| match t.ty {
            ColumnType::DateTime | ColumnType::Time => t.digits.unwrap_or(0),
            ColumnType::Decimal(_, scale) => scale.min(6),
            ColumnType::Date | ColumnType::Int | ColumnType::UInt | ColumnType::Bool => 0,
            _ => 6,
        });
        dt::format_datetime_digits(micros, digits.max().unwrap_or(0))
    } else {
        dt::format_date(micros.div_euclid(86_400_000_000) as i32)
    };
    uniontype::convert(Value::Text(text), ty)
}

/// Whether an integer value of `expr` may be of a type other than an integer
/// one: anything but a column or a literal, whose value says what it is.
fn may_differ(expr: &Expr) -> bool {
    !matches!(
        expr,
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_)
    )
}

/// The type a result column of `expr` has when `expr` is one of these
/// functions and its common type is known.
pub(crate) fn column_type(expr: &Expr, column: predicate::ColumnOf<'_>) -> Option<Typed> {
    let called = matches!(expr, Expr::Function(f) if crate::storedfn::of_call(f).is_some());
    if !called && !predicate::is_bit_field(expr) {
        branches(expr)?;
    }
    let column = |e: &Expr| column(e).map(|c| Typed::of_column(&c.ty, &c.result_metadata));
    static_type(expr, &column, MAX_DEPTH)
}

/// The type `expr` has before it runs; `None` for a bare `NULL` and where it
/// is not known.
pub(crate) fn expression_type(expr: &Expr, column: predicate::ColumnOf<'_>) -> Option<ColumnType> {
    expression_typed(expr, column).map(|typed| typed.ty)
}

/// [`expression_type`], with the fractional digits of a time.
pub(crate) fn expression_typed(expr: &Expr, column: predicate::ColumnOf<'_>) -> Option<Typed> {
    let column = |e: &Expr| column(e).map(|c| Typed::of_column(&c.ty, &c.result_metadata));
    static_type(expr, &column, MAX_DEPTH)
}

/// `MIN` and `MAX` of a BIT an expression gives are its bytes.
pub(crate) fn store_bit(metadata: &mut ResultColumnMetadata) {
    metadata.bit_item = metadata.bit_item.map(|item| BitItem::Bytes(item.width()));
}

/// The BIT an expression of type `typed` gives.
pub(crate) fn bit_item(typed: &Typed) -> Option<BitItem> {
    typed
        .bit
        .map(BitItem::Bytes)
        .or(typed.bit_digits.map(BitItem::Digits))
}

/// Give `metadata` what `typed` says of a column.
pub(crate) fn describe(metadata: &mut ResultColumnMetadata, typed: &Typed) {
    metadata.fractional_digits = match typed.ty {
        ColumnType::DateTime | ColumnType::Time => typed.digits,
        _ => None,
    };
    metadata.year = typed.year;
    metadata.bit = None;
    metadata.bit_item = bit_item(typed);
    metadata.declared_int = typed.declared_int;
}

/// Type the result column `column`, the value of `expr` at `index` of every
/// row, so that it can hold all of them: by its common type where that is
/// known, else by the common type of the values -- not by the first one, which
/// says nothing of the rest.
///
/// `form` is `expr` with its subqueries' values in it, which tell a BIT.
pub(crate) fn settle(
    column: &mut ColumnDef,
    expr: &Expr,
    form: &Expr,
    column_of: predicate::ColumnOf<'_>,
    rows: &mut [Vec<Value>],
    index: usize,
) {
    settle_type(column, expr, column_of, rows, index);
    if column.ty == ColumnType::UInt && column.result_metadata.bit_width().is_none() {
        let typed = |e: &Expr| column_of(e).map(|c| Typed::of_column(&c.ty, &c.result_metadata));
        let item = static_type(form, &typed, MAX_DEPTH)
            .as_ref()
            .and_then(bit_item);
        match (item, crate::assign::same(expr)) {
            // `(b)` is the column.
            (Some(BitItem::Bytes(width)), Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => {
                column.result_metadata.bit = Some(width);
            }
            _ => column.result_metadata.bit_item = item,
        }
    }
}

fn settle_type(
    column: &mut ColumnDef,
    expr: &Expr,
    column_of: predicate::ColumnOf<'_>,
    rows: &mut [Vec<Value>],
    index: usize,
) {
    // The text of an interval goes out as such, its value a date or not.
    if column.result_metadata.interval_text.is_some() {
        return;
    }
    // `NOW(3)` has three digits, whatever its value shows.
    if column.result_metadata.fractional_digits.is_none()
        && matches!(column.ty, ColumnType::DateTime | ColumnType::Time)
    {
        let typed = |e: &Expr| column_of(e).map(|c| Typed::of_column(&c.ty, &c.result_metadata));
        column.result_metadata.fractional_digits = static_type(expr, &typed, MAX_DEPTH)
            .filter(|t| t.ty == column.ty)
            .and_then(|t| t.digits);
    }
    if let Some(typed) = column_type(expr, column_of) {
        describe(&mut column.result_metadata, &typed);
        column.ty = typed.ty;
    } else {
        let mut ty: Option<ColumnType> = None;
        for v in rows.iter().filter_map(|r| r.get(index)) {
            if v.is_null() || ty.as_ref().is_some_and(|t| holds(t, v)) {
                continue;
            }
            let own = crate::eval::infer_type(v);
            ty = Some(match ty {
                None => own,
                Some(t) => uniontype::merge_types(&t, &own),
            });
        }
        if ty.is_none() {
            // No value to tell the type by: the expression's own, where it is
            // known. `SELECT NOW() FROM t LIMIT 0` is a DATETIME.
            let typed =
                |e: &Expr| column_of(e).map(|c| Typed::of_column(&c.ty, &c.result_metadata));
            if let Some(typed) = static_type(expr, &typed, MAX_DEPTH) {
                describe(&mut column.result_metadata, &typed);
                column.ty = typed.ty;
            }
            return;
        }
        match ty {
            Some(ty)
                if !rows
                    .iter()
                    .filter_map(|r| r.get(index))
                    .all(|v| holds(&column.ty, v)) =>
            {
                column.ty = ty;
            }
            _ => return,
        }
    }
    for row in rows {
        if let Some(value) = row.get_mut(index) {
            fit(value, &column.ty);
        }
    }
}

/// Whether `v` can be sent as it is in a column of type `ty`.
fn holds(ty: &ColumnType, v: &Value) -> bool {
    use ColumnType as T;
    match (ty, v) {
        (_, Value::Null) | (T::Text, _) => true,
        (T::Bool | T::Int, Value::Bool(_) | Value::Int(_)) => true,
        (T::UInt, Value::UInt(_)) | (T::Float, Value::Float(_)) => true,
        (T::Decimal(..), Value::Decimal(..)) | (T::Bytes, Value::Bytes(_)) => true,
        (T::Date, Value::Date(_)) | (T::DateTime, Value::DateTime(_)) => true,
        (T::Time, Value::Time(_)) | (T::Json, Value::Json(_)) => true,
        (T::Vector(_), Value::Vector(_)) => true,
        // A zero date or time is kept as its text.
        (T::Date | T::DateTime | T::Time, Value::Text(s)) => is_zero_temporal(s),
        _ => false,
    }
}

fn is_zero_temporal(s: &str) -> bool {
    matches!(s, "0000-00-00" | "0000-00-00 00:00:00" | "00:00:00")
}

/// Convert `value` in place to a value a column of type `ty` holds.
pub(crate) fn fit(value: &mut Value, ty: &ColumnType) {
    if *ty != ColumnType::Text && !holds(ty, value) {
        let v = std::mem::replace(value, Value::Null);
        *value = uniontype::convert(v, ty);
    }
}

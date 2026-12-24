//! The type of a view's column, as MySQL derives it: from the declaration of the
//! column it names, or from the expression that computes it -- without reading
//! a row.
//!
//! ElyraSQL types a computed result column by its values, so an empty view had
//! no type to report. `information_schema.COLUMNS` and `SHOW COLUMNS` need the
//! declared one, `decimal(11,2)` for `amt * 2` over a `DECIMAL(10,2)`. The rules
//! here are MySQL 8.4's, measured on it: decimal precision and scale through
//! arithmetic and aggregates, string lengths through string functions, the
//! common type of `COALESCE`/`IF`/`CASE`. An expression they do not cover is
//! `None`, and the caller describes it as `text`.

use elyra_core::Collation;
use sqlparser::ast::{
    BinaryOperator, DataType, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments,
    UnaryOperator, Value as SqlValue,
};

use crate::catalog::ColumnDeclaration;

/// One column of a view, as `information_schema.COLUMNS` and `SHOW COLUMNS`
/// describe it.
#[derive(Debug, Clone)]
pub(crate) struct ViewColumn {
    pub name: String,
    pub declaration: ColumnDeclaration,
    pub nullable: bool,
    pub collation: Collation,
    /// A column taken as it is from a table keeps the table's default; a
    /// computed one that cannot be NULL shows its type's implicit default.
    pub default: Option<String>,
    /// What `Extra` says of it, for such a column.
    pub extra: String,
    /// For an integer literal, its digits: `0` is an `int` to show, but one
    /// digit to arithmetic (`IF(c, amt, 0)` is `decimal(10,2)`).
    pub literal_digits: Option<u64>,
}

/// What a numeric type means for arithmetic.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Num {
    /// An integer of this many decimal digits; `literal` for a constant, which
    /// MySQL keeps as `int` where a column would widen to `bigint`.
    Int {
        digits: u64,
        literal: bool,
        /// An UNSIGNED column: arithmetic over it is unsigned, and a common
        /// type of it and a signed integer is a DECIMAL, as in MySQL.
        unsigned: bool,
    },
    Decimal {
        precision: u64,
        scale: u64,
    },
    Float,
}

fn decl(
    data_type: &str,
    column_type: String,
    length: Option<u64>,
    precision: Option<u64>,
    scale: Option<u64>,
) -> ColumnDeclaration {
    ColumnDeclaration {
        data_type: data_type.into(),
        column_type,
        character_maximum_length: length,
        numeric_precision: precision,
        numeric_scale: scale,
        // An expression's `text` is a guess at its type, not a TEXT: a table
        // created from it holds its values whole.
        unlimited_text: data_type == "text",
    }
}

fn column(declaration: ColumnDeclaration, nullable: bool) -> ViewColumn {
    ViewColumn {
        name: String::new(),
        declaration,
        nullable,
        collation: Collation::Ci,
        default: None,
        extra: String::new(),
        literal_digits: None,
    }
}

fn int(nullable: bool) -> ViewColumn {
    column(decl("int", "int".into(), None, Some(10), Some(0)), nullable)
}

fn bigint(nullable: bool) -> ViewColumn {
    column(
        decl("bigint", "bigint".into(), None, Some(19), Some(0)),
        nullable,
    )
}

fn int_unsigned(nullable: bool) -> ViewColumn {
    column(
        decl("int", "int unsigned".into(), None, Some(10), Some(0)),
        nullable,
    )
}

fn bigint_unsigned(nullable: bool) -> ViewColumn {
    column(
        decl("bigint", "bigint unsigned".into(), None, Some(20), Some(0)),
        nullable,
    )
}

fn decimal(precision: u64, scale: u64, nullable: bool) -> ViewColumn {
    let scale = scale.min(30);
    let precision = precision.clamp(scale.max(1), 65);
    column(
        decl(
            "decimal",
            format!("decimal({precision},{scale})"),
            None,
            Some(precision),
            Some(scale),
        ),
        nullable,
    )
}

fn double(nullable: bool) -> ViewColumn {
    column(
        decl("double", "double".into(), None, Some(22), None),
        nullable,
    )
}

/// An aggregate over doubles reports one more digit of precision.
fn aggregate_double() -> ViewColumn {
    column(decl("double", "double".into(), None, Some(23), None), true)
}

fn varchar(length: u64, nullable: bool) -> ViewColumn {
    column(
        decl(
            "varchar",
            format!("varchar({length})"),
            Some(length),
            None,
            None,
        ),
        nullable,
    )
}

fn varbinary(length: u64) -> ViewColumn {
    column(
        decl(
            "varbinary",
            format!("varbinary({length})"),
            Some(length),
            None,
            None,
        ),
        true,
    )
}

fn named(data_type: &str, nullable: bool) -> ViewColumn {
    let length = match data_type {
        "text" => Some(65_535),
        "longtext" => Some(4_294_967_295),
        _ => None,
    };
    column(
        decl(data_type, data_type.into(), length, None, None),
        nullable,
    )
}

fn numeric(c: &ViewColumn) -> Option<Num> {
    if let Some(digits) = c.literal_digits {
        return Some(Num::Int {
            digits,
            literal: true,
            unsigned: false,
        });
    }
    let d = &c.declaration;
    match d.data_type.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year" | "bit" => {
            Some(Num::Int {
                digits: d.numeric_precision.unwrap_or(10),
                literal: false,
                unsigned: d.column_type.contains(" unsigned"),
            })
        }
        "decimal" => Some(Num::Decimal {
            precision: d.numeric_precision.unwrap_or(10),
            scale: d.numeric_scale.unwrap_or(0),
        }),
        "float" | "double" => Some(Num::Float),
        _ => None,
    }
}

/// [`numeric`] for SUM and AVG, which read a string as a DOUBLE.
fn summed(c: &ViewColumn) -> Option<Num> {
    numeric(c).or_else(|| is_string(c).then_some(Num::Float))
}

fn is_string(c: &ViewColumn) -> bool {
    matches!(
        c.declaration.data_type.as_str(),
        "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set"
    )
}

/// A storage type of the kind `c` has, which tells how it compares: text,
/// bytes, a document, or none of them.
pub(crate) fn storage_kind(c: &ViewColumn) -> elyra_core::ColumnType {
    use elyra_core::ColumnType;
    match c.declaration.data_type.as_str() {
        _ if is_string(c) => ColumnType::Text,
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => {
            ColumnType::Bytes
        }
        "json" => ColumnType::Json,
        _ => ColumnType::Int,
    }
}

fn is_null(c: &ViewColumn) -> bool {
    c.declaration.data_type == "varbinary" && c.declaration.character_maximum_length == Some(0)
}

/// The fractional digits of a DATE, DATETIME, TIMESTAMP or TIME column, the
/// `3` of `datetime(3)`; `None` for any other.
fn temporal_digits(c: &ViewColumn) -> Option<u8> {
    let d = &c.declaration;
    matches!(
        d.data_type.as_str(),
        "date" | "datetime" | "timestamp" | "time"
    )
    .then(|| {
        d.column_type
            .split_once('(')
            .and_then(|(_, rest)| rest.trim_end_matches(')').parse().ok())
            .unwrap_or(0)
    })
}

/// A date or time type with `digits` fractional digits.
fn temporal(data_type: &str, digits: u8, nullable: bool) -> ViewColumn {
    let declared = match digits {
        0 => data_type.to_string(),
        n => format!("{data_type}({n})"),
    };
    column(decl(data_type, declared, None, None, None), nullable)
}

/// How many characters a value of this column takes as a string -- what
/// `CONCAT` adds up.
fn char_length(c: &ViewColumn) -> u64 {
    let d = &c.declaration;
    if let Some(length) = d.character_maximum_length {
        return length;
    }
    match d.data_type.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" => d.numeric_precision.unwrap_or(10) + 1,
        "bigint" => 20,
        "decimal" => {
            let scale = d.numeric_scale.unwrap_or(0);
            d.numeric_precision.unwrap_or(10) + 1 + u64::from(scale > 0)
        }
        "float" | "double" => 22,
        "date" => 10,
        "datetime" | "timestamp" => match temporal_digits(c) {
            Some(n) if n > 0 => 20 + u64::from(n),
            _ => 19,
        },
        "time" => 10,
        "year" => 4,
        _ => 65_535,
    }
}

/// The implicit default MySQL shows for a computed column that cannot be NULL.
pub(crate) fn implicit_default(declaration: &ColumnDeclaration) -> Option<String> {
    Some(match declaration.data_type.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year" | "float" | "double" => {
            "0".into()
        }
        "decimal" => match declaration.numeric_scale.unwrap_or(0) {
            0 => "0".into(),
            scale => format!("0.{}", "0".repeat(scale as usize)),
        },
        "char" | "varchar" => String::new(),
        "date" => "0000-00-00".into(),
        "datetime" | "timestamp" => "0000-00-00 00:00:00".into(),
        "time" => "00:00:00".into(),
        _ => return None,
    })
}

/// The type of a numeric result.
fn of_num(num: Num, nullable: bool) -> ViewColumn {
    match num {
        Num::Int {
            digits,
            literal,
            unsigned,
        } => match (unsigned, literal || digits <= 9) {
            (false, true) => int(nullable),
            (false, false) => bigint(nullable),
            (true, true) => int_unsigned(nullable),
            (true, false) => bigint_unsigned(nullable),
        },
        Num::Decimal { precision, scale } => decimal(precision, scale, nullable),
        Num::Float => double(nullable),
    }
}

fn as_decimal(num: Num) -> (u64, u64) {
    match num {
        Num::Int { digits, .. } => (digits, 0),
        Num::Decimal { precision, scale } => (precision, scale),
        Num::Float => (17, 0),
    }
}

/// Whether a bit operator reads `e`, of type `c`, as bytes: a binary string,
/// but not a bare `x'0F'`, a number there, nor NULL.
fn is_bytes(e: &Expr, c: &ViewColumn) -> bool {
    matches!(
        c.declaration.data_type.as_str(),
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob"
    ) && !matches!(e, Expr::Value(_))
}

/// `a + b`, `a - b`, `a * b`, `a / b`, `a % b`, as MySQL types them.
fn arithmetic(op: &BinaryOperator, a: Num, b: Num, nullable: bool) -> ViewColumn {
    if a == Num::Float || b == Num::Float {
        return double(nullable);
    }
    let (p1, s1) = as_decimal(a);
    let (p2, s2) = as_decimal(b);
    let both_int = matches!(a, Num::Int { .. }) && matches!(b, Num::Int { .. });
    let both_literal = matches!(
        (a, b),
        (
            Num::Int { literal: true, .. },
            Num::Int { literal: true, .. }
        )
    );
    // Integer arithmetic with an UNSIGNED operand is unsigned.
    let unsigned = [a, b]
        .iter()
        .any(|n| matches!(n, Num::Int { unsigned: true, .. }));
    match op {
        BinaryOperator::Divide => {
            let scale = s1 + 4;
            decimal(p1 - s1 + s2 + scale, scale, nullable)
        }
        BinaryOperator::MyIntegerDivide if unsigned => bigint_unsigned(nullable),
        BinaryOperator::MyIntegerDivide => bigint(nullable),
        _ if both_int => of_num(
            Num::Int {
                digits: match op {
                    BinaryOperator::Multiply => p1 + p2,
                    _ => p1.max(p2) + 1,
                },
                literal: both_literal,
                unsigned,
            },
            nullable,
        ),
        BinaryOperator::Multiply => decimal(p1 + p2, s1 + s2, nullable),
        BinaryOperator::Modulo => {
            let scale = s1.max(s2);
            decimal((p1 - s1).max(p2 - s2) + scale, scale, nullable)
        }
        _ => {
            let scale = s1.max(s2);
            decimal((p1 - s1).max(p2 - s2) + scale + 1, scale, nullable)
        }
    }
}

/// The common type of the values `COALESCE`, `IF`, `CASE`, `GREATEST` and the
/// like may return.
fn common(values: &[ViewColumn], nullable: bool) -> Option<ViewColumn> {
    let first = values.first()?;
    // The same type throughout -- but a literal `0` beside an `int` column is
    // not, as the column widens to `bigint` and the literal does not.
    if values.iter().all(|v| {
        v.declaration == first.declaration
            && v.literal_digits.is_some() == first.literal_digits.is_some()
    }) {
        return Some(ViewColumn {
            nullable,
            default: None,
            extra: String::new(),
            literal_digits: None,
            ..first.clone()
        });
    }
    // A bare NULL has no say in the type.
    if values.iter().any(is_null) && !values.iter().all(is_null) {
        let typed: Vec<ViewColumn> = values.iter().filter(|v| !is_null(v)).cloned().collect();
        let c = common(&typed, nullable)?;
        // Beside it an INT column is a BIGINT, as MySQL has it.
        return Some(match numeric(&c) {
            Some(Num::Int { unsigned, .. }) if typed.iter().all(|v| v.literal_digits.is_none()) => {
                match unsigned {
                    true => bigint_unsigned(nullable),
                    false => bigint(nullable),
                }
            }
            _ => c,
        });
    }
    // Dates and times mixed are a DATETIME of the most digits any of them has.
    if values.iter().all(|v| temporal_digits(v).is_some()) {
        let digits = values.iter().filter_map(temporal_digits).max()?;
        let kind = &first.declaration.data_type;
        let same = values.iter().all(|v| v.declaration.data_type == *kind);
        let kind = if same && kind != "timestamp" {
            kind.as_str()
        } else {
            "datetime"
        };
        return Some(temporal(kind, digits, nullable));
    }
    if values.iter().any(is_string) || values.iter().any(|v| numeric(v).is_none()) {
        if values
            .iter()
            .all(|v| is_string(v) || numeric(v).is_some() || temporal_digits(v).is_some())
        {
            let length = values.iter().map(char_length).max()?;
            let collation = values
                .iter()
                .find(|v| is_string(v))
                .map_or(Collation::Ci, |v| v.collation);
            return Some(ViewColumn {
                collation,
                ..varchar(length, nullable)
            });
        }
        return None;
    }
    let nums: Vec<Num> = values.iter().filter_map(numeric).collect();
    if nums.contains(&Num::Float) {
        return Some(double(nullable));
    }
    if nums.iter().all(|n| matches!(n, Num::Int { .. })) {
        let literal = nums
            .iter()
            .all(|n| matches!(n, Num::Int { literal: true, .. }));
        let unsigned = nums
            .iter()
            .filter(|n| matches!(n, Num::Int { unsigned: true, .. }))
            .count();
        // UNSIGNED and signed integers have no integer type in common:
        // `COALESCE(u, 0)` over a BIGINT UNSIGNED is a `decimal(20,0)`.
        if unsigned > 0 && unsigned < nums.len() {
            let digits = nums.iter().map(|n| as_decimal(*n).0).max()?;
            return Some(decimal(digits, 0, nullable));
        }
        return Some(match (literal, unsigned > 0) {
            (true, _) => int(nullable),
            (false, true) => bigint_unsigned(nullable),
            (false, false) => bigint(nullable),
        });
    }
    let scale = nums.iter().map(|n| as_decimal(*n).1).max()?;
    let integer = nums
        .iter()
        .map(|n| as_decimal(*n))
        .map(|(p, s)| p - s)
        .max()?;
    Some(decimal(integer + scale, scale, nullable))
}

fn literal(value: &SqlValue) -> Option<ViewColumn> {
    Some(match value {
        SqlValue::Number(n, _) => {
            let digits = n.trim_start_matches('-');
            match digits.split_once('.') {
                Some((whole, fraction)) => {
                    let whole = whole.trim_start_matches('0').len() as u64;
                    let scale = fraction.len() as u64;
                    decimal(whole + scale, scale, false)
                }
                None => ViewColumn {
                    literal_digits: Some(digits.len() as u64),
                    ..if digits.len() > 9 {
                        bigint(false)
                    } else {
                        int(false)
                    }
                },
            }
        }
        SqlValue::SingleQuotedString(s)
        | SqlValue::DoubleQuotedString(s)
        | SqlValue::NationalStringLiteral(s) => varchar(s.chars().count() as u64, false),
        SqlValue::HexStringLiteral(digits) => {
            let length = digits.len().div_ceil(2) as u64;
            column(
                decl(
                    "varbinary",
                    format!("varbinary({length})"),
                    Some(length),
                    None,
                    None,
                ),
                false,
            )
        }
        SqlValue::Boolean(_) => int(false),
        SqlValue::Null => column(
            decl("varbinary", "varbinary(0)".into(), Some(0), None, None),
            true,
        ),
        _ => return None,
    })
}

/// The `n` of `NOW(n)`, 0 without one.
fn clock_digits(args: &[&Expr]) -> u8 {
    args.first()
        .and_then(|e| literal_int(e))
        .map_or(0, |n| n.min(6) as u8)
}

/// A literal integer argument (`LEFT(name, 3)`).
/// The text of a date or time in the format `e`, of the type `own`: as much
/// as MySQL reckons each part of a literal format may take.
fn format_length(e: &Expr, own: &ViewColumn) -> ViewColumn {
    let Expr::Value(SqlValue::SingleQuotedString(format)) = e else {
        return varchar(char_length(own) * 10, true);
    };
    let mut length = 0;
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        length += match (c, chars.as_str().chars().next()) {
            ('%', Some(part)) => {
                chars.next();
                match part {
                    'M' | 'W' => 64,
                    'a' | 'b' => 32,
                    'r' => 11,
                    'T' => 8,
                    'k' | 'H' => 7,
                    'f' => 6,
                    'D' | 'Y' | 'x' | 'X' => 4,
                    'j' => 3,
                    'u' | 'U' | 'v' | 'V' | 'y' | 'm' | 'd' | 'h' | 'i' | 'I' | 'l' | 'p' | 'S'
                    | 's' | 'c' | 'e' => 2,
                    _ => 1,
                }
            }
            _ => 1,
        };
    }
    varchar(length, true)
}

fn literal_int(e: &Expr) -> Option<u64> {
    match e {
        Expr::Value(SqlValue::Number(n, _)) => n.parse().ok(),
        _ => None,
    }
}

fn function_args(f: &Function) -> Vec<&Expr> {
    match &f.args {
        FunctionArguments::List(list) => list
            .args
            .iter()
            .filter_map(|arg| match arg {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                | FunctionArg::Named {
                    arg: FunctionArgExpr::Expr(e),
                    ..
                } => Some(e),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The type of `expr` in a view; `column_of` describes a column it names. A
/// computed column that cannot be NULL shows its type's implicit default, as
/// in MySQL.
pub(crate) fn expr_column(
    expr: &Expr,
    column_of: &dyn Fn(&Expr) -> Option<ViewColumn>,
) -> Option<ViewColumn> {
    let column = typed(expr, column_of)?;
    Some(match expr {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => column,
        _ => with_implicit_default(column),
    })
}

/// The result type of a numeric `expr` by MySQL's rules, for a result
/// column; `column_type` gives the storage type of a column it names. None
/// for an expression these rules do not cover or whose result is not a
/// number, which the caller types its own way.
///
/// For an expression over aggregates, whose values ElyraSQL computes in
/// its own numeric variants: `COALESCE(MAX(n), 0)` is a BIGINT, not text,
/// and `MAX(u) + 1` over a BIGINT UNSIGNED one, not a DOUBLE.
pub(crate) fn numeric_result_type(
    expr: &Expr,
    column_type: &dyn Fn(&Expr) -> Option<elyra_core::ColumnType>,
) -> Option<elyra_core::ColumnType> {
    use elyra_core::ColumnType;
    let column_of = |e: &Expr| {
        let ty = column_type(e)?;
        Some(column(
            crate::exec::declaration_from_storage_type(&ty),
            true,
        ))
    };
    let declaration = typed(expr, &column_of)?.declaration;
    Some(match declaration.data_type.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => {
            if declaration.column_type.contains(" unsigned") {
                ColumnType::UInt
            } else {
                ColumnType::Int
            }
        }
        "decimal" => ColumnType::Decimal(
            u8::try_from(declaration.numeric_precision?).ok()?,
            u8::try_from(declaration.numeric_scale?).ok()?,
        ),
        "double" | "float" => ColumnType::Float,
        _ => return None,
    })
}

fn typed(expr: &Expr, column_of: &dyn Fn(&Expr) -> Option<ViewColumn>) -> Option<ViewColumn> {
    // A stored function's result has the type the function declares.
    if let Expr::Function(f) = expr {
        if let Some(declaration) = crate::storedfn::return_declaration(f) {
            let mut column = column(declaration, true);
            column.collation = crate::storedfn::return_column(f)?.collation;
            return Some(column);
        }
    }
    let ty = |e: &Expr| typed(e, column_of);
    if let Expr::Function(f) = expr {
        if let Some(value) = crate::uservar::typed_as(f) {
            let value = ty(value)?;
            let read = matches!(
                crate::uservar::call(f),
                Some(crate::uservar::Call::Read { .. })
            );
            return Some(match numeric(&value) {
                Some(Num::Int { .. }) if read => match value.declaration.column_type {
                    ty if ty.contains("unsigned") => bigint_unsigned(true),
                    _ => bigint(true),
                },
                Some(Num::Decimal { .. }) if read => decimal(65, 30, true),
                Some(_) => value,
                None if read => named("longtext", true),
                None if temporal_digits(&value).is_some() => {
                    varchar(char_length(&value), value.nullable)
                }
                None => value,
            });
        }
    }
    match expr {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => column_of(expr),
        Expr::Nested(inner) | Expr::Collate { expr: inner, .. } => ty(inner),
        Expr::Value(value) => literal(value),
        Expr::UnaryOp { op, expr: inner } => match op {
            UnaryOperator::Not | UnaryOperator::BangNot => Some(int(ty(inner)?.nullable)),
            UnaryOperator::Minus | UnaryOperator::Plus => {
                let operand = ty(inner)?;
                // `-2` stays an `int`; `-id` widens, as any arithmetic does.
                if operand.literal_digits.is_some() || matches!(inner.as_ref(), Expr::Value(_)) {
                    return Some(operand);
                }
                match numeric(&operand)? {
                    Num::Int { .. } => Some(bigint(operand.nullable)),
                    num => Some(of_num(num, operand.nullable)),
                }
            }
            UnaryOperator::PGBitwiseNot => match ty(inner)? {
                bytes if is_bytes(inner, &bytes) => Some(bytes),
                number => Some(bigint_unsigned(number.nullable)),
            },
            _ => None,
        },
        Expr::BinaryOp { left, op, right } => {
            use BinaryOperator as B;
            match op {
                op if crate::bits::is_bitwise(op) => {
                    let (l, r) = (ty(left)?, ty(right)?);
                    let shift = matches!(op, B::PGBitwiseShiftLeft | B::PGBitwiseShiftRight);
                    if is_bytes(left, &l) && (shift || is_bytes(right, &r)) {
                        return Some(ViewColumn {
                            nullable: l.nullable || r.nullable,
                            ..l
                        });
                    }
                    Some(bigint_unsigned(l.nullable || r.nullable))
                }
                B::Plus | B::Minus | B::Multiply | B::Divide | B::Modulo | B::MyIntegerDivide => {
                    let (l, r) = (ty(left)?, ty(right)?);
                    let nullable = l.nullable
                        || r.nullable
                        || matches!(op, B::Divide | B::Modulo | B::MyIntegerDivide);
                    Some(arithmetic(op, numeric(&l)?, numeric(&r)?, nullable))
                }
                B::Eq
                | B::NotEq
                | B::Lt
                | B::LtEq
                | B::Gt
                | B::GtEq
                | B::Spaceship
                | B::And
                | B::Or
                | B::Xor => {
                    let nullable =
                        ty(left).is_none_or(|c| c.nullable) || ty(right).is_none_or(|c| c.nullable);
                    Some(int(nullable && !matches!(op, B::Spaceship)))
                }
                B::LongArrow => Some(named("longtext", true)),
                B::Arrow => Some(named("json", true)),
                _ => None,
            }
        }
        Expr::IsNull(_) | Expr::IsNotNull(_) | Expr::IsTrue(_) | Expr::IsFalse(_) => {
            Some(int(false))
        }
        Expr::Like { expr: e, .. }
        | Expr::ILike { expr: e, .. }
        | Expr::InList { expr: e, .. }
        | Expr::Between { expr: e, .. }
        | Expr::AnyOp { left: e, .. }
        | Expr::AllOp { left: e, .. }
        | Expr::RLike { expr: e, .. } => Some(int(ty(e).is_none_or(|c| c.nullable))),
        Expr::Cast {
            expr: inner,
            data_type,
            ..
        }
        | Expr::Convert {
            expr: inner,
            data_type: Some(data_type),
            ..
        } => cast(inner, data_type, column_of),
        Expr::Convert {
            expr: inner,
            charset: Some(charset),
            ..
        } => {
            let c = ty(inner)?;
            let binary = storage_kind(&c) == elyra_core::ColumnType::Bytes;
            Some(match crate::charset::default_collation(charset).ok()? {
                "binary" if !binary => varbinary(char_length(&c) * 4),
                "binary" => varbinary(char_length(&c)),
                _ => varchar(char_length(&c), true),
            })
        }
        Expr::Case {
            results,
            else_result,
            ..
        } => {
            let mut values = results.iter().map(ty).collect::<Option<Vec<_>>>()?;
            match else_result {
                Some(e) => values.push(ty(e)?),
                None => {
                    return common(&values, true);
                }
            }
            let nullable = values.iter().any(|v| v.nullable);
            common(&values, nullable)
        }
        Expr::Substring {
            expr: inner,
            substring_from,
            substring_for,
            ..
        } => {
            let s = ty(inner)?;
            let mut length = char_length(&s);
            if let Some(from) = substring_from.as_deref().and_then(literal_int) {
                length = length.saturating_sub(from.saturating_sub(1));
            }
            if let Some(n) = substring_for.as_deref().and_then(literal_int) {
                length = length.min(n);
            }
            if storage_kind(&s) == elyra_core::ColumnType::Bytes {
                return Some(varbinary(length));
            }
            Some(ViewColumn {
                collation: s.collation,
                ..varchar(length, true)
            })
        }
        Expr::Trim { expr: inner, .. } => {
            let s = ty(inner)?;
            Some(ViewColumn {
                collation: s.collation,
                ..varchar(char_length(&s), true)
            })
        }
        Expr::Ceil { expr: inner, .. } | Expr::Floor { expr: inner, .. } => {
            let c = ty(inner)?;
            match numeric(&c)? {
                Num::Float => Some(double(c.nullable)),
                _ => Some(bigint(c.nullable)),
            }
        }
        Expr::Extract { .. } => Some(int(true)),
        Expr::Function(f) => function(f, column_of),
        _ => None,
    }
}

fn with_implicit_default(c: ViewColumn) -> ViewColumn {
    let default = (!c.nullable)
        .then(|| implicit_default(&c.declaration))
        .flatten();
    ViewColumn {
        default,
        extra: String::new(),
        ..c
    }
}

fn cast(
    inner: &Expr,
    data_type: &DataType,
    column_of: &dyn Fn(&Expr) -> Option<ViewColumn>,
) -> Option<ViewColumn> {
    let text = data_type.to_string().to_ascii_uppercase();
    let source = typed(inner, column_of);
    // A number from a value that cannot be NULL cannot be NULL; a string or a
    // date can (a value that does not convert).
    let nullable = source.as_ref().is_none_or(|c| c.nullable);
    if text.starts_with("UNSIGNED") {
        return Some(bigint_unsigned(nullable));
    }
    if text.starts_with("SIGNED") {
        return Some(bigint(nullable));
    }
    if text == "CHAR" || text.starts_with("CHAR(") || text.starts_with("NCHAR") {
        let length = match data_type {
            DataType::Char(Some(sqlparser::ast::CharacterLength::IntegerLength {
                length, ..
            })) => *length,
            _ => source.as_ref().map(char_length)?,
        };
        return Some(varchar(length, true));
    }
    let declaration = crate::exec::declaration_from_data_type(data_type).ok()?;
    let number = matches!(
        declaration.data_type.as_str(),
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "decimal" | "float" | "double"
    );
    Some(column(declaration, nullable || !number))
}

fn function(f: &Function, column_of: &dyn Fn(&Expr) -> Option<ViewColumn>) -> Option<ViewColumn> {
    let ty = |e: &Expr| typed(e, column_of);
    let name = f.name.0.last()?.value.to_ascii_lowercase();
    let args = function_args(f);
    let arg = |i: usize| args.get(i).and_then(|e| ty(e));
    let star = matches!(&f.args, FunctionArguments::List(list)
        if list.args.iter().any(|a| matches!(a, FunctionArg::Unnamed(FunctionArgExpr::Wildcard))));
    // A string made of `c`, binary where `c` is.
    let string_of = |c: ViewColumn, length: u64| match storage_kind(&c) {
        elyra_core::ColumnType::Bytes => varbinary(length),
        _ => ViewColumn {
            collation: c.collation,
            ..varchar(length, true)
        },
    };
    let bytes_of = |c: &ViewColumn| match storage_kind(c) {
        elyra_core::ColumnType::Bytes => char_length(c),
        _ => char_length(c) * 4,
    };
    // The one of `parts` that decides what a string made of them is.
    let deciding = |parts: &[ViewColumn]| {
        let binary = |c: &&ViewColumn| storage_kind(c) == elyra_core::ColumnType::Bytes;
        let string = parts.iter().find(binary);
        string
            .or_else(|| parts.iter().find(|c| is_string(c)))
            .cloned()
            .unwrap_or_else(|| int(true))
    };
    // Fractional digits a time has from the number `c` of its seconds.
    let digits_of = |c: &ViewColumn| match numeric(c) {
        Some(Num::Int { .. }) => 0,
        Some(Num::Decimal { scale, .. }) => scale.min(6) as u8,
        _ => 6,
    };
    // A window function's INT is a BIGINT.
    let widened = |c: ViewColumn| match numeric(&c) {
        Some(Num::Int { unsigned: true, .. }) => bigint_unsigned(true),
        Some(Num::Int { .. }) => bigint(true),
        _ => ViewColumn {
            nullable: true,
            default: None,
            extra: String::new(),
            ..c
        },
    };
    Some(match name.as_str() {
        // Window functions.
        "row_number" | "rank" | "dense_rank" | "ntile" => bigint_unsigned(false),
        "percent_rank" | "cume_dist" => double(false),
        "first_value" | "last_value" | "nth_value" => widened(arg(0)?),
        "min" | "max" if f.over.is_some() => widened(arg(0)?),
        "lag" | "lead" => {
            let own = arg(0)?;
            match args.get(2) {
                Some(default) => widened(common(&[own, ty(default)?], true)?),
                None => widened(own),
            }
        }
        // Aggregates.
        "count" => bigint(false),
        "sum" | "avg" if star => return None,
        "sum" => match summed(&arg(0)?)? {
            Num::Float => aggregate_double(),
            num => {
                let (p, s) = as_decimal(num);
                decimal(p + 22, s, true)
            }
        },
        "avg" => match summed(&arg(0)?)? {
            Num::Float => aggregate_double(),
            num => {
                let (p, s) = as_decimal(num);
                decimal(p + 4, s + 4, true)
            }
        },
        "min" | "max" => ViewColumn {
            nullable: true,
            default: None,
            extra: String::new(),
            ..arg(0)?
        },
        "group_concat" => named("text", true),
        "bit_or" | "bit_and" | "bit_xor" => bigint_unsigned(false),
        "std" | "stddev" | "stddev_pop" | "stddev_samp" | "variance" | "var_pop" | "var_samp" => {
            aggregate_double()
        }
        // Strings.
        "upper" | "lower" | "ucase" | "lcase" | "ltrim" | "rtrim" | "trim" | "reverse"
        | "replace" | "soundex" | "substring_index" => {
            let s = arg(0)?;
            let length = char_length(&s);
            string_of(s, length)
        }
        "concat" => {
            let parts = args.iter().map(|e| ty(e)).collect::<Option<Vec<_>>>()?;
            let first = deciding(&parts);
            let length = match storage_kind(&first) {
                elyra_core::ColumnType::Bytes => parts.iter().map(bytes_of).sum(),
                _ => parts.iter().map(char_length).sum(),
            };
            string_of(first, length)
        }
        "quote" => varchar(char_length(&arg(0)?) * 2 + 2, true),
        "insert" => {
            let (s, new) = (arg(0)?, arg(3)?);
            let length = char_length(&s) + char_length(&new);
            string_of(s, length)
        }
        "elt" => {
            let parts = args[1..]
                .iter()
                .map(|e| ty(e))
                .collect::<Option<Vec<_>>>()?;
            let length = parts.iter().map(char_length).max()?;
            string_of(deciding(&parts), length)
        }
        "make_set" => {
            let parts = args[1..]
                .iter()
                .map(|e| ty(e))
                .collect::<Option<Vec<_>>>()?;
            let commas = parts.len() as u64 - 1;
            let length = parts.iter().map(char_length).sum::<u64>() + commas;
            string_of(deciding(&parts), length)
        }
        "export_set" => {
            const TEXT: u64 = 512;
            let parts = args[1..args.len().min(4)]
                .iter()
                .map(|e| ty(e))
                .collect::<Option<Vec<_>>>()?;
            let longest = parts[..2].iter().map(char_length).max()?;
            let between = parts.get(2).map_or(1, char_length);
            let length = longest * 64 + between * 63;
            let binary = storage_kind(&deciding(&parts)) == elyra_core::ColumnType::Bytes;
            match (length > TEXT, binary) {
                (true, true) => named("blob", true),
                (true, false) => named("text", true),
                (false, _) => string_of(deciding(&parts), length),
            }
        }
        "repeat" => {
            let s = arg(0)?;
            match args.get(1).and_then(|e| literal_int(e)) {
                Some(n) => {
                    let length = char_length(&s).saturating_mul(n);
                    string_of(s, length)
                }
                None => match storage_kind(&s) {
                    elyra_core::ColumnType::Bytes => named("longblob", true),
                    _ => named("longtext", true),
                },
            }
        }
        "space" => varchar(args.first().and_then(|e| literal_int(e))?, true),
        "regexp_substr" => varchar(char_length(&arg(0)?), true),
        "regexp_replace" => named("longtext", true),
        "hex" => {
            let c = arg(0)?;
            match numeric(&c) {
                Some(_) if !is_string(&c) => varchar(16, true),
                _ => varchar(bytes_of(&c) * 2, true),
            }
        }
        "bin" | "oct" | "conv" => varchar(65, true),
        "sha2" => varchar(
            match args.get(1).and_then(|e| literal_int(e)) {
                Some(0 | 256) => 64,
                Some(224) => 56,
                Some(384) => 96,
                _ => 128,
            },
            true,
        ),
        "date_format" | "time_format" => format_length(args.get(1)?, &arg(1)?),
        "from_unixtime" if args.len() == 2 => format_length(args[1], &arg(1)?),
        "get_format" => varchar(17, true),
        "format_bytes" | "format_pico_time" => varchar(11, true),
        "inet_ntoa" => varchar(31, true),
        "inet6_ntoa" => varchar(39, true),
        "bin_to_uuid" => varchar(36, true),
        "to_base64" => {
            let encoded = bytes_of(&arg(0)?).div_ceil(3) * 4;
            varchar(encoded + encoded.saturating_sub(1) / 76, true)
        }
        // Bytes.
        "from_base64" => varbinary(bytes_of(&arg(0)?) / 4 * 3),
        "unhex" => varbinary(bytes_of(&arg(0)?).div_ceil(2)),
        "char" => varbinary(args.len() as u64 * 4),
        "inet6_aton" | "uuid_to_bin" => varbinary(16),
        "compress" => {
            let n = bytes_of(&arg(0)?);
            varbinary(n + (n >> 12) + (n >> 14) + (n >> 25) + 18)
        }
        "uncompress" => named("longblob", true),
        "aes_encrypt" => varbinary(crate::aes::encrypted_length(bytes_of(&arg(0)?))),
        "aes_decrypt" => varbinary(char_length(&arg(0)?)),
        "random_bytes" => named("blob", true),
        "concat_ws" => {
            let parts = args.iter().map(|e| ty(e)).collect::<Option<Vec<_>>>()?;
            let (separator, rest) = parts.split_first()?;
            let length = rest.iter().map(char_length).sum::<u64>()
                + char_length(separator) * (rest.len().saturating_sub(1) as u64);
            let first = rest
                .iter()
                .find(|c| is_string(c))
                .cloned()
                .unwrap_or_else(|| int(true));
            match storage_kind(&deciding(&parts)) {
                elyra_core::ColumnType::Bytes => varbinary(
                    rest.iter().map(bytes_of).sum::<u64>()
                        + bytes_of(separator) * (rest.len().saturating_sub(1) as u64),
                ),
                _ => string_of(first, length),
            }
        }
        "substring" | "substr" | "mid" => {
            let s = arg(0)?;
            let mut length = char_length(&s);
            if let Some(from) = args.get(1).and_then(|e| literal_int(e)) {
                length = length.saturating_sub(from.saturating_sub(1));
            }
            if let Some(n) = args.get(2).and_then(|e| literal_int(e)) {
                length = length.min(n);
            }
            string_of(s, length)
        }
        "left" | "right" => {
            let s = arg(0)?;
            let length = match args.get(1).and_then(|e| literal_int(e)) {
                Some(n) => n.min(char_length(&s)),
                None => char_length(&s),
            };
            string_of(s, length)
        }
        "lpad" | "rpad" => {
            let s = arg(0)?;
            let length = args.get(1).and_then(|e| literal_int(e))?;
            string_of(s, length)
        }
        "md5" => varchar(32, true),
        "sha1" | "sha" => varchar(40, true),
        "uuid" => varchar(36, true),
        "length" | "char_length" | "character_length" | "octet_length" | "bit_length" | "ascii"
        | "ord" => bigint(arg(0)?.nullable),
        "crc32" => bigint_unsigned(arg(0)?.nullable),
        "locate" | "instr" | "position" | "field" | "find_in_set" | "timestampdiff" | "to_days"
        | "to_seconds" => bigint(true),
        "strcmp" | "is_ipv4" | "is_ipv6" | "is_ipv4_compat" | "is_ipv4_mapped" | "is_uuid"
        | "regexp_like" | "benchmark" => int(true),
        "interval" => int(false),
        "isnull" => int(false),
        "sleep"
        | "regexp_instr"
        | "period_add"
        | "uncompressed_length"
        | "bit_count"
        | "time_to_sec" => bigint(true),
        "inet_aton" => bigint_unsigned(true),
        "uuid_short" => bigint_unsigned(false),
        // Dates.
        "now" | "current_timestamp" | "sysdate" | "localtime" | "localtimestamp"
        | "utc_timestamp" => temporal("datetime", clock_digits(&args), false),
        "curdate" | "current_date" | "utc_date" => named("date", false),
        "curtime" | "current_time" | "utc_time" => temporal("time", clock_digits(&args), false),
        "date" | "last_day" | "from_days" | "makedate" => named("date", true),
        "sec_to_time" => temporal("time", digits_of(&arg(0)?), true),
        "maketime" => temporal("time", digits_of(&arg(2)?), true),
        "unix_timestamp" => match args.first() {
            None => bigint(false),
            Some(_) => match digits_of(&arg(0)?) {
                0 => bigint(true),
                n => decimal(11 + u64::from(n), u64::from(n), true),
            },
        },
        "from_unixtime" => temporal("datetime", digits_of(&arg(0)?), true),
        "time" | "timediff" => named("time", true),
        "timestamp" => named("datetime", true),
        "year" => column(decl("year", "year".into(), None, None, None), true),
        "month" | "day" | "dayofmonth" | "dayofweek" | "dayofyear" | "hour" | "minute"
        | "second" | "week" | "weekday" | "weekofyear" | "quarter" | "yearweek" | "datediff"
        | "microsecond" => int(true),
        "period_diff" => bigint(true),
        "dayname" | "monthname" => varchar(9, true),
        "collation" | "charset" => varchar(64, true),
        "coercibility" => int(false),
        // A TIME for a TIME, a DATETIME for a date, text for anything else.
        "addtime" | "subtime" => match arg(0)?.declaration.data_type.as_str() {
            "time" => named("time", true),
            "date" | "datetime" | "timestamp" => named("datetime", true),
            _ => varchar(29, true),
        },
        "date_add" | "date_sub" | "adddate" | "subdate" => {
            let d = arg(0)?;
            match d.declaration.data_type.as_str() {
                "date" | "datetime" | "timestamp" => ViewColumn {
                    nullable: true,
                    default: None,
                    extra: String::new(),
                    ..d
                },
                _ => return None,
            }
        }
        // Common types.
        "coalesce" | "ifnull" => {
            let values = args.iter().map(|e| ty(e)).collect::<Option<Vec<_>>>()?;
            let nullable = values.iter().all(|v| v.nullable);
            common(&values, nullable)?
        }
        "if" => {
            let values = vec![arg(1)?, arg(2)?];
            let nullable = values.iter().any(|v| v.nullable);
            common(&values, nullable)?
        }
        "nullif" => {
            let c = arg(0)?;
            match numeric(&c) {
                Some(Num::Int { unsigned: true, .. }) => bigint_unsigned(true),
                Some(Num::Int { .. }) => bigint(true),
                _ => ViewColumn {
                    nullable: true,
                    default: None,
                    extra: String::new(),
                    ..c
                },
            }
        }
        "greatest" | "least" => {
            let values = args.iter().map(|e| ty(e)).collect::<Option<Vec<_>>>()?;
            let nullable = values.iter().any(|v| v.nullable);
            common(&values, nullable)?
        }
        // Numbers.
        "abs" => {
            let c = arg(0)?;
            match numeric(&c)? {
                Num::Int { unsigned: true, .. } => bigint_unsigned(c.nullable),
                Num::Int { .. } => bigint(c.nullable),
                num => of_num(num, c.nullable),
            }
        }
        "round" | "truncate" => {
            let c = arg(0)?;
            let nullable = c.nullable || args.get(1).is_some_and(|e| literal_int(e).is_none());
            match numeric(&c)? {
                Num::Decimal { precision, scale } => {
                    let digits = args.get(1).and_then(|e| literal_int(e)).unwrap_or(0);
                    decimal(precision - scale + digits + 1, digits.min(scale), nullable)
                }
                Num::Float => double(nullable),
                Num::Int { .. } => bigint(nullable),
            }
        }
        "ceil" | "ceiling" | "floor" => {
            let c = arg(0)?;
            match numeric(&c)? {
                Num::Float => double(c.nullable),
                _ => bigint(c.nullable),
            }
        }
        "sqrt" | "exp" | "ln" | "log" | "log2" | "log10" | "pow" | "power" | "sin" | "cos"
        | "tan" | "asin" | "acos" | "atan" | "atan2" | "cot" | "pi" | "rand" | "radians"
        | "degrees" => double(true),
        "sign" => bigint(arg(0)?.nullable),
        // JSON.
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
        | "json_keys"
        | "json_merge"
        | "json_array_append"
        | "json_array_insert"
        | "json_search" => named("json", true),
        "json_unquote" | "json_pretty" => named("longtext", true),
        "json_value" => {
            use crate::jsonvalue::Ret;
            match crate::jsonvalue::returning(f) {
                Ret::Text(Some(n)) => varchar(u64::from(n), true),
                Ret::Text(None) => named("longtext", true),
                Ret::Binary(_) => named("longblob", true),
                Ret::Signed | Ret::Year => bigint(true),
                Ret::Unsigned => bigint_unsigned(true),
                Ret::Decimal(m, d) => decimal(u64::from(m), u64::from(d), true),
                Ret::Double => double(true),
                Ret::Date => named("date", true),
                Ret::Time(_) => named("time", true),
                Ret::DateTime(_) => named("datetime", true),
                Ret::Json => named("json", true),
            }
        }
        "json_length" | "json_depth" | "json_valid" | "json_contains" | "json_overlaps"
        | "json_contains_path" => int(true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{decl, expr_column, ViewColumn};
    use crate::dialect::MySqlDialect;
    use elyra_core::Collation;
    use sqlparser::ast::{Expr, SelectItem, SetExpr, Statement};
    use sqlparser::parser::Parser;

    /// `id INT NOT NULL`, `amt DECIMAL(10,2) NOT NULL`, `p DECIMAL(5,3)`,
    /// `name VARCHAR(20) NOT NULL`, `code CHAR(3)`.
    fn column_of(e: &Expr) -> Option<ViewColumn> {
        let Expr::Identifier(i) = e else { return None };
        let (declaration, nullable) = match i.value.as_str() {
            "id" => (decl("int", "int".into(), None, Some(10), Some(0)), false),
            "amt" => (
                decl("decimal", "decimal(10,2)".into(), None, Some(10), Some(2)),
                false,
            ),
            "p" => (
                decl("decimal", "decimal(5,3)".into(), None, Some(5), Some(3)),
                true,
            ),
            "name" => (
                decl("varchar", "varchar(20)".into(), Some(20), None, None),
                false,
            ),
            "code" => (decl("char", "char(3)".into(), Some(3), None, None), true),
            _ => return None,
        };
        Some(ViewColumn {
            name: i.value.clone(),
            declaration,
            nullable,
            collation: Collation::Ci,
            default: None,
            extra: String::new(),
            literal_digits: None,
        })
    }

    fn described(expr: &str) -> (String, bool, Option<String>) {
        let sql = format!("SELECT {expr}");
        let Statement::Query(q) = Parser::parse_sql(&MySqlDialect {}, &sql).unwrap().remove(0)
        else {
            unreachable!()
        };
        let SetExpr::Select(select) = *q.body else {
            unreachable!()
        };
        let SelectItem::UnnamedExpr(e) = &select.projection[0] else {
            unreachable!()
        };
        let c = expr_column(e, &column_of).unwrap_or_else(|| panic!("{expr}: no type"));
        (c.declaration.column_type, c.nullable, c.default)
    }

    /// Each answer is MySQL 8.4's for a view column of that expression.
    #[test]
    fn expressions_are_typed_as_mysql_types_them() {
        let d = |ty: &str, nullable: bool, default: Option<&str>| {
            (ty.to_string(), nullable, default.map(str::to_string))
        };
        for (expr, want) in [
            ("1.5", d("decimal(2,1)", false, Some("0.0"))),
            ("id + 1", d("bigint", false, Some("0"))),
            ("amt * 2", d("decimal(11,2)", false, Some("0.00"))),
            ("amt - p", d("decimal(12,3)", true, None)),
            ("amt * p", d("decimal(15,5)", true, None)),
            ("amt / p", d("decimal(17,6)", true, None)),
            ("id / 2", d("decimal(14,4)", true, None)),
            ("SUM(amt)", d("decimal(32,2)", true, None)),
            ("AVG(id)", d("decimal(14,4)", true, None)),
            ("COUNT(*)", d("bigint", false, Some("0"))),
            ("CONCAT(name, code)", d("varchar(23)", true, None)),
            ("CONCAT(name, id)", d("varchar(31)", true, None)),
            ("SUBSTRING(name, 2, 5)", d("varchar(5)", true, None)),
            ("IFNULL(code, 'zz')", d("varchar(3)", false, Some(""))),
            ("IFNULL(id, 0)", d("bigint", false, Some("0"))),
            (
                "IF(id > 1, amt, 0)",
                d("decimal(10,2)", false, Some("0.00")),
            ),
            (
                "CASE WHEN id > 1 THEN amt ELSE p END",
                d("decimal(11,3)", true, None),
            ),
            ("ROUND(amt, 1)", d("decimal(10,1)", false, Some("0.0"))),
            ("CAST(id AS CHAR)", d("varchar(11)", true, None)),
            ("NOW()", d("datetime", false, Some("0000-00-00 00:00:00"))),
        ] {
            assert_eq!(described(expr), want, "{expr}");
        }
    }
}

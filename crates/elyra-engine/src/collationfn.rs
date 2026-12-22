//! `COLLATION(x)`, `CHARSET(x)` and `COERCIBILITY(x)`: how the expression `x`
//! compares, which its form decides and no value changes.
//!
//! The rules are MySQL 8.4.3's, measured on it. ElyraSQL has one character set
//! and two collations, and a column answers with the one it has: a
//! `utf8mb4_general_ci` column was mapped to `utf8mb4_0900_ai_ci` when it was
//! declared, and that is how it compares. An expression no rule here covers
//! is refused rather than guessed at.

use elyra_core::{Collation, ColumnType, Error, Result, Schema, Value};
use sqlparser::ast::{BinaryOperator, DataType, Expr, Function, UnaryOperator, Value as SqlValue};

use crate::predicate::function_arg_exprs;

const DEFAULT: &str = "utf8mb4_0900_ai_ci";
const BIN: &str = "utf8mb4_bin";
const BINARY: &str = "binary";
/// The collation of the strings the server makes: names, versions.
const SYSTEM: &str = "utf8mb3_general_ci";

/// What an expression is to a comparison.
#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Null,
    /// A number or a temporal value.
    Number,
    /// A JSON column: `binary` by itself, `utf8mb4_bin` as text.
    JsonColumn,
    /// A string of this collation and coercibility.
    Text(String, i64),
}

fn text(collation: &str, coercibility: i64) -> Kind {
    Kind::Text(collation.to_string(), coercibility)
}

impl Kind {
    fn collation(&self) -> &str {
        match self {
            Kind::Text(name, _) => name,
            _ => BINARY,
        }
    }

    fn charset(&self) -> &str {
        let collation = self.collation();
        collation.split('_').next().unwrap_or(collation)
    }

    fn coercibility(&self) -> i64 {
        match self {
            Kind::Null => 6,
            Kind::Number => 5,
            Kind::JsonColumn => 2,
            Kind::Text(_, c) => *c,
        }
    }

    /// The value as a string function reads it: a number is text of the
    /// connection's collation.
    fn into_text(self) -> Kind {
        match self {
            Kind::Number => text(DEFAULT, 4),
            Kind::JsonColumn => text(BIN, 2),
            other => other,
        }
    }
}

pub(crate) fn is_name(name: &str) -> bool {
    ["collation", "charset", "coercibility"]
        .iter()
        .any(|f| name.eq_ignore_ascii_case(f))
}

/// The value of `f`, one of the three functions, over rows of `schema`.
pub(crate) fn eval(f: &Function, schema: &Schema) -> Result<Value> {
    answer(f, Some(schema))
}

/// `e` as the literal it is, when it is one of the three functions over an
/// expression that reads no column. Before the functions that name the
/// session are replaced: `COLLATION(USER())` is `utf8mb3_general_ci`, and that
/// of the name `USER()` stands for is not.
pub(crate) fn resolve(e: &mut Expr) {
    let Expr::Function(f) = e else { return };
    if !f.name.0.last().is_some_and(|n| is_name(&n.value)) || computed_apart(f) != Apart::No {
        return;
    }
    // An error is the evaluator's to give, with the columns known.
    match answer(f, None) {
        Ok(Value::Text(s)) => *e = Expr::Value(SqlValue::SingleQuotedString(s)),
        // As a sum: `ORDER BY COERCIBILITY('a')` is not `ORDER BY 4`.
        Ok(Value::Int(n)) => {
            let number = |n: i64| Box::new(Expr::Value(SqlValue::Number(n.to_string(), false)));
            *e = Expr::BinaryOp {
                left: number(n),
                op: BinaryOperator::Plus,
                right: number(0),
            }
        }
        _ => {}
    }
}

/// Whether part of a call's argument is computed before the call is.
#[derive(PartialEq)]
enum Apart {
    No,
    /// An aggregate of numbers, which is a number however it is computed.
    Number,
    /// A subquery, a window function, or an aggregate that keeps the collation
    /// of what it reads. The evaluator is given its value, which has none.
    Yes,
}

fn computed_apart(f: &Function) -> Apart {
    use std::ops::ControlFlow;
    struct Find(Apart);
    impl sqlparser::ast::Visitor for Find {
        type Break = ();
        fn pre_visit_query(&mut self, _: &sqlparser::ast::Query) -> ControlFlow<()> {
            self.0 = Apart::Yes;
            ControlFlow::Break(())
        }
        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            let Expr::Function(f) = e else {
                return ControlFlow::Continue(());
            };
            if f.over.is_some() {
                self.0 = Apart::Yes;
                return ControlFlow::Break(());
            }
            if crate::aggregate::is_aggregate_call(e) {
                if !matches!(
                    function_name(f).as_str(),
                    "count"
                        | "sum"
                        | "avg"
                        | "std"
                        | "stddev"
                        | "stddev_pop"
                        | "stddev_samp"
                        | "variance"
                        | "var_pop"
                        | "var_samp"
                ) {
                    self.0 = Apart::Yes;
                    return ControlFlow::Break(());
                }
                self.0 = Apart::Number;
            }
            ControlFlow::Continue(())
        }
    }
    let mut find = Find(Apart::No);
    let _ = sqlparser::ast::Visit::visit(&f.args, &mut find);
    find.0
}

/// Refuse one of the three functions whose argument the evaluator could not
/// tell the collation of: it sees the value a subquery or an aggregate gave,
/// and would answer as for a literal.
pub(crate) fn check(e: &Expr) -> Result<()> {
    match e {
        Expr::Function(f)
            if f.name.0.last().is_some_and(|n| is_name(&n.value))
                && computed_apart(f) == Apart::Yes =>
        {
            Err(unknown(e))
        }
        _ => Ok(()),
    }
}

fn answer(f: &Function, schema: Option<&Schema>) -> Result<Value> {
    let name = function_name(f);
    let args = function_arg_exprs(f)?;
    crate::predicate::validate_scalar_function_arity(&name, args.len())?;
    let kind = kind(args[0], schema)?;
    Ok(match name.as_str() {
        "collation" => Value::Text(kind.collation().to_string()),
        "charset" => Value::Text(kind.charset().to_string()),
        _ => Value::Int(kind.coercibility()),
    })
}

fn function_name(f: &Function) -> String {
    f.name
        .0
        .last()
        .map(|i| i.value.to_ascii_lowercase())
        .unwrap_or_default()
}

fn unknown(e: &Expr) -> Error {
    Error::Unsupported(format!("the collation of this expression: {e}"))
}

fn column(parts: &[sqlparser::ast::Ident], schema: Option<&Schema>, e: &Expr) -> Result<Kind> {
    let schema = schema.ok_or_else(|| unknown(e))?;
    let index = crate::predicate::resolve_index_parts(parts, schema)?;
    let column = schema.columns.get(index).ok_or_else(|| unknown(e))?;
    Ok(match column.ty {
        ColumnType::Text => match column.collation {
            Collation::Ci => text(DEFAULT, 2),
            Collation::Bin => text(BIN, 2),
        },
        ColumnType::Bytes | ColumnType::Vector(_) => text(BINARY, 2),
        ColumnType::Json => Kind::JsonColumn,
        _ => Kind::Number,
    })
}

fn kind(e: &Expr, schema: Option<&Schema>) -> Result<Kind> {
    let of = |e: &Expr| kind(e, schema);
    Ok(match e {
        // `CURRENT_USER` without parentheses is the function.
        Expr::Identifier(ident)
            if ident.quote_style.is_none() && ident.value.eq_ignore_ascii_case("current_user") =>
        {
            text(SYSTEM, 3)
        }
        Expr::Identifier(ident) => column(std::slice::from_ref(ident), schema, e)?,
        Expr::CompoundIdentifier(parts) => column(parts, schema, e)?,
        Expr::Nested(inner) => of(inner)?,
        Expr::Collate { .. } if crate::predicate::read_value(e).is_some() => text("utf8mb4_bin", 2),
        Expr::Function(f) if crate::storedfn::of_call(f).is_some() => {
            let column = crate::storedfn::return_column(f).ok_or_else(|| unknown(e))?;
            match column.ty {
                ColumnType::Text => match column.collation {
                    Collation::Ci => text(DEFAULT, 4),
                    Collation::Bin => text(BIN, 4),
                },
                ColumnType::Json => text(BIN, 4),
                _ => text(BINARY, 4),
            }
        }
        Expr::Collate { collation, .. } => {
            let name = collation.0.last().ok_or_else(|| unknown(e))?;
            Collation::explicit(&name.value)?;
            text(&name.value.to_ascii_lowercase(), 0)
        }
        Expr::Value(value) => match value {
            SqlValue::Null => Kind::Null,
            SqlValue::Number(..) | SqlValue::Boolean(_) => Kind::Number,
            SqlValue::HexStringLiteral(_)
            | SqlValue::SingleQuotedByteStringLiteral(_)
            | SqlValue::DoubleQuotedByteStringLiteral(_) => text(BINARY, 4),
            SqlValue::NationalStringLiteral(_) => text(SYSTEM, 4),
            SqlValue::SingleQuotedString(_) | SqlValue::DoubleQuotedString(_) => text(DEFAULT, 4),
            _ => return Err(unknown(e)),
        },
        Expr::IntroducedString { introducer, .. } => {
            match introducer.to_ascii_lowercase().as_str() {
                "_binary" => text(BINARY, 4),
                "_utf8mb4" => text(DEFAULT, 4),
                "_utf8mb3" | "_utf8" => text(SYSTEM, 4),
                _ => return Err(unknown(e)),
            }
        }
        Expr::TypedString { .. }
        | Expr::Extract { .. }
        | Expr::Ceil { .. }
        | Expr::Floor { .. }
        | Expr::IsNull(_)
        | Expr::IsNotNull(_)
        | Expr::IsTrue(_)
        | Expr::IsNotTrue(_)
        | Expr::IsFalse(_)
        | Expr::IsNotFalse(_)
        | Expr::IsUnknown(_)
        | Expr::IsNotUnknown(_)
        | Expr::InList { .. }
        | Expr::InSubquery { .. }
        | Expr::Between { .. }
        | Expr::Like { .. }
        | Expr::Exists { .. }
        | Expr::MatchAgainst { .. } => Kind::Number,
        // Numbers that MySQL gives their operands' strength.
        Expr::RLike { .. } | Expr::Position { .. } => text(BINARY, 2),
        Expr::UnaryOp { op, expr } => match op {
            UnaryOperator::Minus
            | UnaryOperator::Not
            | UnaryOperator::BangNot
            | UnaryOperator::PGBitwiseNot => Kind::Number,
            // `+x` is `x`.
            UnaryOperator::Plus => of(expr)?,
            _ => return Err(unknown(e)),
        },
        Expr::BinaryOp { left, op, right } => match op {
            // The parser attaches a trailing `COLLATE` to the path.
            BinaryOperator::Arrow | BinaryOperator::LongArrow
                if matches!(right.as_ref(), Expr::Collate { .. }) =>
            {
                of(right)?
            }
            BinaryOperator::Arrow => text(BIN, 2),
            BinaryOperator::LongArrow => text(BIN, 4),
            BinaryOperator::StringConcat => joined(vec![of(left)?, of(right)?])?,
            // `d + INTERVAL 1 DAY` is a date for a date, text for text.
            BinaryOperator::Plus | BinaryOperator::Minus
                if matches!(right.as_ref(), Expr::Interval(_)) =>
            {
                moved(of(left)?)
            }
            BinaryOperator::Plus if matches!(left.as_ref(), Expr::Interval(_)) => moved(of(right)?),
            _ => Kind::Number,
        },
        Expr::Cast { data_type, .. } => cast(data_type, e)?,
        Expr::Convert {
            data_type: Some(data_type),
            charset: None,
            ..
        } => cast(data_type, e)?,
        Expr::Convert {
            charset: Some(charset),
            ..
        } => match charset.to_string().to_ascii_lowercase().as_str() {
            "utf8mb4" => text(DEFAULT, 2),
            "binary" => text(BINARY, 2),
            _ => return Err(unknown(e)),
        },
        Expr::Case {
            results,
            else_result,
            ..
        } => {
            let mut kinds = results.iter().map(of).collect::<Result<Vec<_>>>()?;
            if let Some(last) = else_result {
                kinds.push(of(last)?);
            }
            merged(kinds)?
        }
        Expr::Substring { expr, .. } => of(expr)?.into_text(),
        Expr::Trim {
            expr, trim_what, ..
        } => {
            let mut kinds = vec![of(expr)?];
            if let Some(what) = trim_what {
                kinds.push(of(what)?);
            }
            joined(kinds)?
        }
        Expr::Function(f) => function(f, schema, e)?,
        _ => return Err(unknown(e)),
    })
}

fn moved(base: Kind) -> Kind {
    match base {
        Kind::Number | Kind::Null => Kind::Number,
        _ => text(DEFAULT, 4),
    }
}

fn cast(data_type: &DataType, e: &Expr) -> Result<Kind> {
    Ok(match data_type {
        DataType::Char(_)
        | DataType::Character(_)
        | DataType::Varchar(_)
        | DataType::CharVarying(_)
        | DataType::CharacterVarying(_)
        | DataType::Text => text(DEFAULT, 2),
        DataType::Binary(_) | DataType::Varbinary(_) => text(BINARY, 2),
        DataType::JSON => text(BIN, 2),
        DataType::Date
        | DataType::Datetime(_)
        | DataType::Time(..)
        | DataType::Timestamp(..)
        | DataType::Integer(_)
        | DataType::BigInt(_)
        | DataType::UnsignedInteger(_)
        | DataType::UnsignedBigInt(_)
        | DataType::Decimal(_)
        | DataType::Dec(_)
        | DataType::Numeric(_)
        | DataType::Float(_)
        | DataType::Double
        | DataType::DoublePrecision
        | DataType::Real => Kind::Number,
        DataType::Custom(name, _)
            if ["signed", "unsigned", "year"]
                .iter()
                .any(|n| name.to_string().eq_ignore_ascii_case(n)) =>
        {
            Kind::Number
        }
        _ => return Err(unknown(e)),
    })
}

fn function(f: &Function, schema: Option<&Schema>, e: &Expr) -> Result<Kind> {
    let name = function_name(f);
    let args = || {
        function_arg_exprs(f)?
            .into_iter()
            .map(|a| kind(a, schema))
            .collect::<Result<Vec<_>>>()
    };
    let first = || args()?.into_iter().next().ok_or_else(|| unknown(e));
    Ok(match name.as_str() {
        // Strings made of their arguments.
        "concat" | "concat_ws" | "replace" | "regexp_replace" => joined(args()?)?,
        "make_set" | "elt" | "export_set" => {
            let mut kinds = args()?;
            kinds.truncate(if name == "export_set" { 4 } else { usize::MAX });
            if !kinds.is_empty() {
                kinds.remove(0);
            }
            joined(kinds)?
        }
        "insert" | "lpad" | "rpad" => {
            let mut kinds = args()?;
            if kinds.len() < 3 {
                return Err(unknown(e));
            }
            let other = kinds.swap_remove(kinds.len() - 1);
            joined(vec![kinds.swap_remove(0), other])?
        }
        "substring_index" => {
            let mut kinds = args()?;
            kinds.truncate(2);
            joined(kinds)?
        }
        "lower" | "lcase" | "upper" | "ucase" | "substring" | "substr" | "mid" | "left"
        | "right" | "trim" | "ltrim" | "rtrim" | "reverse" | "repeat" | "soundex" | "quote"
        | "regexp_substr" => first()?.into_text(),
        // One of their arguments.
        "coalesce" | "ifnull" | "nvl" | "greatest" | "least" => merged(args()?)?,
        "if" => {
            let mut kinds = args()?;
            if kinds.len() != 3 {
                return Err(unknown(e));
            }
            kinds.remove(0);
            merged(kinds)?
        }
        "nullif" | "any_value" => first()?,
        // Strings made from anything, in the connection's collation.
        "hex" | "md5" | "sha" | "sha1" | "sha2" | "bin" | "oct" | "conv" | "format" | "space"
        | "dayname" | "monthname" | "to_base64" | "inet_ntoa" | "inet6_ntoa" | "bin_to_uuid"
        | "st_astext" | "st_aswkt" => text(DEFAULT, 4),
        "date_format" | "time_format" => match args()?.into_iter().nth(1) {
            Some(Kind::Text(_, c)) => text(DEFAULT, c),
            _ => text(DEFAULT, 4),
        },
        "from_unixtime" => match args()?.len() {
            1 => Kind::Number,
            _ => text(DEFAULT, 4),
        },
        "date_add" | "date_sub" | "adddate" | "subdate" | "addtime" | "subtime" => {
            match function_arg_exprs(f)?.first() {
                Some(base) => moved(kind(base, schema)?),
                None => return Err(unknown(e)),
            }
        }
        "timestampadd" => match function_arg_exprs(f)?.get(2) {
            Some(base) => moved(kind(base, schema)?),
            None => return Err(unknown(e)),
        },
        // Bytes.
        "unhex" | "from_base64" | "aes_encrypt" | "aes_decrypt" | "compress" | "uncompress"
        | "random_bytes" | "inet6_aton" | "uuid_to_bin" | "char" | "point" => text(BINARY, 4),
        "field" | "instr" | "locate" | "position" => match joined(args()?)? {
            Kind::Text(_, c) => text(BINARY, c),
            other => other,
        },
        // JSON.
        "json_extract"
        | "json_array"
        | "json_object"
        | "json_keys"
        | "json_set"
        | "json_insert"
        | "json_replace"
        | "json_remove"
        | "json_merge_patch"
        | "json_merge_preserve"
        | "json_merge"
        | "json_array_append"
        | "json_array_insert"
        | "json_search" => text(BIN, 2),
        "json_unquote" | "json_type" | "json_quote" | "json_pretty" => text(BIN, 4),
        // The server's own strings.
        "user" | "session_user" | "system_user" | "current_user" | "current_role" | "database"
        | "schema" | "version" => text(SYSTEM, 3),
        "uuid" | "collation" | "charset" => text(SYSTEM, 4),
        // Numbers and temporal values.
        "coercibility" | "connection_id" | "last_insert_id" | "found_rows" | "row_count"
        | "length" | "octet_length" | "char_length" | "character_length" | "bit_length"
        | "ascii" | "ord" | "crc32" | "bit_count" | "abs" | "ceil" | "ceiling" | "floor"
        | "round" | "truncate" | "sign" | "sqrt" | "exp" | "ln" | "log" | "log2" | "log10"
        | "pow" | "power" | "mod" | "pi" | "rand" | "sin" | "cos" | "tan" | "cot" | "asin"
        | "acos" | "atan" | "atan2" | "radians" | "degrees" | "isnull" | "strcmp" | "interval"
        | "find_in_set" | "json_length" | "json_valid" | "json_depth" | "json_contains"
        | "json_contains_path" | "json_overlaps" | "now" | "current_timestamp" | "localtime"
        | "localtimestamp" | "sysdate" | "utc_timestamp" | "curdate" | "current_date"
        | "utc_date" | "curtime" | "current_time" | "utc_time" | "date" | "time" | "timestamp"
        | "year" | "month" | "day" | "dayofmonth" | "hour" | "minute" | "second"
        | "microsecond" | "quarter" | "week" | "weekofyear" | "yearweek" | "weekday"
        | "dayofweek" | "dayofyear" | "last_day" | "makedate" | "maketime" | "from_days"
        | "to_days" | "to_seconds" | "time_to_sec" | "sec_to_time" | "datediff" | "timediff"
        | "timestampdiff" | "convert_tz" | "str_to_date" | "unix_timestamp" | "period_add"
        | "period_diff" | "inet_aton" | "is_uuid" => Kind::Number,
        _ => return Err(unknown(e)),
    })
}

/// The collation of a string built from all of `kinds`, a number among them
/// being text.
fn joined(kinds: Vec<Kind>) -> Result<Kind> {
    merged(kinds.into_iter().map(Kind::into_text).collect())
}

/// The collation of a value that is one of `kinds`: the strongest string's
/// (the lowest coercibility), as MySQL aggregates them. All numbers, it is a
/// number; a number among strings is text.
fn merged(kinds: Vec<Kind>) -> Result<Kind> {
    let any_text = kinds
        .iter()
        .any(|k| matches!(k, Kind::Text(..) | Kind::JsonColumn));
    if !any_text {
        return Ok(if kinds.contains(&Kind::Number) {
            Kind::Number
        } else {
            Kind::Null
        });
    }
    let mut strongest: Option<(String, i64)> = None;
    for kind in kinds {
        let Kind::Text(name, level) = kind.into_text() else {
            continue;
        };
        strongest = Some(match strongest.take() {
            None => (name, level),
            Some(current) if current.1 != level => {
                if current.1 < level {
                    current
                } else {
                    (name, level)
                }
            }
            Some(current) if current.0 == name => current,
            Some(current) if level == 0 => {
                return Err(Error::CollationMix(current.0, name, "collation".into()))
            }
            // Bytes outrank text, and an exact collation another.
            Some(current) => {
                let rank = |n: &str| match n {
                    BINARY => 0,
                    BIN => 1,
                    DEFAULT => 2,
                    _ => 3,
                };
                if rank(&current.0) <= rank(&name) {
                    current
                } else {
                    (name, level)
                }
            }
        });
    }
    Ok(strongest.map_or(Kind::Null, |(name, level)| Kind::Text(name, level)))
}

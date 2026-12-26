//! How an expression compares, which its form decides and no value changes:
//! the collation of a comparison ([`cmp_collation`], [`among`], [`join`]), of a
//! sort or group key and of a result column ([`of`]), and the answers of
//! `COLLATION(x)`, `CHARSET(x)` and `COERCIBILITY(x)`.
//!
//! The rules are MySQL 8.4.3's, measured on it. ElyraSQL has one character set
//! and four collations, and a column answers with the one it has: a
//! `utf8mb4_general_ci` column was mapped to `utf8mb4_0900_ai_ci` when it was
//! declared, and that is how it compares. The three functions refuse an
//! expression no rule here covers rather than guess at it; a comparison takes
//! it for a string of the default collation.
//!
//! A comparison may be asked for its collation once for each row, so nothing
//! here allocates on the way to one.

use elyra_core::{Collation, ColumnDef, ColumnType, Error, Result, Schema, Value};
use sqlparser::ast::{BinaryOperator, DataType, Expr, Function, UnaryOperator, Value as SqlValue};

use crate::predicate::function_arg_exprs;

const DEFAULT: &str = "utf8mb4_0900_ai_ci";
const BIN: &str = "utf8mb4_bin";
const ACCENTS: &str = "utf8mb4_0900_as_ci";
const UNICODE: &str = "utf8mb4_unicode_ci";
const BINARY: &str = "binary";
/// The collation of the strings the server makes: names, versions.
const SYSTEM: &str = "utf8mb3_general_ci";

/// What an expression is to a comparison.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind<'a> {
    Null,
    /// A number or a temporal value.
    Number,
    /// A JSON column: `binary` by itself, `utf8mb4_bin` as text.
    JsonColumn,
    /// A string of this collation, as an explicit `COLLATE` writes it, and
    /// coercibility.
    Text(&'a str, i64),
}

fn text(collation: &str, coercibility: i64) -> Kind<'_> {
    Kind::Text(collation, coercibility)
}

/// A column's or a stored function's text.
fn stored(collation: Collation, coercibility: i64) -> Kind<'static> {
    text(collation.name(), coercibility)
}

impl<'a> Kind<'a> {
    fn collation(&self) -> &'a str {
        match self {
            Kind::Text(name, _) => name,
            _ => BINARY,
        }
    }

    fn charset(&self) -> &'a str {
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
    fn into_text(self) -> Kind<'a> {
        match self {
            Kind::Number => text(DEFAULT, 4),
            Kind::JsonColumn => text(BIN, 2),
            other => other,
        }
    }

    /// How strings of this kind compare. Numbers, dates and documents compare
    /// as what they are under either collation.
    fn compares(&self) -> Collation {
        match self {
            Kind::Text(DEFAULT, _) => Collation::Ci,
            Kind::Text(BIN | BINARY, _) => Collation::Bin,
            Kind::Text(name, _) => Collation::from_name(name),
            _ => Collation::Ci,
        }
    }
}

/// The collation `e` has over rows of `schema`: that of a sort or group key,
/// of `DISTINCT`, `MIN` and `MAX` of it, and of the result column it makes.
pub(crate) fn of(e: &Expr, schema: &Schema) -> Collation {
    // Lenient, a kind is an error only for two different explicit collations.
    lenient(schema)
        .kind(e)
        .map_or(Collation::Ci, |k| k.compares())
}

/// Whether `e` is a binary string.
pub(crate) fn is_binary_text(e: &Expr, schema: &Schema) -> bool {
    matches!(lenient(schema).kind(e), Ok(Kind::Text(BINARY, _)))
}

/// Give `column`, the result column of `e`, the collation of `e`.
pub(crate) fn describe(column: &mut ColumnDef, e: &Expr, schema: &Schema) {
    describe_as(column, lenient(schema).kind(e));
}

/// Give `column`, which holds the values of each of `parts`, their collation.
pub(crate) fn describe_merged<'a>(
    column: &mut ColumnDef,
    parts: impl IntoIterator<Item = &'a ColumnDef>,
) {
    describe_as(column, merged(parts.into_iter().map(|c| Ok(of_column(c)))));
}

fn describe_as(column: &mut ColumnDef, kind: Result<Kind<'_>>) {
    let kind = kind.unwrap_or(Kind::Null);
    column.collation = kind.compares();
    column.result_metadata.coercibility = match kind {
        Kind::Text(_, level) if level != 2 => u8::try_from(level).ok(),
        _ => None,
    };
}

fn of_column(column: &ColumnDef) -> Kind<'static> {
    match column.ty {
        ColumnType::Text => stored(
            column.collation,
            column.result_metadata.coercibility.map_or(2, i64::from),
        ),
        ColumnType::Bytes | ColumnType::Vector(_) => text(BINARY, 2),
        // A number to a comparison, which has no use for a collation.
        ColumnType::UInt if column.result_metadata.bit.is_some() => text(BINARY, 2),
        ColumnType::Json => Kind::JsonColumn,
        _ => Kind::Number,
    }
}

/// The collation of `e`, an expression over no row, when it is a string of
/// another than the default.
pub(crate) fn other_name(e: &Expr) -> Option<String> {
    let rule = Rule {
        schema: None,
        strict: false,
    };
    match rule.kind(e) {
        Ok(Kind::Text(name, _)) if name != DEFAULT => Some(name.to_ascii_lowercase()),
        _ => None,
    }
}

/// [`other_name`] of a result column.
pub(crate) fn other_name_of_column(column: &ColumnDef) -> Option<String> {
    match of_column(column) {
        Kind::Text(name, _) if name != DEFAULT => Some(name.into()),
        _ => None,
    }
}

/// The collation `l` and `r` compare under.
pub(crate) fn cmp_collation(l: &Expr, r: &Expr, schema: &Schema) -> Collation {
    among([l, r], schema)
}

/// The one collation all of `operands` compare under, as MySQL compares the
/// operand of `IN`, `BETWEEN` or `CASE` with each of the others, and the
/// arguments of `GREATEST` and `LEAST` with one another.
pub(crate) fn among<'a>(
    operands: impl IntoIterator<Item = &'a Expr>,
    schema: &Schema,
) -> Collation {
    let rule = lenient(schema);
    joined(operands.into_iter().map(|e| rule.kind(e))).map_or(Collation::Ci, |k| k.compares())
}

/// The collation the function `name`, which looks for one of `args` in
/// another, compares under: that of the string it looks in, or for `FIELD` of
/// the one it looks for; and of all of them for the others.
pub(crate) fn of_search(name: &str, args: &[&Expr], schema: &Schema) -> Collation {
    let decides = match name {
        "field" | "instr" => 0..1,
        "locate" | "position" => 1..2,
        "regexp_substr" | "regexp_replace" | "regexp_like" | "regexp_instr" => 0..2,
        _ => 0..args.len(),
    };
    among(args.get(decides).unwrap_or(&[]).iter().copied(), schema)
}

/// The collation `l`, over rows of one schema, and `r`, over another's,
/// compare under.
pub(crate) fn join(l: &Expr, lschema: &Schema, r: &Expr, rschema: &Schema) -> Collation {
    joined([lenient(lschema).kind(l), lenient(rschema).kind(r)])
        .map_or(Collation::Ci, |k| k.compares())
}

/// The collation a column of `collation` and the constant `e` compare under.
pub(crate) fn with_column(collation: Collation, e: &Expr) -> Collation {
    let rule = Rule {
        schema: None,
        strict: false,
    };
    joined([Ok(stored(collation, 2)), rule.kind(e)]).map_or(Collation::Ci, |k| k.compares())
}

/// The explicit collation of `e`, as it is written: its own `COLLATE` or that
/// of the operand which gives the string its collation.
pub(crate) fn explicit_name(e: &Expr) -> Option<&str> {
    let rule = Rule {
        schema: None,
        strict: false,
    };
    match rule.kind(e) {
        Ok(Kind::Text(name, 0)) => Some(name),
        _ => None,
    }
}

fn lenient(schema: &Schema) -> Rule<'_> {
    Rule {
        schema: Some(schema),
        strict: false,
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
    let kind = Rule {
        schema,
        strict: true,
    }
    .kind(args[0])?;
    Ok(match name.as_str() {
        "collation" => Value::Text(kind.collation().to_ascii_lowercase()),
        "charset" => Value::Text(kind.charset().to_ascii_lowercase()),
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

/// What gives an expression its kind: the columns it is over, and whether one
/// no rule covers is an error or a string of the default collation.
#[derive(Clone, Copy)]
struct Rule<'s> {
    schema: Option<&'s Schema>,
    strict: bool,
}

impl Rule<'_> {
    fn unknown<'e>(&self, e: &Expr) -> Result<Kind<'e>> {
        match self.strict {
            true => Err(unknown(e)),
            false => Ok(text(DEFAULT, 4)),
        }
    }

    fn column<'e>(&self, parts: &[sqlparser::ast::Ident], e: &Expr) -> Result<Kind<'e>> {
        let Some(schema) = self.schema else {
            return self.unknown(e);
        };
        let index = match crate::predicate::resolve_index_parts(parts, schema) {
            Ok(index) => index,
            Err(error) if self.strict => return Err(error),
            Err(_) => return self.unknown(e),
        };
        let Some(column) = schema.columns.get(index) else {
            return self.unknown(e);
        };
        Ok(of_column(column))
    }

    fn kind<'e>(&self, e: &'e Expr) -> Result<Kind<'e>> {
        let of = |e: &'e Expr| self.kind(e);
        Ok(match e {
            // `CURRENT_USER` without parentheses is the function.
            Expr::Identifier(ident)
                if ident.quote_style.is_none()
                    && ident.value.eq_ignore_ascii_case("current_user") =>
            {
                text(SYSTEM, 3)
            }
            Expr::Identifier(ident) => self.column(std::slice::from_ref(ident), e)?,
            Expr::CompoundIdentifier(parts) => self.column(parts, e)?,
            Expr::Nested(inner) => of(inner)?,
            Expr::Function(f) if crate::uservar::call(f).is_some() => {
                match crate::uservar::typed_as(f) {
                    Some(value) => of(value)?,
                    None => return self.unknown(e),
                }
            }
            Expr::Function(f) if crate::storedfn::of_call(f).is_some() => {
                let Some(column) = crate::storedfn::return_column(f) else {
                    return self.unknown(e);
                };
                match column.ty {
                    ColumnType::Text => stored(column.collation, 4),
                    ColumnType::Json => text(BIN, 4),
                    _ => text(BINARY, 4),
                }
            }
            Expr::Collate { collation, .. } => {
                if let Some((name, level)) = crate::predicate::read_collation(collation) {
                    return Ok(text(name, level));
                }
                match crate::predicate::field(e) {
                    Some(crate::predicate::Field::Bit(_) | crate::predicate::Field::BitItem(_)) => {
                        return Ok(text(BINARY, 2))
                    }
                    Some(crate::predicate::Field::Date) => return Ok(Kind::Number),
                    None => {}
                }
                let Some(name) = collation.0.last() else {
                    return self.unknown(e);
                };
                // A name that is no collation was refused before the statement ran
                // (`predicate::check_collations`).
                if self.strict {
                    Collation::explicit(&name.value)?;
                }
                text(&name.value, 0)
            }
            Expr::Value(value) => match value {
                SqlValue::Null => Kind::Null,
                SqlValue::Number(..) | SqlValue::Boolean(_) => Kind::Number,
                SqlValue::HexStringLiteral(_)
                | SqlValue::SingleQuotedByteStringLiteral(_)
                | SqlValue::DoubleQuotedByteStringLiteral(_) => text(BINARY, 4),
                SqlValue::NationalStringLiteral(_) => text(SYSTEM, 4),
                SqlValue::SingleQuotedString(_) | SqlValue::DoubleQuotedString(_) => {
                    text(DEFAULT, 4)
                }
                _ => return self.unknown(e),
            },
            Expr::IntroducedString { introducer, .. } => {
                let is = |name: &str| introducer.eq_ignore_ascii_case(name);
                match () {
                    _ if is("_binary") => text(BINARY, 4),
                    _ if is("_utf8mb4") => text(DEFAULT, 4),
                    _ if is("_utf8mb3") || is("_utf8") => text(SYSTEM, 4),
                    _ => return self.unknown(e),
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
                _ => return self.unknown(e),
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
                BinaryOperator::StringConcat => joined([of(left), of(right)])?,
                // `d + INTERVAL 1 DAY` is a date for a date, text for text.
                BinaryOperator::Plus | BinaryOperator::Minus
                    if matches!(right.as_ref(), Expr::Interval(_)) =>
                {
                    moved(of(left)?)
                }
                BinaryOperator::Plus if matches!(left.as_ref(), Expr::Interval(_)) => {
                    moved(of(right)?)
                }
                _ => Kind::Number,
            },
            Expr::Cast { data_type, .. } => self.cast(data_type, e)?,
            Expr::Convert {
                data_type: Some(data_type),
                charset: None,
                ..
            } => self.cast(data_type, e)?,
            Expr::Convert {
                charset: Some(charset),
                ..
            } => text(crate::charset::default_collation(charset)?, 2),
            Expr::Case {
                results,
                else_result,
                ..
            } => merged(results.iter().chain(else_result.as_deref()).map(of))?,
            Expr::Substring { expr, .. } => of(expr)?.into_text(),
            // Not the collation of what is trimmed off.
            Expr::Trim { expr, .. } => of(expr)?.into_text(),
            Expr::Function(f) => self.function(f, e)?,
            _ => return self.unknown(e),
        })
    }

    fn cast<'e>(&self, data_type: &DataType, e: &Expr) -> Result<Kind<'e>> {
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
                if matches!(name.0.as_slice(), [name] if ["signed", "unsigned", "year"]
                .iter()
                .any(|n| name.value.eq_ignore_ascii_case(n))) =>
            {
                Kind::Number
            }
            _ => return self.unknown(e),
        })
    }

    fn function<'e>(&self, f: &'e Function, e: &Expr) -> Result<Kind<'e>> {
        let mut lower = [0u8; 32];
        let name = lowercase(f, &mut lower);
        let args = || arguments(f).map(|a| a.map_or_else(|| self.unknown(e), |a| self.kind(a)));
        let nth = |n: usize| args().nth(n).unwrap_or_else(|| self.unknown(e));
        let first = || nth(0);
        Ok(match name {
            // Strings made of their arguments.
            "concat" | "concat_ws" => joined(args())?,
            "regexp_substr" | "regexp_replace" => joined(args().take(2))?,
            "make_set" | "elt" => joined(args().skip(1))?,
            "export_set" => joined(args().skip(1).take(3))?,
            // Strings made of the first: what is put into it, or looked for in
            // it, does not give its collation.
            "lower" | "lcase" | "upper" | "ucase" | "substring" | "substr" | "mid" | "left"
            | "right" | "trim" | "ltrim" | "rtrim" | "reverse" | "repeat" | "soundex"
            | "replace" | "insert" | "lpad" | "rpad" | "substring_index" => first()?.into_text(),
            // A literal, which is text of bytes too.
            "quote" => match first()?.into_text() {
                Kind::Text(BINARY, c) => text(DEFAULT, c),
                kind => kind,
            },
            // One of their arguments.
            "coalesce" | "ifnull" | "nvl" | "greatest" | "least" => merged(args())?,
            "if" => merged(args().skip(1))?,
            "nullif" => match first()? {
                Kind::JsonColumn => text(BIN, 2),
                kind => kind,
            },
            "any_value" | "min" | "max" | "first_value" | "last_value" | "nth_value" => first()?,
            // The value of another row, or the default.
            "lag" | "lead" => merged(args().enumerate().filter(|(n, _)| *n != 1).map(|(_, k)| k))?,
            "group_concat" => joined(args())?.into_text(),
            // Strings made from anything, in the connection's collation.
            "hex" | "md5" | "sha" | "sha1" | "sha2" | "bin" | "oct" | "conv" | "format"
            | "space" | "dayname" | "monthname" | "to_base64" | "inet_ntoa" | "inet6_ntoa"
            | "bin_to_uuid" | "get_format" | "st_astext" | "st_aswkt" => text(DEFAULT, 4),
            "date_format" | "time_format" => match args().nth(1).transpose()? {
                Some(Kind::Text(_, c)) => text(DEFAULT, c),
                _ => text(DEFAULT, 4),
            },
            "from_unixtime" => match args().count() {
                1 => Kind::Number,
                _ => text(DEFAULT, 4),
            },
            "date_add" | "date_sub" | "adddate" | "subdate" | "addtime" | "subtime" => {
                moved(first()?)
            }
            "timestampadd" => moved(nth(2)?),
            // Bytes.
            "unhex" | "from_base64" | "aes_encrypt" | "aes_decrypt" | "compress" | "uncompress"
            | "random_bytes" | "inet6_aton" | "uuid_to_bin" | "char" | "point" => text(BINARY, 4),
            "field" | "instr" => match joined(args())? {
                Kind::Text(_, c) => text(BINARY, c),
                other => other,
            },
            // The optional numbers after the strings have no say.
            "locate" | "position" | "regexp_like" | "regexp_instr" => match joined(args().take(2))?
            {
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
            "json_value" => match crate::jsonvalue::returning(f) {
                crate::jsonvalue::Ret::Text(_) => text(BIN, 4),
                _ => return self.unknown(e),
            },
            // The server's own strings.
            "user" | "session_user" | "system_user" | "current_user" | "current_role"
            | "database" | "schema" | "version" => text(SYSTEM, 3),
            "uuid" | "collation" | "charset" | "format_bytes" | "format_pico_time" => {
                text(SYSTEM, 4)
            }
            // Numbers and temporal values.
            "coercibility"
            | "connection_id"
            | "last_insert_id"
            | "found_rows"
            | "row_count"
            | "length"
            | "octet_length"
            | "char_length"
            | "character_length"
            | "bit_length"
            | "ascii"
            | "ord"
            | "crc32"
            | "bit_count"
            | "abs"
            | "ceil"
            | "ceiling"
            | "floor"
            | "round"
            | "truncate"
            | "sign"
            | "sqrt"
            | "exp"
            | "ln"
            | "log"
            | "log2"
            | "log10"
            | "pow"
            | "power"
            | "mod"
            | "pi"
            | "rand"
            | "sin"
            | "cos"
            | "tan"
            | "cot"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "radians"
            | "degrees"
            | "isnull"
            | "strcmp"
            | "interval"
            | "find_in_set"
            | "json_length"
            | "json_valid"
            | "json_depth"
            | "json_contains"
            | "json_contains_path"
            | "json_overlaps"
            | "now"
            | "current_timestamp"
            | "localtime"
            | "localtimestamp"
            | "sysdate"
            | "utc_timestamp"
            | "curdate"
            | "current_date"
            | "utc_date"
            | "curtime"
            | "current_time"
            | "utc_time"
            | "date"
            | "time"
            | "timestamp"
            | "year"
            | "month"
            | "day"
            | "dayofmonth"
            | "hour"
            | "minute"
            | "second"
            | "microsecond"
            | "quarter"
            | "week"
            | "weekofyear"
            | "yearweek"
            | "weekday"
            | "dayofweek"
            | "dayofyear"
            | "last_day"
            | "makedate"
            | "maketime"
            | "from_days"
            | "to_days"
            | "to_seconds"
            | "time_to_sec"
            | "sec_to_time"
            | "datediff"
            | "timediff"
            | "timestampdiff"
            | "convert_tz"
            | "str_to_date"
            | "unix_timestamp"
            | "period_add"
            | "period_diff"
            | "inet_aton"
            | "is_uuid"
            | "is_ipv4"
            | "is_ipv6"
            | "is_ipv4_compat"
            | "is_ipv4_mapped"
            | "uuid_short"
            | "uncompressed_length"
            | "sleep"
            | "benchmark" => Kind::Number,
            _ => return self.unknown(e),
        })
    }
}

fn moved(base: Kind<'_>) -> Kind<'_> {
    match base {
        Kind::Number | Kind::Null => Kind::Number,
        _ => text(DEFAULT, 4),
    }
}

/// The name of `f` in lower case, or nothing where it is longer than any name
/// here.
fn lowercase<'b>(f: &Function, buffer: &'b mut [u8; 32]) -> &'b str {
    let name = f.name.0.last().map_or("", |i| i.value.as_str());
    let Some(lower) = buffer.get_mut(..name.len()) else {
        return "";
    };
    lower.copy_from_slice(name.as_bytes());
    lower.make_ascii_lowercase();
    std::str::from_utf8(lower).unwrap_or("")
}

/// The arguments of `f`; `None` for one that is no expression, as `*` is not.
fn arguments(f: &Function) -> impl Iterator<Item = Option<&Expr>> {
    use sqlparser::ast::{FunctionArg, FunctionArgExpr, FunctionArguments};
    let list = match &f.args {
        FunctionArguments::List(list) => list.args.as_slice(),
        _ => &[],
    };
    list.iter().map(|arg| match arg {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
        _ => None,
    })
}

/// The collation of a string built from all of `kinds`, or that they compare
/// under as strings, a number among them being text.
fn joined<'a>(kinds: impl IntoIterator<Item = Result<Kind<'a>>>) -> Result<Kind<'a>> {
    merged(kinds.into_iter().map(|k| k.map(Kind::into_text)))
}

/// The collation of a value that is one of `kinds`: the strongest string's
/// (the lowest coercibility), as MySQL aggregates them. All numbers, it is a
/// number; a number among strings is text.
fn merged<'a>(kinds: impl IntoIterator<Item = Result<Kind<'a>>>) -> Result<Kind<'a>> {
    let mut strongest: Option<(&str, i64)> = None;
    let mut number = false;
    for kind in kinds {
        let kind = match kind? {
            Kind::Number => {
                number = true;
                continue;
            }
            kind => kind.into_text(),
        };
        if let Kind::Text(name, level) = kind {
            strongest = Some(match strongest {
                None => (name, level),
                Some(current) => stronger(current, (name, level))?,
            });
        }
    }
    Ok(match (strongest, number) {
        (Some(current), true) => {
            let (name, level) = stronger(current, (DEFAULT, 4))?;
            text(name, level)
        }
        (Some((name, level)), false) => text(name, level),
        (None, true) => Kind::Number,
        (None, false) => Kind::Null,
    })
}

/// Which of two strings' collations, each with its coercibility, both take.
fn stronger<'a>(a: (&'a str, i64), b: (&'a str, i64)) -> Result<(&'a str, i64)> {
    if a.1 != b.1 {
        return Ok(if a.1 < b.1 { a } else { b });
    }
    if a.0.eq_ignore_ascii_case(b.0) {
        return Ok(a);
    }
    if a.1 == 0 {
        return Err(Error::CollationMix(
            a.0.to_ascii_lowercase(),
            b.0.to_ascii_lowercase(),
            "collation".into(),
        ));
    }
    // Bytes outrank text, and a collation that tells more apart one that tells less.
    let rank = |name: &str| match name {
        BINARY => 0,
        BIN => 1,
        ACCENTS => 2,
        UNICODE => 3,
        DEFAULT => 4,
        _ => 5,
    };
    Ok(if rank(a.0) <= rank(b.0) { a } else { b })
}

//! `JSON_VALUE` and `MEMBER OF`: MySQL 8 JSON syntax sqlparser does not parse.
//!
//! Both are parsed by ElyraSQL's dialect (see [`crate::dialect`]) into ordinary
//! AST nodes, so every pass that walks expressions -- column resolution,
//! subqueries, the plan cache's placeholders -- sees them without knowing them:
//!
//! - `v MEMBER OF (doc)` is a binary operator, [`MEMBER_OF`], over `v` and
//!   `(doc)`.
//! - `JSON_VALUE(doc, path [RETURNING type] [on empty] [on error])` is the
//!   function `JSON_VALUE` with the document and the path, then -- when any
//!   clause is written -- five arguments of our own: the type's code (see
//!   [`Ret::code`]) and, for ON EMPTY and then ON ERROR, the behaviour
//!   (`'null'`, `'error'` or `'default'`) and the DEFAULT literal (or NULL).

use std::cmp::Ordering;

use elyra_core::json::{self, Json};
use elyra_core::{ColumnType, Error, JsonError, Result, Value};
use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Ident, ObjectName, UnaryOperator, Value as SqlValue,
};
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

type ParseResult<T> = std::result::Result<T, ParserError>;

/// The operator `v MEMBER OF (doc)` is parsed into.
pub(crate) const MEMBER_OF: &str = "MEMBER OF";

/// Whether the parser is at `MEMBER OF`.
pub(crate) fn at_member_of(parser: &Parser) -> bool {
    matches!(&parser.peek_token().token, Token::Word(w) if w.keyword == Keyword::MEMBER)
        && matches!(&parser.peek_nth_token(1).token, Token::Word(w) if w.keyword == Keyword::OF)
}

/// `MEMBER OF (doc)` after `left`.
pub(crate) fn parse_member_of(parser: &mut Parser, left: &Expr) -> ParseResult<Expr> {
    parser.expect_keyword(Keyword::MEMBER)?;
    parser.expect_keyword(Keyword::OF)?;
    parser.expect_token(&Token::LParen)?;
    let doc = parser.parse_expr()?;
    parser.expect_token(&Token::RParen)?;
    Ok(Expr::BinaryOp {
        left: Box::new(left.clone()),
        op: BinaryOperator::Custom(MEMBER_OF.into()),
        right: Box::new(Expr::Nested(Box::new(doc))),
    })
}

pub(crate) fn is_member_of(op: &BinaryOperator) -> bool {
    matches!(op, BinaryOperator::Custom(name) if name == MEMBER_OF)
}

/// `v MEMBER OF (doc)`: whether `v`, as a JSON value, equals an element of the
/// array `doc` -- or `doc` itself when it is not an array -- as MySQL's JSON
/// comparator sees it (`1 MEMBER OF('[1.0]')`, but not `'1'` or `'A'`).
pub(crate) fn member_of(value: Value, doc: Value) -> Result<Value> {
    if value.is_null() || doc.is_null() {
        return Ok(Value::Null);
    }
    let doc = document(&doc, 2, "member of")?;
    let needle = match value {
        // A temporal value is a JSON DATE/TIME/DATETIME in MySQL, never equal
        // to the string it prints as.
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) => return Ok(Value::Bool(false)),
        Value::Text(s) => Json::Str(s),
        v => Json::from_value(&v),
    };
    let found = match &doc {
        Json::Arr(items) => items.iter().any(|i| i.compare(&needle) == Ordering::Equal),
        other => other.compare(&needle) == Ordering::Equal,
    };
    Ok(Value::Bool(found))
}

/// Argument `arg` of `function` as a JSON document: JSON as it is, text read
/// as JSON text; MySQL's 3141 if it is not JSON, 3146 for a number or date.
fn document(v: &Value, arg: usize, function: &str) -> Result<Json> {
    let parsed = match v {
        Value::Json(s) => json::parse(s),
        Value::Text(s) => json::parse_text(s),
        _ => return Err(type_error(arg, function)),
    };
    parsed.ok_or_else(|| invalid_text(arg, function))
}

fn type_error(arg: usize, function: &str) -> Error {
    Error::Json(
        JsonError::Type,
        format!(
            "Invalid data type for JSON data in argument {arg} to function {function}; \
             a JSON string or JSON type is required."
        ),
    )
}

fn invalid_text(arg: usize, function: &str) -> Error {
    Error::Json(
        JsonError::Text,
        format!("Invalid JSON text in argument {arg} to function {function}: \"Invalid value.\""),
    )
}

/// The type `JSON_VALUE` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ret {
    /// `CHAR[(n)]`/`NCHAR[(n)]`; without RETURNING, `VARCHAR(512)`. Always
    /// `utf8mb4_bin`, as in MySQL.
    Text(Option<u32>),
    Binary(Option<u32>),
    Signed,
    Unsigned,
    Decimal(u8, u8),
    Double,
    Date,
    Time(u8),
    DateTime(u8),
    Year,
    Json,
}

impl Ret {
    const DEFAULT: Ret = Ret::Text(Some(512));

    /// The argument `JSON_VALUE` carries the type in.
    fn code(self) -> String {
        let len = |n: Option<u32>| n.map(|n| format!(":{n}")).unwrap_or_default();
        match self {
            Ret::Text(n) => format!("char{}", len(n)),
            Ret::Binary(n) => format!("binary{}", len(n)),
            Ret::Signed => "signed".into(),
            Ret::Unsigned => "unsigned".into(),
            Ret::Decimal(m, d) => format!("decimal:{m}:{d}"),
            Ret::Double => "double".into(),
            Ret::Date => "date".into(),
            Ret::Time(fsp) => format!("time:{fsp}"),
            Ret::DateTime(fsp) => format!("datetime:{fsp}"),
            Ret::Year => "year".into(),
            Ret::Json => "json".into(),
        }
    }

    fn from_code(code: &str) -> Option<Ret> {
        let mut parts = code.split(':');
        let kind = parts.next()?;
        let mut num = || parts.next().map(str::parse::<u32>).transpose().ok();
        Some(match kind {
            "char" => Ret::Text(num()?),
            "binary" => Ret::Binary(num()?),
            "signed" => Ret::Signed,
            "unsigned" => Ret::Unsigned,
            "decimal" => {
                let m = num()??;
                let d = num()??;
                Ret::Decimal(u8::try_from(m).ok()?, u8::try_from(d).ok()?)
            }
            "double" => Ret::Double,
            "date" => Ret::Date,
            "time" => Ret::Time(u8::try_from(num()??).ok()?),
            "datetime" => Ret::DateTime(u8::try_from(num()??).ok()?),
            "year" => Ret::Year,
            "json" => Ret::Json,
            _ => return None,
        })
    }

    /// The type's name in MySQL's "value is out of range" error.
    fn label(self) -> &'static str {
        match self {
            Ret::Text(_) | Ret::Binary(_) => "STRING",
            Ret::Signed => "SIGNED",
            Ret::Unsigned => "UNSIGNED",
            Ret::Decimal(..) => "DECIMAL",
            Ret::Double => "DOUBLE",
            Ret::Date => "DATE",
            Ret::Time(_) => "TIME",
            Ret::DateTime(_) => "DATETIME",
            Ret::Year => "YEAR",
            Ret::Json => "JSON",
        }
    }

    pub(crate) fn column_type(self) -> ColumnType {
        match self {
            Ret::Text(_) => ColumnType::Text,
            Ret::Binary(_) => ColumnType::Bytes,
            Ret::Signed | Ret::Year => ColumnType::Int,
            Ret::Unsigned => ColumnType::UInt,
            Ret::Decimal(m, d) => ColumnType::Decimal(m, d),
            Ret::Double => ColumnType::Float,
            Ret::Date => ColumnType::Date,
            Ret::Time(_) => ColumnType::Time,
            Ret::DateTime(_) => ColumnType::DateTime,
            Ret::Json => ColumnType::Json,
        }
    }
}

/// The type a parsed `JSON_VALUE` call returns.
pub(crate) fn returning(f: &Function) -> Ret {
    let FunctionArguments::List(list) = &f.args else {
        return Ret::DEFAULT;
    };
    match list.args.get(2) {
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
            SqlValue::SingleQuotedString(code),
        )))) => Ret::from_code(code).unwrap_or(Ret::DEFAULT),
        _ => Ret::DEFAULT,
    }
}

/// Whether the parser is at `JSON_VALUE(`.
pub(crate) fn at_json_value(parser: &Parser) -> bool {
    matches!(&parser.peek_token().token,
        Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("json_value"))
        && parser.peek_nth_token(1).token == Token::LParen
}

/// `JSON_VALUE(doc, path [RETURNING type] [{NULL | ERROR | DEFAULT literal} ON
/// EMPTY] [{NULL | ERROR | DEFAULT literal} ON ERROR])`.
pub(crate) fn parse_json_value(parser: &mut Parser) -> ParseResult<Expr> {
    let Token::Word(name) = parser.next_token().token else {
        unreachable!("at_json_value checked the name")
    };
    parser.expect_token(&Token::LParen)?;
    let doc = parser.parse_expr()?;
    parser.expect_token(&Token::Comma)?;
    // MySQL takes only a string literal; a placeholder is the plan cache's.
    let tok = parser.next_token();
    let path = match tok.token {
        Token::SingleQuotedString(s) | Token::DoubleQuotedString(s) => {
            Expr::Value(SqlValue::SingleQuotedString(s))
        }
        Token::Placeholder(p) => Expr::Value(SqlValue::Placeholder(p)),
        _ => return parser.expected("a JSON path string", tok),
    };
    // Its own arguments, as a stored definition has the call: the clauses
    // printed as the function they were parsed into.
    let arg = |e: Expr| FunctionArg::Unnamed(FunctionArgExpr::Expr(e));
    if parser.consume_token(&Token::Comma) {
        let clauses = parser.parse_comma_separated(Parser::parse_expr)?;
        parser.expect_token(&Token::RParen)?;
        let args = [doc, path].into_iter().chain(clauses).map(arg).collect();
        return Ok(call(name.value, args));
    }
    let ret = if parser.parse_keyword(Keyword::RETURNING) {
        Some(parse_type(parser)?)
    } else {
        None
    };
    let mut on_empty = None;
    let mut on_error = None;
    while let Some((behaviour, target)) = parse_on(parser)? {
        match target {
            Keyword::EMPTY if on_empty.is_none() && on_error.is_none() => {
                on_empty = Some(behaviour)
            }
            Keyword::ERROR if on_error.is_none() => on_error = Some(behaviour),
            _ => {
                return Err(ParserError::ParserError(
                    "JSON_VALUE takes ON EMPTY before ON ERROR, each at most once".into(),
                ))
            }
        }
    }
    parser.expect_token(&Token::RParen)?;

    let text = |s: &str| Expr::Value(SqlValue::SingleQuotedString(s.into()));
    let mut args = vec![arg(doc), arg(path)];
    if ret.is_some() || on_empty.is_some() || on_error.is_some() {
        args.push(arg(text(&ret.unwrap_or(Ret::DEFAULT).code())));
        for on in [on_empty, on_error] {
            let (behaviour, default) = match on.unwrap_or(On::Null) {
                On::Null => ("null", Expr::Value(SqlValue::Null)),
                On::Error => ("error", Expr::Value(SqlValue::Null)),
                On::Default(e) => ("default", *e),
            };
            args.push(arg(text(behaviour)));
            args.push(arg(default));
        }
    }
    Ok(call(name.value, args))
}

fn call(name: String, args: Vec<FunctionArg>) -> Expr {
    Expr::Function(Function {
        name: ObjectName(vec![Ident::new(name)]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args,
            clauses: Vec::new(),
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: Vec::new(),
    })
}

enum On {
    Null,
    Error,
    Default(Box<Expr>),
}

fn parse_on(parser: &mut Parser) -> ParseResult<Option<(On, Keyword)>> {
    let on = if parser.parse_keyword(Keyword::NULL) {
        On::Null
    } else if parser.parse_keyword(Keyword::ERROR) {
        On::Error
    } else if parser.parse_keyword(Keyword::DEFAULT) {
        // A literal, as in MySQL: not NULL, not an expression.
        let negative = parser.consume_token(&Token::Minus);
        if !negative {
            let _ = parser.consume_token(&Token::Plus);
        }
        let tok = parser.peek_token();
        let value = parser.parse_value()?;
        if value == SqlValue::Null {
            return parser.expected("a DEFAULT literal", tok);
        }
        let value = Expr::Value(value);
        On::Default(Box::new(if negative {
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr: Box::new(value),
            }
        } else {
            value
        }))
    } else {
        return Ok(None);
    };
    parser.expect_keyword(Keyword::ON)?;
    let target = parser.expect_one_of_keywords(&[Keyword::EMPTY, Keyword::ERROR])?;
    Ok(Some((on, target)))
}

/// A RETURNING type: the types `CAST` takes.
fn parse_type(parser: &mut Parser) -> ParseResult<Ret> {
    let tok = parser.next_token();
    let Token::Word(word) = &tok.token else {
        return parser.expected("a JSON_VALUE RETURNING type", tok);
    };
    let length = |parser: &mut Parser| -> ParseResult<Option<u32>> {
        if !parser.consume_token(&Token::LParen) {
            return Ok(None);
        }
        let n = parser.parse_literal_uint()?;
        parser.expect_token(&Token::RParen)?;
        u32::try_from(n)
            .map(Some)
            .map_err(|_| ParserError::ParserError(format!("length {n} is too large")))
    };
    let fsp = |parser: &mut Parser| -> ParseResult<u8> {
        match length(parser)? {
            None => Ok(0),
            Some(n) if n <= 6 => Ok(n as u8),
            Some(n) => Err(ParserError::ParserError(format!(
                "Too-big precision {n} specified for 'json_value'. Maximum is 6."
            ))),
        }
    };
    Ok(match word.value.to_ascii_uppercase().as_str() {
        "CHAR" | "NCHAR" => {
            let n = length(parser)?;
            if parser.parse_keywords(&[Keyword::CHARACTER, Keyword::SET])
                || parser.parse_keyword(Keyword::CHARSET)
            {
                parser.parse_identifier(false)?;
            }
            Ret::Text(n)
        }
        "BINARY" => Ret::Binary(length(parser)?),
        "SIGNED" => {
            let _ = parser.parse_one_of_keywords(&[Keyword::INTEGER, Keyword::INT]);
            Ret::Signed
        }
        "UNSIGNED" => {
            let _ = parser.parse_one_of_keywords(&[Keyword::INTEGER, Keyword::INT]);
            Ret::Unsigned
        }
        "DECIMAL" => {
            let (mut m, mut d) = (10, 0);
            if parser.consume_token(&Token::LParen) {
                m = parser.parse_literal_uint()?;
                d = if parser.consume_token(&Token::Comma) {
                    parser.parse_literal_uint()?
                } else {
                    0
                };
                parser.expect_token(&Token::RParen)?;
            }
            if !(1..=65).contains(&m) || d > 30 || d > m {
                return Err(ParserError::ParserError(format!(
                    "DECIMAL({m},{d}) is not a valid type for 'json_value'"
                )));
            }
            Ret::Decimal(m as u8, d as u8)
        }
        "DOUBLE" => {
            let _ = parser.parse_keyword(Keyword::PRECISION);
            Ret::Double
        }
        "REAL" => Ret::Double,
        // Single precision is kept as DOUBLE: the value, not its storage.
        "FLOAT" => {
            length(parser)?;
            Ret::Double
        }
        "DATE" => Ret::Date,
        "TIME" => Ret::Time(fsp(parser)?),
        "DATETIME" => Ret::DateTime(fsp(parser)?),
        "YEAR" => Ret::Year,
        "JSON" => Ret::Json,
        _ => return parser.expected("a JSON_VALUE RETURNING type", tok),
    })
}

/// What ON EMPTY or ON ERROR does, its DEFAULT already of the returned type.
enum Fallback {
    Null,
    Error,
    Value(Value),
}

/// `JSON_VALUE` over its evaluated arguments (see the module's comment).
pub(crate) fn eval(vals: &[Value]) -> Result<Value> {
    let (ret, on_empty, on_error) = match vals {
        [_, _] => (Ret::DEFAULT, Fallback::Null, Fallback::Null),
        [_, _, code, empty, empty_default, error, error_default] => {
            let ret = match code {
                Value::Text(code) => Ret::from_code(code),
                _ => None,
            }
            .ok_or_else(|| Error::Query("JSON_VALUE: bad RETURNING type".into()))?;
            // MySQL checks a DEFAULT whether or not it is needed.
            (
                ret,
                fallback(empty, empty_default, ret)?,
                fallback(error, error_default, ret)?,
            )
        }
        _ => return Err(Error::Query("JSON_VALUE expects (doc, path)".into())),
    };
    let path = match &vals[1] {
        Value::Null => return Ok(Value::Null),
        Value::Text(p) | Value::Json(p) => p.as_str(),
        _ => return Err(Error::Type("JSON path must be a string".into())),
    };
    let doc = match &vals[0] {
        Value::Null => return Ok(Value::Null),
        Value::Json(s) => json::parse(s),
        Value::Text(s) => json::parse_text(s),
        _ => return Err(type_error(1, "json_value")),
    };
    let Some(path) = elyra_core::jsonpath::Path::parse(path) else {
        return Err(Error::Json(
            JsonError::Path,
            format!("Invalid JSON path expression: '{path}'."),
        ));
    };
    let Some(doc) = doc else {
        return apply(on_error, || invalid_text(1, "json_value"));
    };
    let found = path.find(&doc);
    if found.len() > 1 {
        return apply(on_error, || {
            Error::Json(
                JsonError::Several,
                "More than one value was found by 'json_value' on the specified path.".into(),
            )
        });
    }
    match found.first() {
        None => apply(on_empty, || {
            Error::Json(
                JsonError::Missing,
                "No value was found by 'json_value' on the specified path.".into(),
            )
        }),
        Some(Json::Null) => Ok(Value::Null),
        Some(found) => match convert(found, ret) {
            Some(v) => Ok(v),
            None => apply(on_error, || {
                Error::ValueOutOfRange(format!(
                    "{} value is out of range in 'json_value'",
                    ret.label()
                ))
            }),
        },
    }
}

fn apply(fallback: Fallback, error: impl FnOnce() -> Error) -> Result<Value> {
    match fallback {
        Fallback::Null => Ok(Value::Null),
        Fallback::Error => Err(error()),
        Fallback::Value(v) => Ok(v),
    }
}

fn fallback(behaviour: &Value, default: &Value, ret: Ret) -> Result<Fallback> {
    Ok(match behaviour {
        Value::Text(b) if b == "error" => Fallback::Error,
        Value::Text(b) if b == "default" => Fallback::Value(default_value(default, ret)?),
        _ => Fallback::Null,
    })
}

/// A DEFAULT literal as the returned type. It is read as text, strictly:
/// MySQL refuses `DEFAULT 7.6` for SIGNED (1292) and `DEFAULT 1.25` for
/// DECIMAL(4,1) (1690), where a found value would be rounded.
fn default_value(v: &Value, ret: Ret) -> Result<Value> {
    let text = match v {
        Value::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        Value::Bool(b) => u8::from(*b).to_string(),
        other => other.to_wire_string().unwrap_or_default(),
    };
    let out_of_range = |name: &str| {
        Error::ValueOutOfRange(format!(
            "{name} DEFAULT value is out of range in 'json_value'"
        ))
    };
    let truncated =
        |name: &str| Error::IncorrectValue(format!("Truncated incorrect {name} value: '{text}'"));
    match ret {
        Ret::Text(n) => match n {
            Some(n) if text.chars().count() > n as usize => Err(out_of_range("CHAR")),
            _ => Ok(Value::Text(text)),
        },
        Ret::Binary(n) => match n {
            Some(n) if text.len() > n as usize => Err(out_of_range("BINARY")),
            _ => Ok(Value::Bytes(text.into_bytes())),
        },
        Ret::Signed => integer(text.trim_start())
            .and_then(|i| i64::try_from(i).ok())
            .map(Value::Int)
            .ok_or_else(|| truncated("INTEGER SIGNED")),
        Ret::Unsigned => integer(text.trim_start())
            .and_then(|i| u64::try_from(i).ok())
            .map(Value::UInt)
            .ok_or_else(|| truncated("INTEGER UNSIGNED")),
        Ret::Decimal(m, d) => {
            let Some((exact, scale)) = decimal_digits(text.trim()) else {
                return Err(truncated("DECIMAL"));
            };
            match decimal(&exact, m, d) {
                Some(Value::Decimal(units, _)) if scale <= d => Ok(Value::Decimal(units, d)),
                _ => Err(out_of_range("DECIMAL")),
            }
        }
        Ret::Double => double(text.trim_start())
            .map(Value::Float)
            .ok_or_else(|| truncated("DOUBLE")),
        Ret::Date | Ret::Time(_) | Ret::DateTime(_) | Ret::Year => {
            convert(&Json::Str(text.clone()), ret)
                .ok_or_else(|| Error::IncorrectValue(format!("Incorrect datetime value: '{text}'")))
        }
        Ret::Json => json::parse_text(&text)
            .map(|j| Value::Json(j.to_json_string()))
            .ok_or_else(|| invalid_text(1, "json_value")),
    }
}

/// The JSON value `j` (not JSON null) as `ret`, or `None` when it is not one:
/// what MySQL calls an error, which ON ERROR handles.
pub(crate) fn convert(j: &Json, ret: Ret) -> Option<Value> {
    match ret {
        Ret::Text(n) => {
            let s = j.to_unquoted();
            (n.is_none_or(|n| s.chars().count() <= n as usize)).then_some(Value::Text(s))
        }
        Ret::Binary(n) => {
            let s = j.to_unquoted();
            (n.is_none_or(|n| s.len() <= n as usize)).then(|| Value::Bytes(s.into_bytes()))
        }
        Ret::Signed => whole(j).and_then(|i| i64::try_from(i).ok()).map(Value::Int),
        Ret::Unsigned => whole(j)
            .and_then(|i| u64::try_from(i).ok())
            .map(Value::UInt),
        Ret::Decimal(m, d) => match j {
            Json::Bool(b) => decimal(if *b { "1" } else { "0" }, m, d),
            Json::Num(n) => decimal(n, m, d),
            Json::Str(s) => decimal(s.trim(), m, d),
            _ => None,
        },
        Ret::Double => match j {
            Json::Bool(b) => Some(Value::Float(if *b { 1.0 } else { 0.0 })),
            Json::Num(n) => n.parse().ok().map(Value::Float),
            Json::Str(s) => double(s.trim_start()).map(Value::Float),
            _ => None,
        },
        Ret::Date => match j {
            Json::Str(s) => date(s.trim()).map(Value::Date),
            _ => None,
        },
        Ret::DateTime(fsp) => match j {
            Json::Str(s) => {
                let s = s.trim();
                // A date alone, or `T` between the parts, is not a DATETIME
                // here; digits alone (`20240115103000`) are, as in MySQL.
                if !s.contains(' ') && !s.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                elyra_core::datetime::parse_datetime(s).map(|t| Value::DateTime(truncate(t, fsp)))
            }
            _ => None,
        },
        Ret::Time(fsp) => match j {
            Json::Str(s) => time(s.trim()).map(|t| Value::Time(truncate(t, fsp))),
            _ => None,
        },
        Ret::Year => match j {
            Json::Str(s) => {
                let s = s.trim();
                let y: i64 = s.parse().ok()?;
                (s.len() == 4 && (1901..=2155).contains(&y)).then_some(Value::Int(y))
            }
            _ => None,
        },
        Ret::Json => Some(Value::Json(j.to_json_string())),
    }
}

/// An integer from a JSON value: a number rounded half to even (MySQL's
/// `rint`: 2.5 is 2, 12.6 is 13), a string of digits, a boolean.
pub(crate) fn whole(j: &Json) -> Option<i128> {
    match j {
        Json::Bool(b) => Some(i128::from(*b)),
        Json::Num(n) => n.parse::<i128>().ok().or_else(|| {
            let f = n.parse::<f64>().ok()?.round_ties_even();
            (f.is_finite() && f.abs() < 1e38).then_some(f as i128)
        }),
        Json::Str(s) => integer(s.trim_start()),
        _ => None,
    }
}

/// `[+-]digits`, nothing else.
fn integer(s: &str) -> Option<i128> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.strip_prefix('+').unwrap_or(s).parse().ok()
}

/// A number written in full: `[+-]digits[.digits][e[+-]digits]`.
fn double(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let start = i;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let mut digits = i > start;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let frac = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        digits |= i > frac;
    }
    if !digits {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == exp {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    s.parse().ok().filter(|f: &f64| f.is_finite())
}

/// `text` as plain decimal digits (an exponent written out) and the number of
/// digits after its point.
fn decimal_digits(text: &str) -> Option<(String, u8)> {
    let f = double(text)?;
    let plain = if text.contains(['e', 'E']) {
        f.to_string()
    } else {
        text.to_string()
    };
    let scale = plain.split_once('.').map_or(0, |(_, frac)| frac.len());
    Some((plain, u8::try_from(scale).ok()?))
}

/// DECIMAL(m, d) from number text, rounded half away from zero to `d` digits;
/// `None` when it does not fit.
fn decimal(text: &str, m: u8, d: u8) -> Option<Value> {
    let (plain, _) = decimal_digits(text)?;
    let (units, _) = elyra_core::value::parse_decimal(&plain, d)?;
    (units.unsigned_abs() < 10u128.checked_pow(u32::from(m))?).then_some(Value::Decimal(units, d))
}

/// A DATE from any text MySQL reads as one (`2024-1-5`, `20240115`,
/// `2024/01/15`, a DATETIME's text), with nothing after it.
fn date(s: &str) -> Option<i32> {
    elyra_core::datetime::parse_date(s)
}

/// A TIME from `[D ]HH:MM[:SS[.f]]` or a DATETIME's text (its time of day).
fn time(s: &str) -> Option<i64> {
    use elyra_core::datetime::{parse_datetime, parse_time};
    const DAY: i64 = 86_400_000_000;
    if let Some((days, rest)) = s.split_once(' ') {
        if let Ok(days) = days.parse::<i64>() {
            let t = parse_time(rest)?;
            return (0..=34)
                .contains(&days)
                .then_some(days * DAY + t)
                .filter(|t| *t <= 838 * 3_600_000_000 + 59 * 60_000_000 + 59_000_000);
        }
        return parse_datetime(s).map(|t| t.rem_euclid(DAY));
    }
    // Only `H:MM[:SS]`, or a datetime's digits: here MySQL does not read
    // `103000` as a time.
    if !s.contains(':') && !(s.len() >= 12 && s.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    parse_time(s)
}

/// Microseconds kept to `fsp` fractional digits.
fn truncate(micros: i64, fsp: u8) -> i64 {
    let unit = 10i64.pow(6 - u32::from(fsp.min(6)));
    micros - micros.rem_euclid(unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_codes_round_trip() {
        for ret in [
            Ret::DEFAULT,
            Ret::Text(None),
            Ret::Binary(Some(3)),
            Ret::Binary(None),
            Ret::Signed,
            Ret::Unsigned,
            Ret::Decimal(5, 2),
            Ret::Double,
            Ret::Date,
            Ret::Time(3),
            Ret::DateTime(0),
            Ret::Year,
            Ret::Json,
        ] {
            assert_eq!(Ret::from_code(&ret.code()), Some(ret), "{ret:?}");
        }
    }

    #[test]
    fn integers_round_half_to_even_as_mysql_does() {
        for (n, want) in [
            ("12.6", 13),
            ("2.5", 2),
            ("-2.5", -2),
            ("-1.5", -2),
            ("1000.0", 1000),
        ] {
            assert_eq!(whole(&Json::Num(n.into())), Some(want), "{n}");
        }
        assert_eq!(whole(&Json::Str(" 12".into())), Some(12));
        for s in ["12 ", "12.5", "1e3", "12x", ""] {
            assert_eq!(whole(&Json::Str(s.into())), None, "{s:?}");
        }
    }
}

//! `SHOW CREATE TABLE`, `SHOW [FULL] COLUMNS` and `SHOW INDEX` in MySQL's
//! form, and what `information_schema` shares with them.
//!
//! Tools parse this text -- mysqldump keeps it, ORMs and schema diffs compare
//! it with their own -- so it is written as MySQL 8.4 writes it: types in
//! lower case, a literal default in quotes, `DEFAULT NULL` where it is one,
//! expressions in MySQL's normal form. Both servers read it back.

use super::*;
use sqlparser::ast::{BinaryOperator, ShowStatementFilter, UnaryOperator, Value as Literal};

/// The comparison that is true where `op` is false, for operands not NULL.
fn negated(op: &BinaryOperator) -> Option<BinaryOperator> {
    use BinaryOperator as B;
    Some(match op {
        B::Eq => B::NotEq,
        B::NotEq => B::Eq,
        B::Lt => B::GtEq,
        B::LtEq => B::Gt,
        B::Gt => B::LtEq,
        B::GtEq => B::Lt,
        _ => return None,
    })
}

fn unnested(expr: &Expr) -> &Expr {
    match expr {
        Expr::Nested(inner) => unnested(inner),
        expr => expr,
    }
}

/// Whether `expr` is a truth value in itself; anything else MySQL compares
/// with 0 where it needs one.
fn is_condition(expr: &Expr) -> bool {
    use BinaryOperator as B;
    match unnested(expr) {
        Expr::BinaryOp { op, .. } => {
            negated(op).is_some() || matches!(op, B::Spaceship | B::And | B::Or | B::Xor)
        }
        Expr::UnaryOp { op, .. } => matches!(op, UnaryOperator::Not | UnaryOperator::BangNot),
        Expr::Value(Literal::Boolean(_))
        | Expr::IsNull(_)
        | Expr::IsNotNull(_)
        | Expr::IsUnknown(_)
        | Expr::IsNotUnknown(_)
        | Expr::IsTrue(_)
        | Expr::IsNotTrue(_)
        | Expr::IsFalse(_)
        | Expr::IsNotFalse(_)
        | Expr::Between { .. }
        | Expr::InList { .. }
        | Expr::Like { .. }
        | Expr::RLike { .. } => true,
        Expr::Function(f) => ["json_valid", "json_contains", "regexp_like"]
            .iter()
            .any(|name| f.name.to_string().eq_ignore_ascii_case(name)),
        _ => false,
    }
}

fn condition(expr: &Expr) -> String {
    match is_condition(expr) {
        true => expression(expr),
        false => format!("(0 <> {})", expression(expr)),
    }
}

fn negation(expr: &Expr) -> String {
    let expr = unnested(expr);
    match expr {
        Expr::BinaryOp { left, op, right } => {
            if let Some(op) = negated(op) {
                return format!("({} {op} {})", expression(left), expression(right));
            }
            let joined = match op {
                BinaryOperator::And => "or",
                BinaryOperator::Or => "and",
                _ => return format!("(not({}))", condition(expr)),
            };
            let mut terms = Vec::new();
            flatten(expr, op, &mut terms);
            let terms: Vec<String> = terms.into_iter().map(negation).collect();
            format!("({})", terms.join(&format!(" {joined} ")))
        }
        Expr::UnaryOp {
            op: UnaryOperator::Not | UnaryOperator::BangNot,
            expr,
        } => condition(expr),
        Expr::IsNull(e) | Expr::IsUnknown(e) => format!("({} is not null)", expression(e)),
        Expr::IsNotNull(e) | Expr::IsNotUnknown(e) => format!("({} is null)", expression(e)),
        Expr::Between { negated: false, .. } | Expr::InList { negated: false, .. } => {
            let mut inverse = expr.clone();
            if let Expr::Between { negated, .. } | Expr::InList { negated, .. } = &mut inverse {
                *negated = true;
            }
            expression(&inverse)
        }
        expr if is_condition(expr) => format!("(not({}))", expression(expr)),
        expr => format!("(0 = {})", expression(expr)),
    }
}

/// The operands of a run of `op`: `a AND b AND c` is one AND of three.
fn flatten<'a>(expr: &'a Expr, op: &BinaryOperator, terms: &mut Vec<&'a Expr>) {
    match unnested(expr) {
        Expr::BinaryOp {
            left,
            op: of,
            right,
        } if of == op => {
            flatten(left, op, terms);
            flatten(right, op, terms);
        }
        expr => terms.push(expr),
    }
}

/// `text` between quotes, as MySQL writes a string of an expression.
fn string(text: &str) -> String {
    let mut out = String::from("_utf8mb4'");
    for c in text.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out + "'"
}

/// `text` between quotes, as MySQL writes a default or a comment.
fn quoted_text(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        match c {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out + "'"
}

/// `expr` as MySQL writes an expression it keeps with a table: every column
/// in backticks, functions and keywords in lower case and under their main
/// names, and a parenthesis around each operation. What it has no form for
/// is as the parser writes it.
pub(super) fn expression(expr: &Expr) -> String {
    let list = |exprs: &[Expr]| {
        let exprs: Vec<String> = exprs.iter().map(expression).collect();
        exprs.join(",")
    };
    let not = |negated: &bool| if *negated { "not " } else { "" };
    match expr {
        Expr::Nested(inner) => expression(inner),
        Expr::Identifier(name) => quoted_name(&name.value),
        Expr::CompoundIdentifier(parts) => match parts.last() {
            Some(name) => quoted_name(&name.value),
            None => expr.to_string(),
        },
        Expr::Value(value) => match value {
            Literal::SingleQuotedString(text) | Literal::DoubleQuotedString(text) => string(text),
            Literal::HexStringLiteral(hex) => format!("0x{hex}"),
            Literal::Boolean(b) => b.to_string(),
            value => value.to_string(),
        },
        Expr::IsNull(e) | Expr::IsUnknown(e) => format!("({} is null)", expression(e)),
        Expr::IsNotNull(e) | Expr::IsNotUnknown(e) => format!("({} is not null)", expression(e)),
        Expr::IsTrue(e) => format!("({} is true)", condition(e)),
        Expr::IsNotTrue(e) => format!("({} is not true)", condition(e)),
        Expr::IsFalse(e) => format!("({} is false)", condition(e)),
        Expr::IsNotFalse(e) => format!("({} is not false)", condition(e)),
        Expr::InList {
            expr,
            list: items,
            negated,
        } => format!(
            "({} {}in ({}))",
            expression(expr),
            not(negated),
            list(items)
        ),
        Expr::Between {
            expr,
            negated,
            low,
            high,
        } => format!(
            "({} {}between {} and {})",
            expression(expr),
            not(negated),
            expression(low),
            expression(high)
        ),
        Expr::Like {
            negated,
            any: false,
            expr,
            pattern,
            escape_char,
        } => {
            let escape = match escape_char {
                Some(c) => format!(" escape {}", string(c)),
                None => String::new(),
            };
            let like = format!(
                "({} like {}{escape})",
                expression(expr),
                expression(pattern)
            );
            match negated {
                true => format!("(not({like}))"),
                false => like,
            }
        }
        Expr::RLike {
            negated,
            expr,
            pattern,
            ..
        } => {
            let like = format!("regexp_like({},{})", expression(expr), expression(pattern));
            match negated {
                true => format!("(not({like}))"),
                false => like,
            }
        }
        Expr::UnaryOp { op, expr } => match op {
            UnaryOperator::Not | UnaryOperator::BangNot => negation(expr),
            UnaryOperator::Plus => expression(expr),
            op => format!("{op}({})", expression(expr)),
        },
        Expr::BinaryOp { left, op, right } => {
            use BinaryOperator as B;
            let word = match op {
                B::And => "and",
                B::Or => "or",
                B::Xor => "xor",
                B::Arrow | B::LongArrow => {
                    let value = format!("json_extract({},{})", expression(left), expression(right));
                    return match op {
                        B::Arrow => value,
                        _ => format!("json_unquote({value})"),
                    };
                }
                B::MyIntegerDivide => "DIV",
                B::Modulo => "%",
                B::PGBitwiseShiftLeft => "<<",
                B::PGBitwiseShiftRight => ">>",
                B::Custom(name) if name == crate::jsonvalue::MEMBER_OF => {
                    return format!("{} member of ({})", expression(left), expression(right))
                }
                op => return format!("({} {op} {})", expression(left), expression(right)),
            };
            if !matches!(op, B::And | B::Or | B::Xor) {
                return format!("({} {word} {})", expression(left), expression(right));
            }
            let mut terms = Vec::new();
            match op {
                B::Xor => terms.extend([&**left, &**right]),
                op => flatten(expr, op, &mut terms),
            }
            let terms: Vec<String> = terms.into_iter().map(condition).collect();
            format!("({})", terms.join(&format!(" {word} ")))
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            let mut out = String::from("(case");
            if let Some(operand) = operand {
                out += &format!(" {}", expression(operand));
            }
            for (when, then) in conditions.iter().zip(results) {
                out += &format!(" when {} then {}", expression(when), expression(then));
            }
            if let Some(result) = else_result {
                out += &format!(" else {}", expression(result));
            }
            out + " end)"
        }
        Expr::Cast {
            kind: sqlparser::ast::CastKind::Cast,
            expr: value,
            data_type,
            format: None,
        }
        | Expr::Convert {
            expr: value,
            data_type: Some(data_type),
            charset: None,
            ..
        } => match cast_type(data_type) {
            Some(ty) => format!("cast({} as {ty})", expression(value)),
            None => expr.to_string(),
        },
        Expr::Convert {
            expr,
            data_type: None,
            charset: Some(charset),
            ..
        } => format!(
            "convert({} using {})",
            expression(expr),
            charset.to_string().to_ascii_lowercase()
        ),
        Expr::Collate { expr, collation } => {
            format!("({} collate {collation})", expression(expr))
        }
        Expr::Extract { field, expr, .. } => format!(
            "extract({} from {})",
            field.to_string().to_ascii_lowercase(),
            expression(expr)
        ),
        Expr::Ceil { expr, .. } => format!("ceiling({})", expression(expr)),
        Expr::Floor { expr, .. } => format!("floor({})", expression(expr)),
        Expr::Position { expr, r#in } => {
            format!("locate({},{})", expression(expr), expression(r#in))
        }
        Expr::Substring {
            expr,
            substring_from,
            substring_for,
            ..
        } => {
            let args: Vec<String> = std::iter::once(expr)
                .chain(substring_from)
                .chain(substring_for)
                .map(|e| expression(e))
                .collect();
            format!("substr({})", args.join(","))
        }
        Expr::Trim {
            expr,
            trim_where,
            trim_what,
            trim_characters: None,
        } => {
            let side = trim_where
                .as_ref()
                .map(|side| side.to_string().to_ascii_lowercase() + " ")
                .unwrap_or_default();
            let what = trim_what
                .as_ref()
                .map(|what| expression(what) + " ")
                .unwrap_or_default();
            match side.is_empty() && what.is_empty() {
                true => format!("trim({})", expression(expr)),
                false => format!("trim({side}{what}from {})", expression(expr)),
            }
        }
        Expr::Interval(interval) => format!(
            "interval {} {}",
            expression(&interval.value),
            interval
                .leading_field
                .as_ref()
                .map(|f| f.to_string().to_ascii_lowercase())
                .unwrap_or_default()
        ),
        Expr::TypedString { data_type, value } => {
            format!("{data_type}'{}'", value.replace('\'', "''"))
        }
        Expr::Function(function) => call(function).unwrap_or_else(|| expr.to_string()),
        expr => expr.to_string(),
    }
}

/// The type of a `CAST`, in MySQL's words.
fn cast_type(data_type: &DataType) -> Option<String> {
    let text = data_type.to_string().to_ascii_lowercase();
    let (name, rest) = match text.find('(') {
        Some(at) => text.split_at(at),
        None => (text.as_str(), ""),
    };
    Some(match name.trim() {
        "char" | "character" if !rest.contains(' ') => format!("char{rest} charset utf8mb4"),
        "binary" => format!("char{rest} charset binary"),
        "signed" | "signed integer" => "signed".into(),
        "unsigned" | "unsigned integer" => "unsigned".into(),
        "decimal" | "dec" | "numeric" => match rest {
            "" => "decimal(10,0)".into(),
            rest if rest.contains(',') => format!("decimal{rest}"),
            rest => format!("decimal{},0)", rest.trim_end_matches(')')),
        },
        "date" | "datetime" | "time" | "json" | "double" | "float" | "year" => text.clone(),
        _ => return None,
    })
}

/// A function call; `None` for one with more than plain arguments.
fn call(function: &sqlparser::ast::Function) -> Option<String> {
    use sqlparser::ast::{FunctionArg, FunctionArgExpr, FunctionArguments};
    let args: Vec<&Expr> = match &function.args {
        FunctionArguments::None => Vec::new(),
        FunctionArguments::List(list)
            if list.duplicate_treatment.is_none() && list.clauses.is_empty() =>
        {
            list.args
                .iter()
                .map(|arg| match arg {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                    _ => None,
                })
                .collect::<Option<_>>()?
        }
        _ => return None,
    };
    if function.over.is_some() || function.filter.is_some() || function.null_treatment.is_some() {
        return None;
    }
    let name = function
        .name
        .to_string()
        .replace('`', "")
        .to_ascii_lowercase();
    let arg = |i: usize| expression(args[i]);
    let one = args.len() == 1;
    // An argument MySQL fills in is written out.
    let main = match name.as_str() {
        "mod" if args.len() == 2 => return Some(format!("({} % {})", arg(0), arg(1))),
        "instr" if args.len() == 2 => return Some(format!("locate({},{})", arg(1), arg(0))),
        "round" if one => return Some(format!("round({},0)", arg(0))),
        "week" if one => return Some(format!("week({},0)", arg(0))),
        "bin" if one => return Some(format!("conv({},10,2)", arg(0))),
        "oct" if one => return Some(format!("conv({},10,8)", arg(0))),
        "date" | "time" if one => return Some(format!("cast({} as {name})", arg(0))),
        "datediff" if args.len() == 2 => {
            return Some(format!("(to_days({}) - to_days({}))", arg(0), arg(1)))
        }
        "date_add" | "adddate" | "date_sub" | "subdate" if args.len() == 2 => {
            let sign = if name.ends_with("add") || name == "adddate" {
                '+'
            } else {
                '-'
            };
            let amount = match unnested(args[1]) {
                Expr::Interval(_) => arg(1),
                _ => format!("interval {} day", arg(1)),
            };
            return Some(format!("({} {sign} {amount})", arg(0)));
        }
        "timestampdiff" if args.len() == 3 => {
            return Some(format!(
                "timestampdiff({},{},{})",
                args[0].to_string().to_ascii_uppercase(),
                arg(1),
                arg(2)
            ))
        }
        "timestampadd" if args.len() == 3 => {
            return Some(format!(
                "({} + interval {} {})",
                arg(2),
                arg(1),
                args[0].to_string().to_ascii_lowercase()
            ))
        }
        "json_value" => return json_value(&args),
        "lcase" => "lower",
        "ucase" => "upper",
        "substring" | "mid" => "substr",
        "character_length" => "char_length",
        "octet_length" => "length",
        "ceil" => "ceiling",
        "power" => "pow",
        "sha1" => "sha",
        "day" => "dayofmonth",
        "current_timestamp" | "localtime" | "localtimestamp" => "now",
        "current_date" => "curdate",
        "current_time" => "curtime",
        name => name,
    };
    let args: Vec<String> = args.into_iter().map(expression).collect();
    Some(format!("{main}({})", args.join(",")))
}

/// `JSON_VALUE` from the arguments it is parsed into (see `jsonvalue`).
fn json_value(args: &[&Expr]) -> Option<String> {
    let text = |i: usize| match args.get(i) {
        Some(Expr::Value(Literal::SingleQuotedString(text))) => Some(text.as_str()),
        _ => None,
    };
    let mut out = format!(
        "json_value({}, {}",
        expression(args[0]),
        expression(args[1])
    );
    let returning = match text(2) {
        // MySQL's own when none is written.
        None => "char(512)".to_string(),
        Some("char") => "char".to_string(),
        Some(code) => match code.split_once(':') {
            Some((ty, digits)) => format!("{ty}({})", digits.replace(':', ", ")),
            None => code.to_string(),
        },
    };
    out += &format!(" returning {returning}");
    for (at, target) in [(3, "empty"), (5, "error")] {
        match text(at) {
            Some("error") => out += &format!(" error on {target}"),
            Some("default") => {
                out += &format!(" default {} on {target}", expression(args.get(at + 1)?))
            }
            _ => {}
        }
    }
    Some(out + ")")
}

/// `sql`, an expression a definition stores, in MySQL's form.
pub(super) fn stored_expression(sql: &str) -> String {
    parse_scalar_expr(sql).map_or_else(|_| sql.to_string(), |expr| expression(&expr))
}

/// An expression as `information_schema` gives it: escaped as in a string.
pub(super) fn catalog_expression(sql: &str) -> String {
    stored_expression(sql)
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
}

/// What a column is given when a row leaves it out.
pub(super) enum ColumnDefault {
    /// Nothing, or `NULL`.
    None,
    /// A value, as the column holds it.
    Literal(Value),
    /// `CURRENT_TIMESTAMP[(n)]`.
    Now(String),
    /// Any other expression, `(uuid())`, in MySQL's form.
    Expression(String),
}

impl ColumnDefault {
    /// The default of `column`, a described column, from the text its
    /// definition stores.
    pub(super) fn read(column: &ColumnDef, stored: Option<&str>) -> ColumnDefault {
        let Some(stored) = stored else {
            return ColumnDefault::None;
        };
        let Ok(expr) = parse_scalar_expr(stored) else {
            return ColumnDefault::Expression(stored.to_string());
        };
        match &expr {
            Expr::Value(Literal::Null) => return ColumnDefault::None,
            Expr::Function(f) => {
                if let Some(rest) = call(f).as_deref().and_then(|call| call.strip_prefix("now")) {
                    let digits = if rest == "()" { "" } else { rest };
                    return ColumnDefault::Now(format!("CURRENT_TIMESTAMP{digits}"));
                }
            }
            Expr::Value(_)
            | Expr::UnaryOp { .. }
            | Expr::TypedString { .. }
            | Expr::IntroducedString { .. } => {
                let value = eval_expr(&expr).and_then(|value| coerce_into(value, column));
                if let Ok(value) = value {
                    return ColumnDefault::Literal(value);
                }
            }
            _ => {}
        }
        ColumnDefault::Expression(expression(&expr))
    }

    /// Whether `Extra` says `DEFAULT_GENERATED`.
    fn generated(&self) -> bool {
        matches!(self, ColumnDefault::Now(_) | ColumnDefault::Expression(_))
    }

    /// The default as `SHOW COLUMNS` gives it; `escaped` as
    /// `information_schema` does, in a string's escapes.
    pub(super) fn shown(&self, column: &ColumnDef) -> Option<String> {
        match self {
            ColumnDefault::None => None,
            ColumnDefault::Now(text) => Some(text.clone()),
            ColumnDefault::Expression(text) => {
                Some(text.replace('\\', "\\\\").replace('\'', "\\'"))
            }
            ColumnDefault::Literal(Value::Bytes(bytes)) => {
                // Without the zeros a BINARY(n) is filled up with.
                let end = bytes.iter().rposition(|b| *b != 0).map_or(0, |at| at + 1);
                let digits: String = bytes[..end].iter().map(|b| format!("{b:02X}")).collect();
                Some(format!("0x{digits}"))
            }
            ColumnDefault::Literal(Value::UInt(bits)) if column.result_metadata.bit.is_some() => {
                Some(format!("b'{bits:b}'"))
            }
            ColumnDefault::Literal(value) => column_text(value, column),
        }
    }

    /// The `DEFAULT` clause, for a column that has or may have one.
    fn clause(&self, column: &ColumnDef, declaration: &catalog::ColumnDeclaration) -> String {
        // These take no literal in MySQL (1101), only an expression.
        let no_literal = has_no_literal_default(declaration);
        match self {
            ColumnDefault::None
                if !column.nullable || (no_literal && !is_json_or_spatial(declaration)) =>
            {
                String::new()
            }
            ColumnDefault::None => " DEFAULT NULL".into(),
            ColumnDefault::Now(text) => format!(" DEFAULT {text}"),
            ColumnDefault::Expression(text) => format!(" DEFAULT ({text})"),
            ColumnDefault::Literal(Value::UInt(bits)) if column.result_metadata.bit.is_some() => {
                format!(" DEFAULT b'{bits:b}'")
            }
            ColumnDefault::Literal(value) => {
                let text = match value {
                    Value::Bytes(bytes) => match std::str::from_utf8(bytes) {
                        Ok(text) => text.to_string(),
                        Err(_) => {
                            let digits: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
                            return format!(" DEFAULT 0x{digits}");
                        }
                    },
                    value => column_text(value, column).unwrap_or_default(),
                };
                // A BINARY(n) is filled up with zeros.
                let width = match declaration.data_type.as_str() {
                    "binary" => declaration.character_maximum_length.unwrap_or(0) as usize,
                    _ => 0,
                };
                let text = format!("{text:\0<width$}");
                match no_literal {
                    true => format!(" DEFAULT ({})", string(&text)),
                    false => format!(" DEFAULT {}", quoted_text(&text)),
                }
            }
        }
    }
}

fn is_json_or_spatial(declaration: &catalog::ColumnDeclaration) -> bool {
    declaration.data_type == "json" || is_spatial_declaration(declaration)
}

fn is_long_text(declaration: &catalog::ColumnDeclaration) -> bool {
    matches!(
        declaration.data_type.as_str(),
        "tinytext"
            | "text"
            | "mediumtext"
            | "longtext"
            | "tinyblob"
            | "blob"
            | "mediumblob"
            | "longblob"
    )
}

fn has_no_literal_default(declaration: &catalog::ColumnDeclaration) -> bool {
    is_long_text(declaration) || is_json_or_spatial(declaration)
}

/// `value`, one `column` holds, as a client reads it: with the fraction, the
/// zeros and the decimals the column is declared with.
fn column_text(value: &Value, column: &ColumnDef) -> Option<String> {
    let metadata = &column.result_metadata;
    match (value, metadata.fractional_digits) {
        (Value::DateTime(t), Some(digits)) => {
            return Some(elyra_core::datetime::format_datetime_digits(*t, digits))
        }
        (Value::Time(t), Some(digits)) => {
            return Some(elyra_core::datetime::format_time_digits(*t, digits))
        }
        _ => {}
    }
    let text = match (value, metadata.number.and_then(|n| n.digits)) {
        (Value::Float(f), Some((_, decimals))) => format!("{f:.0$}", usize::from(decimals)),
        _ => value.to_wire_string()?,
    };
    let width = match metadata.year {
        true => 4,
        false => usize::from(metadata.number.and_then(|n| n.fill).unwrap_or(0)),
    };
    Some(format!("{text:0>width$}"))
}

/// One column as `SHOW COLUMNS` and `information_schema.columns` describe it.
pub(super) struct Described {
    pub default: Option<String>,
    pub extra: String,
    pub comment: String,
    /// Its collation, if it has one.
    pub collation: Option<elyra_core::Collation>,
}

/// Column `i` of `def`, whose columns are described (see `catalog::load`).
pub(super) fn describe(
    def: &TableDef,
    i: usize,
    declaration: &catalog::ColumnDeclaration,
) -> Described {
    let column = &def.schema.columns[i];
    let meta = def.meta(i);
    let extra = def.extras.column(&column.name).cloned().unwrap_or_default();
    let default = ColumnDefault::read(column, meta.default.as_deref());
    let mut notes = Vec::new();
    if meta.auto_increment {
        notes.push("auto_increment".to_string());
    }
    if meta.generated.is_some() {
        notes.push(match extra.stored {
            Some(false) => "VIRTUAL GENERATED".into(),
            _ => "STORED GENERATED".into(),
        });
    }
    if default.generated() {
        notes.push("DEFAULT_GENERATED".into());
    }
    if let Some(clause) = &extra.on_update {
        notes.push(format!("on update {clause}"));
    }
    Described {
        default: default.shown(column),
        extra: notes.join(" "),
        comment: extra.comment,
        collation: (column.ty == ColumnType::Text && !is_spatial_declaration(declaration))
            .then_some(column.collation),
    }
}

fn collation_name(collation: elyra_core::Collation) -> &'static str {
    match collation {
        elyra_core::Collation::Bin => "utf8mb4_bin",
        _ => "utf8mb4_0900_ai_ci",
    }
}

/// The `Key` letter (PRI/UNI/MUL/empty) for column `i` of a table. Without a
/// primary key, the first unique key that can hold no NULL is shown as one.
pub(super) fn column_key(def: &TableDef, i: usize) -> &'static str {
    let not_null = |index: &&IndexDef| {
        index.unique && index.cols.iter().all(|&c| !def.schema.columns[c].nullable)
    };
    let promoted = match def.pk_cols.is_empty() {
        true => def.indexes.iter().find(not_null),
        false => None,
    };
    if def.pk_cols.contains(&i) || promoted.is_some_and(|index| index.cols.contains(&i)) {
        "PRI"
    } else if def.indexes.iter().any(|idx| idx.unique && idx.cols == [i]) {
        "UNI"
    } else if def.indexes.iter().any(|idx| idx.cols.first() == Some(&i)) {
        "MUL"
    } else {
        ""
    }
}

/// The indexes in MySQL's order: unique ones without a nullable column, the
/// other unique ones, the rest, full-text ones last.
fn ordered_indexes(def: &TableDef) -> Vec<&IndexDef> {
    let mut indexes: Vec<&IndexDef> = def.indexes.iter().collect();
    indexes.sort_by_key(|index| match index.unique {
        true if index.cols.iter().all(|&c| !def.schema.columns[c].nullable) => 0,
        true => 1,
        false if index.fulltext => 3,
        false => 2,
    });
    indexes
}

fn text_columns(names: &[&str], nullable: &[&str]) -> Schema {
    Schema::new(
        names
            .iter()
            .map(|name| ColumnDef {
                name: (*name).to_string(),
                ty: ColumnType::Text,
                nullable: nullable.contains(name),
                collation: elyra_core::Collation::Ci,
                qualifier: Vec::new(),
                result_metadata: std::default::Default::default(),
            })
            .collect(),
    )
}

/// `SHOW [FULL] COLUMNS [LIKE | WHERE]`, `DESCRIBE`.
pub async fn show_columns(
    db: &Session,
    vindex: &VectorRegistry,
    table: &str,
    full: bool,
    filter: Option<&ShowStatementFilter>,
) -> Result<QueryResult> {
    let schema = match full {
        true => text_columns(
            &[
                "Field",
                "Type",
                "Collation",
                "Null",
                "Key",
                "Default",
                "Extra",
                "Privileges",
                "Comment",
            ],
            &["Collation", "Default"],
        ),
        false => text_columns(
            &["Field", "Type", "Null", "Key", "Default", "Extra"],
            &["Default"],
        ),
    };
    let row = |name: &str, column_type: &str, nullable: bool, key: &str, column: Described| {
        let text = |text: &str| Value::Text(text.to_string());
        let mut row = vec![text(name), text(column_type)];
        if full {
            row.push(
                column
                    .collation
                    .map_or(Value::Null, |c| text(collation_name(c))),
            );
        }
        row.extend([
            text(if nullable { "YES" } else { "NO" }),
            text(key),
            column.default.map_or(Value::Null, Value::Text),
            Value::Text(column.extra),
        ]);
        if full {
            row.extend([text(COLUMN_PRIVILEGES), Value::Text(column.comment)]);
        }
        row
    };
    let mut rows = Vec::new();
    if catalog::load_view(db, table).await?.is_some() {
        // A view that no longer resolves -- a table it reads was dropped -- is
        // MySQL's 1356, naming the view.
        let columns = match Box::pin(view_columns(db, vindex, table, 0)).await {
            Ok(columns) => columns,
            Err(e @ Error::ViewRights(_)) => return Err(e),
            Err(_) => return Err(Error::ViewRights(format!("{}.{table}", db.database()))),
        };
        for c in columns {
            let described = Described {
                default: c.default,
                extra: c.extra,
                comment: String::new(),
                collation: is_character_declaration(&c.declaration).then_some(c.collation),
            };
            // A view has no keys.
            rows.push(row(
                &c.name,
                &c.declaration.column_type,
                c.nullable,
                "",
                described,
            ));
        }
    } else {
        let def = catalog::load(db, table).await?;
        let declarations = catalog::load_declarations(db, table).await?;
        for (i, c) in def.schema.columns.iter().enumerate() {
            let declaration = column_declaration(declarations.as_ref(), c, i);
            rows.push(row(
                &c.name,
                &declaration.column_type,
                c.nullable,
                column_key(&def, i),
                describe(&def, i, &declaration),
            ));
        }
    }
    let mut kept = Vec::with_capacity(rows.len());
    for row in rows {
        let keep = match (filter, &row[0]) {
            (None, _) => true,
            (Some(ShowStatementFilter::Like(pattern)), Value::Text(name)) => {
                show_like_case(name, pattern, true)
            }
            (Some(ShowStatementFilter::Where(expr)), _) => {
                predicate::truthy(&predicate::eval_row(expr, &schema, &row)?)
            }
            (Some(other), _) => {
                return Err(Error::Unsupported(format!("SHOW COLUMNS {other}")));
            }
        };
        if keep {
            kept.push(row);
        }
    }
    Ok(QueryResult::Rows(RowStream::literal(schema, kept)))
}

/// Whether a column of this type has a character set.
pub(super) fn is_character_declaration(declaration: &catalog::ColumnDeclaration) -> bool {
    matches!(
        declaration.data_type.as_str(),
        "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set"
    )
}

/// The `ON DELETE`/`ON UPDATE` clause to echo for a referential action, or
/// `None` for the default that MySQL leaves implicit.
fn ref_action_sql(action: catalog::RefAction) -> Option<&'static str> {
    match action {
        catalog::RefAction::NoAction => None,
        catalog::RefAction::Restrict => Some("RESTRICT"),
        catalog::RefAction::Cascade => Some("CASCADE"),
        catalog::RefAction::SetNull => Some("SET NULL"),
    }
}

/// A column's type as `SHOW CREATE TABLE` writes it.
///
/// An [unlimited](catalog::ColumnDeclaration::unlimited_text) `text` -- a
/// TEXT, spatial column or ENUM of a table from before the TEXT limit, an
/// expression's column of `CREATE TABLE ... SELECT` -- is `longtext`, which
/// is what it holds: a dump restored as `text` would refuse its values over
/// 65,535 bytes.
fn shown_column_type(declaration: &catalog::ColumnDeclaration) -> String {
    match declaration.data_type.as_str() {
        "text" if declaration.unlimited_text => "longtext".into(),
        _ => declaration.column_type.clone(),
    }
}

fn column_sql(
    def: &TableDef,
    i: usize,
    declaration: &catalog::ColumnDeclaration,
    table_collation: elyra_core::Collation,
) -> String {
    let column = &def.schema.columns[i];
    let meta = def.meta(i);
    let extra = def.extras.column(&column.name).cloned().unwrap_or_default();
    let mut sql = format!(
        "  {} {}",
        quoted_name(&column.name),
        shown_column_type(declaration)
    );
    if column.ty == ColumnType::Text && !is_spatial_declaration(declaration) {
        if column.collation != table_collation {
            sql += &format!(
                " CHARACTER SET utf8mb4 COLLATE {}",
                collation_name(column.collation)
            );
        } else if table_collation == elyra_core::Collation::Bin {
            sql += " COLLATE utf8mb4_bin";
        }
    }
    if let Some(generated) = &meta.generated {
        let kept = match extra.stored {
            Some(false) => "VIRTUAL",
            _ => "STORED",
        };
        sql += &format!(
            " GENERATED ALWAYS AS ({}) {kept}",
            stored_expression(generated)
        );
    }
    if !column.nullable {
        sql += " NOT NULL";
    } else if declaration.data_type == "timestamp" {
        sql += " NULL";
    }
    if meta.generated.is_none() && !meta.auto_increment {
        sql += &ColumnDefault::read(column, meta.default.as_deref()).clause(column, declaration);
    }
    if let Some(clause) = &extra.on_update {
        sql += &format!(" ON UPDATE {clause}");
    }
    if meta.auto_increment {
        sql += " AUTO_INCREMENT";
    }
    if !extra.comment.is_empty() {
        sql += &format!(" COMMENT {}", quoted_text(&extra.comment));
    }
    sql
}

/// An index's parts and options: `` (`a`,`b`(10) DESC) COMMENT 'x' ``.
fn key_parts_sql(
    def: &TableDef,
    index: &str,
    cols: &[usize],
    long_text: impl Fn(usize) -> bool,
    whole_length: impl Fn(usize) -> Option<u64>,
) -> String {
    let extra = def.extras.index(index).cloned().unwrap_or_default();
    let parts: Vec<String> = cols
        .iter()
        .enumerate()
        .map(|(at, &c)| {
            let (length, desc) = match extra.parts.get(at) {
                Some(part) if extra.parts.len() == cols.len() => *part,
                _ => (None, false),
            };
            // The whole of a VARCHAR is no prefix.
            let length = length.filter(|&n| long_text(c) || whole_length(c) != Some(n.into()));
            // MySQL takes no key over a TEXT without a length (1170), which a
            // table here may have.
            let length = length.or_else(|| long_text(c).then_some(191));
            let length = length.map(|n| format!("({n})")).unwrap_or_default();
            let desc = if desc { " DESC" } else { "" };
            format!("{}{length}{desc}", quoted_name(&def.schema.columns[c].name))
        })
        .collect();
    let mut sql = format!("({})", parts.join(","));
    if !extra.comment.is_empty() {
        sql += &format!(" COMMENT {}", quoted_text(&extra.comment));
    }
    if extra.invisible {
        sql += " /*!80000 INVISIBLE */";
    }
    sql
}

pub async fn show_create_table(db: &Session, name: &str) -> Result<QueryResult> {
    // A temporary table is shown as the client named it, and as temporary.
    let client_name = crate::session::temp_table_client_name(name);
    let def = catalog::load(db, name).await?;
    let ddl = create_table_sql(db, &def).await?;
    let schema = text_columns(&["Table", "Create Table"], &[]);
    let rows = vec![vec![Value::Text(client_name.to_string()), Value::Text(ddl)]];
    Ok(QueryResult::Rows(RowStream::literal(schema, rows)))
}

/// The statement that makes `def`'s table again.
async fn create_table_sql(db: &Session, def: &TableDef) -> Result<String> {
    let name = def.name.as_str();
    let declarations = catalog::load_declarations(db, name).await?;
    let table_collation = catalog::load_table_collation(db, name).await?;
    let declaration =
        |i: usize| column_declaration(declarations.as_ref(), &def.schema.columns[i], i);
    let long_text = |i: usize| is_long_text(&declaration(i));
    let whole_length = |i: usize| declaration(i).character_maximum_length;
    let mut lines: Vec<String> = (0..def.schema.columns.len())
        .map(|i| column_sql(def, i, &declaration(i), table_collation))
        .collect();
    if !def.pk_cols.is_empty() {
        lines.push(format!(
            "  PRIMARY KEY {}",
            key_parts_sql(def, "PRIMARY", &def.pk_cols, long_text, whole_length)
        ));
    }
    for index in ordered_indexes(def) {
        let kind = if index.vector {
            "VECTOR KEY"
        } else if index.fulltext {
            "FULLTEXT KEY"
        } else if index.unique {
            "UNIQUE KEY"
        } else {
            "KEY"
        };
        lines.push(format!(
            "  {kind} {} {}",
            quoted_name(&index.name),
            key_parts_sql(
                def,
                &index.name,
                &index.cols,
                |i| { !index.fulltext && long_text(i) },
                whole_length
            )
        ));
    }
    // By name, as MySQL lists both.
    let mut foreign_keys: Vec<&ForeignKey> = def.foreign_keys.iter().collect();
    foreign_keys.sort_by_key(|key| key.name.to_lowercase());
    for fk in foreign_keys {
        let cols: Vec<String> = fk
            .columns
            .iter()
            .map(|&i| quoted_name(&def.schema.columns[i].name))
            .collect();
        let ref_cols: Vec<String> = fk.ref_columns.iter().map(|c| quoted_name(c)).collect();
        let mut line = format!(
            "  CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})",
            quoted_name(&fk.name),
            cols.join(", "),
            quoted_name(&fk.ref_table),
            ref_cols.join(", ")
        );
        if let Some(action) = ref_action_sql(fk.on_delete) {
            line += &format!(" ON DELETE {action}");
        }
        if let Some(action) = ref_action_sql(fk.on_update) {
            line += &format!(" ON UPDATE {action}");
        }
        lines.push(line);
    }
    let mut checks = declared_checks(def);
    checks.sort_by_key(|(name, _)| name.to_lowercase());
    for (name, text) in checks {
        lines.push(format!(
            "  CONSTRAINT {} CHECK ({})",
            quoted_name(&name),
            stored_expression(text)
        ));
    }
    // An ENUM's or SET's membership CHECK is the type itself, shown as the
    // type; but one from before such columns had a type of their own is all
    // that keeps them to their members. Written as it is stored, which is how
    // it is known again.
    for check in &def.checks {
        let untyped = member_check_column(def, check)
            .is_some_and(|i| !matches!(declaration(i).data_type.as_str(), "enum" | "set"));
        if untyped {
            lines.push(format!("  CHECK ({check})"));
        }
    }
    let mut ddl = format!(
        "CREATE {}TABLE {} (\n{}\n) ENGINE=InnoDB",
        if crate::session::is_temp_table_name(name) {
            "TEMPORARY "
        } else {
            ""
        },
        quoted_name(client_table_name(def)),
        lines.join(",\n")
    );
    // A dump that recreates the table goes on from the same AUTO_INCREMENT,
    // rather than reusing the ids of rows deleted from its end.
    if (0..def.schema.columns.len()).any(|i| def.meta(i).auto_increment) {
        let next = read_autoinc(db, name).await?.saturating_add(1);
        if next > 1 {
            ddl += &format!(" AUTO_INCREMENT={next}");
        }
    }
    ddl += &format!(
        " DEFAULT CHARSET=utf8mb4 COLLATE={}",
        collation_name(table_collation)
    );
    let comment = catalog::load_table_comment(db, name).await?;
    if !comment.is_empty() {
        ddl += &format!(" COMMENT={}", quoted_text(&comment));
    }
    if let Some(spec) = catalog::load_partspec(db, name).await? {
        ddl += &partition_clause_sql(&spec);
    }
    Ok(ddl)
}

/// A table's `PARTITION BY` clause in MySQL's `SHOW CREATE TABLE` form.
fn partition_clause_sql(spec: &catalog::PartitionSpec) -> String {
    let head = format!(
        "\n/*!50100 PARTITION BY {} ({})",
        spec.method,
        quoted_name(&spec.column)
    );
    if spec.method == "HASH" && spec.parts.is_empty() {
        return format!("{head}\nPARTITIONS {} */", spec.hash_count);
    }
    // MySQL quotes a partition's name only where it has to.
    let plain = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && (name.len() == 1
                || sqlparser::keywords::ALL_KEYWORDS
                    .binary_search(&name.to_ascii_uppercase().as_str())
                    .is_err())
    };
    let parts = spec
        .parts
        .iter()
        .map(|p| {
            let values = if spec.method == "LIST" {
                let list = p
                    .list_values
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                format!("VALUES IN ({list})")
            } else {
                match p.less_than {
                    Some(bound) => format!("VALUES LESS THAN ({bound})"),
                    None => "VALUES LESS THAN MAXVALUE".to_string(),
                }
            };
            let name = match plain(&p.name) {
                true => p.name.clone(),
                false => quoted_name(&p.name),
            };
            format!("PARTITION {name} {values} ENGINE = InnoDB")
        })
        .collect::<Vec<_>>()
        .join(",\n ");
    format!("{head}\n({parts}) */")
}

/// `SHOW INDEX`: one row per key part, in MySQL's columns.
pub async fn show_index(db: &Session, name: &str) -> Result<QueryResult> {
    let def = catalog::load(db, name).await?;
    let mut schema = text_columns(
        &[
            "Table",
            "Non_unique",
            "Key_name",
            "Seq_in_index",
            "Column_name",
            "Collation",
            "Cardinality",
            "Sub_part",
            "Packed",
            "Null",
            "Index_type",
            "Comment",
            "Index_comment",
            "Visible",
            "Expression",
        ],
        &[
            "Column_name",
            "Collation",
            "Cardinality",
            "Sub_part",
            "Packed",
            "Expression",
        ],
    );
    for column in &mut schema.columns {
        if matches!(
            column.name.as_str(),
            "Non_unique" | "Seq_in_index" | "Cardinality" | "Sub_part"
        ) {
            column.ty = ColumnType::Int;
        }
    }
    let table = client_table_name(&def);
    let rows = index_parts(&def)
        .into_iter()
        .map(|part| {
            let text = |text: &str| Value::Text(text.to_string());
            vec![
                text(table),
                Value::Int(i64::from(!part.unique)),
                text(part.index),
                Value::Int(part.seq),
                text(&part.column.name),
                part.collation.map_or(Value::Null, text),
                Value::Null,
                part.length.map_or(Value::Null, |n| Value::Int(n.into())),
                Value::Null,
                text(if part.column.nullable { "YES" } else { "" }),
                text(part.kind),
                text(""),
                text(part.comment),
                text(if part.visible { "YES" } else { "NO" }),
                Value::Null,
            ]
        })
        .collect();
    Ok(QueryResult::Rows(RowStream::literal(schema, rows)))
}

/// A key part as `SHOW INDEX` and `information_schema.statistics` list it.
pub(super) struct IndexPart<'a> {
    pub index: &'a str,
    pub unique: bool,
    /// From 1.
    pub seq: i64,
    pub column: &'a ColumnDef,
    /// `A`, `D`, or none for an index without an order.
    pub collation: Option<&'static str>,
    pub length: Option<u32>,
    pub kind: &'static str,
    pub comment: &'a str,
    pub visible: bool,
}

pub(super) fn index_parts(def: &TableDef) -> Vec<IndexPart<'_>> {
    let mut parts = Vec::new();
    let mut add = |name, unique, kind, cols: &[usize]| {
        let extra = def.extras.index(name);
        for (at, &c) in cols.iter().enumerate() {
            let (length, desc) = extra
                .filter(|extra| extra.parts.len() == cols.len())
                .map_or((None, false), |extra| extra.parts[at]);
            parts.push(IndexPart {
                index: name,
                unique,
                seq: at as i64 + 1,
                column: &def.schema.columns[c],
                collation: match (kind, desc) {
                    ("FULLTEXT", _) => None,
                    (_, true) => Some("D"),
                    (_, false) => Some("A"),
                },
                length,
                kind,
                comment: extra.map_or("", |extra| extra.comment.as_str()),
                visible: !extra.is_some_and(|extra| extra.invisible),
            });
        }
    };
    add("PRIMARY", true, "BTREE", &def.pk_cols);
    for index in ordered_indexes(def) {
        let kind = match (index.vector, index.fulltext) {
            (true, _) => "HNSW",
            (_, true) => "FULLTEXT",
            _ => "BTREE",
        };
        add(&index.name, index.unique, kind, &index.cols);
    }
    parts
}

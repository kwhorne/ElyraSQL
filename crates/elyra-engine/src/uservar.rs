//! A session's user variables: `@name`, each a value and, when it is a string
//! of another collation than the default, the collation it was given with.
//! `SET @u = 'A' COLLATE utf8mb4_bin` keeps `@u = 'a'` false.
//!
//! A statement reads its variables as literals, put into its text. One that
//! assigns some (`@n := @n + 1`) reads those as it runs: the assignment is
//! parsed as the function [`ASSIGN`], and each read of the variable is put
//! into the text as [`READ`], with the value the variable had when the
//! statement started. That one gives the read its type, as in MySQL.
//! [`check`] refuses what has another answer by the plan MySQL chooses, and
//! `exec::serial` runs the queries, a row at a time.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use elyra_core::{ColumnType, Error, Result, Schema, Value};
use sqlparser::ast::{
    BinaryOperator, Expr, Function, GroupByExpr, Ident, Query, Select, SelectItem, SetExpr,
    Statement, TableFactor, TableWithJoins, Value as SqlValue,
};
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

/// The variables, by lowercased name.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserVars {
    vars: HashMap<String, (Value, Option<String>)>,
    /// The type of a number that a variable which is NULL now had before it,
    /// or was assigned as: MySQL's variables keep it.
    nulls: HashMap<String, ColumnType>,
}

impl UserVars {
    pub(crate) fn set(&mut self, name: &str, value: Value, collation: Option<String>) {
        // A document is its text, which compares as JSON's does.
        let collation = match value {
            Value::Text(_) => collation,
            Value::Json(_) => Some("utf8mb4_bin".into()),
            _ => None,
        };
        let name = name.to_ascii_lowercase();
        if value.is_null() {
            let before = match self.vars.get(&name) {
                Some((Value::Int(_), _)) => Some(ColumnType::Int),
                Some((Value::UInt(_), _)) => Some(ColumnType::UInt),
                Some((Value::Decimal(..), _)) => Some(ColumnType::Decimal(65, 30)),
                Some((Value::Float(_), _)) => Some(ColumnType::Float),
                _ => None,
            };
            if let Some(ty) = before {
                self.nulls.insert(name.clone(), ty);
            }
        } else {
            self.nulls.remove(&name);
        }
        self.vars.insert(name, (value, collation));
    }

    /// `name` is NULL now, of the type `ty`.
    fn null_as(&mut self, name: &str, ty: Option<ColumnType>) {
        let name = name.to_ascii_lowercase();
        match ty {
            Some(ColumnType::Bool) => self.nulls.insert(name, ColumnType::Int),
            Some(
                ty @ (ColumnType::Int
                | ColumnType::UInt
                | ColumnType::Decimal(..)
                | ColumnType::Float),
            ) => self.nulls.insert(name, ty),
            _ => self.nulls.remove(&name),
        };
    }

    pub(crate) fn remove(&mut self, name: &str) {
        self.vars.remove(&name.to_ascii_lowercase());
        self.nulls.remove(&name.to_ascii_lowercase());
    }

    /// The value of `name`, NULL when it has none.
    pub(crate) fn value(&self, name: &str) -> Value {
        self.vars
            .get(&name.to_ascii_lowercase())
            .map_or(Value::Null, |(value, _)| value.clone())
    }

    /// `name` as a literal for a statement's text: `quoted` writes the value,
    /// and one whose collation is not a literal's is marked with it. `asked`
    /// is where the collation or coercibility itself is read.
    pub(crate) fn literal(
        &self,
        name: &str,
        quoted: impl Fn(&Value) -> String,
        asked: Asked,
    ) -> String {
        let (value, collation) = match self.vars.get(&name.to_ascii_lowercase()) {
            Some((value, collation)) => (value, collation.as_deref()),
            None => (&Value::Null, None),
        };
        let collation = match (value, collation) {
            (_, _) if asked == Asked::Plain => None,
            (Value::Bytes(_), _) => Some("binary"),
            (_, Some(collation)) => Some(collation),
            (Value::Text(_), None) if asked != Asked::No => Some("utf8mb4_0900_ai_ci"),
            _ if asked == Asked::Directly => Some("binary"),
            _ => None,
        };
        let literal = quoted(value);
        match collation {
            Some(collation) => crate::predicate::read_as(&literal, collation),
            None => literal,
        }
    }

    /// `name`, which the statement assigns, for its text: read as it runs.
    pub(crate) fn read(&self, name: &str) -> String {
        // Of the value's own type, which the text of `2.0e0` is not.
        let literal = |v: &Value| match v {
            Value::Float(f) if f.is_finite() => format!("{f:e}"),
            Value::UInt(u) => format!("CAST({u} AS UNSIGNED)"),
            Value::Decimal(_, 0) => {
                format!(
                    "CAST({} AS DECIMAL(65,0))",
                    v.to_wire_string().unwrap_or_default()
                )
            }
            v => crate::exec::value_sql_literal(v),
        };
        let null = match self.nulls.get(&name.to_ascii_lowercase()) {
            Some(ColumnType::Int) => Some("SIGNED"),
            Some(ColumnType::UInt) => Some("UNSIGNED"),
            Some(ColumnType::Decimal(..)) => Some("DECIMAL(65,0)"),
            Some(ColumnType::Float) => Some("DOUBLE"),
            _ => None,
        };
        let start = match null {
            Some(ty) => format!("CAST(NULL AS {ty})"),
            None => self.literal(name, literal, Asked::No),
        };
        format!("{READ}('{name}',{start})")
    }

    /// What `sql`, whose text before a variable is `before`, needs of it.
    pub(crate) fn asked(before: &str, names_collations: bool) -> Asked {
        let before = before.trim_end();
        let ends = |word: &str| {
            before
                .len()
                .checked_sub(word.len())
                .and_then(|at| before.get(at..))
                .is_some_and(|end| end.eq_ignore_ascii_case(word))
        };
        // The grammar has a literal there.
        if ends("escape") {
            return Asked::Plain;
        }
        if let Some(outside) = before.strip_suffix('(') {
            let outside = outside.trim_end();
            let called = outside
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap_or_default();
            if called.eq_ignore_ascii_case("against") {
                return Asked::Plain;
            }
            if names_collations && crate::collationfn::is_name(called) {
                return Asked::Directly;
            }
        }
        match names_collations {
            true => Asked::Within,
            false => Asked::No,
        }
    }
}

/// Whether a statement reads the collation of a variable it has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Asked {
    /// Only a literal can stand there.
    Plain,
    No,
    /// `COLLATION(CONCAT(@v, 'x'))`: some expression with it.
    Within,
    /// `COLLATION(@v)`: `binary` for a number.
    Directly,
}

impl From<HashMap<String, Value>> for UserVars {
    fn from(values: HashMap<String, Value>) -> Self {
        let mut vars = Self::default();
        for (name, value) in values {
            vars.set(&name, value, None);
        }
        vars
    }
}

const ASSIGN: &str = "__elyra_assign";
const READ: &str = "__elyra_uvar";

/// A variable's call in an expression.
pub(crate) enum Call<'a> {
    /// `@name := source`.
    Assign { name: &'a str, source: &'a Expr },
    /// `@name`, which was `start` when the statement started.
    Read { name: &'a str, start: &'a Expr },
}

pub(crate) fn call(f: &Function) -> Option<Call<'_>> {
    let [function] = f.name.0.as_slice() else {
        return None;
    };
    let assigns = match function.value.as_str() {
        ASSIGN => true,
        READ => false,
        _ => return None,
    };
    let args = crate::predicate::function_arg_exprs(f).ok()?;
    let [Expr::Value(SqlValue::SingleQuotedString(name)), value] = args.as_slice() else {
        return None;
    };
    Some(match assigns {
        true => Call::Assign {
            name,
            source: value,
        },
        false => Call::Read { name, start: value },
    })
}

/// [`call`] of an expression, in parentheses or not.
pub(crate) fn of(e: &Expr) -> Option<Call<'_>> {
    match e {
        Expr::Function(f) => call(f),
        Expr::Nested(inner) => of(inner),
        _ => None,
    }
}

/// Whether an expression in `node`, a subquery's too, assigns a variable or
/// reads one that the statement assigns.
pub(crate) fn uses(node: &impl sqlparser::ast::Visit) -> bool {
    sqlparser::ast::visit_expressions(node, |e| match e {
        Expr::Function(f) if call(f).is_some() => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_break()
}

/// Whether `node` reads a variable that the statement assigns.
pub(crate) fn reads(node: &impl sqlparser::ast::Visit) -> bool {
    sqlparser::ast::visit_expressions(node, |e| match e {
        Expr::Function(f) if matches!(call(f), Some(Call::Read { .. })) => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_break()
}

/// The expression whose type a variable's call has: what is assigned, or the
/// value of the start. A variable without one is a string.
pub(crate) fn typed_as(f: &Function) -> Option<&Expr> {
    static TEXT: Expr = Expr::Value(SqlValue::SingleQuotedString(String::new()));
    Some(match call(f)? {
        Call::Assign { source, .. } => source,
        Call::Read {
            start: Expr::Value(SqlValue::Null),
            ..
        } => &TEXT,
        Call::Read { start, .. } => start,
    })
}

/// `expr` with its variables as they were written, to name a column by.
pub(crate) fn written(expr: &Expr) -> Option<Expr> {
    if !uses(expr) {
        return None;
    }
    let mut expr = expr.clone();
    let _ = sqlparser::ast::visit_expressions_mut(&mut expr, |e| {
        let Expr::Function(f) = e else {
            return ControlFlow::<()>::Continue(());
        };
        let variable = |name: &str| Expr::Identifier(Ident::new(format!("@{name}")));
        *e = match call(f) {
            Some(Call::Assign { name, source }) => Expr::BinaryOp {
                left: Box::new(variable(name)),
                op: BinaryOperator::Custom(":=".into()),
                right: Box::new(written(source).unwrap_or_else(|| source.clone())),
            },
            Some(Call::Read { name, .. }) => variable(name),
            None => return ControlFlow::Continue(()),
        };
        ControlFlow::Continue(())
    });
    Some(expr)
}

fn function(name: &str, args: Vec<Expr>) -> Expr {
    use sqlparser::ast::{
        FunctionArg, FunctionArgExpr, FunctionArgumentList, FunctionArguments, ObjectName,
    };
    Expr::Function(Function {
        name: ObjectName(vec![Ident::new(name)]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args: args
                .into_iter()
                .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
                .collect(),
            clauses: Vec::new(),
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: Vec::new(),
    })
}

/// `@name := expr`: a primary, which takes the whole expression to its right.
pub(crate) fn parse_prefix(parser: &mut Parser) -> Option<std::result::Result<Expr, ParserError>> {
    let Token::Word(word) = parser.peek_token().token else {
        return None;
    };
    let name = word.value.strip_prefix('@')?;
    if word.quote_style.is_some()
        || name.is_empty()
        || name.starts_with('@')
        || parser.peek_nth_token(1).token != Token::Assignment
    {
        return None;
    }
    parser.next_token();
    parser.next_token();
    let name = Expr::Value(SqlValue::SingleQuotedString(name.to_string()));
    Some(
        parser
            .parse_expr()
            .map(|source| function(ASSIGN, vec![name, source])),
    )
}

/// The variables that `sql` assigns within an expression, lowercased, for
/// [`UserVars::read`]; `sql` as its characters.
pub(crate) fn assigned(sql: &[char]) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut i = 0;
    while i < sql.len() {
        match sql[i] {
            '\'' | '"' | '`' => i = crate::exec::copy_quoted_segment(sql, i, &mut String::new()),
            '@' if sql.get(i + 1) == Some(&'@') => i += 2,
            '@' => {
                let end = name_end(sql, i + 1);
                if assigns_at(sql, end) {
                    names.insert(sql[i + 1..end].iter().collect::<String>().to_lowercase());
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    names
}

/// Where the variable name that starts at `start` ends.
pub(crate) fn name_end(sql: &[char], start: usize) -> usize {
    let part = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
    start + sql[start..].iter().take_while(|c| part(c)).count()
}

/// Whether `:=` is at `at`, after any space.
pub(crate) fn assigns_at(sql: &[char], at: usize) -> bool {
    let rest = sql[at..].iter().position(|c| !c.is_whitespace());
    rest.is_some_and(|space| sql[at + space..].starts_with(&[':', '=']))
}

/// The value of a variable's call.
pub(crate) fn eval(call: Call<'_>, schema: &Schema, row: &[Value]) -> Result<Value> {
    match call {
        Call::Assign { name, source } => {
            let value = eval_whole(source, schema, row)?;
            let value = match value {
                Value::Bool(b) => Value::Int(i64::from(b)),
                Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
                    let digits = crate::hybrid::temporal_text(value, source, schema);
                    Value::Text(digits.to_wire_string().unwrap_or_default())
                }
                Value::Json(text) => Value::Text(text),
                value => value,
            };
            let collation = match &value {
                Value::Text(_) => {
                    let mut column =
                        elyra_core::ColumnDef::new(String::new(), ColumnType::Text, true);
                    crate::collationfn::describe(&mut column, source, schema);
                    crate::collationfn::other_name_of_column(&column)
                }
                _ => None,
            };
            // A NULL written as such has no type.
            let null = value.is_null() && !matches!(source, Expr::Value(SqlValue::Null));
            let ty = null.then(|| {
                let column = |e: &Expr| crate::predicate::column_of(e, schema).cloned();
                crate::hybrid::expression_type(source, &column)
            });
            crate::diag::with_user_vars(|vars| {
                vars.set(name, value.clone(), collation);
                if let Some(ty) = ty {
                    vars.null_as(name, ty);
                }
            })?;
            Ok(value)
        }
        Call::Read { name, start } => read(name, start, Reader::Unknown),
    }
}

/// The value of `e` where it is a result column or is assigned: a variable
/// read there is converted to its type.
pub(crate) fn eval_whole(e: &Expr, schema: &Schema, row: &[Value]) -> Result<Value> {
    match of(e) {
        Some(Call::Read { name, start }) => read(name, start, Reader::Own),
        _ => crate::predicate::eval_row(e, schema, row),
    }
}

/// The value of `e`, an operand of `op`, whose other one is `other`: when `e`
/// reads a variable, as the type of `other` has it read.
pub(crate) fn eval_beside(e: &Expr, other: &Expr, schema: &Schema, row: &[Value]) -> Result<Value> {
    let Some(Call::Read { name, start }) = of(e) else {
        return crate::predicate::eval_row(e, schema, row);
    };
    let column = |e: &Expr| crate::predicate::column_of(e, schema).cloned();
    let beside = match crate::hybrid::expression_type(other, &column) {
        Some(ColumnType::Int | ColumnType::UInt | ColumnType::Bool) => Reader::Own,
        Some(ColumnType::Decimal(..)) => Reader::Decimal,
        Some(_) => Reader::Double,
        None => Reader::Unknown,
    };
    read(name, start, beside)
}

/// What a variable that was an integer is read as.
enum Reader {
    /// An integer.
    Own,
    Decimal,
    Double,
    Unknown,
}

fn read(name: &str, start: &Expr, reader: Reader) -> Result<Value> {
    let value = crate::diag::with_user_vars(|vars| vars.value(name))?;
    if value.is_null() {
        return Ok(value);
    }
    let start = match start {
        // A NULL of a type (see `UserVars::read`).
        Expr::Cast {
            expr, data_type, ..
        } if matches!(expr.as_ref(), Expr::Value(SqlValue::Null)) => {
            match data_type.to_string().as_str() {
                "SIGNED" => Value::Int(0),
                "UNSIGNED" => Value::UInt(0),
                "DOUBLE" => Value::Float(0.0),
                _ => Value::Decimal(0, 0),
            }
        }
        start => crate::diag::quiet(|| crate::eval::eval_expr(start))?,
    };
    let text = |v: &Value| v.to_wire_string().unwrap_or_default();
    let refused = |was: &str| {
        Error::Unsupported(format!(
            "@{name} was {was} when the statement started and is assigned another type in it; \
             start it with a value of that type"
        ))
    };
    Ok(match start {
        Value::Float(_) => {
            let double = Value::Float(value.as_mysql_f64().unwrap_or(0.0));
            // A string function reads the text as it was assigned.
            let other = matches!(value, Value::Text(_) | Value::Bytes(_) | Value::Decimal(..));
            if other && matches!(reader, Reader::Unknown) && text(&value) != text(&double) {
                return Err(refused("a DOUBLE"));
            }
            double
        }
        Value::Decimal(..) => match value {
            Value::Decimal(..) => value,
            Value::Int(i) => Value::Decimal(i128::from(i), 0),
            Value::UInt(u) => Value::Decimal(i128::from(u), 0),
            other => decimal(&text(&other)).ok_or_else(|| refused("a DECIMAL"))?,
        },
        Value::Int(_) | Value::UInt(_) | Value::Bool(_) => {
            let unsigned = matches!(start, Value::UInt(_));
            let whole = |bits: i128| match unsigned {
                true => Value::UInt(bits as u64),
                false => Value::Int(bits as i64),
            };
            match &value {
                Value::Int(i) => return Ok(whole(i128::from(*i))),
                Value::UInt(u) => return Ok(whole(i128::from(*u))),
                _ => {}
            }
            // As a DOUBLE or DECIMAL reads it, and as an integer does: a
            // DECIMAL rounded, a DOUBLE cut, a string as far as its digits go.
            let double = value.as_mysql_f64().unwrap_or(0.0);
            let integer = match &value {
                Value::Decimal(units, scale) => {
                    elyra_core::value::rescale_decimal(*units, *scale, 0)
                        .ok_or_else(|| refused("an integer"))?
                }
                Value::Float(f) => *f as i128,
                other => leading_integer(&text(other)),
            };
            let written = match &value {
                Value::Text(_) | Value::Bytes(_) => text(&value) == integer.to_string(),
                _ => true,
            };
            if double == integer as f64 && (written || !matches!(reader, Reader::Unknown)) {
                return Ok(whole(integer));
            }
            match (reader, &value) {
                (Reader::Own, _) => whole(integer),
                (Reader::Decimal, Value::Decimal(..)) => value,
                (Reader::Decimal, _) => {
                    decimal(&text(&value)).ok_or_else(|| refused("an integer"))?
                }
                (Reader::Double, _) => Value::Float(double),
                (Reader::Unknown, _) => return Err(refused("an integer")),
            }
        }
        _ => match value {
            Value::Int(_) | Value::UInt(_) | Value::Decimal(..) | Value::Float(_) => {
                Value::Text(text(&value))
            }
            value => value,
        },
    })
}

/// The integer that `text` starts with, 0 without one.
fn leading_integer(text: &str) -> i128 {
    let text = text.trim_start();
    let sign = usize::from(text.starts_with(['-', '+']));
    let digits = text[sign..].bytes().take_while(u8::is_ascii_digit).count();
    let read = text[..sign + digits].parse().unwrap_or(0);
    read.clamp(i128::from(i64::MIN), i128::from(u64::MAX))
}

/// `text`, when all of it is a decimal number.
fn decimal(text: &str) -> Option<Value> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let scale = u8::try_from(fraction.len()).ok().filter(|s| *s <= 30)?;
    let units: i128 = format!("{whole}{fraction}").parse().ok()?;
    let digit = |b: u8| b.is_ascii_digit();
    if !whole.bytes().chain(fraction.bytes()).all(digit) {
        return None;
    }
    Some(Value::Decimal(
        if digits.len() < text.len() {
            -units
        } else {
            units
        },
        scale,
    ))
}

pub(crate) fn refused(place: &str) -> Error {
    Error::Unsupported(format!(
        "an assignment to a user variable (:=) {place}; compute it in a derived table"
    ))
}

/// Whether `relation` is a derived table of one row that only sets variables,
/// `(SELECT @n := 0) i`, which MySQL reads before any other.
pub(crate) fn sets_initial(relation: &TableFactor) -> bool {
    let TableFactor::Derived {
        lateral: false,
        subquery,
        ..
    } = relation
    else {
        return false;
    };
    matches!(subquery.body.as_ref(), SetExpr::Select(select) if select.from.is_empty())
        && uses(subquery)
}

/// Refuse, with 1235, a statement that assigns a user variable where the
/// answer is by the plan that MySQL chooses, or where ElyraSQL computes it
/// in another order.
pub(crate) fn check(statements: &[Statement]) -> Result<()> {
    statements.iter().try_for_each(check_statement)
}

fn check_statement(statement: &Statement) -> Result<()> {
    if !uses(statement) {
        return Ok(());
    }
    match statement {
        Statement::Query(query) => check_query(query),
        Statement::Explain { statement, .. } => check_statement(statement),
        Statement::CreateTable(create) => create.query.iter().try_for_each(|q| check_query(q)),
        Statement::Insert(insert) => {
            if insert.on.iter().any(uses) {
                return Err(refused("in ON DUPLICATE KEY UPDATE"));
            }
            insert.source.iter().try_for_each(|q| check_query(q))
        }
        Statement::Update {
            table,
            assignments,
            from,
            selection,
            ..
        } => {
            if selection.iter().any(uses) {
                return Err(refused("in the WHERE of an UPDATE"));
            }
            assignments
                .iter()
                .try_for_each(|a| check_subqueries(&a.value))?;
            let from = from.iter();
            check_from(
                std::iter::once(table).chain(from),
                assignments.iter().any(uses),
            )
        }
        Statement::Delete(_) => Err(refused("in a DELETE")),
        Statement::SetVariable { .. } | Statement::Call(_) => Ok(()),
        _ => Err(refused("in this statement")),
    }
}

/// Whether `statement` declares columns or constraints.
pub(crate) fn defines_table(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::CreateTable(_) | Statement::AlterTable { .. }
    )
}

/// MySQL's errors for a user variable in a column's or a constraint's
/// expression, which has the value it had then for every row after.
pub(crate) fn check_definitions(statements: &[Statement]) -> Result<()> {
    use sqlparser::ast::{
        AlterColumnOperation, AlterTableOperation as Op, ColumnOption, TableConstraint,
    };
    fn column<'a>(
        name: &Ident,
        options: impl Iterator<Item = &'a ColumnOption>,
        unnamed: &mut (&str, usize),
    ) -> Result<()> {
        for option in options {
            if matches!(option, ColumnOption::Check(_)) {
                unnamed.1 += 1;
            }
            if !uses(option) {
                continue;
            }
            return Err(match option {
                ColumnOption::Check(_) => in_check(None, *unnamed),
                _ => in_column(name),
            });
        }
        Ok(())
    }
    fn in_column(name: &Ident) -> Error {
        Error::Raised(
            3772,
            format!(
                "Default value expression of column '{}' cannot refer user or system variables.",
                name.value
            ),
        )
    }
    fn in_check(name: Option<&Ident>, unnamed: (&str, usize)) -> Error {
        let (table, number) = unnamed;
        let name = match name {
            Some(name) => name.value.clone(),
            None => format!("{table}_chk_{number}"),
        };
        Error::Raised(
            3816,
            format!(
                "An expression of a check constraint '{name}' cannot refer to a user or system variable."
            ),
        )
    }
    fn constraint(constraint: &TableConstraint, unnamed: &mut (&str, usize)) -> Result<()> {
        match constraint {
            TableConstraint::Check { name, expr } => {
                unnamed.1 += usize::from(name.is_none());
                match uses(&**expr) {
                    true => Err(in_check(name.as_ref(), *unnamed)),
                    false => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }
    let last = |name: &sqlparser::ast::ObjectName| match name.0.last() {
        Some(name) => name.value.clone(),
        None => String::new(),
    };
    for statement in statements {
        let table = match statement {
            Statement::CreateTable(create) => last(&create.name),
            Statement::AlterTable { name, .. } => last(name),
            _ => continue,
        };
        let mut unnamed = (table.as_str(), 0);
        match statement {
            Statement::CreateTable(create) => {
                for c in &create.columns {
                    column(&c.name, c.options.iter().map(|o| &o.option), &mut unnamed)?;
                }
                for c in &create.constraints {
                    constraint(c, &mut unnamed)?;
                }
            }
            Statement::AlterTable { operations, .. } => {
                for operation in operations {
                    match operation {
                        Op::AddColumn { column_def: c, .. } => {
                            let options = c.options.iter().map(|o| &o.option);
                            column(&c.name, options, &mut unnamed)?;
                        }
                        Op::ModifyColumn {
                            col_name: name,
                            options,
                            ..
                        }
                        | Op::ChangeColumn {
                            new_name: name,
                            options,
                            ..
                        } => column(name, options.iter(), &mut unnamed)?,
                        Op::AlterColumn {
                            column_name,
                            op: AlterColumnOperation::SetDefault { value },
                        } if uses(value) => return Err(in_column(column_name)),
                        Op::AddConstraint(c) => constraint(c, &mut unnamed)?,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// `@x := ?` with a string for a variable that holds a number: MySQL types
/// the parameter as the variable and stores the string's number.
pub(crate) fn check_parameter(item: &Expr) -> Result<()> {
    let Some(Call::Assign { name, source }) = of(item) else {
        return Ok(());
    };
    let mut source = source;
    while let Expr::Nested(inner) = source {
        source = inner;
    }
    let text = matches!(
        source,
        Expr::Value(SqlValue::SingleQuotedString(_) | SqlValue::DoubleQuotedString(_))
    );
    let number = !matches!(
        crate::diag::with_user_vars(|vars| vars.value(name))?,
        Value::Null | Value::Text(_) | Value::Bytes(_) | Value::Json(_)
    );
    match text && number {
        true => Err(Error::Unsupported(format!(
            "a string parameter assigned to @{name}, which holds a number"
        ))),
        false => Ok(()),
    }
}

fn check_query(query: &Query) -> Result<()> {
    if !uses(query) {
        return Ok(());
    }
    if let Some(with) = &query.with {
        for cte in with.cte_tables.iter().filter(|cte| uses(&cte.query)) {
            let name = &cte.alias.name.value;
            let named = |relation: &sqlparser::ast::ObjectName| matches!(relation.0.as_slice(), [only] if only.value.eq_ignore_ascii_case(name));
            let mut references = 0;
            let _ = sqlparser::ast::visit_relations(query, |relation| {
                references += usize::from(named(relation));
                ControlFlow::<()>::Continue(())
            });
            if with.recursive || references != 1 {
                return Err(refused("in a common table expression read more than once"));
            }
            check_query(&cte.query)?;
        }
    }
    match query.body.as_ref() {
        SetExpr::Select(select) => check_select(query, select),
        body => {
            if query.order_by.iter().any(uses) {
                return Err(refused("in an ORDER BY"));
            }
            check_body(body)
        }
    }
}

fn check_body(body: &SetExpr) -> Result<()> {
    match body {
        SetExpr::Query(query) => check_query(query),
        SetExpr::SetOperation { left, right, .. } => {
            check_body(left)?;
            check_body(right)
        }
        SetExpr::Select(select) => check_select_alone(select),
        SetExpr::Values(values) => values.rows.iter().flatten().try_for_each(check_subqueries),
        _ if uses(body) => Err(refused("in this query")),
        _ => Ok(()),
    }
}

/// A subquery with an assignment, or that reads what the statement assigns.
fn check_subqueries(e: &Expr) -> Result<()> {
    let found = sqlparser::ast::visit_expressions(e, |e| match e {
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } if uses(q) => ControlFlow::Break(()),
        Expr::InSubquery { subquery, .. } if uses(subquery) => ControlFlow::Break(()),
        // MySQL computes a list of constants before it compares.
        Expr::InList { list, .. } if uses(list) => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    });
    match found.is_break() {
        true => Err(refused("in a subquery or an IN list")),
        false => Ok(()),
    }
}

fn item(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    }
}

/// The checks of the joins and derived tables of a `FROM`; `used` when the
/// query over them assigns variables itself.
fn check_from<'a>(from: impl Iterator<Item = &'a TableWithJoins>, used: bool) -> Result<()> {
    let mut assigning = 0;
    let mut tables = 0;
    for t in from {
        if t.joins.iter().any(|join| uses(&join.join_operator)) {
            return Err(refused("in an ON"));
        }
        let joined = t.joins.iter().map(|join| &join.relation);
        for relation in std::iter::once(&t.relation).chain(joined) {
            tables += usize::from(!sets_initial(relation));
            match relation {
                TableFactor::Derived {
                    lateral, subquery, ..
                } if uses(subquery) => {
                    if *lateral {
                        return Err(refused("in a LATERAL derived table"));
                    }
                    check_query(subquery)?;
                    assigning += usize::from(!sets_initial(relation));
                }
                TableFactor::Derived { .. } => {}
                relation if uses(relation) => return Err(refused("in this FROM")),
                _ => {}
            }
        }
    }
    if assigning > 1 || assigning == 1 && used && tables > 1 {
        return Err(refused("in two derived tables of a join"));
    }
    Ok(())
}

fn check_select(query: &Query, select: &Select) -> Result<()> {
    check_select_alone(select)?;
    let items = || select.projection.iter().filter_map(item);
    let order = || {
        query
            .order_by
            .iter()
            .flat_map(|o| &o.exprs)
            .map(|o| &o.expr)
    };
    if order().any(uses) {
        order().try_for_each(check_subqueries)?;
        if order().any(|key| uses(key) && !items().any(|item| item == key)) {
            return Err(refused("in an ORDER BY"));
        }
    }
    let used =
        items().any(uses) || select.selection.iter().any(uses) || select.having.iter().any(uses);
    if query.order_by.is_none() || !used {
        return Ok(());
    }
    if tables(select) > 1 {
        return Err(refused("in a join with an ORDER BY"));
    }
    if order().any(windowed) {
        return Err(refused("beside a window function"));
    }
    // `ORDER BY n * -1`: an alias within an expression assigns once more.
    let assigned = |name: &Ident| {
        select.projection.iter().any(|item| {
            matches!(item, SelectItem::ExprWithAlias { expr, alias }
                if uses(expr) && alias.value.eq_ignore_ascii_case(&name.value))
        })
    };
    let within = |key: &Expr| {
        !matches!(key, Expr::Identifier(_))
            && sqlparser::ast::visit_expressions(key, |e| match e {
                Expr::Identifier(name) if assigned(name) => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            })
            .is_break()
    };
    match order().any(within) {
        true => Err(refused("in an expression of an ORDER BY")),
        false => Ok(()),
    }
}

/// How many tables `select` joins, without those of one row that set
/// variables first.
fn tables(select: &Select) -> usize {
    let joins = select.from.iter().flat_map(|t| &t.joins);
    let relations = select.from.iter().map(|t| &t.relation);
    relations
        .chain(joins.map(|join| &join.relation))
        .filter(|relation| !sets_initial(relation))
        .count()
}

fn windowed(e: &Expr) -> bool {
    sqlparser::ast::visit_expressions(e, |e| match e {
        Expr::Function(f) if f.over.is_some() => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_break()
}

fn check_select_alone(select: &Select) -> Result<()> {
    let items = || select.projection.iter().filter_map(item);
    let filters = || select.selection.iter().chain(&select.having);
    let used = items().any(uses) || filters().any(uses);
    check_from(select.from.iter(), used)?;
    if !used {
        return Ok(());
    }
    items().chain(filters()).try_for_each(check_subqueries)?;
    if select.distinct.is_some() && !select.from.is_empty() {
        return Err(refused("with DISTINCT"));
    }
    if !matches!(&select.group_by, GroupByExpr::Expressions(by, _) if by.is_empty()) {
        return Err(refused("with GROUP BY"));
    }
    if items().any(windowed) {
        return Err(refused("beside a window function"));
    }
    if select.selection.iter().any(uses) {
        if tables(select) > 1 {
            return Err(refused("in the WHERE of a join"));
        }
        if select.selection.iter().any(crate::exec::expr_has_subquery) {
            return Err(refused("in a WHERE with a subquery"));
        }
    }
    let aggregated = items()
        .chain(&select.having)
        .any(crate::aggregate::contains_aggregate);
    if aggregated && select.having.iter().any(uses) {
        return Err(refused("in the HAVING of a group"));
    }
    Ok(())
}

/// `UPDATE t SET a := 1`, which MySQL takes for `a = 1`: `None` when `sql`
/// has no `:=` but after a user variable.
pub(crate) fn plain_assignments(sql: &str) -> Option<String> {
    let first = sql.split_whitespace().next()?;
    let changes = ["update", "insert", "replace"];
    if !sql.contains(":=") || !changes.iter().any(|word| first.eq_ignore_ascii_case(word)) {
        return None;
    }
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut changed = false;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\'' | '"' | '`' => i = crate::exec::copy_quoted_segment(&chars, i, &mut out),
            '@' => {
                let end = name_end(&chars, i + 1);
                out.extend(&chars[i..end]);
                i = end;
                if assigns_at(&chars, i) {
                    let after = i + chars[i..].iter().take_while(|c| **c != '=').count() + 1;
                    out.extend(&chars[i..after]);
                    i = after;
                }
            }
            ':' if chars.get(i + 1) == Some(&'=') => {
                out.push('=');
                changed = true;
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    changed.then_some(out)
}

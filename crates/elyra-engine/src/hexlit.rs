//! Hex and bit literals (`x'2A'`, `0x2A`, `b'101'`, `0b101`) where MySQL reads
//! them as numbers.
//!
//! Such a literal is a binary string, and a number where one is computed with,
//! compared with a number or stored in a numeric column: `0x05 + 0` is 5,
//! `WHERE i = 0x05` finds the 5s of an INT column, while `v = 0x05` of a
//! VARBINARY compares bytes. A binary *value* is never one -- `i = v` reads
//! the bytes as text -- so the choice is made on the statement as written,
//! before a parameter, a variable or a subquery's result is put in as a
//! literal of the same form, and from the types of the columns.
//!
//! [`mark`] finds the literals (with the character set introducers, in one
//! walk of the statement); [`resolve`], only for a statement that has one,
//! leaves each as its bytes or as a number.

use std::collections::HashMap;
use std::ops::ControlFlow;

use elyra_core::{ColumnType, Error, Result, Schema};
use sqlparser::ast::{
    AssignmentTarget, BinaryOperator, ColumnDef, ColumnOption, DataType, Expr, Function,
    FunctionArg, FunctionArgExpr, FunctionArguments, Insert, OnInsert, Query, Select, SelectItem,
    SetExpr, Statement, UnaryOperator, Value as SqlValue, VisitMut, VisitorMut,
};

use crate::{hybrid, predicate, selectref, Session};

/// The introducer of a literal [`resolve`] has to decide on. No statement
/// text has it.
const MARK: &str = "\u{1}hex";

/// Mark `expr` for [`resolve`] when it is a hex or bit literal; whether it is
/// one.
pub(crate) fn mark(expr: &mut Expr) -> bool {
    let literal = match expr {
        Expr::Value(SqlValue::HexStringLiteral(hex)) => {
            SqlValue::HexStringLiteral(std::mem::take(hex))
        }
        // One of other digits stays, for `resolve` to refuse.
        Expr::Value(SqlValue::SingleQuotedByteStringLiteral(bits)) => match bits_to_hex(bits) {
            Some(hex) => SqlValue::HexStringLiteral(hex),
            None => return true,
        },
        // `0b101` is a word to the tokenizer.
        Expr::Identifier(word) if word.quote_style.is_none() => {
            let bits = word.value.strip_prefix("0b").filter(|b| !b.is_empty());
            match bits.and_then(bits_to_hex) {
                Some(hex) => SqlValue::HexStringLiteral(hex),
                None => return false,
            }
        }
        _ => return false,
    };
    *expr = Expr::IntroducedString {
        introducer: MARK.into(),
        value: literal,
    };
    true
}

/// The bytes of the hex digits `hex`; `None` when they are not pairs of them.
pub(crate) fn bytes(hex: &str) -> Option<Vec<u8>> {
    crate::eval::decode_hex_literal(hex).ok()
}

/// Whether the bare word `word` is a bit literal, `0b101`.
pub(crate) fn is_bit_literal(word: &str) -> bool {
    word.strip_prefix("0b")
        .is_some_and(|bits| !bits.is_empty() && bits.bytes().all(|b| matches!(b, b'0' | b'1')))
}

/// The bytes of the bits `bits`, the first one filled up with zeros, as hex
/// digits; `None` when they are not bits.
pub(crate) fn bits_to_hex(bits: &str) -> Option<String> {
    if !bits.bytes().all(|b| matches!(b, b'0' | b'1')) {
        return None;
    }
    let bytes = bits.as_bytes().rchunks(8).rev();
    Some(
        bytes
            .map(|byte| {
                let value = byte.iter().fold(0u8, |n, bit| n << 1 | (bit - b'0'));
                format!("{value:02X}")
            })
            .collect(),
    )
}

/// The digits of a literal [`mark`] marked, in parentheses or not.
fn marked(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Nested(e) => marked(e),
        Expr::IntroducedString {
            introducer,
            value: SqlValue::HexStringLiteral(hex),
        } if introducer == MARK => Some(hex),
        _ => None,
    }
}

/// Make each marked literal of `stmt` the number it stands for where MySQL
/// reads a number, and its bytes everywhere else.
pub(crate) async fn resolve(sess: &Session, stmt: &mut Statement) -> Result<()> {
    let mut numbers = Numbers {
        froms: crate::exec::select_schemas(sess, stmt).await,
        scopes: Vec::new(),
        failed: None,
    };
    let table = crate::exec::statement_schema(sess, stmt).await;
    if let Some(schema) = &table {
        numbers.scopes.push(Scope {
            columns: schema.clone(),
            items: Vec::new(),
        });
        numbers.assigned(stmt, schema);
    }
    numbers.defaults(stmt);
    numbers.finish(stmt)
}

/// [`mark`] and [`resolve`] for the expression `expr` of a stored program,
/// which has no FROM.
pub(crate) fn resolve_scalar(expr: &mut Expr) -> Result<()> {
    if !crate::rewrite_introducers(expr) {
        return Ok(());
    }
    let numbers = Numbers {
        froms: HashMap::new(),
        scopes: Vec::new(),
        failed: None,
    };
    numbers.finish(expr)
}

/// The marked literals left in `node` are strings; an error when one is no
/// literal at all, as `b'2'` and `x'abc'`.
fn as_strings<V: VisitMut>(node: &mut V) -> Result<()> {
    let outcome = sqlparser::ast::visit_expressions_mut(node, |e| {
        match e {
            Expr::IntroducedString { introducer, value } if introducer == MARK => {
                let whole = match value {
                    SqlValue::HexStringLiteral(hex) => {
                        hex.len().is_multiple_of(2) && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    }
                    _ => false,
                };
                if !whole {
                    return ControlFlow::Break(not_a_literal(value));
                }
                let literal = std::mem::replace(value, SqlValue::Null);
                *e = Expr::Value(literal);
            }
            Expr::IntroducedString {
                value: SqlValue::HexStringLiteral(hex),
                ..
            } => {
                return ControlFlow::Break(Error::Raised(
                    1300,
                    format!(
                        "Invalid utf8mb4 character string: '{}'",
                        hex.to_ascii_uppercase()
                    ),
                ));
            }
            Expr::Value(literal @ SqlValue::SingleQuotedByteStringLiteral(_)) => {
                return ControlFlow::Break(not_a_literal(literal));
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    match outcome {
        ControlFlow::Break(error) => Err(error),
        ControlFlow::Continue(()) => Ok(()),
    }
}

fn not_a_literal(literal: &SqlValue) -> Error {
    let near = match literal {
        SqlValue::HexStringLiteral(digits) => format!("x'{digits}'"),
        SqlValue::SingleQuotedByteStringLiteral(digits) => format!("b'{digits}'"),
        other => other.to_string(),
    };
    Error::Parse(format!(
        "You have an error in your SQL syntax; check the manual that corresponds to your MySQL \
         server version for the right syntax to use near '{near}'"
    ))
}

/// What the names of a query's expressions are read against.
struct Scope {
    /// The columns of its FROM.
    columns: Schema,
    /// Its select list's aliases that are numbers, which `HAVING` and
    /// `ORDER BY` may name.
    items: Vec<String>,
}

struct Numbers {
    /// The FROMs of the statement's SELECTs, by [`selectref::from_key`].
    froms: HashMap<String, Option<Schema>>,
    /// The queries the expression is in, the innermost last.
    scopes: Vec<Scope>,
    failed: Option<Error>,
}

impl VisitorMut for Numbers {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        // A set operation's branches are typed one by one below; what is
        // outside them (its ORDER BY) has no FROM.
        let scope = match query.body.as_ref() {
            SetExpr::Select(select) => self.scope(select),
            _ => Scope {
                columns: Schema::new(Vec::new()),
                items: Vec::new(),
            },
        };
        self.scopes.push(scope);
        if let SetExpr::SetOperation { left, right, .. } = query.body.as_mut() {
            self.branch(left);
            self.branch(right);
        }
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &mut Query) -> ControlFlow<()> {
        self.scopes.pop();
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        self.convert(expr);
        ControlFlow::Continue(())
    }
}

impl Numbers {
    /// Decide every literal of `node`.
    fn finish<V: VisitMut>(mut self, node: &mut V) -> Result<()> {
        let _ = node.visit(&mut self);
        as_strings(node)?;
        self.failed.map_or(Ok(()), Err)
    }

    fn scope(&self, select: &Select) -> Scope {
        let from = self.froms.get(&selectref::from_key(select)).cloned();
        let mut scope = Scope {
            columns: from.flatten().unwrap_or_else(|| Schema::new(Vec::new())),
            items: Vec::new(),
        };
        for item in &select.projection {
            if let SelectItem::ExprWithAlias { expr, alias } = item {
                if marked(expr).is_none() && self.is_number_in(expr, Some(&scope)) {
                    scope.items.push(alias.value.clone());
                }
            }
        }
        scope
    }

    /// The expressions of one SELECT of a set operation, in its own scope.
    fn branch(&mut self, body: &mut SetExpr) {
        match body {
            SetExpr::Select(select) => {
                let scope = self.scope(select);
                self.scopes.push(scope);
                let _ = select.visit(self);
                self.scopes.pop();
                // Decided: no outer query's names are read for it.
                if let Err(error) = as_strings(select) {
                    self.failed = Some(error);
                }
            }
            SetExpr::SetOperation { left, right, .. } => {
                self.branch(left);
                self.branch(right);
            }
            _ => {}
        }
    }

    /// Whether `expr`, no marked literal, is a binary string before it runs.
    fn is_bytes(&self, expr: &Expr) -> bool {
        marked(expr).is_none() && self.type_in(expr, None) == Some(ColumnType::Bytes)
    }

    fn type_in(&self, expr: &Expr, inner: Option<&Scope>) -> Option<ColumnType> {
        let scopes = || inner.into_iter().chain(self.scopes.iter().rev());
        let column =
            |e: &Expr| scopes().find_map(|scope| predicate::column_of(e, &scope.columns).cloned());
        hybrid::expression_type(expr, &column)
    }

    /// Whether `expr` is a number before it runs.
    fn is_number(&self, expr: &Expr) -> bool {
        self.is_number_in(expr, None)
    }

    fn is_number_in(&self, expr: &Expr, inner: Option<&Scope>) -> bool {
        let scopes = || inner.into_iter().chain(self.scopes.iter().rev());
        if self.type_in(expr, inner).is_some_and(|ty| is_numeric(&ty)) {
            return true;
        }
        matches!(expr, Expr::Identifier(name) if scopes().any(|scope| scope
            .items
            .iter()
            .any(|item| predicate::identifier_eq(item, &name.value))))
    }

    /// Make `expr` a number if it is a literal.
    fn number(&mut self, expr: &mut Expr) {
        self.number_as(expr, "");
    }

    /// [`Self::number`], for an operator that computes on it as a DOUBLE.
    fn double(&mut self, expr: &mut Expr) {
        self.number_as(expr, "e0");
    }

    fn number_as(&mut self, expr: &mut Expr, exponent: &str) {
        let Some(hex) = marked(expr) else {
            return;
        };
        // Left for `as_strings` to refuse.
        if !hex.len().is_multiple_of(2) {
            return;
        }
        match predicate::hex_literal_number(hex) {
            Ok(Some(n)) => *expr = Expr::Value(SqlValue::Number(format!("{n}{exponent}"), false)),
            Ok(None) => {}
            Err(error) => self.failed = Some(error),
        }
    }

    /// `a` and `b` as they are compared: a literal is a number against one.
    fn compared(&mut self, a: &mut Expr, b: &mut Expr) {
        match (a, b) {
            (Expr::Tuple(a), Expr::Tuple(b)) if a.len() == b.len() => {
                for (a, b) in a.iter_mut().zip(b) {
                    self.compared(a, b);
                }
            }
            (a, b) => match (marked(a).is_some(), marked(b).is_some()) {
                (true, false) if self.is_number(b) => self.number(a),
                (false, true) if self.is_number(a) => self.number(b),
                _ => {}
            },
        }
    }

    /// The literals `expr` reads as numbers.
    fn convert(&mut self, expr: &mut Expr) {
        use BinaryOperator as B;
        match expr {
            Expr::BinaryOp { left, op, right } => match op {
                B::Eq | B::NotEq | B::Lt | B::LtEq | B::Gt | B::GtEq | B::Spaceship => {
                    self.compared(left, right)
                }
                B::Plus | B::Minus
                    if matches!(**left, Expr::Interval(_))
                        || matches!(**right, Expr::Interval(_)) => {}
                // Beside a binary string it is one.
                B::BitwiseAnd | B::BitwiseOr | B::BitwiseXor
                    if self.is_bytes(left) || self.is_bytes(right) => {}
                B::Plus
                | B::Minus
                | B::Multiply
                | B::Divide
                | B::Modulo
                | B::MyIntegerDivide
                | B::BitwiseAnd
                | B::BitwiseOr
                | B::BitwiseXor
                | B::PGBitwiseShiftLeft
                | B::PGBitwiseShiftRight
                | B::And
                | B::Or
                | B::Xor => {
                    self.number(left);
                    self.number(right);
                }
                _ => {}
            },
            Expr::UnaryOp { op, expr } => match op {
                UnaryOperator::Minus => self.double(expr),
                UnaryOperator::Plus => {}
                _ => self.number(expr),
            },
            Expr::IsTrue(e) | Expr::IsNotTrue(e) | Expr::IsFalse(e) | Expr::IsNotFalse(e) => {
                self.number(e)
            }
            Expr::InList { expr, list, .. } => {
                for item in list {
                    self.compared(expr, item);
                }
            }
            Expr::Between {
                expr, low, high, ..
            } => {
                self.compared(expr, low);
                self.compared(expr, high);
            }
            Expr::Case {
                operand,
                conditions,
                ..
            } => {
                for condition in conditions {
                    match operand {
                        Some(operand) => self.compared(operand, condition),
                        None => self.number(condition),
                    }
                }
            }
            Expr::Cast {
                expr, data_type, ..
            }
            | Expr::Convert {
                expr,
                data_type: Some(data_type),
                ..
            } => {
                if hybrid::cast_type(data_type).is_some_and(|ty| is_numeric(&ty)) {
                    self.number(expr);
                }
            }
            Expr::Ceil { expr, .. } | Expr::Floor { expr, .. } => self.double(expr),
            Expr::Substring {
                substring_from,
                substring_for,
                ..
            } => {
                for position in [substring_from, substring_for].into_iter().flatten() {
                    self.number(position);
                }
            }
            Expr::Function(function) => self.function(function),
            _ => {}
        }
    }

    /// The arguments a function reads as numbers.
    fn function(&mut self, function: &mut Function) {
        let [name] = function.name.0.as_slice() else {
            return;
        };
        let name = name.value.to_ascii_lowercase();
        let FunctionArguments::List(list) = &mut function.args else {
            return;
        };
        let mut args: Vec<&mut Expr> = list
            .args
            .iter_mut()
            .filter_map(|arg| match arg {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                _ => None,
            })
            .collect();
        // Which of them: from one position on, up to another.
        let numbers = match name.as_str() {
            "nullif" => {
                let [first, second] = args.as_mut_slice() else {
                    return;
                };
                if marked(second).is_some() && self.is_number(first) {
                    self.number(second);
                } else if marked(first).is_some() && self.is_number(second) {
                    // Compared as a number, but the bytes when it is not the
                    // same one.
                    let bytes = first.clone();
                    self.number(first);
                    let equal = Expr::BinaryOp {
                        left: Box::new(Expr::Nested(Box::new(std::mem::replace(
                            *first,
                            Expr::Value(SqlValue::Null),
                        )))),
                        op: BinaryOperator::Eq,
                        right: Box::new(Expr::Nested(Box::new(std::mem::replace(
                            *second,
                            Expr::Value(SqlValue::Null),
                        )))),
                    };
                    let null = Expr::Value(SqlValue::Null);
                    *function = crate::callform::function("IF", vec![equal, null, bytes]);
                }
                return;
            }
            "field" if args.iter().any(|arg| self.is_number(arg)) => 0..usize::MAX,
            name => match number_arguments(name) {
                Some(numbers) => numbers,
                None => return,
            },
        };
        if matches!(
            name.as_str(),
            "abs" | "round" | "truncate" | "ceil" | "ceiling" | "floor"
        ) {
            if let Some(first) = args.first_mut() {
                self.double(first);
            }
        }
        for arg in args.into_iter().skip(numbers.start).take(numbers.len()) {
            self.number(arg);
        }
    }

    /// The literals `stmt` stores in the numeric columns of its table, whose
    /// columns are `schema`.
    fn assigned(&mut self, stmt: &mut Statement, schema: &Schema) {
        let numeric = |target: &AssignmentTarget| match target {
            AssignmentTarget::ColumnName(name) => {
                predicate::column_of(&Expr::CompoundIdentifier(name.0.clone()), schema)
                    .is_some_and(|c| is_numeric(&c.ty))
            }
            AssignmentTarget::Tuple(_) => false,
        };
        match stmt {
            Statement::Update { assignments, .. } => {
                for assignment in assignments {
                    if numeric(&assignment.target) {
                        self.number(&mut assignment.value);
                    }
                }
            }
            Statement::Insert(insert) => {
                self.inserted(insert, schema);
                if let Some(OnInsert::DuplicateKeyUpdate(assignments)) = &mut insert.on {
                    for assignment in assignments {
                        if numeric(&assignment.target) {
                            self.number(&mut assignment.value);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// The `DEFAULT`s of the numeric columns `stmt` defines.
    fn defaults(&mut self, stmt: &mut Statement) {
        use sqlparser::ast::AlterTableOperation as Alter;
        let mut defaults = |data_type: &DataType, options: Vec<&mut ColumnOption>| {
            if !crate::exec::map_type(data_type).is_ok_and(|ty| is_numeric(&ty)) {
                return;
            }
            for option in options {
                if let ColumnOption::Default(value) = option {
                    self.number(value);
                }
            }
        };
        fn options(column: &mut ColumnDef) -> Vec<&mut ColumnOption> {
            column.options.iter_mut().map(|o| &mut o.option).collect()
        }
        match stmt {
            Statement::CreateTable(create) => {
                for column in &mut create.columns {
                    defaults(&column.data_type.clone(), options(column));
                }
            }
            Statement::AlterTable { operations, .. } => {
                for operation in operations {
                    match operation {
                        Alter::AddColumn { column_def, .. } => {
                            defaults(&column_def.data_type.clone(), options(column_def))
                        }
                        Alter::ModifyColumn {
                            data_type, options, ..
                        }
                        | Alter::ChangeColumn {
                            data_type, options, ..
                        } => defaults(data_type, options.iter_mut().collect()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn inserted(&mut self, insert: &mut Insert, schema: &Schema) {
        let targets: Vec<bool> = if insert.columns.is_empty() {
            schema.columns.iter().map(|c| is_numeric(&c.ty)).collect()
        } else {
            insert
                .columns
                .iter()
                .map(|name| {
                    predicate::column_of(&Expr::Identifier(name.clone()), schema)
                        .is_some_and(|c| is_numeric(&c.ty))
                })
                .collect()
        };
        if let Some(source) = &mut insert.source {
            self.stored(&mut source.body, &targets);
        }
    }

    /// The literals the rows of `body` have for the numeric columns
    /// (`targets`).
    fn stored(&mut self, body: &mut SetExpr, targets: &[bool]) {
        match body {
            SetExpr::Values(values) => {
                for row in &mut values.rows {
                    for (value, _) in row.iter_mut().zip(targets).filter(|(_, numeric)| **numeric) {
                        self.number(value);
                    }
                }
            }
            SetExpr::Select(select) => {
                for (item, _) in select
                    .projection
                    .iter_mut()
                    .zip(targets)
                    .filter(|(_, numeric)| **numeric)
                {
                    if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } =
                        item
                    {
                        self.number(e);
                    }
                }
            }
            SetExpr::SetOperation { left, right, .. } => {
                self.stored(left, targets);
                self.stored(right, targets);
            }
            _ => {}
        }
    }
}

fn is_numeric(ty: &ColumnType) -> bool {
    matches!(
        ty,
        ColumnType::Int
            | ColumnType::UInt
            | ColumnType::Bool
            | ColumnType::Float
            | ColumnType::Decimal(..)
    )
}

/// The arguments the function `name` reads as numbers: from one position on, up
/// to another. `ABS()` and those that round read their first as a DOUBLE.
pub(crate) fn number_arguments(name: &str) -> Option<std::ops::Range<usize>> {
    Some(match name {
        "abs" | "round" | "truncate" | "ceil" | "ceiling" | "floor" => 1..2,
        "mod" | "pow" | "power" | "sqrt" | "exp" | "ln" | "log" | "log2" | "log10" | "sin"
        | "cos" | "tan" | "cot" | "asin" | "acos" | "atan" | "atan2" | "degrees" | "radians"
        | "sign" | "sum" | "avg" | "bin" | "oct" | "char" | "interval" | "maketime"
        | "makedate" | "space" | "bit_count" | "sleep" | "from_days" | "sec_to_time"
        | "inet_ntoa" | "conv" | "period_add" | "period_diff" | "random_bytes" | "format_bytes"
        | "format_pico_time" => 0..usize::MAX,
        "if" | "elt" | "format" | "make_set" | "export_set" | "benchmark" | "from_unixtime" => 0..1,
        "left" | "right" | "repeat" | "substring" | "substr" | "mid" | "sha2" | "uuid_to_bin"
        | "bin_to_uuid" => 1..usize::MAX,
        "lpad" | "rpad" => 1..2,
        "insert" => 1..3,
        "locate" | "substring_index" => 2..3,
        "regexp_instr" | "regexp_substr" => 2..usize::MAX,
        "regexp_replace" => 3..usize::MAX,
        _ => return None,
    })
}

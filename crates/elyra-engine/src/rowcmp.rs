//! Comparisons of rows: `(a, b) = (1, 2)`, `(a, b) > (?, ?)`, `ROW(a, b) IN
//! (...)`, `(a, b) = (SELECT x, y ...)`.
//!
//! The parser reads a row as a tuple, which is no value: the evaluator, the
//! index planner and every walk over a statement's expressions know values.
//! So a comparison of rows is rewritten, once, right after the parse, to the
//! comparisons of its columns that MySQL defines it by ([`lower`]):
//!
//! * `(a, b) = (c, d)` is `a = c AND b = d`, `<=>` likewise, and `<>` is `a <>
//!   c OR b <> d`, which is also what `NOT (a, b) = (c, d)` is under MySQL's
//!   three-valued logic. MySQL's `SHOW CREATE VIEW` prints the first so too.
//!   An index is chosen for the columns as for any such condition.
//! * `(a, b) < (c, d)` and the other orders compare the columns left to right
//!   and stop at the first that differ; a NULL met before that makes the
//!   comparison NULL. It becomes `ORDER(a, b, c, d) < 0`, where `ORDER` is a
//!   function of this module which no statement can call: -1, 0, 1 or
//!   NULL ([`crate::predicate`] computes it). As `a < c OR (a = c AND b < d)`
//!   it would read an operand twice, and warn of it twice.
//! * A row against a subquery is a function of this module too, until the
//!   subquery's row is read ([`with_row`]): the subquery runs once.
//! * `= ANY` and `= SOME` are `IN`, `<> ALL` is `NOT IN`; a row takes no
//!   other quantified comparison. Of a value, the others (`x > ANY (SELECT
//!   ...)`, `x = ALL (...)`) are a function of this module, whose arguments
//!   are `x` and the subquery, and then the subquery's values
//!   ([`quantified`]).
//! * `(SELECT a, b ...) IN (...)` is one too, until that row is read
//!   ([`is_row_membership`]).
//!
//! A row of rows is the row of all their columns, once both sides are seen
//! to have the same shape.
//!
//! What is left is a row where a value belongs, a value where a row does, or
//! rows of different widths: MySQL's 1241, `Operand should contain N
//! column(s)`, reported before the statement runs. A subquery whose select
//! list has a `*` is checked when it is run.

use std::ops::ControlFlow;

use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Ident, ObjectName, Query, SelectItem, SetExpr, Statement, UnaryOperator,
    VisitMut, VisitorMut,
};

use elyra_core::{Error, Result};

/// The start of the names of this module's functions. A NUL, which a client
/// can write only between backticks: [`lower`] refuses it there.
const MARK: &str = "\u{0}row";

/// Whether `expr`, of one node only, is something [`lower`] looks at.
pub(crate) fn concerns(expr: &Expr) -> bool {
    match expr {
        Expr::Tuple(_)
        | Expr::Subquery(_)
        | Expr::InSubquery { .. }
        | Expr::AnyOp { .. }
        | Expr::AllOp { .. } => true,
        Expr::Function(f) => is_row_constructor(f) || is_internal(f),
        _ => false,
    }
}

/// Whether a select-list item with `expr` in it is named by its text before
/// [`lower`] rewrites it: `(a, b) = (1, 1)` keeps that name.
pub(crate) fn renames(expr: &Expr) -> bool {
    match expr {
        Expr::Tuple(_) => true,
        Expr::Function(f) => is_row_constructor(f),
        Expr::AnyOp { right, .. } | Expr::AllOp { right, .. } => subquery(right).is_some(),
        Expr::InSubquery { expr, .. } => subquery_row(expr),
        Expr::InList { expr, list, .. } => subquery_row(expr) || only_subquery(list).is_some(),
        Expr::BinaryOp { left, op, right } => {
            is_comparison(op) && compares_rows(row_width(left), row_width(right))
        }
        _ => false,
    }
}

/// `ROW(a, b)`: the row `(a, b)`.
fn is_row_constructor(f: &Function) -> bool {
    matches!(f.name.0.as_slice(), [name]
        if name.quote_style.is_none() && name.value.eq_ignore_ascii_case("row"))
        && f.over.is_none()
        && arguments(f).is_some_and(|args| args.len() > 1)
}

/// The arguments of `f`, when all are plain expressions.
fn arguments(f: &Function) -> Option<Vec<&Expr>> {
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    if list.duplicate_treatment.is_some() || !list.clauses.is_empty() {
        return None;
    }
    list.args
        .iter()
        .map(|arg| match arg {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
            _ => None,
        })
        .collect()
}

fn unnested(expr: &Expr) -> &Expr {
    let mut expr = expr;
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

/// The columns of `expr` where it is a row written out.
fn row(expr: &Expr) -> Option<Vec<&Expr>> {
    match unnested(expr) {
        Expr::Tuple(items) if items.len() > 1 => Some(items.iter().collect()),
        Expr::Function(f) if is_row_constructor(f) => arguments(f),
        _ => None,
    }
}

/// How many columns a query returns, where its text says: not for a `*`.
fn query_width(query: &Query) -> Option<usize> {
    let mut body = query.body.as_ref();
    loop {
        match body {
            SetExpr::Select(select) => {
                let written = select.projection.iter().all(|item| {
                    matches!(
                        item,
                        SelectItem::UnnamedExpr(_) | SelectItem::ExprWithAlias { .. }
                    )
                });
                return written.then_some(select.projection.len());
            }
            SetExpr::SetOperation { left, .. } => body = left,
            SetExpr::Query(query) => body = &query.body,
            SetExpr::Values(values) => return values.rows.first().map(Vec::len),
            _ => return None,
        }
    }
}

/// The subquery `expr` is, as a comparison's operand.
fn subquery(expr: &Expr) -> Option<&Query> {
    match unnested(expr) {
        Expr::Subquery(query) => Some(query),
        _ => None,
    }
}

/// How many columns `expr` has: 0 for a subquery whose text does not say.
fn row_width(expr: &Expr) -> usize {
    match (row(expr), subquery(expr)) {
        (Some(columns), _) => columns.len(),
        (None, Some(query)) => query_width(query).unwrap_or(0),
        (None, None) => 1,
    }
}

/// Whether a comparison of operands of `left` and `right` columns (see
/// [`row_width`]) is one of rows. Two subqueries of a `*` are taken for rows,
/// which can be of one column.
fn compares_rows(left: usize, right: usize) -> bool {
    left > 1 || right > 1 || (left, right) == (0, 0)
}

fn is_comparison(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq
            | BinaryOperator::Spaceship
    )
}

/// Put the columns of `left` and `right`, two rows of one shape, in `lefts`
/// and `rights`, those of a row in a row among them. 1241 for a row of
/// another width.
fn flatten(left: &Expr, right: &Expr, lefts: &mut Vec<Expr>, rights: &mut Vec<Expr>) -> Result<()> {
    match (row(left), row(right)) {
        (Some(l), Some(r)) if l.len() == r.len() => {
            for (l, r) in l.into_iter().zip(r) {
                flatten(l, r, lefts, rights)?;
            }
        }
        (Some(l), _) => return Err(Error::OperandColumns(l.len())),
        (None, Some(_)) => return Err(Error::OperandColumns(1)),
        (None, None) => {
            lefts.push(left.clone());
            rights.push(right.clone());
        }
    }
    Ok(())
}

/// `expr` as an operand of a comparison: in parentheses where it could be
/// read otherwise, were it written out.
fn operand(expr: Expr) -> Expr {
    match expr {
        Expr::Identifier(_)
        | Expr::CompoundIdentifier(_)
        | Expr::Value(_)
        | Expr::Function(_)
        | Expr::Nested(_)
        | Expr::Cast { .. }
        | Expr::Subquery(_) => expr,
        other => Expr::Nested(Box::new(other)),
    }
}

/// The terms joined by `op`, as a balanced tree: a row of a thousand columns
/// is ten levels deep, not a thousand.
fn joined(mut terms: Vec<Expr>, op: &BinaryOperator) -> Expr {
    while terms.len() > 1 {
        let mut next = Vec::with_capacity(terms.len().div_ceil(2));
        let mut pairs = terms.into_iter();
        while let Some(left) = pairs.next() {
            next.push(match pairs.next() {
                Some(right) => Expr::BinaryOp {
                    left: Box::new(left),
                    op: op.clone(),
                    right: Box::new(right),
                },
                None => left,
            });
        }
        terms = next;
    }
    terms
        .pop()
        .unwrap_or(Expr::Value(sqlparser::ast::Value::Null))
}

fn call(name: String, args: Vec<Expr>) -> Expr {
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

/// `lefts op rights`, column by column (see the module documentation).
fn compare(op: &BinaryOperator, lefts: Vec<Expr>, rights: Vec<Expr>) -> Expr {
    let ordered = matches!(
        op,
        BinaryOperator::Lt | BinaryOperator::LtEq | BinaryOperator::Gt | BinaryOperator::GtEq
    );
    let compared = if ordered {
        let args = lefts.into_iter().chain(rights).collect();
        Expr::BinaryOp {
            left: Box::new(call(MARK.to_string(), args)),
            op: op.clone(),
            right: Box::new(Expr::Value(sqlparser::ast::Value::Number(
                "0".into(),
                false,
            ))),
        }
    } else {
        let terms = lefts
            .into_iter()
            .zip(rights)
            .map(|(l, r)| Expr::BinaryOp {
                left: Box::new(operand(l)),
                op: op.clone(),
                right: Box::new(operand(r)),
            })
            .collect();
        let connective = match op {
            BinaryOperator::NotEq => BinaryOperator::Or,
            _ => BinaryOperator::And,
        };
        joined(terms, &connective)
    };
    Expr::Nested(Box::new(compared))
}

/// Whether `f` orders two rows: its arguments are the columns of the one,
/// then of the other.
pub(crate) fn is_order(f: &Function) -> bool {
    matches!(f.name.0.as_slice(), [name] if name.value == MARK)
}

/// Whether `f` is a function of this module.
pub(crate) fn is_internal(f: &Function) -> bool {
    matches!(f.name.0.as_slice(), [name] if name.value.starts_with(MARK))
}

/// The operators a comparison with a subquery's row can have, by their place
/// in the function's name.
const OPERATORS: [BinaryOperator; 7] = [
    BinaryOperator::Eq,
    BinaryOperator::NotEq,
    BinaryOperator::Spaceship,
    BinaryOperator::Lt,
    BinaryOperator::LtEq,
    BinaryOperator::Gt,
    BinaryOperator::GtEq,
];

/// The comparison `left op right`, a side of which is a subquery's row, as a
/// function: its arguments are the columns of both sides, a subquery being
/// one, and its name says where the first side ends.
fn against_subquery(op: &BinaryOperator, left: Vec<Expr>, right: Vec<Expr>) -> Expr {
    let at = OPERATORS.iter().position(|o| o == op).unwrap_or(0);
    let name = format!("{MARK}:{at}:{}", left.len());
    call(name, left.into_iter().chain(right).collect())
}

/// The operator of a comparison with a subquery's row, and how many of its
/// arguments are the left side.
pub(crate) fn subquery_comparison(f: &Function) -> Option<(BinaryOperator, usize)> {
    let [name] = f.name.0.as_slice() else {
        return None;
    };
    let (op, left) = name
        .value
        .strip_prefix(MARK)?
        .strip_prefix(':')?
        .split_once(':')?;
    let op = OPERATORS.get(op.parse::<usize>().ok()?)?.clone();
    Some((op, left.parse().ok()?))
}

/// How the name of a comparison with `ANY` or `ALL` goes on after [`MARK`],
/// before the operator's place in [`OPERATORS`].
const ANY: &str = "?any:";
const ALL: &str = "?all:";
/// How that of `(SELECT a, b ...) IN (...)` does.
const IN: &str = "@in";

/// `left op ANY (query)`, or `ALL`, as a function (see the module
/// documentation).
fn quantify(op: &BinaryOperator, all: bool, left: Expr, query: Expr) -> Expr {
    let at = OPERATORS.iter().position(|o| o == op).unwrap_or(0);
    let quantifier = if all { ALL } else { ANY };
    call(format!("{MARK}{quantifier}{at}"), vec![left, query])
}

/// The operator of a comparison with `ANY` or `ALL`, and whether it is `ALL`.
/// The function's first argument is compared with each of the others: the
/// subquery's values, or the subquery itself until it is read.
pub(crate) fn quantified(f: &Function) -> Option<(BinaryOperator, bool)> {
    let [name] = f.name.0.as_slice() else {
        return None;
    };
    let rest = name.value.strip_prefix(MARK)?;
    let (at, all) = match (rest.strip_prefix(ANY), rest.strip_prefix(ALL)) {
        (Some(at), _) => (at, false),
        (None, Some(at)) => (at, true),
        (None, None) => return None,
    };
    let op = OPERATORS.get(at.parse::<usize>().ok()?)?.clone();
    Some((op, all))
}

/// Whether `f` is `(SELECT a, b ...) IN (...)`: its arguments are that
/// subquery, and the subquery or the rows it is looked for in.
pub(crate) fn is_row_membership(f: &Function) -> bool {
    matches!(f.name.0.as_slice(), [name] if name.value.strip_prefix(MARK) == Some(IN))
}

/// Whether `f` is a comparison that reads subqueries as other than values: as
/// a row, or as many values. They are not to be read apart from it.
pub(crate) fn reads_subqueries(f: &Function) -> bool {
    subquery_comparison(f).is_some() || quantified(f).is_some() || is_row_membership(f)
}

/// The comparison of a subquery's row (see [`against_subquery`]) once the
/// rows of both sides are known. 1241 where they differ in width.
pub(crate) fn with_row(op: &BinaryOperator, left: Vec<Expr>, right: Vec<Expr>) -> Result<Expr> {
    if left.len() != right.len() {
        return Err(Error::OperandColumns(left.len()));
    }
    Ok(compare(op, left, right))
}

/// Rewrite the comparisons of rows in `statements` (see the module
/// documentation), and report MySQL's 1241 where a row is what a value
/// should be. A statement that stores the text of its expressions (`CREATE
/// VIEW`) is checked, and keeps them as they are written.
pub(crate) fn lower(statements: &mut [Statement]) -> Result<()> {
    for statement in statements {
        let called = sqlparser::ast::visit_expressions(statement, |expr| match expr {
            Expr::Function(f) if is_internal(f) => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        });
        if called.is_break() {
            return Err(Error::Unsupported("unknown function".into()));
        }
        match statement {
            // The query of a `CREATE TABLE ... SELECT` runs now.
            Statement::CreateTable(table) => {
                let query = table.query.take();
                let checked = lower_in(&mut table.clone());
                table.query = query;
                checked?;
                if let Some(query) = &mut table.query {
                    lower_in(query)?;
                }
            }
            Statement::CreateView { .. }
            | Statement::AlterTable { .. }
            | Statement::CreateTrigger { .. }
            | Statement::CreateProcedure { .. }
            | Statement::CreateFunction { .. } => lower_in(&mut statement.clone())?,
            _ => lower_in(statement)?,
        }
    }
    Ok(())
}

/// [`lower`] on `node`, whatever it is.
pub(crate) fn lower_in<T: VisitMut>(node: &mut T) -> Result<()> {
    let mut lowering = Lower {
        around: Vec::new(),
        terms: 0,
        error: None,
    };
    let _ = node.visit(&mut lowering);
    match lowering.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// `left = ANY (SELECT ...)` as `left IN (SELECT ...)`, and `<> ALL` as `NOT
/// IN`, which they are by definition: the subquery is run once, as an `IN`'s
/// is. `None` for the other quantified comparisons.
fn as_in_subquery(expr: &Expr) -> Option<Expr> {
    let (left, right, negated) = match expr {
        Expr::AnyOp {
            left,
            compare_op: BinaryOperator::Eq,
            right,
            ..
        } => (left, right, false),
        Expr::AllOp {
            left,
            compare_op: BinaryOperator::NotEq,
            right,
        } => (left, right, true),
        _ => return None,
    };
    Some(Expr::InSubquery {
        expr: left.clone(),
        subquery: Box::new(subquery(right)?.clone()),
        negated,
    })
}

/// `left IN (...)` of a subquery's row `left`, as a function (see the module
/// documentation).
fn row_membership(left: &Expr, candidates: Vec<Expr>, negated: bool) -> Expr {
    let args = std::iter::once(unnested(left).clone())
        .chain(candidates)
        .collect();
    let found = call(format!("{MARK}{IN}"), args);
    match negated {
        true => Expr::Nested(Box::new(Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr: Box::new(found),
        })),
        false => found,
    }
}

/// The subquery that is all of an `IN`'s list.
fn only_subquery(list: &[Expr]) -> Option<&Query> {
    match list {
        [item] => subquery(item),
        _ => None,
    }
}

/// Whether `expr` is a subquery that is, or by its text may be, a row.
fn subquery_row(expr: &Expr) -> bool {
    subquery(expr).is_some_and(|query| query_width(query) != Some(1))
}

/// Below this many columns in all, a statement's comparisons of rows are not
/// held against the stack: the reserve for the statement's own depth has room.
const MANY_TERMS: usize = 16;

/// What an expression is an operand of, as far as rows go.
#[derive(Clone, Copy, PartialEq)]
enum Around {
    /// Rows are at home here, and have been checked.
    Rows,
    /// A comparison of rows with a subquery, whose subqueries are rows.
    Subqueries,
    /// Anything else: a row here is 1241.
    Values,
}

struct Lower {
    around: Vec<Around>,
    /// How many comparisons of columns rows have become. The executor can
    /// put `AND`'s terms together as a chain as deep as they are many, which
    /// the statement's text, checked for depth, does not show.
    terms: usize,
    /// Kept here rather than returned through the walk's frames.
    error: Option<Error>,
}

impl Lower {
    /// Rewrite `expr`, the comparison of rows itself, and say what its
    /// operands are. They are walked after it, as they then are.
    fn enter(&mut self, node: &mut Expr) -> Result<Around> {
        let around = self.around.last().copied().unwrap_or(Around::Values);
        match node {
            Expr::Nested(_) => return Ok(around),
            Expr::Tuple(items) if around != Around::Rows && items.len() > 1 => {
                return Err(Error::OperandColumns(1));
            }
            Expr::Function(f) if is_row_constructor(f) && around != Around::Rows => {
                return Err(Error::OperandColumns(1));
            }
            // As this module writes them: `NOT` stands before one.
            Expr::Function(f) if is_row_membership(f) => return Ok(Around::Rows),
            Expr::Subquery(query) if around == Around::Values => {
                if query_width(query).is_some_and(|width| width != 1) {
                    return Err(Error::OperandColumns(1));
                }
            }
            Expr::BinaryOp { left, op, right } if is_comparison(op) => {
                let (l, r) = (row_width(left), row_width(right));
                if !compares_rows(l, r) {
                    return Ok(Around::Values);
                }
                if l > 0 && r > 0 && l != r {
                    return Err(Error::OperandColumns(l));
                }
                if subquery(left).is_none() && subquery(right).is_none() {
                    let (mut lefts, mut rights) = (Vec::new(), Vec::new());
                    flatten(left, right, &mut lefts, &mut rights)?;
                    self.terms += lefts.len();
                    if self.terms > MANY_TERMS && self.terms > crate::expression_depth_limit() / 4 {
                        return Err(Error::Unsupported(format!(
                            "comparisons of rows with {} columns in all",
                            self.terms
                        )));
                    }
                    let compared = compare(op, lefts, rights);
                    *node = compared;
                    return Ok(Around::Values);
                }
                let side = |side: &Expr| match row(side) {
                    // A row in the row has no column of the subquery's to
                    // be compared with.
                    Some(columns) => match columns.iter().find(|c| row_width(c) > 1) {
                        Some(inner) => Err(Error::OperandColumns(row_width(inner))),
                        None => Ok(columns.into_iter().cloned().collect()),
                    },
                    None => Ok(vec![unnested(side).clone()]),
                };
                let compared = against_subquery(op, side(left)?, side(right)?);
                *node = compared;
                return Ok(Around::Subqueries);
            }
            Expr::InList {
                expr,
                list,
                negated,
            } => {
                // `x IN ((SELECT ...))` is `x IN (SELECT ...)`.
                if let Some(query) = only_subquery(list) {
                    let membership = Expr::InSubquery {
                        expr: expr.clone(),
                        subquery: Box::new(query.clone()),
                        negated: *negated,
                    };
                    *node = membership;
                    return self.enter(node);
                }
                let width = row_width(expr);
                if subquery_row(expr) {
                    for item in list.iter() {
                        let inner = row(item).and_then(|columns| {
                            columns.iter().map(|c| row_width(c)).find(|w| *w > 1)
                        });
                        if let Some(inner) = inner {
                            return Err(Error::OperandColumns(inner));
                        }
                        let item = row_width(item);
                        if width > 0 && item > 0 && item != width {
                            return Err(Error::OperandColumns(width));
                        }
                    }
                    let rows = list
                        .iter()
                        .map(|item| match row(item) {
                            Some(columns) => Expr::Tuple(columns.into_iter().cloned().collect()),
                            None => unnested(item).clone(),
                        })
                        .collect();
                    let found = row_membership(expr, rows, *negated);
                    *node = found;
                    return Ok(Around::Rows);
                }
                if width <= 1 {
                    return match list.iter().any(|item| row(item).is_some()) {
                        true => Err(Error::OperandColumns(1)),
                        false => Ok(Around::Values),
                    };
                }
                // `(a, b) IN ((SELECT x, y ...), (1, 2))`: a comparison each.
                if list.iter().any(|item| subquery(item).is_some()) {
                    let any = list.iter().map(|item| Expr::BinaryOp {
                        left: expr.clone(),
                        op: BinaryOperator::Eq,
                        right: Box::new(item.clone()),
                    });
                    let any = Expr::Nested(Box::new(joined(any.collect(), &BinaryOperator::Or)));
                    *node = match negated {
                        true => Expr::Nested(Box::new(Expr::UnaryOp {
                            op: UnaryOperator::Not,
                            expr: Box::new(any),
                        })),
                        false => any,
                    };
                    return Ok(Around::Values);
                }
                let mut flat = Vec::new();
                for item in list.iter_mut() {
                    let (mut lefts, mut rights) = (Vec::new(), Vec::new());
                    flatten(expr, item, &mut lefts, &mut rights)?;
                    flat = lefts;
                    *item = Expr::Tuple(rights);
                }
                if !flat.is_empty() {
                    **expr = Expr::Tuple(flat);
                }
                return Ok(Around::Rows);
            }
            Expr::InSubquery {
                expr,
                subquery,
                negated,
            } => {
                if subquery_row(expr) {
                    let width = row_width(expr);
                    if width > 0 && query_width(subquery).is_some_and(|w| w != width) {
                        return Err(Error::OperandColumns(width));
                    }
                    let candidates = vec![Expr::Subquery(subquery.clone())];
                    let found = row_membership(expr, candidates, *negated);
                    *node = found;
                    return Ok(Around::Rows);
                }
                let width = row(expr).map_or(1, |columns| columns.len());
                if query_width(subquery).is_some_and(|w| w != width) {
                    return Err(Error::OperandColumns(width));
                }
                if let Some(columns) = row(expr) {
                    if let Some(inner) = columns.iter().find(|c| row_width(c) > 1) {
                        return Err(Error::OperandColumns(row_width(inner)));
                    }
                    **expr = Expr::Tuple(columns.into_iter().cloned().collect());
                    return Ok(Around::Rows);
                }
            }
            Expr::AnyOp { .. } | Expr::AllOp { .. } => return self.enter_quantified(node),
            _ => {}
        }
        Ok(Around::Values)
    }
}

impl Lower {
    /// [`Lower::enter`] for a comparison with `ANY` or `ALL` of a subquery.
    fn enter_quantified(&mut self, expr: &mut Expr) -> Result<Around> {
        if let Some(membership) = as_in_subquery(expr) {
            *expr = membership;
            return self.enter(expr);
        }
        let (left, op, right, all) = match expr {
            Expr::AnyOp {
                left,
                compare_op,
                right,
                ..
            } => (left, compare_op, right, false),
            Expr::AllOp {
                left,
                compare_op,
                right,
            } => (left, compare_op, right, true),
            _ => return Ok(Around::Values),
        };
        let Some(query) = subquery(right) else {
            return Err(Error::Parse(format!("near '{right}'")));
        };
        // The widths are compared first, and then a row is refused.
        let (left_width, right_width) = (row_width(left), query_width(query));
        if left_width > 0 && right_width.is_some_and(|width| width != left_width) {
            return Err(Error::OperandColumns(left_width));
        }
        if left_width > 1 || right_width.is_some_and(|width| width > 1) {
            return Err(Error::OperandColumns(1));
        }
        let compared = quantify(op, all, (**left).clone(), unnested(right).clone());
        *expr = compared;
        Ok(Around::Subqueries)
    }
}

impl VisitorMut for Lower {
    type Break = ();

    fn pre_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
        self.around.push(Around::Values);
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
        self.around.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        match self.enter(expr) {
            Ok(around) => self.around.push(around),
            Err(error) => {
                self.error = Some(error);
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, _: &mut Expr) -> ControlFlow<()> {
        self.around.pop();
        ControlFlow::Continue(())
    }
}

//! What a bare name in `ORDER BY`, `GROUP BY` or `HAVING` refers to when the
//! select list has more than one item by that name, as MySQL decides it.
//!
//! `SELECT 'c', c FROM t ORDER BY c` was refused as ambiguous: the literal is
//! named `c` too. MySQL takes it (`find_item_in_list`), by these rules:
//!
//! * The items are read in order. An item that is not a column -- a literal,
//!   any other expression, aliased or not -- and is named so is the answer at
//!   once, even when a column by the name came before: `SELECT c, 'c' ...
//!   ORDER BY c` sorts by the constant, which leaves the rows as they are.
//! * A column named so (by its alias, or by its own name when it has none) is
//!   the answer unless a second, different column is named so too: then the
//!   name is ambiguous, 1052. The same column twice (`SELECT c, t.c`) is one.
//! * Only when nothing is named so, a column whose own name it is behind an
//!   alias (`SELECT c AS x ... ORDER BY c`) is the answer; two different ones
//!   are ambiguous.
//!
//! `GROUP BY` then prefers the table's column when the answer is not that
//! column, and `HAVING` prefers a column `GROUP BY` names; MySQL warns 1052
//! for both. A `UNION`'s `ORDER BY` reads the result's columns, all of them
//! columns: two by the name are ambiguous.
//!
//! [`resolve`] applies these rules where the select list has more than one
//! item by a name -- where the executor, which reads the select list by
//! output name, found more than one and refused -- and rewrites the reference
//! to the item it means: a position for `ORDER BY`, the table's column for
//! `GROUP BY`, the item's expression for `HAVING`. Every other reference is
//! left as it was. A select list with a `*` is left alone: its names are not
//! known before the tables are read.

use std::ops::ControlFlow;

use sqlparser::ast::{
    Expr, Function, GroupByExpr, Ident, Query, Select, SelectItem, SetExpr, Statement, TableFactor,
    Value as SqlValue, VisitMut, VisitorMut,
};

use elyra_core::{Error, Result};

/// Apply MySQL's select-list lookup to every query of `stmt` (see the module
/// documentation). Fails with 1052 where MySQL does.
pub(crate) fn resolve(stmt: &mut Statement) -> Result<()> {
    // A bulk `INSERT ... VALUES` is not walked row by row for a select list
    // it does not have.
    if let Statement::Insert(insert) = stmt {
        if insert
            .source
            .as_ref()
            .is_some_and(|source| matches!(source.body.as_ref(), SetExpr::Values(_)))
        {
            return Ok(());
        }
    }
    let mut resolver = Resolver(None);
    let _ = stmt.visit(&mut resolver);
    match resolver.0 {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// The walk over a statement's queries. The error is kept here rather than
/// returned through every level of the walk, which keeps its frames small:
/// the walk is as deep as the statement's expressions.
struct Resolver(Option<Error>);

impl VisitorMut for Resolver {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        match resolve_query(query) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                self.0 = Some(error);
                ControlFlow::Break(())
            }
        }
    }
}

/// A select-list item as the lookup sees it.
#[derive(Debug)]
enum Item {
    /// A column reference: the name the item goes by (its alias, or the
    /// column's own name) and the reference's parts.
    Column { name: String, parts: Vec<Ident> },
    /// Anything else, by the name it goes by.
    Other { name: String },
}

impl Item {
    fn name(&self) -> &str {
        match self {
            Item::Column { name, .. } | Item::Other { name } => name,
        }
    }
}

/// The items of `projection`, or `None` when it has a `*`.
fn items(projection: &[SelectItem]) -> Option<Vec<Item>> {
    projection
        .iter()
        .map(|item| match item {
            SelectItem::UnnamedExpr(expr) => Some(match column_parts(expr) {
                Some(parts) => Item::Column {
                    name: parts.last()?.value.clone(),
                    parts,
                },
                None => Item::Other {
                    name: written_name(expr),
                },
            }),
            SelectItem::ExprWithAlias { expr, alias } => Some(match column_parts(expr) {
                Some(parts) => Item::Column {
                    name: alias.value.clone(),
                    parts,
                },
                None => Item::Other {
                    name: alias.value.clone(),
                },
            }),
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => None,
        })
        .collect()
}

/// The parts of a column reference. A double-quoted name is a string to
/// MySQL, not a column.
fn column_parts(expr: &Expr) -> Option<Vec<Ident>> {
    match expr {
        Expr::Identifier(ident) if ident.quote_style != Some('"') => Some(vec![ident.clone()]),
        Expr::CompoundIdentifier(parts) => Some(parts.clone()),
        _ => None,
    }
}

/// The name MySQL gives an unaliased expression: a string literal's value,
/// anything else's text.
fn written_name(expr: &Expr) -> String {
    match expr {
        Expr::Value(
            SqlValue::SingleQuotedString(s)
            | SqlValue::DoubleQuotedString(s)
            | SqlValue::NationalStringLiteral(s),
        )
        | Expr::IntroducedString {
            value: SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s),
            ..
        } => s.clone(),
        Expr::Identifier(ident) => ident.value.clone(),
        other => other.to_string(),
    }
}

fn same_name(a: &str, b: &str) -> bool {
    crate::predicate::identifier_eq(a, b)
}

/// Whether two column references are the same column: the same name, and the
/// same table where both say one.
fn same_column(a: &[Ident], b: &[Ident]) -> bool {
    let (Some((a_name, a_table)), Some((b_name, b_table))) = (a.split_last(), b.split_last())
    else {
        return false;
    };
    same_name(&a_name.value, &b_name.value)
        && match (a_table.last(), b_table.last()) {
            (Some(a), Some(b)) => a.value.eq_ignore_ascii_case(&b.value),
            _ => true,
        }
}

/// What a bare name in the select list is: MySQL's `find_item_in_list`.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// The item at this index.
    Item(usize),
    /// Two different columns go by the name.
    Ambiguous,
    /// Nothing goes by the name.
    Nothing,
}

fn find(items: &[Item], name: &str) -> Found {
    let mut found: Option<usize> = None;
    let mut unaliased: Option<usize> = None;
    let mut unaliased_twice = false;
    for (index, item) in items.iter().enumerate() {
        match item {
            Item::Other { name: item_name } => {
                if same_name(item_name, name) {
                    return Found::Item(index);
                }
            }
            Item::Column {
                name: item_name,
                parts,
            } => {
                if same_name(item_name, name) {
                    if let Some(first) = found {
                        let Item::Column { parts: first, .. } = &items[first] else {
                            unreachable!("only columns are kept as found")
                        };
                        if !same_column(first, parts) {
                            return Found::Ambiguous;
                        }
                        continue;
                    }
                    found = Some(index);
                } else if parts
                    .last()
                    .is_some_and(|last| same_name(&last.value, name))
                {
                    if let Some(first) = unaliased {
                        let Item::Column { parts: first, .. } = &items[first] else {
                            unreachable!("only columns are kept as unaliased")
                        };
                        if same_column(first, parts) {
                            continue;
                        }
                        unaliased_twice = true;
                    }
                    unaliased = Some(index);
                }
            }
        }
    }
    match (found, unaliased) {
        (Some(index), _) => Found::Item(index),
        (None, Some(_)) if unaliased_twice => Found::Ambiguous,
        (None, Some(index)) => Found::Item(index),
        (None, None) => Found::Nothing,
    }
}

/// The name of a bare identifier that can refer to the select list.
fn bare_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Identifier(ident) if ident.quote_style != Some('"') => Some(&ident.value),
        _ => None,
    }
}

/// How many items go by `name`.
fn named(items: &[Item], name: &str) -> usize {
    items
        .iter()
        .filter(|item| same_name(item.name(), name))
        .count()
}

/// Whether the lookup has something to decide for `name`: more than one
/// item goes by it, or (MySQL's 1052) two different columns do behind
/// aliases.
fn contested(items: &[Item], name: &str) -> bool {
    named(items, name) > 1 || (named(items, name) == 0 && find(items, name) == Found::Ambiguous)
}

fn ambiguous(name: &str, clause: &'static str) -> Error {
    Error::AmbiguousColumnIn(name.to_string(), clause)
}

fn position(index: usize) -> Expr {
    Expr::Value(SqlValue::Number((index + 1).to_string(), false))
}

fn resolve_query(query: &mut Query) -> Result<()> {
    match query.body.as_mut() {
        SetExpr::Select(select) => {
            let groups =
                matches!(&select.group_by, GroupByExpr::Expressions(e, _) if !e.is_empty());
            if query.order_by.is_none() && !groups && select.having.is_none() {
                return Ok(());
            }
            let Some(items) = items(&select.projection) else {
                return Ok(());
            };
            let qualifier = single_relation(select);
            if let Some(order_by) = query.order_by.as_mut() {
                for order in &mut order_by.exprs {
                    let Some(name) = bare_name(&order.expr) else {
                        // Inside an expression a name is the table's column
                        // first, as in WHERE; the select list only after.
                        qualify_columns(&mut order.expr, &items, qualifier.as_deref());
                        continue;
                    };
                    if !contested(&items, name) {
                        continue;
                    }
                    match find(&items, name) {
                        Found::Item(index) => order.expr = position(index),
                        Found::Ambiguous => return Err(ambiguous(name, "order clause")),
                        Found::Nothing => {}
                    }
                }
            }
            resolve_group_by(select, &items)?;
            resolve_having(select, &items)?;
        }
        SetExpr::SetOperation { .. } => {
            let Some(order_by) = query.order_by.as_ref() else {
                return Ok(());
            };
            let Some(items) = first_select(&query.body).and_then(|s| items(&s.projection)) else {
                return Ok(());
            };
            // The result's columns are all columns, each its own.
            for order in &order_by.exprs {
                if let Some(name) = bare_name(&order.expr) {
                    if named(&items, name) > 1 {
                        return Err(ambiguous(name, "order clause"));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The leftmost SELECT of a set operation, which names the result's columns.
fn first_select(body: &SetExpr) -> Option<&Select> {
    match body {
        SetExpr::Select(select) => Some(select),
        SetExpr::SetOperation { left, .. } => first_select(left),
        SetExpr::Query(query) => first_select(&query.body),
        _ => None,
    }
}

/// `GROUP BY name`: the table's column when the select list names something
/// else by it, else the item.
fn resolve_group_by(select: &mut Select, items: &[Item]) -> Result<()> {
    let qualifier = single_relation(select);
    let GroupByExpr::Expressions(expressions, _) = &mut select.group_by else {
        return Ok(());
    };
    for expression in expressions {
        let Some(name) = bare_name(expression) else {
            qualify_columns(expression, items, qualifier.as_deref());
            continue;
        };
        if !contested(items, name) {
            continue;
        }
        if find(items, name) == Found::Ambiguous {
            return Err(ambiguous(name, "group statement"));
        }
        if let Some(column) = table_column(items, name, qualifier.as_deref()) {
            *expression = column;
        }
    }
    Ok(())
}

/// The table's column `name` is, when the select list has it, qualified so
/// that the select list's other items by the name do not hide it. Only for a
/// query of one table: in a join, the name may be a column of two tables,
/// and then MySQL takes the select list's item instead -- which tables have
/// it is not known here.
fn table_column(items: &[Item], name: &str, qualifier: Option<&[Ident]>) -> Option<Expr> {
    let qualifier = qualifier?;
    let parts = items.iter().find_map(|item| match item {
        Item::Column { parts, .. }
            if parts
                .last()
                .is_some_and(|last| same_name(&last.value, name)) =>
        {
            Some(parts)
        }
        _ => None,
    })?;
    let qualified = if parts.len() > 1 {
        parts.clone()
    } else {
        qualifier.iter().chain(parts.iter()).cloned().collect()
    };
    Some(Expr::CompoundIdentifier(qualified))
}

/// The names in `expr` (outside aggregates and subqueries) that the select
/// list has more than one item by, made the table's column: inside an
/// expression, `ORDER BY` and `GROUP BY` read a name against the tables
/// first.
fn qualify_columns(expr: &mut Expr, items: &[Item], qualifier: Option<&[Ident]>) {
    replace_names(expr, &mut |name| {
        if contested(items, name) {
            table_column(items, name, qualifier)
        } else {
            None
        }
    });
}

/// The name a lone relation in FROM goes by, for qualifying its columns.
fn single_relation(select: &Select) -> Option<Vec<Ident>> {
    let [from] = select.from.as_slice() else {
        return None;
    };
    if !from.joins.is_empty() {
        return None;
    }
    match &from.relation {
        TableFactor::Table { name, alias, .. } => Some(match alias {
            Some(alias) => vec![alias.name.clone()],
            None => name.0.clone(),
        }),
        TableFactor::Derived {
            alias: Some(alias), ..
        } => Some(vec![alias.name.clone()]),
        _ => None,
    }
}

/// `HAVING ... name ...` outside an aggregate's argument: the item the
/// select list gives by the name. Where `GROUP BY` names a different column
/// by it, MySQL takes that column; that case is left as it was.
fn resolve_having(select: &mut Select, items: &[Item]) -> Result<()> {
    let Some(having) = select.having.as_mut() else {
        return Ok(());
    };
    let group_columns: Vec<Vec<Ident>> = match &select.group_by {
        GroupByExpr::Expressions(expressions, _) => {
            expressions.iter().filter_map(column_parts).collect()
        }
        GroupByExpr::All(_) => Vec::new(),
    };
    let projection = &select.projection;
    let mut failure = None;
    replace_names(having, &mut |name| {
        if failure.is_some() || !contested(items, name) {
            return None;
        }
        let index = match find(items, name) {
            Found::Item(index) => index,
            Found::Ambiguous => {
                failure = Some(ambiguous(name, "having clause"));
                return None;
            }
            Found::Nothing => return None,
        };
        let group_column = group_columns.iter().find(|parts| {
            parts
                .last()
                .is_some_and(|last| same_name(&last.value, name))
        });
        if let Some(group_column) = group_column {
            let same = matches!(&items[index], Item::Column { parts, .. } if same_column(parts, group_column));
            if !same {
                return None;
            }
        }
        match &projection[index] {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                // A column stays the name it is; it is unambiguous once the
                // repeats of it are one.
                column_parts(expr).is_none().then(|| expr.clone())
            }
            _ => None,
        }
    });
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Replace the bare identifiers of `expr` that `with` gives an expression
/// for. The arguments of an aggregate and of a window function, and
/// subqueries, are read against the tables, not the select list: they are
/// left alone. The replacements go in after the walk, so their own names are
/// not looked up again.
fn replace_names(expr: &mut Expr, with: &mut dyn FnMut(&str) -> Option<Expr>) {
    // A name no statement can spell: it holds a NUL.
    const MARK: &str = "\u{0}selectref";
    struct Mark<'a> {
        with: &'a mut dyn FnMut(&str) -> Option<Expr>,
        // Depth inside aggregate calls and subqueries.
        skip: usize,
        replacements: Vec<Expr>,
    }
    impl VisitorMut for Mark<'_> {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if is_aggregate_or_window(expr) || is_subquery(expr) {
                self.skip += 1;
            } else if self.skip == 0 {
                if let Some(replacement) = bare_name(expr).and_then(|name| (self.with)(name)) {
                    let mark = format!("{MARK}{}", self.replacements.len());
                    self.replacements.push(replacement);
                    *expr = Expr::Identifier(Ident::new(mark));
                }
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if is_aggregate_or_window(expr) || is_subquery(expr) {
                self.skip -= 1;
            }
            ControlFlow::Continue(())
        }
    }
    struct Unmark(Vec<Option<Expr>>);
    impl VisitorMut for Unmark {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            let index = match expr {
                Expr::Identifier(ident) => ident
                    .value
                    .strip_prefix(MARK)
                    .and_then(|n| n.parse::<usize>().ok()),
                _ => None,
            };
            if let Some(replacement) = index.and_then(|i| self.0.get_mut(i)?.take()) {
                *expr = match replacement {
                    column @ (Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => column,
                    other => Expr::Nested(Box::new(other)),
                };
            }
            ControlFlow::Continue(())
        }
    }
    let mut mark = Mark {
        with,
        skip: 0,
        replacements: Vec::new(),
    };
    let _ = expr.visit(&mut mark);
    if !mark.replacements.is_empty() {
        let replacements = mark.replacements.into_iter().map(Some).collect();
        let _ = expr.visit(&mut Unmark(replacements));
    }
}

fn is_subquery(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. }
    )
}

fn is_aggregate_or_window(expr: &Expr) -> bool {
    matches!(expr, Expr::Function(Function { over: Some(_), .. }))
        || crate::aggregate::is_aggregate_call(expr)
}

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
//! for both. The table's column is the one column of the FROM by the name;
//! when two relations of a join have one, or none has, `GROUP BY` takes the
//! item. Inside an expression of `GROUP BY` or `ORDER BY` a name is read
//! against the FROM first -- two relations with it are 1052 -- and against
//! the select list only when no relation has it. The FROM's columns come
//! from the catalog before the query runs ([`Sources`]); where they cannot
//! be known, only a column the select list names is taken for the table's. A `UNION`'s `ORDER BY` reads the result's columns, all of them
//! columns: two by the name are ambiguous.
//!
//! [`resolve`] applies these rules where the select list has more than one
//! item by a name -- where the executor, which reads the select list by
//! output name, found more than one and refused -- and rewrites the reference
//! to the item it means: a position for `ORDER BY`, the table's column for
//! `GROUP BY`, the item's expression for `HAVING`.
//!
//! It applies them too where one item goes by a name that the FROM decides
//! (see [`resolve_named`]): where two relations of a join have a column by
//! it, which the executor, reading the tables first, refused (1105) or
//! `ONLY_FULL_GROUP_BY` read as no column (1055), and where one relation's
//! column is taken over the item, which MySQL warns of. MySQL's rules there:
//!
//! * `GROUP BY name` is the item, or 1056 for an aggregate, when the item
//!   goes by the name itself (not when its column has it behind an alias:
//!   that, and no item, is 1052). So it is where the two columns are the one
//!   a `USING` or `NATURAL` join makes of them.
//! * `GROUP BY` or `ORDER BY` with the name inside an expression: an item
//!   that is the same expression, names read as MySQL compares them before
//!   it resolves them (`c + 1` is `t1.c + 1`), is that item; else 1052.
//!   Inside an aggregate the name is always the FROM's: 1052 there too.
//! * `HAVING name` (outside an aggregate) is read against the select list
//!   and the columns `GROUP BY` names, never the FROM: two different columns
//!   in `GROUP BY` by it are 1052, nothing by it is 1054.
//! * A name in parentheses is the name: `GROUP BY (c)` is `GROUP BY c`.
//!
//! Every other reference is left as it was. A select list with a `*` is left
//! alone: its names are not known before the tables are read.
//!
//! Positions too are read here, as MySQL reads them: an unsigned integer
//! literal, in parentheses or not, alone as an item. `GROUP BY 1` was a
//! constant to the executor -- one group; it is now the first item, 1054
//! past the list and 1056 on an aggregate. `ORDER BY 0` or a position past
//! the list is 1054. A window's `PARTITION BY 1` or `ORDER BY 1` is 3592. A
//! parameter in those places is a value, not a position
//! ([`bind_position_parameters`]).

use std::ops::ControlFlow;

use std::collections::HashMap;

use sqlparser::ast::{
    Expr, Function, GroupByExpr, Ident, JoinConstraint, NamedWindowDefinition, NamedWindowExpr,
    OrderBy, OrderByExpr, Query, Select, SelectItem, SetExpr, Statement, TableFactor,
    UnaryOperator, Value as SqlValue, Visit, VisitMut, Visitor, VisitorMut, WindowSpec, WindowType,
};

use crate::windowspec;
use elyra_core::{Error, Result};

/// The FROMs of SELECTs, by [`from_key`], or `None` for one whose columns
/// could not be known before the query runs. A SELECT that is not here is
/// read without them.
pub(crate) type Sources = HashMap<String, Option<Source>>;

/// What a SELECT's FROM is known to have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    /// Each column a bare name can be, by its relation qualifier (none for
    /// the one column a `USING` or `NATURAL` join makes of two) and name.
    pub(crate) columns: Vec<(Vec<String>, String)>,
    /// Whether every relation is a stored table -- no view, CTE or derived
    /// table, which MySQL may merge into the query, a column of one then
    /// reading as the select list's alias over it (see `exec::groups`): where
    /// MySQL is known to take a table's column over an item. Read for
    /// `HAVING` only, and found out only for a SELECT that has one (false
    /// for the others).
    pub(crate) tables: bool,
}

/// The key [`Sources`] knows a SELECT by: its FROM as written.
pub(crate) fn from_key(select: &Select) -> String {
    select
        .from
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether some SELECT of `stmt` needs its FROM's columns: see
/// [`needs_sources`]. The walk is [`resolve`]'s (mutable, though it changes
/// nothing), so it is no deeper on the stack than that one.
pub(crate) fn wants_sources(stmt: &mut Statement) -> bool {
    struct Wants(bool);
    impl VisitorMut for Wants {
        type Break = ();

        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            let needs = match query.body.as_ref() {
                SetExpr::Select(select) => needs_sources(select, query.order_by.as_ref()),
                SetExpr::SetOperation { .. } => {
                    let mut needs = false;
                    for_each_select(&query.body, &mut |select| {
                        needs |= needs_sources(select, None);
                    });
                    needs
                }
                _ => false,
            };
            if needs {
                self.0 = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    if let Statement::Insert(insert) = stmt {
        if insert
            .source
            .as_ref()
            .is_some_and(|source| matches!(source.body.as_ref(), SetExpr::Values(_)))
        {
            return false;
        }
    }
    let mut wants = Wants(false);
    let _ = VisitMut::visit(stmt, &mut wants);
    wants.0
}

fn for_each_select(body: &SetExpr, each: &mut dyn FnMut(&Select)) {
    match body {
        SetExpr::Select(select) => each(select),
        SetExpr::SetOperation { left, right, .. } => {
            for_each_select(left, each);
            for_each_select(right, each);
        }
        _ => {}
    }
}

/// Whether the table's columns decide something in `select`: a name the
/// select list has more than one item by, alone in `GROUP BY`, or inside an
/// expression of `GROUP BY` or `ORDER BY` (`order_by`, the query's when the
/// query is this SELECT). With a join, also any name in `GROUP BY` or
/// `HAVING` and any inside an expression of `ORDER BY`: two relations can
/// have it ([`resolve_named`]). Without one, a `GROUP BY` name an item takes
/// for something else, which the table's column may be taken over.
pub(crate) fn needs_sources(select: &Select, order_by: Option<&OrderBy>) -> bool {
    // A subquery of it whose `HAVING` reads a name of this query's FROM
    // ([`outer_column`]).
    if subquery_having_reads_outer(select, order_by) {
        return true;
    }
    let groups = matches!(&select.group_by, GroupByExpr::Expressions(e, _) if !e.is_empty());
    if !groups && order_by.is_none() && select.having.is_none() {
        return false;
    }
    let Some(items) = items(&select.projection) else {
        // `t.*` and a qualified name in `HAVING` ([`resolve_select`]).
        let mut qualified = false;
        if let (Some(having), Some(_)) = (&select.having, qualified_wildcards(&select.projection)) {
            for_each_column(having, &mut |parts| qualified |= parts.len() > 1);
        }
        return qualified;
    };
    let joined = joins(select);
    let mut needs = false;
    let mut check = |expr: &Expr| {
        let mut expr = expr.clone();
        replace_names(&mut expr, &mut |name| {
            needs |= joined || contested(&items, name);
            None
        });
        needs |= joined && has_aggregated_name(&expr);
    };
    let mut named = false;
    if let GroupByExpr::Expressions(expressions, _) = &select.group_by {
        for expression in expressions {
            match bare_name(unparenthesized(expression)) {
                Some(name) => named |= joined || renamed(&items, name),
                None => check(expression),
            }
        }
    }
    if let Some(order_by) = order_by {
        for order in &order_by.exprs {
            if bare_name(unparenthesized(&order.expr)).is_none() {
                check(&order.expr);
            }
        }
    }
    if let Some(having) = &select.having {
        if joined {
            check(having);
        }
        // A name of `HAVING` the select list does not have, or a qualified
        // one: whether the FROM has the column, which `GROUP BY` or the
        // select list must have then ([`resolve_having`]).
        for_each_column(having, &mut |parts| {
            needs |= match parts {
                [ident] => {
                    ident.quote_style != Some('"') && find(&items, &ident.value) == Found::Nothing
                }
                _ => true,
            };
        });
    }
    needs || named
}

/// Whether a subquery in an expression of `select` (or of its `ORDER BY`)
/// has a `HAVING` with a bare name, outside aggregates, that neither its
/// select list nor its `GROUP BY` has: an outer query's column to MySQL.
fn subquery_having_reads_outer(select: &Select, order_by: Option<&OrderBy>) -> bool {
    struct Find(bool);
    impl Visitor for Find {
        type Break = ();

        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            for_each_select(&query.body, &mut |select| {
                self.0 |= having_reads_unlisted_name(select);
            });
            if self.0 {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut find = Find(false);
    let _ = select.projection.visit(&mut find);
    let _ = select.selection.visit(&mut find);
    let _ = select.having.visit(&mut find);
    let _ = select.group_by.visit(&mut find);
    if let Some(order_by) = order_by {
        let _ = order_by.exprs.visit(&mut find);
    }
    find.0
}

/// Whether `select`'s `HAVING` has a bare name, outside aggregates, that
/// neither its select list nor its `GROUP BY` has.
fn having_reads_unlisted_name(select: &Select) -> bool {
    let (Some(having), Some(items)) = (&select.having, items(&select.projection)) else {
        return false;
    };
    let groups = group_columns(select);
    let mut found = false;
    for_each_column(having, &mut |parts| {
        if let [ident] = parts {
            found |= ident.quote_style != Some('"')
                && find(&items, &ident.value) == Found::Nothing
                && !groups.iter().any(|group| {
                    group
                        .last()
                        .is_some_and(|last| same_name(&last.value, &ident.value))
                });
        }
    });
    found
}

/// Whether the FROM of `select` has more than one relation, which can have
/// a column by the same name.
fn joins(select: &Select) -> bool {
    select.from.len() > 1 || select.from.iter().any(|from| !from.joins.is_empty())
}

/// Whether an item goes by `name` that is not the column `name`: a `GROUP
/// BY` by the name is the table's column when it has one.
fn renamed(items: &[Item], name: &str) -> bool {
    items.iter().any(|item| match item {
        Item::Column { name: by, parts } => {
            same_name(by, name)
                && !parts
                    .last()
                    .is_some_and(|last| same_name(&last.value, name))
        }
        Item::Other { name: by } => same_name(by, name),
    })
}

/// `expr` without the parentheses around it.
fn unparenthesized(expr: &Expr) -> &Expr {
    match expr {
        Expr::Nested(inner) => unparenthesized(inner),
        other => other,
    }
}

/// A column reference in parentheses, as itself: MySQL reads `GROUP BY (c)`
/// and `ORDER BY (c)` as the name.
fn strip_parentheses(expr: &mut Expr) {
    if matches!(expr, Expr::Nested(_)) && column_parts(unparenthesized(expr)).is_some() {
        *expr = unparenthesized(expr).clone();
    }
}

/// Apply MySQL's select-list lookup to every query of `stmt` (see the module
/// documentation), with the FROM columns `sources` knows. Fails with 1052
/// where MySQL does.
pub(crate) fn resolve(stmt: &mut Statement, sources: &Sources) -> Result<()> {
    // A bulk `INSERT ... VALUES` is not walked row by row for a select list
    // it does not have.
    if is_values_insert(stmt) {
        return Ok(());
    }
    let mut resolver = Resolver {
        sources,
        error: None,
        subqueries: 0,
        frames: Vec::new(),
        windows: false,
    };
    let _ = VisitMut::visit(stmt, &mut resolver);
    match resolver.error {
        Some(error) => Err(error),
        None if resolver.windows => refuse_windows(stmt),
        None => Ok(()),
    }
}

/// Whether `stmt` is an `INSERT ... VALUES`, which can be of any size.
pub(crate) fn is_values_insert(stmt: &Statement) -> bool {
    matches!(stmt, Statement::Insert(insert) if insert
        .source
        .as_ref()
        .is_some_and(|source| matches!(source.body.as_ref(), SetExpr::Values(_))))
}

/// The clauses of a statement that is no query take no window function
/// (MySQL 3593): the values and conditions of an `UPDATE` or `DELETE`, a
/// table's defaults, generated columns and checks. A query in it has its own.
fn refuse_windows(stmt: &Statement) -> Result<()> {
    struct Outside {
        queries: usize,
    }
    impl Visitor for Outside {
        type Break = Error;

        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<Error> {
            self.queries += 1;
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<Error> {
            self.queries -= 1;
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Error> {
            match expr {
                Expr::Function(f) if self.queries == 0 && f.over.is_some() => {
                    ControlFlow::Break(windowspec::misplaced(&windowspec::function_name(f)))
                }
                _ => ControlFlow::Continue(()),
            }
        }
    }
    if !matches!(
        stmt,
        Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete(_)
            | Statement::CreateTable(_)
            | Statement::AlterTable { .. }
    ) {
        return Ok(());
    }
    match Visit::visit(stmt, &mut Outside { queries: 0 }) {
        ControlFlow::Break(error) => Err(error),
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// The walk over a statement's queries. The error is kept here rather than
/// returned through every level of the walk, which keeps its frames small:
/// the walk is as deep as the statement's expressions.
struct Resolver<'a> {
    sources: &'a Sources,
    error: Option<Error>,
    /// Depth inside subqueries of expressions, whose queries see the
    /// columns of the queries around them.
    subqueries: usize,
    /// The FROMs of the queries the walk is inside, innermost last, each
    /// with the subquery depth it is at: a query sees those at a smaller
    /// depth (a derived table does not see the query whose FROM it is in).
    frames: Vec<(usize, FromColumns<'a>)>,
    /// Whether the statement has a window function so far.
    windows: bool,
}

impl VisitorMut for Resolver<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        let depth = self.subqueries;
        // The queries around this one whose columns it sees, innermost first.
        let outer = (depth > 0).then(|| {
            self.frames
                .iter()
                .rev()
                .filter(|(at, _)| *at < depth)
                .map(|(_, from)| from.clone())
                .collect::<Vec<_>>()
        });
        if let Err(error) = resolve_query(query, self.sources, outer.as_deref()) {
            self.error = Some(error);
            return ControlFlow::Break(());
        }
        let frame = match query.body.as_ref() {
            SetExpr::Select(select) => FromColumns::new(select, self.sources, None),
            _ => FromColumns::unknown(),
        };
        self.frames.push((depth, frame));
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        self.frames.pop();
        // After the query's expressions, which say whether it has any: a
        // statement without a window is not walked again.
        if let Err(error) = check_windows(query, self.windows) {
            self.error = Some(error);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if is_subquery(expr) {
            self.subqueries += 1;
        }
        self.windows |= windowspec::is_window(expr);
        if let Expr::Function(Function {
            over: Some(WindowType::WindowSpec(spec)),
            ..
        }) = expr
        {
            if let Err(error) = check_window(spec, "<unnamed window>") {
                self.error = Some(error);
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if is_subquery(expr) {
            self.subqueries -= 1;
        }
        ControlFlow::Continue(())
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
    projection.iter().map(item).collect()
}

/// A select-list item, or `None` for a `*`.
fn item(item: &SelectItem) -> Option<Item> {
    match item {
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
    }
}

/// The relations a select list has every column of by `t.*`, and its other
/// items; `None` when it has a `*`, which has every column.
fn qualified_wildcards(projection: &[SelectItem]) -> Option<(Vec<Ident>, Vec<Item>)> {
    let mut tables = Vec::new();
    let mut others = Vec::new();
    for select_item in projection {
        match select_item {
            SelectItem::Wildcard(_) => return None,
            SelectItem::QualifiedWildcard(name, _) => tables.push(name.0.last()?.clone()),
            other => others.push(item(other)?),
        }
    }
    Some((tables, others))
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
pub(crate) fn written_name(expr: &Expr) -> String {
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

fn resolve_query(
    query: &mut Query,
    sources: &Sources,
    outer: Option<&[FromColumns]>,
) -> Result<()> {
    match query.body.as_mut() {
        SetExpr::Select(select) => resolve_select(select, query.order_by.as_mut(), sources, outer)?,
        SetExpr::SetOperation { .. } => {
            // The branches written without parentheses are SELECTs of this
            // query; a parenthesized one is a query of its own, walked on its
            // own.
            let mut failure = None;
            for_each_branch(query.body.as_mut(), &mut |select| {
                if failure.is_none() {
                    failure = resolve_select(select, None, sources, outer).err();
                }
            });
            if let Some(error) = failure {
                return Err(error);
            }
            let Some(order_by) = query.order_by.as_mut() else {
                return Ok(());
            };
            let first = first_select(&query.body);
            let count = first.and_then(|s| known_items(&s.projection));
            order_positions(&mut order_by.exprs, count)?;
            let Some(items) = first.and_then(|s| items(&s.projection)) else {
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

/// The SELECTs a set operation is made of, other than parenthesized ones.
fn for_each_branch(body: &mut SetExpr, with: &mut dyn FnMut(&mut Select)) {
    match body {
        SetExpr::Select(select) => with(select),
        SetExpr::SetOperation { left, right, .. } => {
            for_each_branch(left, with);
            for_each_branch(right, with);
        }
        _ => {}
    }
}

/// One SELECT's positions and names, with the `ORDER BY` of its query when
/// it is the query's only SELECT.
fn resolve_select(
    select: &mut Select,
    order_by: Option<&mut OrderBy>,
    sources: &Sources,
    outer: Option<&[FromColumns]>,
) -> Result<()> {
    check_named_windows(select)?;
    let groups = matches!(&select.group_by, GroupByExpr::Expressions(e, _) if !e.is_empty());
    if order_by.is_none() && !groups && select.having.is_none() {
        return Ok(());
    }
    let count = known_items(&select.projection);
    let mut order_by = order_by;
    if let Some(order_by) = order_by.as_mut() {
        order_positions(&mut order_by.exprs, count)?;
        for order in &mut order_by.exprs {
            strip_parentheses(&mut order.expr);
        }
    }
    if let GroupByExpr::Expressions(expressions, _) = &mut select.group_by {
        expressions.iter_mut().for_each(strip_parentheses);
    }
    let from_position = group_positions(select)?;
    let Some(items) = items(&select.projection) else {
        aliases_over_stars(select, order_by);
        // `t.*` beside the other items: `HAVING` reads the relation's
        // columns, and no other relation's.
        if let (Some(having), Some((wildcards, items))) =
            (&select.having, qualified_wildcards(&select.projection))
        {
            let from = FromColumns::new(select, sources, outer);
            check_qualified_having(having, &items, &wildcards, &group_columns(select), &from)?;
        }
        return Ok(());
    };
    let from = FromColumns::new(select, sources, outer);
    if let Some(order_by) = order_by {
        for order in &mut order_by.exprs {
            let Some(name) = bare_name(&order.expr) else {
                // An expression that is an item's is that item, as MySQL
                // compares them before it reads the names.
                if let Some(index) = same_as_item(&order.expr, &select.projection, &from) {
                    order.expr = position(index);
                    continue;
                }
                // Inside an expression a name is the table's column
                // first, as in WHERE; the select list only after.
                qualify_columns(
                    &mut order.expr,
                    &select.projection,
                    &items,
                    &from,
                    "order clause",
                )?;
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
    resolve_group_by(select, &items, &from, &from_position)?;
    resolve_having(select, &items, &from)?;
    Ok(())
}

/// `ORDER BY name` and `HAVING name` beside a `*`, where an item that is
/// not a column goes by the name (`SELECT t.*, COUNT(*) AS c ... ORDER BY
/// c`): the item, which MySQL takes over the column `c` the `*` has. Put in
/// as its expression, so the column does not make the name ambiguous. Not
/// for a subquery, run once in the select list.
fn aliases_over_stars(select: &mut Select, order_by: Option<&mut OrderBy>) {
    let projection = &select.projection;
    let item = |name: &str| -> Option<Expr> {
        let mut named = projection.iter().filter_map(|item| match item {
            SelectItem::ExprWithAlias { expr, alias } if same_name(&alias.value, name) => {
                Some(expr)
            }
            _ => None,
        });
        let (Some(expr), None) = (named.next(), named.next()) else {
            return None;
        };
        (column_parts(expr).is_none() && !has_subquery(expr)).then(|| expr.clone())
    };
    if let Some(order_by) = order_by {
        for order in &mut order_by.exprs {
            if let Some(expr) = bare_name(&order.expr).and_then(item) {
                order.expr = expr;
            }
        }
    }
    // In `HAVING`, a column `GROUP BY` names goes first (MySQL warns 1052):
    // left to the executor.
    let groups = group_columns(select);
    if let Some(mut having) = select.having.take() {
        replace_names(&mut having, &mut |name| {
            let grouped = groups.iter().any(|group| {
                group
                    .last()
                    .is_some_and(|last| same_name(&last.value, name))
            });
            if grouped {
                return None;
            }
            item(name)
        });
        select.having = Some(having);
    }
}

/// Whether `expr` has a subquery.
fn has_subquery(expr: &Expr) -> bool {
    struct Find(bool);
    impl Visitor for Find {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_subquery(expr) {
                self.0 = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut find = Find(false);
    let _ = expr.visit(&mut find);
    find.0
}

/// A select-list position as MySQL reads one in `ORDER BY` and `GROUP BY`:
/// an integer literal that fits 64 bits unsigned (a longer one is a
/// decimal), in parentheses or after a `+` or not. `GROUP BY -1`, `1.0`,
/// `'1'` and `1+0` are constants. The literal as written, and its value.
pub(crate) fn position_literal(expr: &Expr) -> Option<(&str, u64)> {
    match expr {
        Expr::Value(SqlValue::Number(text, false)) if text.bytes().all(|b| b.is_ascii_digit()) => {
            Some((text, text.parse().ok()?))
        }
        Expr::Nested(inner)
        | Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr: inner,
        } => position_literal(inner),
        _ => None,
    }
}

/// How many items the select list has, or `None` when it has a `*`.
fn known_items(projection: &[SelectItem]) -> Option<usize> {
    projection
        .iter()
        .all(|item| {
            matches!(
                item,
                SelectItem::UnnamedExpr(_) | SelectItem::ExprWithAlias { .. }
            )
        })
        .then_some(projection.len())
}

/// `ORDER BY <position>`: 1054 past the select list (`ORDER BY 0`, `ORDER BY
/// 3` for two items) where its length is known, and the position as a plain
/// number, which the executor reads (`ORDER BY (2)` was a constant).
fn order_positions(exprs: &mut [OrderByExpr], count: Option<usize>) -> Result<()> {
    for order in exprs {
        let Some((text, value)) = position_literal(&order.expr) else {
            continue;
        };
        if value == 0 || count.is_some_and(|count| value > count as u64) {
            return Err(Error::UnknownColumnIn(text.to_string(), "order clause"));
        }
        if !matches!(order.expr, Expr::Value(_)) {
            order.expr = Expr::Value(SqlValue::Number(value.to_string(), false));
        }
    }
    Ok(())
}

/// `GROUP BY <position>`: the select list's item there, as MySQL groups by
/// it. The executor read the number as a constant: one group. 1054 past the
/// list, 1056 for an aggregate or a window function. The indices of the
/// expressions put in, which are the items themselves, not names to look up.
fn group_positions(select: &mut Select) -> Result<Vec<usize>> {
    let GroupByExpr::Expressions(expressions, _) = &mut select.group_by else {
        return Ok(Vec::new());
    };
    let mut from_position = Vec::new();
    for (at, expression) in expressions.iter_mut().enumerate() {
        let Some((text, value)) = position_literal(expression) else {
            continue;
        };
        let index = usize::try_from(value)
            .ok()
            .and_then(|value| value.checked_sub(1));
        let item = index.and_then(|index| select.projection.get(index));
        let star = select.projection.iter().position(|item| {
            matches!(
                item,
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
            )
        });
        let past_star = match (index, star) {
            (Some(index), Some(star)) => index >= star,
            _ => false,
        };
        if past_star {
            // Which column that is, is known once the `*` is: the executor
            // reads it there (`exec::bind_group_positions`).
            *expression = Expr::Value(SqlValue::Number(value.to_string(), false));
            continue;
        }
        let (expr, name) = match (item, star) {
            (Some(SelectItem::UnnamedExpr(expr)), _) => (expr, written_name(expr)),
            (Some(SelectItem::ExprWithAlias { expr, alias }), _) => (expr, alias.value.clone()),
            _ => return Err(Error::UnknownColumnIn(text.to_string(), "group statement")),
        };
        if has_aggregate_or_window(expr) {
            return Err(Error::CantGroupOn(name));
        }
        *expression = match position_literal(expr) {
            // A constant item: grouping by any constant is one group, and a
            // number here would be read as a position again.
            Some((text, _)) => Expr::Value(SqlValue::SingleQuotedString(text.to_string())),
            None => expr.clone(),
        };
        from_position.push(at);
    }
    Ok(from_position)
}

/// Whether `expr` is or has, outside its subqueries, an aggregate or a
/// window function: what a group cannot be.
pub(crate) fn has_aggregate_or_window(expr: &Expr) -> bool {
    struct Find {
        // Depth inside subqueries.
        skip: usize,
    }
    impl Visitor for Find {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_subquery(expr) {
                self.skip += 1;
            } else if self.skip == 0 && is_aggregate_or_window(expr) {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_subquery(expr) {
                self.skip -= 1;
            }
            ControlFlow::Continue(())
        }
    }
    Visit::visit(expr, &mut Find { skip: 0 }).is_break()
}

/// A window whose `PARTITION BY` or `ORDER BY` has a position: MySQL 3592.
/// The executor read the number as a constant.
fn check_window(spec: &WindowSpec, name: &str) -> Result<()> {
    let positional = spec
        .partition_by
        .iter()
        .chain(spec.order_by.iter().map(|order| &order.expr))
        .any(|expr| position_literal(expr).is_some());
    if positional {
        return Err(Error::WindowPosition(name.to_string()));
    }
    Ok(())
}

/// The windows of `query`'s SELECTs, when the statement has a window function
/// (`any`) or a `WINDOW` clause (see [`windowspec::check_select`]).
fn check_windows(query: &Query, any: bool) -> Result<()> {
    let order_by = query
        .order_by
        .as_ref()
        .map_or(&[][..], |order_by| &order_by.exprs[..]);
    if let SetExpr::Select(select) = query.body.as_ref() {
        if any || !select.named_window.is_empty() {
            return windowspec::check_select(select, order_by);
        }
        return Ok(());
    }
    let mut checked = Ok(());
    for_each_select(&query.body, &mut |select| {
        if checked.is_ok() && (any || !select.named_window.is_empty()) {
            checked = windowspec::check_select(select, &[]);
        }
    });
    checked?;
    if any && matches!(query.body.as_ref(), SetExpr::SetOperation { .. }) {
        if let Some(at) = order_by
            .iter()
            .position(|order| windowspec::has_window(&order.expr))
        {
            return Err(Error::Raised(
                3028,
                format!(
                    "Expression #{} of ORDER BY contains aggregate function and applies to a \
                     UNION, EXCEPT or INTERSECT",
                    at + 1
                ),
            ));
        }
    }
    Ok(())
}

fn check_named_windows(select: &Select) -> Result<()> {
    for NamedWindowDefinition(name, window) in &select.named_window {
        if let NamedWindowExpr::WindowSpec(spec) = window {
            check_window(spec, &name.value)?;
        }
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

/// What a SELECT's FROM is known to have, for reading a name against it.
#[derive(Clone)]
struct FromColumns<'a> {
    /// The FROM's columns, when they are known.
    columns: Option<&'a [(Vec<String>, String)]>,
    /// Whether its relations are all stored tables ([`Source::tables`]).
    tables: bool,
    /// Whether a join of the FROM is `USING` or `NATURAL`, whose columns
    /// joined on are one column each, unqualified, in the join's result.
    coalescing: bool,
    /// The name of the FROM's one relation, when it has one: the fallback
    /// when its columns are not known.
    qualifier: Option<Vec<Ident>>,
    /// For a subquery of an expression, which sees the columns of the
    /// queries around it, their FROMs, innermost first: a name `HAVING` does
    /// not find in the select list or `GROUP BY` is an outer query's there,
    /// as in MySQL. `None` for a query that sees none.
    outer: Option<Vec<FromColumns<'a>>>,
}

/// A name read against a FROM.
enum InFrom {
    /// One column has it: that column's qualified parts.
    Column(Vec<Ident>),
    /// Two relations have a column by it.
    Ambiguous,
    /// The one column a `USING` or `NATURAL` join makes of two by it. To
    /// `GROUP BY name` MySQL takes an item by the name over it, as over an
    /// ambiguous one.
    Coalesced,
    /// No column has it.
    Nothing,
    /// The FROM's columns are not known.
    Unknown,
}

impl<'a> FromColumns<'a> {
    fn new(select: &Select, sources: &'a Sources, outer: Option<&[FromColumns<'a>]>) -> Self {
        let source = sources
            .get(&from_key(select))
            .and_then(|source| source.as_ref());
        let columns = source.map(|source| &source.columns[..]);
        let tables = source.is_some_and(|source| source.tables);
        let coalescing = select.from.iter().flat_map(|from| &from.joins).any(|join| {
            matches!(
                crate::exec::join_constraint(&join.join_operator),
                Some(JoinConstraint::Using(_) | JoinConstraint::Natural)
            )
        });
        FromColumns {
            columns,
            tables,
            coalescing,
            qualifier: single_relation(select),
            outer: outer.map(<[_]>::to_vec),
        }
    }

    /// A FROM nothing is known of.
    fn unknown() -> Self {
        FromColumns {
            columns: None,
            tables: false,
            coalescing: false,
            qualifier: None,
            outer: None,
        }
    }

    /// Whether a relation of the FROM goes by `table`.
    fn has_relation(&self, table: &str) -> bool {
        self.columns.is_some_and(|columns| {
            columns.iter().any(|(qualifier, _)| {
                qualifier
                    .last()
                    .is_some_and(|q| q.eq_ignore_ascii_case(table))
            })
        })
    }

    fn lookup(&self, name: &str) -> InFrom {
        let Some(columns) = self.columns else {
            return InFrom::Unknown;
        };
        let mut matching = columns.iter().filter(|(_, column)| same_name(column, name));
        let Some((qualifier, column)) = matching.next() else {
            return InFrom::Nothing;
        };
        if matching.next().is_some() {
            return InFrom::Ambiguous;
        }
        if qualifier.is_empty() {
            // A join's column joined on, which no relation qualifies.
            if self.coalescing {
                return InFrom::Coalesced;
            }
            return InFrom::Unknown;
        }
        InFrom::Column(
            qualifier
                .iter()
                .chain(std::iter::once(column))
                .map(|part| Ident::with_quote('`', part.as_str()))
                .collect(),
        )
    }
}

/// The expression of the select list's item `index`, to put where a name
/// refers to it.
fn item_expr(projection: &[SelectItem], index: usize) -> Option<Expr> {
    match &projection[index] {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
            Some(expr.clone())
        }
        _ => None,
    }
}

/// `GROUP BY name`, where the select list has more than one item by the
/// name: the table's column when one relation has a column by it (MySQL
/// warns 1052 when that is not the item), else the item. A position
/// (`from_position`, already the item's expression) that is a column other
/// items go by the name of is made the table's, so the executor does not
/// look the name up in the select list.
fn resolve_group_by(
    select: &mut Select,
    items: &[Item],
    from: &FromColumns,
    from_position: &[usize],
) -> Result<()> {
    let GroupByExpr::Expressions(expressions, _) = &mut select.group_by else {
        return Ok(());
    };
    for (at, expression) in expressions.iter_mut().enumerate() {
        if from_position.contains(&at) {
            if let Some(name) = bare_name(expression) {
                if contested(items, name) {
                    let column = match from.lookup(name) {
                        InFrom::Column(parts) => Some(Expr::CompoundIdentifier(parts)),
                        _ => table_column(items, name, from.qualifier.as_deref()),
                    };
                    if let Some(column) = column {
                        *expression = column;
                    }
                }
            }
            continue;
        }
        let Some(name) = bare_name(expression) else {
            // An expression that is an item's is that item, as MySQL
            // compares them before it reads the names.
            let item = same_as_item(expression, &select.projection, from)
                .and_then(|index| item_expr(&select.projection, index))
                .filter(|expr| !has_aggregate_or_window(expr));
            if let Some(item) = item {
                *expression = item;
                continue;
            }
            qualify_columns(
                expression,
                &select.projection,
                items,
                from,
                "group statement",
            )?;
            continue;
        };
        if !contested(items, name) {
            if let Some(replacement) = resolve_named(&select.projection, items, from, name)? {
                *expression = replacement;
            }
            continue;
        }
        let index = match find(items, name) {
            Found::Ambiguous => return Err(ambiguous(name, "group statement")),
            Found::Item(index) => Some(index),
            Found::Nothing => None,
        };
        let replacement = match from.lookup(name) {
            InFrom::Column(parts) => {
                if index.is_some_and(|index| !is_column(&items[index], &parts)) {
                    warn_ambiguous(name, "group statement");
                }
                Some(Expr::CompoundIdentifier(parts))
            }
            InFrom::Ambiguous | InFrom::Coalesced | InFrom::Nothing => match index {
                Some(index) => match group_item(&select.projection, index, name)? {
                    Some(item) => Some(item),
                    None => continue,
                },
                None => None,
            },
            InFrom::Unknown => table_column(items, name, from.qualifier.as_deref()),
        };
        if let Some(replacement) = replacement {
            *expression = replacement;
        }
    }
    Ok(())
}

/// `GROUP BY name` where at most one item goes by the name, when the FROM
/// decides what it is: two relations with a column by it make it the item
/// that goes by it -- 1052 when none does, its column having the name
/// behind an alias not counting -- and so does the one column a `USING` or
/// `NATURAL` join makes of two. One relation's column is left to the
/// executor, which reads it as MySQL does; MySQL warns 1052 where the item
/// by the name is not that column. `None` where the name is left as it is.
fn resolve_named(
    projection: &[SelectItem],
    items: &[Item],
    from: &FromColumns,
    name: &str,
) -> Result<Option<Expr>> {
    let by_name = items.iter().position(|item| same_name(item.name(), name));
    match (by_name, from.lookup(name)) {
        (Some(index), InFrom::Ambiguous | InFrom::Coalesced) => group_item(projection, index, name),
        (Some(index), InFrom::Column(parts)) => {
            // The executor takes the table's column, or over a merged view
            // or derived table the item, as MySQL does, which warns either
            // way.
            if !is_column(&items[index], &parts) {
                warn_ambiguous(name, "group statement");
            }
            Ok(None)
        }
        (None, InFrom::Ambiguous) => Err(ambiguous(name, "group statement")),
        _ => Ok(None),
    }
}

/// The select list's item `index` as the expression `GROUP BY name` groups
/// by: 1056 for an aggregate or a window function, a number as a constant.
fn group_item(projection: &[SelectItem], index: usize, name: &str) -> Result<Option<Expr>> {
    let Some(expr) = item_expr(projection, index) else {
        return Ok(None);
    };
    if has_aggregate_or_window(&expr) {
        return Err(Error::CantGroupOn(name.to_string()));
    }
    Ok(Some(match position_literal(&expr) {
        // A number here would be read as a position.
        Some((text, _)) => Expr::Value(SqlValue::SingleQuotedString(text.into())),
        None => expr,
    }))
}

/// Whether `item` is the column `parts` names.
fn is_column(item: &Item, parts: &[Ident]) -> bool {
    matches!(item, Item::Column { parts: own, .. } if same_column(own, parts))
}

/// MySQL's warning 1052 that a column of the FROM was taken over the item
/// the select list has by `name`.
fn warn_ambiguous(name: &str, clause: &'static str) {
    crate::diag::warning(1052, || ambiguous(name, clause).to_string());
}

/// The first item of `projection` that `expr` -- an expression of `GROUP BY`
/// or `ORDER BY`, not a name -- is, as MySQL's `Item::eq` compares an
/// unresolved expression with a resolved one: the same expression, a name
/// the same column as the item's where their names agree and their tables,
/// where both say one. Looked for only where it decides something, a name in
/// `expr` that two relations have: elsewhere the name is the same column
/// either way.
fn same_as_item(expr: &Expr, projection: &[SelectItem], from: &FromColumns) -> Option<usize> {
    let mut decides = false;
    replace_names(&mut expr.clone(), &mut |name| {
        decides |= matches!(from.lookup(name), InFrom::Ambiguous);
        None
    });
    if !decides {
        return None;
    }
    /// `expr` with each column reference a placeholder, and the references.
    fn shape(expr: &Expr) -> (String, Vec<Vec<Ident>>) {
        let mut expr = expr.clone();
        let mut columns = Vec::new();
        let _ = sqlparser::ast::visit_expressions_mut(&mut expr, |e| {
            if let Some(parts) = column_parts(e) {
                columns.push(parts);
                *e = Expr::Identifier(Ident::new("\u{0}"));
            }
            ControlFlow::<()>::Continue(())
        });
        (expr.to_string(), columns)
    }
    let (written, names) = shape(expr);
    projection.iter().position(|item| {
        let (SelectItem::UnnamedExpr(item) | SelectItem::ExprWithAlias { expr: item, .. }) = item
        else {
            return false;
        };
        if column_parts(item).is_some() {
            return false;
        }
        let (shape, columns) = shape(item);
        shape == written
            && columns.len() == names.len()
            && names.iter().zip(&columns).all(|(a, b)| same_column(a, b))
    })
}

/// The table's column `name` is, when the select list has it, qualified so
/// that the select list's other items by the name do not hide it: the
/// fallback when the FROM's columns are not known. Only for a query of one
/// relation.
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
/// list has more than one item by: inside an expression, `ORDER BY` and
/// `GROUP BY` read a name against the tables first -- a column two of them
/// have is 1052 -- and against the select list only when no table has it.
/// A name two tables have is 1052 too where one item or none goes by it, and
/// inside an aggregate, which reads only the tables.
fn qualify_columns(
    expr: &mut Expr,
    projection: &[SelectItem],
    items: &[Item],
    from: &FromColumns,
    clause: &'static str,
) -> Result<()> {
    check_aggregated(expr, from, clause)?;
    let mut failure = None;
    replace_names(expr, &mut |name| {
        if failure.is_some() {
            return None;
        }
        if !contested(items, name) {
            if matches!(from.lookup(name), InFrom::Ambiguous) {
                failure = Some(ambiguous(name, clause));
            }
            return None;
        }
        match from.lookup(name) {
            InFrom::Column(parts) => Some(Expr::CompoundIdentifier(parts)),
            // The join's one column: the executor reads it so.
            InFrom::Coalesced => None,
            InFrom::Ambiguous => {
                failure = Some(ambiguous(name, clause));
                None
            }
            InFrom::Nothing => match find(items, name) {
                Found::Item(index) => item_expr(projection, index),
                Found::Ambiguous => {
                    failure = Some(ambiguous(name, clause));
                    None
                }
                Found::Nothing => None,
            },
            InFrom::Unknown => table_column(items, name, from.qualifier.as_deref()),
        }
    });
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// 1052 for a name inside an aggregate or a window function of `expr`
/// (outside subqueries) that two relations of the FROM have: there a name is
/// the tables' only.
fn check_aggregated(expr: &Expr, from: &FromColumns, clause: &'static str) -> Result<()> {
    let mut failure = None;
    for_each_aggregated_name(expr, &mut |name| {
        if failure.is_none() && matches!(from.lookup(name), InFrom::Ambiguous) {
            failure = Some(ambiguous(name, clause));
        }
    });
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Whether `expr` has a bare name inside an aggregate or a window function.
fn has_aggregated_name(expr: &Expr) -> bool {
    let mut found = false;
    for_each_aggregated_name(expr, &mut |_| found = true);
    found
}

/// Call `with` on each bare name inside an aggregate or a window function of
/// `expr`, outside subqueries.
fn for_each_aggregated_name(expr: &Expr, with: &mut dyn FnMut(&str)) {
    struct Names<'a> {
        with: &'a mut dyn FnMut(&str),
        // Depth inside aggregate calls.
        inside: usize,
        // Depth inside subqueries.
        skip: usize,
    }
    impl Visitor for Names<'_> {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_subquery(expr) {
                self.skip += 1;
            } else if is_aggregate_or_window(expr) {
                self.inside += 1;
            } else if self.inside > 0 && self.skip == 0 {
                if let Some(name) = bare_name(expr) {
                    (self.with)(name);
                }
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_subquery(expr) {
                self.skip -= 1;
            } else if is_aggregate_or_window(expr) {
                self.inside -= 1;
            }
            ControlFlow::Continue(())
        }
    }
    let _ = Visit::visit(
        expr,
        &mut Names {
            with,
            inside: 0,
            skip: 0,
        },
    );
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

/// `HAVING ... name ...` outside an aggregate's argument, as MySQL's
/// `resolve_ref_in_select_and_group` reads it: against the select list and
/// the columns `GROUP BY` names, not the FROM. Two different columns of
/// `GROUP BY` by the name are 1052. One known to be a stored table's (see
/// `table_column`) and not the item the select list has by the name, is
/// taken over the item,
/// as the executor does, with MySQL's warning 1052. Else the item the select
/// list has by the name, where it has more than one; where it has none, and
/// `GROUP BY` none, and two relations have a column by it, the name is
/// unknown: 1054.
/// Inside an aggregate a name is the FROM's (see [`check_aggregated`]).
fn resolve_having(select: &mut Select, items: &[Item], from: &FromColumns) -> Result<()> {
    if select.having.is_none() {
        return Ok(());
    }
    let group_columns = group_columns(select);
    let having = select.having.as_mut().expect("checked above");
    check_aggregated(having, from, "having clause")?;
    check_qualified_having(having, items, &[], &group_columns, from)?;
    let projection = &select.projection;
    let mut failure = None;
    replace_names(having, &mut |name| {
        if failure.is_some() {
            return None;
        }
        let mut by_name = group_columns.iter().filter(|parts| {
            parts
                .last()
                .is_some_and(|last| same_name(&last.value, name))
        });
        let group_column = by_name.next();
        if let Some(first) = group_column {
            if by_name.any(|other| !same_column(first, other)) {
                failure = Some(ambiguous(name, "having clause"));
                return None;
            }
        }
        // A column `GROUP BY` names that is known to be a table's: qualified,
        // or the one the FROM has by the name.
        let table_column =
            group_column
                .filter(|_| from.tables)
                .and_then(|parts| match parts.len() {
                    1 => match from.lookup(name) {
                        InFrom::Column(column) => Some(column),
                        _ => None,
                    },
                    _ => Some(parts.clone()),
                });
        let index = match find(items, name) {
            Found::Item(index) => index,
            Found::Ambiguous => {
                failure = Some(ambiguous(name, "having clause"));
                return None;
            }
            Found::Nothing => {
                return match (group_column, from.lookup(name)) {
                    // The column `GROUP BY` names, where two relations have
                    // one by the name: qualified, so it is that one.
                    (Some(column), InFrom::Ambiguous) if column.len() > 1 => {
                        Some(Expr::CompoundIdentifier(column.clone()))
                    }
                    // Neither the select list nor `GROUP BY` has it: an
                    // outer query's column, in a subquery.
                    (None, in_from) => match &from.outer {
                        Some(outer) => match outer_column(outer, from, name) {
                            Ok(column) => column,
                            Err(error) => {
                                failure = Some(error);
                                None
                            }
                        },
                        None if matches!(in_from, InFrom::Ambiguous | InFrom::Column(_)) => {
                            failure =
                                Some(Error::UnknownColumnIn(name.to_string(), "having clause"));
                            None
                        }
                        None => None,
                    },
                    _ => None,
                };
            }
        };
        // The executor reads the name as the column `GROUP BY` names.
        if table_column.is_some_and(|column| !is_column(&items[index], &column)) {
            warn_ambiguous(name, "having clause");
            return None;
        }
        if !contested(items, name) {
            return None;
        }
        if let Some(group_column) = group_column {
            if !is_column(&items[index], group_column) {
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

/// The columns `GROUP BY` names, as written.
fn group_columns(select: &Select) -> Vec<Vec<Ident>> {
    match &select.group_by {
        GroupByExpr::Expressions(expressions, _) => {
            expressions.iter().filter_map(column_parts).collect()
        }
        GroupByExpr::All(_) => Vec::new(),
    }
}

/// 1054 for a qualified name in `HAVING` (outside aggregates and
/// subqueries) of a column of the FROM that neither the select list nor
/// `GROUP BY` has: MySQL reads `HAVING t.c` against those only, with
/// `ONLY_FULL_GROUP_BY` or without. A qualifier the FROM does not have (an
/// outer query's) is left alone, as is a FROM with a `USING` or `NATURAL`
/// join, whose columns joined on this does not tell apart.
fn check_qualified_having(
    having: &Expr,
    items: &[Item],
    wildcards: &[Ident],
    group_columns: &[Vec<Ident>],
    from: &FromColumns,
) -> Result<()> {
    let Some(columns) = from.columns else {
        return Ok(());
    };
    // A subquery's `HAVING t.c` is the outer query's `t` where this one's
    // select list and `GROUP BY` do not have the column.
    if from.coalescing || from.outer.is_some() {
        return Ok(());
    }
    // A column reference as the FROM's qualifier and name.
    let resolved = |parts: &[Ident]| -> Option<(String, String)> {
        let (name, qualifier) = parts.split_last()?;
        match qualifier.last() {
            Some(table) => Some((table.value.clone(), name.value.clone())),
            None => match from.lookup(&name.value) {
                InFrom::Column(column) => {
                    let (name, qualifier) = column.split_last()?;
                    Some((qualifier.last()?.value.clone(), name.value.clone()))
                }
                _ => None,
            },
        }
    };
    let same = |a: &(String, String), b: &(String, String)| {
        a.0.eq_ignore_ascii_case(&b.0) && same_name(&a.1, &b.1)
    };
    let mut failure = None;
    for_each_column(having, &mut |parts| {
        if failure.is_some() || parts.len() < 2 {
            return;
        }
        let Some(wanted) = resolved(parts) else {
            return;
        };
        let in_from = columns.iter().any(|(qualifier, name)| {
            qualifier
                .last()
                .is_some_and(|table| same(&(table.clone(), name.clone()), &wanted))
        });
        if !in_from {
            return;
        }
        let grouped = group_columns
            .iter()
            .filter_map(|column| resolved(column))
            .any(|column| same(&column, &wanted));
        let selected = items.iter().any(|item| match item {
            Item::Column { parts, .. } => {
                resolved(parts).is_some_and(|column| same(&column, &wanted))
            }
            Item::Other { .. } => false,
        }) || wildcards
            .iter()
            .any(|table| table.value.eq_ignore_ascii_case(&wanted.0));
        if !grouped && !selected {
            let written = parts
                .iter()
                .map(|part| part.value.as_str())
                .collect::<Vec<_>>()
                .join(".");
            failure = Some(Error::UnknownColumnIn(written, "having clause"));
        }
    });
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Call `with` on the parts of each column reference of `expr`, bare or
/// qualified, outside aggregates, window functions and subqueries.
fn for_each_column(expr: &Expr, with: &mut dyn FnMut(&[Ident])) {
    struct Columns<'a> {
        with: &'a mut dyn FnMut(&[Ident]),
        // Depth inside aggregate calls and subqueries.
        skip: usize,
    }
    impl Visitor for Columns<'_> {
        type Break = ();

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_aggregate_or_window(expr) || is_subquery(expr) {
                self.skip += 1;
            } else if self.skip == 0 {
                if let Some(parts) = column_parts(expr) {
                    (self.with)(&parts);
                }
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_aggregate_or_window(expr) || is_subquery(expr) {
                self.skip -= 1;
            }
            ControlFlow::Continue(())
        }
    }
    let _ = Visit::visit(expr, &mut Columns { with, skip: 0 });
}

/// A subquery's `HAVING name` that its select list and `GROUP BY` do not
/// have: the column of the nearest query around it that has one by the
/// name, qualified so that the executor reads it there (MySQL does not read
/// the subquery's own FROM for it). 1054 where none has it, as far as their
/// FROMs are known; left as it is where one is not known, where two
/// relations of the query around have the name, or where the subquery's own
/// FROM has a relation by the qualifier, which would take it.
fn outer_column(outer: &[FromColumns], from: &FromColumns, name: &str) -> Result<Option<Expr>> {
    for frame in outer {
        match frame.lookup(name) {
            InFrom::Nothing => continue,
            InFrom::Column(parts) => {
                let shadowed = parts
                    .len()
                    .checked_sub(2)
                    .is_some_and(|at| from.has_relation(&parts[at].value));
                return Ok((!shadowed).then_some(Expr::CompoundIdentifier(parts)));
            }
            InFrom::Ambiguous | InFrom::Coalesced | InFrom::Unknown => return Ok(None),
        }
    }
    // No query around has it, all known: MySQL does not take the subquery's
    // own column either.
    if outer.is_empty() || from.columns.is_none() {
        return Ok(None);
    }
    Err(Error::UnknownColumnIn(name.to_string(), "having clause"))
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

/// Call `with` on every place of `statements` where a number is a
/// select-list position: a whole `ORDER BY` or `GROUP BY` item, or one of a
/// window's `PARTITION BY` or `ORDER BY`.
fn for_each_position_slot(statements: &mut [Statement], with: &mut dyn FnMut(&mut Expr)) {
    struct Slots<'a>(&'a mut dyn FnMut(&mut Expr));
    impl Slots<'_> {
        fn window(&mut self, spec: &mut WindowSpec) {
            for expr in &mut spec.partition_by {
                (self.0)(expr);
            }
            for order in &mut spec.order_by {
                (self.0)(&mut order.expr);
            }
        }
    }
    impl VisitorMut for Slots<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            if let Some(order_by) = query.order_by.as_mut() {
                for order in &mut order_by.exprs {
                    (self.0)(&mut order.expr);
                }
            }
            for_each_branch(query.body.as_mut(), &mut |select| {
                if let GroupByExpr::Expressions(expressions, _) = &mut select.group_by {
                    for expr in expressions {
                        (self.0)(expr);
                    }
                }
                for NamedWindowDefinition(_, window) in &mut select.named_window {
                    if let NamedWindowExpr::WindowSpec(spec) = window {
                        self.window(spec);
                    }
                }
            });
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if let Expr::Function(Function {
                over: Some(WindowType::WindowSpec(spec)),
                ..
            }) = expr
            {
                self.window(spec);
            }
            ControlFlow::Continue(())
        }
    }
    let mut slots = Slots(with);
    for statement in statements {
        let _ = statement.visit(&mut slots);
    }
}

/// `expr` without the parentheses and the `+` a position may be written in.
fn bare_slot(expr: &Expr) -> &Expr {
    let mut inner = expr;
    while let Expr::Nested(expr)
    | Expr::UnaryOp {
        op: UnaryOperator::Plus,
        expr,
    } = inner
    {
        inner = expr;
    }
    inner
}

/// A value put in as a constant, never read as a position: a number as its
/// text (grouping or sorting by any constant is the same).
fn as_constant(value: Expr) -> Expr {
    match value {
        Expr::Value(SqlValue::Number(text, _)) => Expr::Value(SqlValue::SingleQuotedString(text)),
        other => other,
    }
}

/// Put the values of the parameters that stand where a number is a
/// select-list position (see [`for_each_position_slot`]) into `statements`,
/// as values. MySQL reads a parameter there as a value, not a position:
/// `GROUP BY ?` bound to 1 is one group, as `GROUP BY 'x'` is. Put in as the
/// number, the value would then be read as the position. `value` gives a
/// placeholder's value. A query's own literals (the plan cache's `?k`) are
/// positions, and are not put in here.
pub(crate) fn bind_position_parameters(
    statements: &mut [Statement],
    value: &dyn Fn(&str) -> Option<Expr>,
) {
    for_each_position_slot(statements, &mut |slot| {
        let Expr::Value(SqlValue::Placeholder(name)) = bare_slot(slot) else {
            return;
        };
        if let Some(value) = value(name) {
            *slot = as_constant(value);
        }
    });
}

/// The numbers [`crate::params::mark_pasted`] marked -- values put into a
/// statement's text, from a `@` variable, a parameter or a routine's
/// variable -- as the numbers they are, and as values where a number is a
/// position: `GROUP BY @v` with `@v` = 1 is one group, as in MySQL.
pub(crate) fn unmark_pasted(statements: &mut [Statement]) {
    let pasted = |expr: &Expr| match expr {
        Expr::Value(SqlValue::Number(text, _)) => text
            .strip_prefix(crate::params::PASTED)
            .map(|digits| digits.to_string()),
        _ => None,
    };
    for_each_position_slot(statements, &mut |slot| {
        if let Some(digits) = pasted(bare_slot(slot)) {
            *slot = Expr::Value(SqlValue::SingleQuotedString(digits));
        }
    });
    for statement in statements {
        let _ = sqlparser::ast::visit_expressions_mut(statement, |expr| {
            if let Some(digits) = pasted(expr) {
                *expr = Expr::Value(SqlValue::Number(digits, false));
            }
            ControlFlow::<()>::Continue(())
        });
    }
}

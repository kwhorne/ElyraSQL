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
//! `GROUP BY`, the item's expression for `HAVING`. Every other reference is
//! left as it was. A select list with a `*` is left alone: its names are not
//! known before the tables are read.

use std::ops::ControlFlow;

use std::collections::HashMap;

use sqlparser::ast::{
    Expr, Function, GroupByExpr, Ident, OrderBy, Query, Select, SelectItem, SetExpr, Statement,
    TableFactor, Value as SqlValue, VisitMut, VisitorMut,
};

use elyra_core::{Error, Result};

/// The columns of the FROM of a SELECT, by [`from_key`]: each column's
/// relation qualifier and name, or `None` when they could not be known before
/// the query runs. A SELECT that is not here is read without them.
pub(crate) type Sources = HashMap<String, Option<Vec<(Vec<String>, String)>>>;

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
/// query is this SELECT).
pub(crate) fn needs_sources(select: &Select, order_by: Option<&OrderBy>) -> bool {
    let groups = matches!(&select.group_by, GroupByExpr::Expressions(e, _) if !e.is_empty());
    if !groups && order_by.is_none() {
        return false;
    }
    let Some(items) = items(&select.projection) else {
        return false;
    };
    let mut needs = false;
    let mut check = |expr: &Expr| {
        let mut expr = expr.clone();
        replace_names(&mut expr, &mut |name| {
            needs |= contested(&items, name);
            None
        });
    };
    if let GroupByExpr::Expressions(expressions, _) = &select.group_by {
        expressions.iter().for_each(&mut check);
    }
    if let Some(order_by) = order_by {
        for order in &order_by.exprs {
            if bare_name(&order.expr).is_none() {
                check(&order.expr);
            }
        }
    }
    needs
}

/// Apply MySQL's select-list lookup to every query of `stmt` (see the module
/// documentation), with the FROM columns `sources` knows. Fails with 1052
/// where MySQL does.
pub(crate) fn resolve(stmt: &mut Statement, sources: &Sources) -> Result<()> {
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
    let mut resolver = Resolver {
        sources,
        error: None,
    };
    let _ = VisitMut::visit(stmt, &mut resolver);
    match resolver.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// The walk over a statement's queries. The error is kept here rather than
/// returned through every level of the walk, which keeps its frames small:
/// the walk is as deep as the statement's expressions.
struct Resolver<'a> {
    sources: &'a Sources,
    error: Option<Error>,
}

impl VisitorMut for Resolver<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        match resolve_query(query, self.sources) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                self.error = Some(error);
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

fn resolve_query(query: &mut Query, sources: &Sources) -> Result<()> {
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
            let from = FromColumns::new(select, sources);
            if let Some(order_by) = query.order_by.as_mut() {
                for order in &mut order_by.exprs {
                    let Some(name) = bare_name(&order.expr) else {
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
            resolve_group_by(select, &items, &from)?;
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

/// What a SELECT's FROM is known to have, for reading a name against it.
struct FromColumns<'a> {
    /// The FROM's columns, when they are known.
    columns: Option<&'a [(Vec<String>, String)]>,
    /// The name of the FROM's one relation, when it has one: the fallback
    /// when its columns are not known.
    qualifier: Option<Vec<Ident>>,
}

/// A name read against a FROM.
enum InFrom {
    /// One column has it: that column's qualified parts.
    Column(Vec<Ident>),
    /// Two relations have a column by it.
    Ambiguous,
    /// No column has it.
    Nothing,
    /// The FROM's columns are not known.
    Unknown,
}

impl<'a> FromColumns<'a> {
    fn new(select: &Select, sources: &'a Sources) -> Self {
        let columns = sources
            .get(&from_key(select))
            .and_then(|columns| columns.as_deref());
        FromColumns {
            columns,
            qualifier: single_relation(select),
        }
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
/// warns 1052 when that is not the item), else the item.
fn resolve_group_by(select: &mut Select, items: &[Item], from: &FromColumns) -> Result<()> {
    let GroupByExpr::Expressions(expressions, _) = &mut select.group_by else {
        return Ok(());
    };
    for expression in expressions.iter_mut() {
        let Some(name) = bare_name(expression) else {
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
            continue;
        }
        let index = match find(items, name) {
            Found::Ambiguous => return Err(ambiguous(name, "group statement")),
            Found::Item(index) => Some(index),
            Found::Nothing => None,
        };
        let replacement = match from.lookup(name) {
            InFrom::Column(parts) => Some(Expr::CompoundIdentifier(parts)),
            InFrom::Ambiguous | InFrom::Nothing => {
                index.and_then(|index| item_expr(&select.projection, index))
            }
            InFrom::Unknown => table_column(items, name, from.qualifier.as_deref()),
        };
        if let Some(replacement) = replacement {
            *expression = replacement;
        }
    }
    Ok(())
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
fn qualify_columns(
    expr: &mut Expr,
    projection: &[SelectItem],
    items: &[Item],
    from: &FromColumns,
    clause: &'static str,
) -> Result<()> {
    let mut failure = None;
    replace_names(expr, &mut |name| {
        if failure.is_some() || !contested(items, name) {
            return None;
        }
        match from.lookup(name) {
            InFrom::Column(parts) => Some(Expr::CompoundIdentifier(parts)),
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

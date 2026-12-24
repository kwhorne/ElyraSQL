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
//! A `*` is read as the columns it stands for ([`expand_stars`]), when the
//! FROM's are known; an item of the name beside it wins in `ORDER BY`, and
//! the column does in `GROUP BY`. The select list stays as written but for a
//! query with `HAVING` or `WITH ROLLUP`, which the executor evaluates against
//! the items. Where the columns are not known, a `*` is left alone.
//!
//! An alias inside an expression of `ORDER BY`, by which the FROM has
//! nothing, is replaced by its item ([`qualify_columns`]). A column `HAVING`
//! names that the select list has behind an alias, or spelled another way,
//! is written as the item writes it ([`having_as_item`]).
//!
//! A subquery whose `HAVING` names a column only an outer query has, and
//! whose own FROM has a relation by the same name, gets another name for that
//! relation ([`rename_relation`]), so that the reference reaches the outer
//! one.
//!
//! Every other reference is left as it was.
//!
//! Positions too are read here, as MySQL reads them: an unsigned integer
//! literal, in parentheses or not, alone as an item. `GROUP BY 1` was a
//! constant to the executor -- one group; it is now the first item, 1054
//! past the list and 1056 on an aggregate. `ORDER BY 0` or a position past
//! the list is 1054. A window's `PARTITION BY 1` or `ORDER BY 1` is 3592. A
//! parameter in those places is a value, not a position
//! ([`bind_position_parameters`]).

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::ControlFlow;

use sqlparser::ast::{
    Expr, Function, GroupByExpr, Ident, JoinConstraint, NamedWindowDefinition, NamedWindowExpr,
    OrderBy, OrderByExpr, Query, Select, SelectItem, SetExpr, Statement, TableAlias, TableFactor,
    UnaryOperator, Value as SqlValue, Visit, VisitMut, Visitor, VisitorMut, WindowSpec, WindowType,
};

use crate::windowspec;
use elyra_core::{Error, Result};

/// The FROMs of SELECTs, by [`from_key`], or `None` for one whose columns
/// could not be known before the query runs. A SELECT that is not here is
/// read without them.
pub(crate) type Sources = HashMap<String, Option<Source>>;

/// A column of a FROM: its relation's qualifier, and its name.
pub(crate) type SourceColumn = (Vec<String>, String);

/// What a SELECT's FROM is known to have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    /// Each column a bare name can be, by its relation qualifier (none for
    /// the one column a `USING` or `NATURAL` join makes of two) and name.
    pub(crate) columns: Vec<SourceColumn>,
    /// Whether every relation is a stored table -- no view, CTE or derived
    /// table, which MySQL may merge into the query, a column of one then
    /// reading as the select list's alias over it (see `exec::groups`): where
    /// MySQL is known to take a table's column over an item. Read for
    /// `HAVING` only, and found out only for a SELECT that has one (`None`
    /// for the others).
    pub(crate) tables: Option<bool>,
}

impl Source {
    /// What `other`, the same FROM as written in another SELECT, tells
    /// besides; `None` when it is another FROM (a name in another scope).
    pub(crate) fn with(self, other: Source) -> Option<Source> {
        let same = self.columns == other.columns
            && (self.tables.is_none() || other.tables.is_none() || self.tables == other.tables);
        same.then_some(Source {
            columns: self.columns,
            tables: self.tables.or(other.tables),
        })
    }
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
        return starred_needs_sources(select, order_by);
    };
    let joined = joins(select);
    let mut needs = false;
    let mut check = |expr: &Expr| {
        let mut expr = expr.clone();
        replace_names(&mut expr, &mut |name| {
            needs |= joined || contested(&items, name) || renamed(&items, name);
            None
        });
        for_each_aggregated_name(&expr, &mut |name| needs |= joined || renamed(&items, name));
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
        for_each_aggregated_name(having, &mut |name| needs |= renamed(&items, name));
        // A name of `HAVING` the select list does not have, or a qualified
        // one: whether the FROM has the column, which `GROUP BY` or the
        // select list must have then ([`resolve_having`]).
        for_each_column(having, &mut |parts| {
            needs |= match parts {
                [ident] => {
                    ident.quote_style != Some('"')
                        && match find(&items, &ident.value) {
                            Found::Nothing => true,
                            // Behind an alias.
                            Found::Item(index) => !same_name(items[index].name(), &ident.value),
                            Found::Ambiguous => false,
                        }
                }
                _ => true,
            };
        });
    }
    needs || named
}

/// [`needs_sources`] for a select list with a `*`, whose columns the FROM
/// tells: a name of `ORDER BY`, `GROUP BY` or `HAVING` that an item beside
/// the `*` goes by, which the `*` may have a column by too; a name `GROUP
/// BY` a join has; and `t.*` with a qualified name in `HAVING`.
fn starred_needs_sources(select: &Select, order_by: Option<&OrderBy>) -> bool {
    if rolls_up(select) {
        return true;
    }
    let beside: Vec<Item> = select.projection.iter().filter_map(item).collect();
    let joined = joins(select);
    let mut needs = false;
    let mut names = |expr: &Expr| {
        for_each_column(expr, &mut |parts| {
            if let [ident] = parts {
                needs |= named(&beside, &ident.value) > 0;
            }
        });
    };
    if let Some(order_by) = order_by {
        order_by.exprs.iter().for_each(|order| names(&order.expr));
    }
    if let Some(having) = &select.having {
        names(having);
    }
    if let GroupByExpr::Expressions(expressions, _) = &select.group_by {
        for expression in expressions {
            names(expression);
        }
        needs |= joined
            && expressions
                .iter()
                .any(|expression| bare_name(unparenthesized(expression)).is_some());
    }
    if let (Some(having), Some(_)) = (&select.having, qualified_wildcards(&select.projection)) {
        for_each_column(having, &mut |parts| needs |= parts.len() > 1);
    }
    needs
}

/// Whether `select` has `GROUP BY ... WITH ROLLUP`.
fn rolls_up(select: &Select) -> bool {
    matches!(&select.group_by, GroupByExpr::Expressions(_, modifiers) if !modifiers.is_empty())
}

/// Whether a subquery in an expression of `select` (or of its `ORDER BY`)
/// has a `HAVING` with a name, outside aggregates, that neither its select
/// list nor its `GROUP BY` has: an outer query's column to MySQL.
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

/// Whether `select`'s `HAVING` has a name, outside aggregates, that
/// neither its select list nor its `GROUP BY` has.
fn having_reads_unlisted_name(select: &Select) -> bool {
    let (Some(having), Some(items)) = (&select.having, items(&select.projection)) else {
        return false;
    };
    let groups = group_columns(select);
    let mut found = false;
    for_each_column(having, &mut |parts| {
        if parts.len() > 1 {
            found |= !groups.iter().any(|group| same_column(group, parts))
                && !items
                    .iter()
                    .any(|item| matches!(item, Item::Column { parts: own, .. } if same_column(own, parts)));
        }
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
        renamed: 0,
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
    /// How many relations were given another name ([`Renames`]).
    renamed: usize,
    /// Whether the statement has a window function so far.
    windows: bool,
}

/// The relations of a SELECT given a name of their own ([`rename_relation`]).
struct Renames {
    /// How many the statement has, for a name no other has.
    count: usize,
    /// The name each went by, and has now.
    made: Vec<(String, String)>,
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
        let mut frame = match query.body.as_ref() {
            SetExpr::Select(select) => FromColumns::new(select, self.sources, None),
            _ => FromColumns::unknown(),
        };
        let mut renames = Renames {
            count: self.renamed,
            made: Vec::new(),
        };
        if let Err(error) = resolve_query(query, self.sources, outer.as_deref(), &mut renames) {
            self.error = Some(error);
            return ControlFlow::Break(());
        }
        self.renamed = renames.count;
        frame.rename(renames.made);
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
    renames: &mut Renames,
) -> Result<()> {
    match query.body.as_mut() {
        SetExpr::Select(select) => {
            resolve_select(select, query.order_by.as_mut(), sources, outer, renames)?
        }
        SetExpr::SetOperation { .. } => {
            // The branches written without parentheses are SELECTs of this
            // query; a parenthesized one is a query of its own, walked on its
            // own.
            let mut failure = None;
            for_each_branch(query.body.as_mut(), &mut |select| {
                if failure.is_none() {
                    failure = resolve_select(select, None, sources, outer, renames).err();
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
    renames: &mut Renames,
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
    let from = FromColumns::new(select, sources, outer);
    if let Some(expanded) = expand_stars(&select.projection, &from) {
        // The columns each `*` stands for in its place, read as any other
        // item: a position counts them (`exec::projection_item_at`). The
        // select list itself is left as written but where `HAVING` reads
        // it, which the executor compares with the items as written, and
        // where `WITH ROLLUP` makes NULL of the columns rolled up.
        let written = std::mem::replace(&mut select.projection, expanded);
        let resolved = resolve_names(select, order_by, &from, &from_position, true, renames);
        if select.having.is_none() && !rolls_up(select) {
            select.projection = written;
        }
        return resolved;
    }
    if items(&select.projection).is_none() {
        aliases_over_stars(select, order_by);
        // `t.*` beside the other items: `HAVING` reads the relation's
        // columns, and no other relation's.
        if let (Some(having), Some((wildcards, items))) =
            (&select.having, qualified_wildcards(&select.projection))
        {
            check_qualified_having(having, &items, &wildcards, &group_columns(select), &from)?;
        }
        return Ok(());
    }
    resolve_names(select, order_by, &from, &from_position, false, renames)
}

/// `projection` with each `*` as the columns it stands for, qualified; when
/// it has one, and the FROM's columns are known to be those of its relations
/// one by one (not where `USING` or `NATURAL` makes one of two).
fn expand_stars(projection: &[SelectItem], from: &FromColumns) -> Option<Vec<SelectItem>> {
    let columns = from.columns.as_ref()?;
    if from.coalescing
        || known_items(projection).is_some()
        || columns.iter().any(|(qualifier, _)| qualifier.is_empty())
    {
        return None;
    }
    let mut expanded = Vec::new();
    for item in projection {
        let table = match item {
            SelectItem::Wildcard(_) => None,
            SelectItem::QualifiedWildcard(name, _) => Some(name.0.last()?),
            item => {
                expanded.push(item.clone());
                continue;
            }
        };
        let before = expanded.len();
        expanded.extend(
            columns
                .iter()
                .filter(|(qualifier, _)| {
                    table.is_none_or(|table| {
                        qualifier
                            .last()
                            .is_some_and(|q| q.eq_ignore_ascii_case(&table.value))
                    })
                })
                .map(|(qualifier, column)| {
                    SelectItem::UnnamedExpr(Expr::CompoundIdentifier(column_reference(
                        qualifier, column,
                    )))
                }),
        );
        if expanded.len() == before {
            return None;
        }
    }
    Some(expanded)
}

/// The names of one SELECT's `ORDER BY`, `GROUP BY` and `HAVING`, read
/// against its select list, which has no `*` (`starred`: it had one, now the
/// columns it stands for).
fn resolve_names(
    select: &mut Select,
    order_by: Option<&mut OrderBy>,
    from: &FromColumns,
    from_position: &[usize],
    starred: bool,
    renames: &mut Renames,
) -> Result<()> {
    let Some(items) = items(&select.projection) else {
        return Ok(());
    };
    let grouped = matches!(&select.group_by, GroupByExpr::Expressions(e, _) if !e.is_empty())
        || select.projection.iter().any(|item| {
            matches!(
                item,
                SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }
                    if has_aggregate_or_window(expr)
            )
        });
    let mut order_by = order_by;
    if let Some(order_by) = order_by.as_mut() {
        for order in &mut order_by.exprs {
            let Some(name) = bare_name(&order.expr) else {
                // An expression that is an item's is that item, as MySQL
                // compares them before it reads the names.
                if let Some(index) = same_as_item(&order.expr, &select.projection, from) {
                    order.expr = position(index);
                    continue;
                }
                // Inside an expression a name is the table's column
                // first, as in WHERE; the select list only after.
                qualify_columns(
                    &mut order.expr,
                    &select.projection,
                    &items,
                    from,
                    grouped,
                    "order clause",
                )?;
                continue;
            };
            // Beside a `*` the item that is not a column is named by its
            // position too: the executor has the tables' columns by the name.
            if !contested(&items, name)
                && !(starred
                    && matches!(find(&items, name), Found::Item(index) if matches!(items[index], Item::Other { .. })))
            {
                continue;
            }
            match find(&items, name) {
                Found::Item(index) => order.expr = position(index),
                Found::Ambiguous => return Err(ambiguous(name, "order clause")),
                Found::Nothing => {}
            }
        }
    }
    resolve_group_by(select, &items, from, from_position)?;
    resolve_having(select, &items, from, starred)?;
    if let Some(having) = &mut select.having {
        let shadowed = outer_columns(having, &items, &group_columns_of(&select.group_by), from)?;
        for table in shadowed {
            rename_relation(select, order_by.as_deref_mut(), &table, renames)?;
        }
    }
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

/// The constant that `WITH ROLLUP` groups by where a position names one: the
/// text of it in parentheses, as the positions are bound.
pub(crate) fn constant_of_position(group: &Expr) -> Option<Expr> {
    match group {
        Expr::Nested(inner) => match inner.as_ref() {
            Expr::Value(SqlValue::SingleQuotedString(text))
                if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) =>
            {
                Some(Expr::Value(SqlValue::Number(text.clone(), false)))
            }
            _ => None,
        },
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
    let rollup = rolls_up(select);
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
            Some((text, _)) => {
                let text = Expr::Value(SqlValue::SingleQuotedString(text.to_string()));
                match rollup {
                    true => Expr::Nested(Box::new(text)),
                    false => text,
                }
            }
            // The item, which its expression written once more is not to
            // MySQL: left a position (`exec::bind_group_positions`).
            None if crate::fullgroup::only_itself(expr) => position(index.unwrap_or_default()),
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
    columns: Option<Cow<'a, [SourceColumn]>>,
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
    /// The relations given another name, by the one they went by.
    renamed: Vec<(String, String)>,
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
        let columns = source.map(|source| Cow::Borrowed(&source.columns[..]));
        let tables = source.is_some_and(|source| source.tables == Some(true));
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
            renamed: Vec::new(),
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
            renamed: Vec::new(),
        }
    }

    /// Give the relations of `renamed` their new names.
    fn rename(&mut self, renamed: Vec<(String, String)>) {
        for (from, to) in &renamed {
            if let Some(columns) = &mut self.columns {
                for (qualifier, _) in columns.to_mut() {
                    if qualifier
                        .last()
                        .is_some_and(|q| q.eq_ignore_ascii_case(from))
                    {
                        *qualifier = vec![to.clone()];
                    }
                }
            }
        }
        self.renamed = renamed;
    }

    /// The column `name` of the relation that goes by `table`.
    fn column_of(&self, table: &str, name: &str) -> Option<Vec<Ident>> {
        let table = self
            .renamed
            .iter()
            .find(|(from, _)| from.eq_ignore_ascii_case(table))
            .map_or(table, |(_, to)| to);
        self.columns
            .as_ref()?
            .iter()
            .find(|(qualifier, column)| {
                same_name(column, name)
                    && qualifier
                        .last()
                        .is_some_and(|q| q.eq_ignore_ascii_case(table))
            })
            .map(|(qualifier, column)| column_reference(qualifier, column))
    }

    /// Whether a relation of the FROM goes by `table`.
    fn has_relation(&self, table: &str) -> bool {
        self.columns.as_ref().is_some_and(|columns| {
            columns.iter().any(|(qualifier, _)| {
                qualifier
                    .last()
                    .is_some_and(|q| q.eq_ignore_ascii_case(table))
            })
        })
    }

    fn lookup(&self, name: &str) -> InFrom {
        let Some(columns) = &self.columns else {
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
        InFrom::Column(column_reference(qualifier, column))
    }

    /// An item's expression, to put where a name refers to it, with its
    /// names that an item goes by too qualified: they are the tables'.
    fn qualify(&self, mut expr: Expr, items: &[Item]) -> Expr {
        struct Qualify<'f, 'a, 'i> {
            from: &'f FromColumns<'a>,
            items: &'i [Item],
            skip: usize,
        }
        impl VisitorMut for Qualify<'_, '_, '_> {
            type Break = ();

            fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
                if is_subquery(expr) {
                    self.skip += 1;
                } else if self.skip == 0 {
                    if let Some(name) = bare_name(expr).filter(|n| named(self.items, n) > 0) {
                        if let InFrom::Column(parts) = self.from.lookup(name) {
                            *expr = Expr::CompoundIdentifier(parts);
                        }
                    }
                }
                ControlFlow::Continue(())
            }

            fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
                if is_subquery(expr) {
                    self.skip -= 1;
                }
                ControlFlow::Continue(())
            }
        }
        let _ = VisitMut::visit(
            &mut expr,
            &mut Qualify {
                from: self,
                items,
                skip: 0,
            },
        );
        expr
    }
}

/// A column by its relation's qualifier and its name.
fn column_reference(qualifier: &[String], column: &str) -> Vec<Ident> {
    qualifier
        .iter()
        .map(String::as_str)
        .chain([column])
        .map(|part| Ident::with_quote('`', part))
        .collect()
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
                false,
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
        (Some(index), InFrom::Nothing)
            if item_expr(projection, index).is_some_and(|expr| has_aggregate_or_window(&expr)) =>
        {
            Err(Error::CantGroupOn(name.to_string()))
        }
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
        None if crate::fullgroup::only_itself(&expr) => position(index),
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
    grouped: bool,
    clause: &'static str,
) -> Result<()> {
    check_aggregated(expr, from, clause)?;
    if grouped {
        aggregated_aliases(expr, projection, items, from)?;
    }
    let mut failure = None;
    replace_names(expr, &mut |name| {
        if failure.is_some() {
            return None;
        }
        if !contested(items, name) {
            return match (from.lookup(name), find(items, name)) {
                (InFrom::Ambiguous, _) => {
                    failure = Some(ambiguous(name, clause));
                    None
                }
                // No table's column: the item that goes by the name, whose
                // name the executor does not look for in an expression. It
                // does for a subquery of a grouped query, and a window
                // function, whose rows it has by then.
                // An aggregate cannot be grouped by, in an expression whose
                // text MySQL does not say.
                (InFrom::Nothing, Found::Item(index))
                    if clause == "group statement"
                        && item_expr(projection, index)
                            .is_some_and(|expr| has_aggregate_or_window(&expr)) =>
                {
                    failure = Some(Error::CantGroupOn("???".into()));
                    None
                }
                (InFrom::Nothing, Found::Item(index)) => item_expr(projection, index)
                    .filter(|expr| !has_window(expr) && !(grouped && has_subquery(expr)))
                    .map(|expr| from.qualify(expr, items))
                    .map(|expr| match clause {
                        "order clause" => as_item(expr),
                        _ => expr,
                    }),
                _ => None,
            };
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
                Found::Item(index) => {
                    item_expr(projection, index).map(|expr| from.qualify(expr, items))
                }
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

/// An item's expression where `ORDER BY` names the item inside an
/// expression. `ONLY_FULL_GROUP_BY` and `DISTINCT` take it for the item,
/// which the same expression written out is not (`SELECT DISTINCT a + 1 AS k
/// ... ORDER BY k * -1`; `ORDER BY (a + 1) * -1` is 3065): said with
/// `ANY_VALUE()`, which is never checked and gone before the query runs
/// (`fullgroup::strip_any_value`).
fn as_item(expr: Expr) -> Expr {
    use sqlparser::ast::{
        FunctionArg, FunctionArgExpr, FunctionArgumentList, FunctionArguments, ObjectName,
    };
    if matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
        return expr;
    }
    Expr::Function(Function {
        name: ObjectName(vec![Ident::new("ANY_VALUE")]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args: vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))],
            clauses: Vec::new(),
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: Vec::new(),
    })
}

/// The names inside an aggregate of `expr` (outside subqueries) that no
/// table has: the item that goes by the name (`SELECT a + 1 AS w ... ORDER
/// BY SUM(w)`), 1111 where that is an aggregate itself.
fn aggregated_aliases(
    expr: &mut Expr,
    projection: &[SelectItem],
    items: &[Item],
    from: &FromColumns,
) -> Result<()> {
    let mut any = false;
    for_each_aggregated_name(expr, &mut |name| any |= renamed(items, name));
    if !any {
        return Ok(());
    }
    struct Aliases<'a> {
        projection: &'a [SelectItem],
        items: &'a [Item],
        from: &'a FromColumns<'a>,
        inside: usize,
        skip: usize,
    }
    impl VisitorMut for Aliases<'_> {
        type Break = Error;

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Error> {
            if is_subquery(expr) {
                self.skip += 1;
            } else if crate::aggregate::is_aggregate_call(expr) {
                self.inside += 1;
            } else if self.inside > 0 && self.skip == 0 {
                let Some(name) = bare_name(expr).filter(|name| renamed(self.items, name)) else {
                    return ControlFlow::Continue(());
                };
                let (InFrom::Nothing, Found::Item(index)) =
                    (self.from.lookup(name), find(self.items, name))
                else {
                    return ControlFlow::Continue(());
                };
                let Some(item) = item_expr(self.projection, index) else {
                    return ControlFlow::Continue(());
                };
                if has_aggregate_or_window(&item) {
                    return ControlFlow::Break(Error::InvalidGroupFunction(
                        "an aggregate of an aggregate".into(),
                    ));
                }
                // Its own names are the tables': the walk, which goes on
                // into it, finds each there.
                *expr = match self.from.qualify(item, self.items) {
                    column @ (Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => column,
                    other => Expr::Nested(Box::new(other)),
                };
                if is_subquery(expr) {
                    self.skip += 1;
                }
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Error> {
            if is_subquery(expr) {
                self.skip -= 1;
            } else if crate::aggregate::is_aggregate_call(expr) {
                self.inside -= 1;
            }
            ControlFlow::Continue(())
        }
    }
    let mut aliases = Aliases {
        projection,
        items,
        from,
        inside: 0,
        skip: 0,
    };
    match VisitMut::visit(expr, &mut aliases) {
        ControlFlow::Break(error) => Err(error),
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// Whether `expr` has a window function.
fn has_window(expr: &Expr) -> bool {
    sqlparser::ast::visit_expressions(expr, |e| match e {
        Expr::Function(Function { over: Some(_), .. }) => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_break()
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
fn resolve_having(
    select: &mut Select,
    items: &[Item],
    from: &FromColumns,
    starred: bool,
) -> Result<()> {
    if select.having.is_none() {
        return Ok(());
    }
    let group_columns = group_columns(select);
    let having = select.having.as_mut().expect("checked above");
    check_aggregated(having, from, "having clause")?;
    check_qualified_having(having, items, &[], &group_columns, from)?;
    // An item goes in as the select list has it, which is how the executor
    // finds it there: with the names other items go by qualified in both.
    for item in &mut select.projection {
        if let SelectItem::ExprWithAlias { expr, .. } = item {
            if column_parts(expr).is_none() && named_in(having, items) {
                *expr = from.qualify(expr.clone(), items);
            }
        }
    }
    let projection = &select.projection;
    aggregated_aliases(having, projection, items, from)?;
    let mut failure = None;
    let mut bare = |name: &str| {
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
        let column = table_column.filter(|column| !is_column(&items[index], column));
        if column.is_some() {
            warn_ambiguous(name, "having clause");
            return column.filter(|_| starred).map(Expr::CompoundIdentifier);
        }
        // A column the select list has behind an alias (`u.t_id AS tid ...
        // HAVING t_id > 1`): as the item writes it, which is how the executor
        // finds it. So too any beside a `*`, where the name may be several.
        if let Item::Column { name: by, parts } = &items[index] {
            if !same_name(by, name) || (starred && !contested(items, name)) {
                return (parts.len() > 1).then(|| Expr::CompoundIdentifier(parts.clone()));
            }
        }
        if !contested(items, name) && !starred {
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
                column_parts(expr)
                    .is_none()
                    .then(|| from.qualify(expr.clone(), items))
            }
            _ => None,
        }
    };
    let group_by = &select.group_by;
    replace_columns(having, &mut |parts| {
        let replacement = match parts {
            [name] => bare(&name.value),
            _ => None,
        };
        match replacement {
            None => having_as_item(parts, group_by, items, from),
            Some(Expr::CompoundIdentifier(parts)) => having_as_item(&parts, group_by, items, from)
                .or(Some(Expr::CompoundIdentifier(parts))),
            replacement => replacement,
        }
    });
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Whether `having` has a bare name an item that is not a column goes by.
fn named_in(having: &Expr, items: &[Item]) -> bool {
    let mut found = false;
    for_each_column(having, &mut |parts| {
        if let [name] = parts {
            found |= items
                .iter()
                .any(|item| matches!(item, Item::Other { name: by } if same_name(by, &name.value)));
        }
    });
    found
}

/// A column of `HAVING` that an item is, spelled another way: as the item
/// writes it, which is how the executor finds it (`SELECT t_id AS tid FROM t
/// JOIN u ... HAVING u.t_id > 1`), or by the item's alias where `WITH ROLLUP`
/// groups by that (`GROUP BY tid WITH ROLLUP HAVING t_id > 1`), which is NULL
/// on the rows rolled up.
fn having_as_item(
    parts: &[Ident],
    group_by: &GroupByExpr,
    items: &[Item],
    from: &FromColumns,
) -> Option<Expr> {
    let GroupByExpr::Expressions(groups, modifiers) = group_by else {
        return None;
    };
    let written = |group| column_parts(group).as_deref() == Some(parts);
    if parts[0].value == OUTER || groups.iter().any(written) {
        return None;
    }
    // An item goes by the bare name itself.
    if matches!(parts, [name] if named(items, &name.value) > 0) {
        return None;
    }
    let resolved = |parts: &[Ident]| match parts {
        [name] => match from.lookup(&name.value) {
            InFrom::Column(parts) => Some(parts),
            _ => None,
        },
        parts => Some(parts.to_vec()),
    };
    let wanted = resolved(parts)?;
    let (name, own) = items.iter().find_map(|item| match item {
        Item::Column { name, parts: own } => {
            let column = resolved(own)?;
            (column.len() > 1 && same_column(&column, &wanted)).then_some((name, own))
        }
        Item::Other { .. } => None,
    })?;
    let rolled_up_by_name = !modifiers.is_empty()
        && matches!(from.lookup(name), InFrom::Nothing)
        && groups
            .iter()
            .any(|group| bare_name(group).is_some_and(|group| same_name(group, name)));
    if rolled_up_by_name && named(items, name) == 1 {
        return Some(Expr::Identifier(Ident::with_quote('`', name)));
    }
    match &own[..] {
        [column] if parts.len() > 1 => {
            let column_itself = Expr::Identifier(column.clone());
            // Where another item takes the bare name (`SELECT n AS t_id, t_id
            // AS k FROM u HAVING u.t_id > 3`) the parentheses say that it is
            // the item as written, not that name (`exec::ungrouped_having`).
            let taken = items
                .iter()
                .any(|item| same_name(item.name(), &column.value) && !is_column(item, &wanted));
            Some(match taken {
                true => Expr::Nested(Box::new(column_itself)),
                false => column_itself,
            })
        }
        // Beside a `*`, whose columns are spelled with the database.
        own if own.len() > 1 && own != parts => Some(Expr::CompoundIdentifier(own.to_vec())),
        _ => None,
    }
}

/// The columns `GROUP BY` names, as written.
fn group_columns(select: &Select) -> Vec<Vec<Ident>> {
    group_columns_of(&select.group_by)
}

fn group_columns_of(group_by: &GroupByExpr) -> Vec<Vec<Ident>> {
    match group_by {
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
    let Some(columns) = &from.columns else {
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
/// FROMs are known; left as it is where one is not known or where two
/// relations of the query around have the name.
fn outer_column(outer: &[FromColumns], from: &FromColumns, name: &str) -> Result<Option<Expr>> {
    for frame in outer {
        match frame.lookup(name) {
            InFrom::Nothing => continue,
            InFrom::Column(parts) => return Ok(Some(outer_reference(parts))),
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

/// The qualifier [`outer_columns`] knows a column [`outer_column`] found by,
/// which no statement can spell.
const OUTER: &str = "\u{0}outer";

/// The column `parts` of a query around, to be told from one of the
/// subquery's own relation by the same name.
fn outer_reference(parts: Vec<Ident>) -> Expr {
    Expr::CompoundIdentifier([Ident::new(OUTER)].into_iter().chain(parts).collect())
}

/// The columns of the queries around a subquery that its `HAVING` reads
/// (outside aggregates): those [`outer_column`] found, and a qualified one
/// that neither the select list nor `GROUP BY` has, which MySQL does not read
/// from the subquery's own FROM -- `(SELECT COUNT(*) FROM t WHERE g = 1
/// HAVING COUNT(*) > t.id)` over a `t` is the outer `t.id` -- 1054 where no
/// query around has it. Gives the names of the subquery's own relations that
/// would take them, to be renamed ([`rename_relation`]), which says too
/// which are not to be: those left with [`OUTER`].
fn outer_columns(
    having: &mut Expr,
    items: &[Item],
    group_columns: &[Vec<Ident>],
    from: &FromColumns,
) -> Result<Vec<String>> {
    let Some(outer) = &from.outer else {
        return Ok(Vec::new());
    };
    let known = from.columns.is_some() && !from.coalescing;
    let mut shadowed: Vec<String> = Vec::new();
    let mut failure = None;
    replace_columns(having, &mut |parts| {
        let (name, qualifier) = parts.split_last()?;
        let table = &qualifier.last()?.value;
        if parts[0].value == OUTER {
            return if from.has_relation(table) {
                shadowed.push(table.clone());
                None
            } else {
                Some(Expr::CompoundIdentifier(parts[1..].to_vec()))
            };
        }
        if !known || !from.has_relation(table) {
            return None;
        }
        let own = |column: &[Ident]| match column {
            [bare] => match from.lookup(&bare.value) {
                InFrom::Column(column) => same_column(&column, parts),
                _ => true,
            },
            _ => true,
        };
        let listed = |column: &[Ident]| same_column(column, parts) && own(column);
        if group_columns.iter().any(|column| listed(column))
            || items
                .iter()
                .any(|item| matches!(item, Item::Column { parts, .. } if listed(parts)))
        {
            return None;
        }
        // The nearest query around that has the relation.
        for frame in outer {
            frame.columns.as_ref()?;
            if let Some(column) = frame.column_of(table, &name.value) {
                shadowed.push(table.clone());
                return Some(outer_reference(column));
            }
        }
        failure.get_or_insert_with(|| {
            let written: Vec<&str> = parts.iter().map(|part| part.value.as_str()).collect();
            Error::UnknownColumnIn(written.join("."), "having clause")
        });
        None
    });
    if let Some(error) = failure {
        return Err(error);
    }
    shadowed.sort_by_key(|table| table.to_ascii_lowercase());
    shadowed.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    Ok(shadowed)
}

/// What [`rename_relation`] puts before a relation's name, with a number.
const INNER: &str = "__elyra_inner";

/// A relation's name as the statement has it (see [`rename_relation`]).
pub(crate) fn written_relation(name: &str) -> String {
    let Some(at) = name.find(INNER) else {
        return name.to_string();
    };
    let rest = name[at + INNER.len()..].trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{}{}", &name[..at], rest.strip_prefix('_').unwrap_or(rest))
}

/// Give the relation `table` of `select`'s FROM a name of its own, in every
/// reference to it, so that `table` in its `HAVING` can be a relation of a
/// query around (see [`outer_columns`]): the executor reads a relation's
/// name as the nearest one's.
fn rename_relation(
    select: &mut Select,
    order_by: Option<&mut OrderBy>,
    table: &str,
    renames: &mut Renames,
) -> Result<()> {
    renames.count += 1;
    let name = format!("{INNER}{}_{table}", renames.count);
    struct Rename<'a> {
        table: &'a str,
        name: &'a str,
        /// Whether `table` is the relation renamed, in each query (and
        /// derived table) the walk is inside; first outside of `select`,
        /// where it is not.
        ours: Vec<bool>,
        /// A subquery reads `table` in a way this cannot tell.
        unclear: bool,
    }
    impl VisitorMut for Rename<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            let ours = self.ours.last().copied().unwrap_or(false);
            let (mut own, mut other) = (false, false);
            for_each_select(
                &query.body,
                &mut |select| match has_relation(select, self.table) {
                    true => own = true,
                    false => other = true,
                },
            );
            self.unclear |= ours && own && other;
            self.ours.push(ours && !own);
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
            self.ours.pop();
            ControlFlow::Continue(())
        }

        fn pre_visit_table_factor(&mut self, factor: &mut TableFactor) -> ControlFlow<()> {
            // A derived table sees the queries around the one whose FROM it
            // is in, and that one too when it is `LATERAL`.
            if let TableFactor::Derived { lateral, .. } = factor {
                let at = self.ours.len().checked_sub(if *lateral { 1 } else { 2 });
                let ours = at.is_some_and(|at| self.ours[at]);
                self.ours.push(ours);
            }
            ControlFlow::Continue(())
        }

        fn post_visit_table_factor(&mut self, factor: &mut TableFactor) -> ControlFlow<()> {
            if matches!(factor, TableFactor::Derived { .. }) {
                self.ours.pop();
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if let Expr::CompoundIdentifier(parts) = expr {
                if parts.len() >= 2
                    && parts[0].value != OUTER
                    && self.ours.last() == Some(&true)
                    && parts[parts.len() - 2]
                        .value
                        .eq_ignore_ascii_case(self.table)
                {
                    let column = parts[parts.len() - 1].clone();
                    *parts = vec![Ident::new(self.name), column];
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut rename = Rename {
        table,
        name: &name,
        ours: vec![false, true],
        unclear: false,
    };
    let _ = VisitMut::visit(select, &mut rename);
    if let Some(order_by) = order_by {
        let _ = VisitMut::visit(&mut order_by.exprs, &mut rename);
    }
    if rename.unclear {
        return Err(Error::Unsupported(format!(
            "a subquery whose HAVING reads '{table}' of the query around it beside its own"
        )));
    }
    for item in &mut select.projection {
        if let SelectItem::QualifiedWildcard(object, _) = item {
            if object
                .0
                .last()
                .is_some_and(|last| last.value.eq_ignore_ascii_case(table))
            {
                object.0 = vec![Ident::new(&name)];
            }
        }
    }
    for from in &mut select.from {
        for factor in std::iter::once(&mut from.relation)
            .chain(from.joins.iter_mut().map(|j| &mut j.relation))
        {
            rename_factor(factor, table, &name);
        }
    }
    // The outer columns are told apart now.
    if let Some(having) = &mut select.having {
        replace_columns(having, &mut |parts| {
            (parts[0].value == OUTER && parts[parts.len() - 2].value.eq_ignore_ascii_case(table))
                .then(|| Expr::CompoundIdentifier(parts[1..].to_vec()))
        });
    }
    renames.made.push((table.to_string(), name));
    Ok(())
}

/// Whether a relation of `select`'s FROM goes by `table`.
fn has_relation(select: &Select, table: &str) -> bool {
    fn named(factor: &TableFactor, table: &str) -> bool {
        match factor {
            TableFactor::NestedJoin {
                table_with_joins,
                alias: None,
            } => {
                named(&table_with_joins.relation, table)
                    || table_with_joins
                        .joins
                        .iter()
                        .any(|join| named(&join.relation, table))
            }
            factor => relation_name(factor).is_some_and(|name| name.eq_ignore_ascii_case(table)),
        }
    }
    select.from.iter().any(|from| {
        named(&from.relation, table) || from.joins.iter().any(|join| named(&join.relation, table))
    })
}

/// The name a relation goes by.
fn relation_name(factor: &TableFactor) -> Option<&str> {
    match factor {
        TableFactor::Table {
            name, alias: None, ..
        } => name.0.last().map(|ident| ident.value.as_str()),
        TableFactor::Table {
            alias: Some(alias), ..
        }
        | TableFactor::Derived {
            alias: Some(alias), ..
        }
        | TableFactor::JsonTable {
            alias: Some(alias), ..
        }
        | TableFactor::NestedJoin {
            alias: Some(alias), ..
        } => Some(&alias.name.value),
        _ => None,
    }
}

/// Alias the relation `table` in `factor` as `name`.
fn rename_factor(factor: &mut TableFactor, table: &str, name: &str) {
    if let TableFactor::NestedJoin {
        table_with_joins,
        alias: None,
    } = factor
    {
        rename_factor(&mut table_with_joins.relation, table, name);
        for join in &mut table_with_joins.joins {
            rename_factor(&mut join.relation, table, name);
        }
        return;
    }
    if !relation_name(factor).is_some_and(|own| own.eq_ignore_ascii_case(table)) {
        return;
    }
    if let TableFactor::Table { alias, .. }
    | TableFactor::Derived { alias, .. }
    | TableFactor::JsonTable { alias, .. }
    | TableFactor::NestedJoin { alias, .. } = factor
    {
        match alias {
            Some(alias) => alias.name = Ident::new(name),
            None => {
                *alias = Some(TableAlias {
                    name: Ident::new(name),
                    columns: Vec::new(),
                });
            }
        }
    }
}

/// Replace the bare identifiers of `expr` that `with` gives an expression
/// for. The arguments of an aggregate and of a window function, and
/// subqueries, are read against the tables, not the select list: they are
/// left alone. The replacements go in after the walk, so their own names are
/// not looked up again.
fn replace_names(expr: &mut Expr, with: &mut dyn FnMut(&str) -> Option<Expr>) {
    replace_columns(expr, &mut |parts| match parts {
        [name] => with(&name.value),
        _ => None,
    });
}

/// [`replace_names`] for qualified names too, by their parts.
fn replace_columns(expr: &mut Expr, with: &mut dyn FnMut(&[Ident]) -> Option<Expr>) {
    // A name no statement can spell: it holds a NUL.
    const MARK: &str = "\u{0}selectref";
    struct Mark<'a> {
        with: &'a mut dyn FnMut(&[Ident]) -> Option<Expr>,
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
                if let Some(replacement) = column_parts(expr).and_then(|parts| (self.with)(&parts))
                {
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

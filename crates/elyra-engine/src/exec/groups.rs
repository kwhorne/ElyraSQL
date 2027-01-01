//! A query that is computed over its groups, split in two: the groups as a
//! query of their own, then what MySQL computes over them -- window
//! functions, subqueries that read the group (an outer column, or an
//! aggregate of the outer query: `(SELECT COUNT(*) FROM u WHERE u.x <
//! SUM(t.b))`), `HAVING`, `ORDER BY` and the page.
//!
//! The groups' query selects what the rest reads of a group: every aggregate
//! and every column outside one, the outer query's aggregates and columns
//! inside its subqueries too, each named `__elyra_g<k>`. A subquery that
//! reads one of them is run for each group with the group's values put in;
//! one that does not is run once.

use super::*;
use sqlparser::ast::{GroupByExpr, SelectItem};
use std::collections::HashMap;

/// What a name in one query block can be: its relations (by qualifier), the
/// columns of its FROM (`None` when they cannot be known without running
/// anything) and its select list's aliases.
pub(super) struct NameScope {
    qualifiers: Vec<Vec<String>>,
    columns: Option<Schema>,
    aliases: Vec<String>,
}

impl NameScope {
    fn has_qualifier(&self, qualifier: &[Ident]) -> bool {
        self.qualifiers
            .iter()
            .any(|stored| qualifier_parts_match(stored, qualifier))
    }

    /// Whether the block has a column `name` -- or, with `aliases`, a
    /// select-list alias, which MySQL resolves only in the block's own
    /// `GROUP BY`, `HAVING` and `ORDER BY`; `None` when its columns are not
    /// known.
    fn has_column(&self, name: &str, aliases: bool) -> Option<bool> {
        if aliases
            && self
                .aliases
                .iter()
                .any(|alias| predicate::identifier_eq(alias, name))
        {
            return Some(true);
        }
        let columns = self.columns.as_ref()?;
        Some(
            columns
                .columns
                .iter()
                .any(|column| predicate::identifier_eq(column_name(column), name)),
        )
    }
}

/// The select blocks of a query's body (not of its subqueries).
fn body_selects<'q>(body: &'q SetExpr, out: &mut Vec<&'q Select>) {
    match body {
        SetExpr::Select(select) => out.push(select),
        SetExpr::SetOperation { left, right, .. } => {
            body_selects(left, out);
            body_selects(right, out);
        }
        SetExpr::Query(query) => body_selects(&query.body, out),
        _ => {}
    }
}

/// The key a subquery's [`NameScope`] is kept under: what the scope is made
/// of, its FROM clauses and select-list aliases.
fn scope_key(query: &SqlQuery) -> String {
    let mut selects = Vec::new();
    body_selects(&query.body, &mut selects);
    selects
        .iter()
        .map(|select| {
            let from = select
                .from
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let aliases = select_aliases(select).join(", ");
            format!("{from} / {aliases}")
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn select_aliases(select: &Select) -> Vec<String> {
    select
        .projection
        .iter()
        .filter_map(|item| match item {
            SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.clone()),
            _ => None,
        })
        .collect()
}

/// The [`NameScope`] of every subquery in `exprs`, at any depth.
async fn subquery_scopes(db: &Session, exprs: &[&Expr]) -> HashMap<String, NameScope> {
    struct Collect {
        found: Vec<(String, Vec<Vec<TableWithJoins>>, Vec<String>)>,
    }
    impl Visitor for Collect {
        type Break = ();
        fn pre_visit_query(&mut self, query: &SqlQuery) -> ControlFlow<()> {
            let key = scope_key(query);
            if !self.found.iter().any(|(seen, ..)| *seen == key) {
                let mut selects = Vec::new();
                body_selects(&query.body, &mut selects);
                let froms = selects.iter().map(|select| select.from.clone()).collect();
                let aliases = selects.iter().flat_map(|s| select_aliases(s)).collect();
                self.found.push((key, froms, aliases));
            }
            ControlFlow::Continue(())
        }
    }
    let mut collect = Collect { found: Vec::new() };
    for expr in exprs {
        let _ = Visit::visit(*expr, &mut collect);
    }
    let ctes = HashMap::new();
    let mut scopes = HashMap::new();
    for (key, froms, aliases) in collect.found {
        let mut qualifiers = Vec::new();
        let mut columns = Some(Schema::new(Vec::new()));
        for from in &froms {
            qualifiers.extend(join_qualifiers(db, from));
            for table in from {
                let left = columns.clone().unwrap_or_default();
                match Box::pin(static_from_item_schema(db, table, &left, None, &ctes)).await {
                    Ok(schema) => {
                        columns = columns.map(|columns| combined_join_schema(&columns, &schema));
                    }
                    Err(_) => columns = None,
                }
            }
        }
        scopes.insert(
            key,
            NameScope {
                qualifiers,
                columns,
                aliases,
            },
        );
    }
    scopes
}

/// How `HAVING` reads a bare name (see [`GroupRefs`]).
struct HavingNames {
    /// The select list's aliased items, by alias.
    aliases: Vec<(String, Expr)>,
    /// The columns `GROUP BY` names.
    group_columns: Vec<Expr>,
}

impl HavingNames {
    fn alias_of(&self, name: &str) -> Option<&Expr> {
        self.aliases
            .iter()
            .find(|(alias, _)| predicate::identifier_eq(alias, name))
            .map(|(_, expr)| expr)
    }

    fn group_column(&self, name: &str) -> Option<&Expr> {
        self.group_columns.iter().find(|expr| {
            let last = match expr {
                Expr::Identifier(ident) => Some(ident),
                Expr::CompoundIdentifier(parts) => parts.last(),
                _ => None,
            };
            last.is_some_and(|ident| predicate::identifier_eq(&ident.value, name))
        })
    }
}

/// The derived table of [`over_group_subqueries`].
const ROWS: &str = "__elyra_rows";

/// `expr`'s name as an item of the groups' query, `__elyra_g<k>`; added to
/// `hidden` if it is not one yet.
fn hidden_name(hidden: &mut Vec<Expr>, expr: &Expr) -> Expr {
    let at = match hidden.iter().position(|seen| seen == expr) {
        Some(at) => at,
        None => {
            hidden.push(expr.clone());
            hidden.len() - 1
        }
    };
    Expr::Identifier(Ident::new(format!("__elyra_g{at}")))
}

/// Whether `expr` names no column outside its subqueries.
fn names_no_column(expr: &Expr) -> bool {
    !immediate_column_references(expr)
        .iter()
        .any(|reference| matches!(reference, Expr::Identifier(_) | Expr::CompoundIdentifier(_)))
}

/// The select blocks of a query's body, to change.
fn body_selects_mut<'q>(body: &'q mut SetExpr, out: &mut Vec<&'q mut Select>) {
    match body {
        SetExpr::Select(select) => out.push(select),
        SetExpr::SetOperation { left, right, .. } => {
            body_selects_mut(left, out);
            body_selects_mut(right, out);
        }
        SetExpr::Query(query) => body_selects_mut(&mut query.body, out),
        _ => {}
    }
}

/// Rewrites an expression of the outer query to read the group: what it
/// reads of a group becomes `__elyra_g<k>`, the `k`th item of the groups'
/// query (`hidden`). In the outer query that is every aggregate and every
/// column outside one; inside its subqueries, every column of the outer
/// query and every aggregate of it -- one whose columns are all the outer
/// query's, which MySQL computes over the outer query's groups.
struct GroupRefs<'a> {
    hidden: &'a mut Vec<Expr>,
    /// Output names that the outer query's `ORDER BY` reads as they are.
    keep: &'a [String],
    /// For `HAVING`: how a bare name of the outer query is read.
    having: Option<&'a HavingNames>,
    /// Set when a bare name in `HAVING` read a `GROUP BY` column where the
    /// select list has another item by that name.
    having_took_column: bool,
    /// Set when an aggregate of the outer query was found in a subquery.
    outer_aggregate: bool,
    outer: &'a NameScope,
    scopes: &'a HashMap<String, NameScope>,
    /// The subqueries the visit is inside, innermost last.
    stack: Vec<Option<&'a NameScope>>,
    /// For each subquery of `stack`: the roots of its `GROUP BY`, `HAVING`
    /// and `ORDER BY` expressions, where its select-list aliases are names,
    /// and how deep the visit is inside them.
    alias_clauses: Vec<(Vec<*const Expr>, usize)>,
    /// Depth inside window functions of the outer query, whose names are
    /// the tables' (`keep` is for `ORDER BY`'s own names).
    windows: usize,
    /// For [`over_group_subqueries`]: only columns are read, aggregates are
    /// left to be computed over them, and these expressions of `GROUP BY` are
    /// read as columns too.
    rows: Option<&'a [Expr]>,
}

impl<'a> GroupRefs<'a> {
    fn new(
        hidden: &'a mut Vec<Expr>,
        outer: &'a NameScope,
        scopes: &'a HashMap<String, NameScope>,
    ) -> Self {
        GroupRefs {
            hidden,
            keep: &[],
            having: None,
            having_took_column: false,
            outer_aggregate: false,
            outer,
            scopes,
            stack: Vec::new(),
            alias_clauses: Vec::new(),
            windows: 0,
            rows: None,
        }
    }

    fn name(&mut self, expr: &Expr) -> Expr {
        let name = hidden_name(self.hidden, expr);
        match (name, self.rows) {
            (Expr::Identifier(name), Some(_)) => {
                Expr::CompoundIdentifier(vec![Ident::new(ROWS), name])
            }
            (name, _) => name,
        }
    }

    /// `expr`, an expression of the outer query, read from the group.
    fn hide(&mut self, expr: &Expr) -> Expr {
        let mut expr = expr.clone();
        let mut inner = GroupRefs::new(self.hidden, self.outer, self.scopes);
        let _ = VisitMut::visit(&mut expr, &mut inner);
        self.outer_aggregate |= inner.outer_aggregate;
        expr
    }

    /// The query block a column reference inside a subquery names: 0 for
    /// the outer query, `n` for the `n`th subquery in. `None` when it is
    /// not known, which leaves the name to the subquery.
    fn level(&self, expr: &Expr) -> Option<usize> {
        match expr {
            Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
                let qualifier = &parts[..parts.len() - 1];
                for (at, scope) in self.stack.iter().enumerate().rev() {
                    if (*scope)?.has_qualifier(qualifier) {
                        return Some(at + 1);
                    }
                }
                self.outer.has_qualifier(qualifier).then_some(0)
            }
            Expr::Identifier(ident) => {
                if ident.value.starts_with("__elyra_") || ident.quote_style == Some('"') {
                    return None;
                }
                for (at, scope) in self.stack.iter().enumerate().rev() {
                    let aliases = self.alias_clauses[at].1 > 0;
                    if (*scope)?.has_column(&ident.value, aliases)? {
                        return Some(at + 1);
                    }
                }
                (self.outer.has_column(&ident.value, false) == Some(true)).then_some(0)
            }
            _ => None,
        }
    }

    /// Whether `aggregate`, inside a subquery, is the outer query's: it has
    /// columns, and they are all the outer query's (MySQL computes an
    /// aggregate in the innermost query block its columns name).
    fn is_outer_aggregate(&self, aggregate: &Expr) -> bool {
        struct Refs<'v, 'a> {
            visitor: &'v GroupRefs<'a>,
            any: bool,
            outer_only: bool,
        }
        impl Visitor for Refs<'_, '_> {
            type Break = ();
            fn pre_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
                self.outer_only = false;
                ControlFlow::Break(())
            }
            fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
                if matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                    if self.visitor.level(expr) == Some(0) {
                        self.any = true;
                    } else {
                        self.outer_only = false;
                        return ControlFlow::Break(());
                    }
                }
                ControlFlow::Continue(())
            }
        }
        let mut refs = Refs {
            visitor: self,
            any: false,
            outer_only: true,
        };
        let _ = Visit::visit(aggregate, &mut refs);
        refs.any && refs.outer_only
    }

    /// Whether a bare name of the outer query can be a column (of its FROM,
    /// or an alias of its select list): not a word a function takes as an
    /// argument (`TIMESTAMPDIFF(DAY, ...)`, `GET_FORMAT(DATE, ...)`), which
    /// the parse leaves a name.
    fn may_be_column(&self, ident: &Ident) -> bool {
        if ident.quote_style.is_some() {
            return true;
        }
        if self
            .having
            .is_some_and(|names| names.alias_of(&ident.value).is_some())
        {
            return true;
        }
        match self.outer.has_column(&ident.value, true) {
            Some(known) => known,
            None => !is_unit_word(&ident.value),
        }
    }

    /// A bare name of the outer query's `HAVING`, as MySQL reads it: a
    /// column `GROUP BY` names, when the select list's item by the name is
    /// not that column (MySQL warns 1052); else the select list's item;
    /// else the tables' column.
    fn having_name(&mut self, names: &HavingNames, expr: &Expr, name: &str) -> Expr {
        let item = names.alias_of(name);
        match names.group_column(name) {
            Some(column) if item.is_some_and(|item| item != column) => {
                self.having_took_column = true;
                self.hide(column)
            }
            Some(column) if item.is_none() => self.hide(column),
            _ => match item {
                Some(item) => Expr::Nested(Box::new(self.hide(item))),
                None => self.hide(expr),
            },
        }
    }
}

impl VisitorMut for GroupRefs<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut SqlQuery) -> ControlFlow<()> {
        let scope = self.scopes.get(&scope_key(query));
        self.stack.push(scope);
        let mut roots: Vec<*const Expr> = Vec::new();
        if let Some(order_by) = &query.order_by {
            roots.extend(order_by.exprs.iter().map(|o| &o.expr as *const Expr));
        }
        let mut selects = Vec::new();
        body_selects(&query.body, &mut selects);
        for select in selects {
            roots.extend(select.having.iter().map(|h| h as *const Expr));
            if let GroupByExpr::Expressions(exprs, _) = &select.group_by {
                roots.extend(exprs.iter().map(|e| e as *const Expr));
            }
        }
        self.alias_clauses.push((roots, 0));
        if self.rows.is_some() {
            return ControlFlow::Continue(());
        }
        // An aggregate that names no column where the subquery takes none
        // (its WHERE, its GROUP BY: `WHERE u.k = COUNT(*)`) is the outer
        // query's, as in MySQL.
        struct Bare<'h> {
            hidden: &'h mut Vec<Expr>,
            depth: usize,
            found: bool,
        }
        impl VisitorMut for Bare<'_> {
            type Break = ();
            fn pre_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
                self.depth += 1;
                ControlFlow::Continue(())
            }
            fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
                self.depth -= 1;
                ControlFlow::Continue(())
            }
            fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
                if self.depth == 0 && is_group_aggregate(expr) && names_no_column(expr) {
                    *expr = hidden_name(self.hidden, expr);
                    self.found = true;
                }
                ControlFlow::Continue(())
            }
        }
        let mut bare = Bare {
            hidden: self.hidden,
            depth: 0,
            found: false,
        };
        let mut selects = Vec::new();
        body_selects_mut(&mut query.body, &mut selects);
        for select in selects {
            if let Some(selection) = select.selection.as_mut() {
                let _ = VisitMut::visit(selection, &mut bare);
            }
            if let GroupByExpr::Expressions(exprs, _) = &mut select.group_by {
                for expr in exprs {
                    let _ = VisitMut::visit(expr, &mut bare);
                }
            }
        }
        self.outer_aggregate |= bare.found;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
        self.stack.pop();
        self.alias_clauses.pop();
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if self.stack.is_empty() && matches!(expr, Expr::Function(f) if f.over.is_some()) {
            self.windows -= 1;
        }
        let at = expr as *const Expr;
        if let Some((roots, depth)) = self.alias_clauses.last_mut() {
            if roots.contains(&at) {
                *depth -= 1;
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if self.stack.is_empty() && matches!(expr, Expr::Function(f) if f.over.is_some()) {
            self.windows += 1;
        }
        let at = expr as *const Expr;
        if let Some((roots, depth)) = self.alias_clauses.last_mut() {
            if roots.contains(&at) {
                *depth += 1;
            }
        }
        if self.stack.is_empty() && self.rows.is_some_and(|groups| groups.contains(expr)) {
            *expr = self.name(expr);
            return ControlFlow::Continue(());
        }
        let aggregate = self.rows.is_none() && is_group_aggregate(expr);
        if !self.stack.is_empty() {
            let hide = if aggregate {
                let outer = self.is_outer_aggregate(expr);
                self.outer_aggregate |= outer;
                outer
            } else {
                matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_))
                    && self.level(expr) == Some(0)
            };
            if hide {
                *expr = self.name(expr);
            }
            return ControlFlow::Continue(());
        }
        if aggregate {
            *expr = self.name(expr);
            return ControlFlow::Continue(());
        }
        match expr {
            Expr::Identifier(ident)
                if ident.quote_style != Some('"')
                    && !ident.value.starts_with("__elyra_")
                    && self.may_be_column(ident) =>
            {
                if let Some(names) = self.having {
                    let name = ident.value.clone();
                    let original = expr.clone();
                    *expr = self.having_name(names, &original, &name);
                } else if self.windows > 0
                    || !self
                        .keep
                        .iter()
                        .any(|name| predicate::identifier_eq(name, &ident.value))
                {
                    *expr = self.name(expr);
                }
            }
            // An outer query's column is not the tables'.
            Expr::CompoundIdentifier(_) if self.rows.is_some() && self.level(expr) != Some(0) => {}
            Expr::CompoundIdentifier(_) => *expr = self.name(expr),
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

/// A word MySQL's functions take as an argument where it parses a name: an
/// interval unit (`TIMESTAMPDIFF(DAY, ...)`) or a temporal type
/// (`GET_FORMAT(DATE, ...)`).
fn is_unit_word(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "microsecond",
        "second",
        "minute",
        "hour",
        "day",
        "week",
        "month",
        "quarter",
        "year",
        "second_microsecond",
        "minute_microsecond",
        "minute_second",
        "hour_microsecond",
        "hour_second",
        "hour_minute",
        "day_microsecond",
        "day_second",
        "day_minute",
        "day_hour",
        "year_month",
        "date",
        "time",
        "datetime",
        "timestamp",
    ];
    WORDS.iter().any(|word| word.eq_ignore_ascii_case(name))
}

/// Whether `expr` has a group aggregate inside one of its subqueries.
pub(super) fn has_aggregate_in_subquery(expr: &Expr) -> bool {
    group_aggregate_at(expr, true)
}

/// Whether `expr` has a group aggregate outside its subqueries (`inside`
/// false) or inside one (`inside` true).
fn group_aggregate_at(expr: &Expr, inside: bool) -> bool {
    struct Find {
        depth: usize,
        inside: bool,
    }
    impl Visitor for Find {
        type Break = ();
        fn pre_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if (self.depth > 0) == self.inside && is_group_aggregate(expr) {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    Visit::visit(expr, &mut Find { depth: 0, inside }).is_break()
}

/// Whether a subquery in `node` reads the group (an `__elyra_g<k>` inside
/// one of its queries).
fn reads_group(node: &Expr) -> bool {
    struct Find {
        depth: usize,
    }
    impl Visitor for Find {
        type Break = ();
        fn pre_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match expr {
                Expr::Identifier(ident)
                    if self.depth > 0 && ident.value.starts_with("__elyra_g") =>
                {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            }
        }
    }
    Visit::visit(node, &mut Find { depth: 0 }).is_break()
}

/// `node` with the group's values put in for the `__elyra_g<k>` its
/// subqueries read. Its own (outer) part keeps the names, read from the row
/// with their types.
fn with_group_values(node: &Expr, schema: &Schema, row: &[Value]) -> Expr {
    struct Put<'r> {
        schema: &'r Schema,
        row: &'r [Value],
        depth: usize,
    }
    impl VisitorMut for Put<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if self.depth == 0 {
                return ControlFlow::Continue(());
            }
            if let Expr::Identifier(ident) = expr {
                let at = ident
                    .value
                    .strip_prefix("__elyra_g")
                    .and_then(|k| k.parse::<usize>().ok());
                let group = at.and_then(|at| self.row.get(at).zip(self.schema.columns.get(at)));
                if let Some((value, column)) = group {
                    *expr = column_value_to_expr(value, column);
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut node = node.clone();
    let _ = VisitMut::visit(
        &mut node,
        &mut Put {
            schema,
            row,
            depth: 0,
        },
    );
    node
}

/// The subqueries of `expr` that are not inside another, each once.
fn top_subqueries(expr: &Expr, out: &mut Vec<Expr>) {
    struct Find<'o> {
        out: &'o mut Vec<Expr>,
        depth: usize,
    }
    impl Visitor for Find<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &SqlQuery) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if self.depth == 0 && is_subquery_node(expr) && !self.out.contains(expr) {
                self.out.push(expr.clone());
            }
            // The subqueries it reads as rows are its own, not values.
            self.depth += usize::from(reads_subqueries(expr));
            ControlFlow::Continue(())
        }
        fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            self.depth -= usize::from(reads_subqueries(expr));
            ControlFlow::Continue(())
        }
    }
    let _ = Visit::visit(expr, &mut Find { out, depth: 0 });
}

/// `expr` with each subquery that is one of `nodes` replaced by
/// `replacement(k)` for its position `k`, and each in `once` by its value.
fn replace_subqueries(
    expr: &Expr,
    nodes: &[Expr],
    replacement: &dyn Fn(usize) -> Expr,
    once: &[(Expr, Expr)],
) -> Expr {
    struct Put<'r> {
        nodes: &'r [Expr],
        replacement: &'r dyn Fn(usize) -> Expr,
        once: &'r [(Expr, Expr)],
        depth: usize,
    }
    impl VisitorMut for Put<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if self.depth == 0 && is_subquery_node(expr) {
                if let Some(at) = self.nodes.iter().position(|node| node == expr) {
                    *expr = (self.replacement)(at);
                } else if let Some((_, value)) = self.once.iter().find(|(node, _)| node == expr) {
                    *expr = value.clone();
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut expr = expr.clone();
    let _ = VisitMut::visit(
        &mut expr,
        &mut Put {
            nodes,
            replacement,
            once,
            depth: 0,
        },
    );
    expr
}

/// Whether a derived table is one MySQL merges into the query that reads it
/// (a view or CTE too, which are derived tables here): one select over
/// tables, without grouping, aggregates, windows, `DISTINCT` or `LIMIT`.
fn merged_derived(query: &SqlQuery) -> bool {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return false;
    };
    query.with.is_none()
        && query.limit.is_none()
        && query.offset.is_none()
        && query.fetch.is_none()
        && select.distinct.is_none()
        && select.having.is_none()
        && !select.from.is_empty()
        && matches!(&select.group_by, GroupByExpr::Expressions(exprs, _) if exprs.is_empty())
        && !projection_has_window(&select.projection)
        && !aggregate::projection_has_aggregate(&select.projection)
}

/// Whether column `name` of `relation` is a merged derived table's column
/// defined there as a plain column (through merged derived tables in it).
fn merged_plain_column(relation: &TableFactor, name: &str) -> bool {
    let TableFactor::Derived {
        subquery, alias, ..
    } = relation
    else {
        return false;
    };
    if !merged_derived(subquery) {
        return false;
    }
    let SetExpr::Select(select) = subquery.body.as_ref() else {
        return false;
    };
    let renamed = alias.as_ref().map_or(&[][..], |alias| &alias.columns[..]);
    let item = if renamed.is_empty() {
        select.projection.iter().find_map(|item| match item {
            SelectItem::ExprWithAlias { expr, alias } => {
                predicate::identifier_eq(&alias.value, name).then_some(expr)
            }
            SelectItem::UnnamedExpr(expr) => match expr {
                Expr::Identifier(ident) => {
                    predicate::identifier_eq(&ident.value, name).then_some(expr)
                }
                Expr::CompoundIdentifier(parts) => parts
                    .last()
                    .filter(|ident| predicate::identifier_eq(&ident.value, name))
                    .map(|_| expr),
                _ => None,
            },
            _ => None,
        })
    } else {
        if select.projection.iter().any(|item| {
            !matches!(
                item,
                SelectItem::UnnamedExpr(_) | SelectItem::ExprWithAlias { .. }
            )
        }) {
            return false;
        }
        renamed
            .iter()
            .position(|column| predicate::identifier_eq(&column.name.value, name))
            .and_then(|at| select.projection.get(at))
            .and_then(|item| match item {
                SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                    Some(expr)
                }
                _ => None,
            })
    };
    let Some(item) = item else {
        // A `*`: the inner relations' columns, plain when they are tables'.
        return select.projection.iter().any(|item| {
            matches!(
                item,
                SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
            )
        }) && select.from.iter().all(|table| {
            table.joins.is_empty() && matches!(table.relation, TableFactor::Table { .. })
        });
    };
    plain_column_in(item, &select.from)
}

/// Whether output column `at` (named `name`) of `query`, a derived table,
/// view or CTE, is one MySQL merges and defines there as a plain column: to
/// `GROUP BY name`, a select-list alias over it takes the name (see
/// `alias_over_column`). For `ONLY_FULL_GROUP_BY`'s check, which reads the
/// statement before views and CTEs are put in.
pub(crate) fn merged_output_is_plain(query: &SqlQuery, at: usize, name: &str) -> bool {
    if !merged_derived(query) {
        return false;
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return false;
    };
    let wildcard = select.projection.iter().any(|item| {
        matches!(
            item,
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
        )
    });
    if !wildcard {
        return match select.projection.get(at) {
            Some(SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) => {
                plain_column_in(expr, &select.from)
            }
            _ => false,
        };
    }
    let derived = TableFactor::Derived {
        lateral: false,
        subquery: Box::new(query.clone()),
        alias: None,
    };
    merged_plain_column(&derived, name)
}

/// Whether `expr` is a plain column of a relation of `from`: a table's, or
/// a merged derived table's plain one.
fn plain_column_in(expr: &Expr, from: &[TableWithJoins]) -> bool {
    let (qualifier, name) = match expr {
        Expr::Nested(inner) => return plain_column_in(inner, from),
        Expr::Identifier(ident) => (None, &ident.value),
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
            (parts.get(parts.len() - 2), &parts[parts.len() - 1].value)
        }
        _ => return false,
    };
    let mut relations = Vec::new();
    for_each_relation(from, &mut |relation| relations.push(relation));
    let named = |relation: &TableFactor, qualifier: &Ident| match relation {
        TableFactor::Table { name, alias, .. } => match alias {
            Some(alias) => predicate::identifier_eq(&alias.name.value, &qualifier.value),
            None => name
                .0
                .last()
                .is_some_and(|last| predicate::identifier_eq(&last.value, &qualifier.value)),
        },
        TableFactor::Derived {
            alias: Some(alias), ..
        } => predicate::identifier_eq(&alias.name.value, &qualifier.value),
        _ => false,
    };
    let relation = match qualifier {
        Some(qualifier) => relations
            .iter()
            .find(|relation| named(relation, qualifier))
            .copied(),
        None if relations.len() == 1 => Some(relations[0]),
        // A bare name over several relations: plain when they are all
        // tables.
        None => {
            return relations
                .iter()
                .all(|relation| matches!(relation, TableFactor::Table { .. }))
        }
    };
    match relation {
        Some(TableFactor::Table { .. }) => true,
        Some(relation @ TableFactor::Derived { .. }) => merged_plain_column(relation, name),
        _ => false,
    }
}

/// Whether select-list item `item` is, to MySQL's `GROUP BY name` and
/// `HAVING name`, the item by its alias over a column of the FROM by that
/// name: a column of a derived table (a view, a CTE) that MySQL merges,
/// defined there as a plain column. Any other item -- an expression, a
/// table's own column -- leaves the name to the FROM's column.
fn alias_over_column(item: &Expr, from: &[TableWithJoins]) -> bool {
    let (qualifier, name) = match item {
        Expr::Identifier(ident) => (None, &ident.value),
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
            (parts.get(parts.len() - 2), &parts[parts.len() - 1].value)
        }
        _ => return false,
    };
    let mut relations = Vec::new();
    for_each_relation(from, &mut |relation| relations.push(relation));
    let derived: Vec<&TableFactor> = relations
        .iter()
        .copied()
        .filter(|relation| match (relation, qualifier) {
            (
                TableFactor::Derived {
                    alias: Some(alias), ..
                },
                Some(qualifier),
            ) => predicate::identifier_eq(&alias.name.value, &qualifier.value),
            (TableFactor::Derived { .. }, None) => true,
            _ => false,
        })
        .collect();
    // A bare name: the one derived table that has it, when no table could.
    if qualifier.is_none()
        && relations
            .iter()
            .any(|relation| !matches!(relation, TableFactor::Derived { .. }))
    {
        return false;
    }
    let with_column: Vec<&TableFactor> = derived
        .into_iter()
        .filter(|relation| derived_has_column(relation, name))
        .collect();
    matches!(with_column.as_slice(), [relation] if merged_plain_column(relation, name))
}

/// Whether derived table `relation` has an output column `name`.
fn derived_has_column(relation: &TableFactor, name: &str) -> bool {
    let TableFactor::Derived {
        subquery, alias, ..
    } = relation
    else {
        return false;
    };
    if let Some(alias) = alias {
        if !alias.columns.is_empty() {
            return alias
                .columns
                .iter()
                .any(|column| predicate::identifier_eq(&column.name.value, name));
        }
    }
    let SetExpr::Select(select) = subquery.body.as_ref() else {
        return false;
    };
    select.projection.iter().any(|item| match item {
        SelectItem::ExprWithAlias { alias, .. } => predicate::identifier_eq(&alias.value, name),
        SelectItem::UnnamedExpr(Expr::Identifier(ident)) => {
            predicate::identifier_eq(&ident.value, name)
        }
        SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => parts
            .last()
            .is_some_and(|ident| predicate::identifier_eq(&ident.value, name)),
        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => true,
        _ => false,
    })
}

fn is_number(expr: &Expr) -> bool {
    matches!(expr, Expr::Value(sqlparser::ast::Value::Number(..)))
}

/// A query whose `GROUP BY` has a subquery, or names an item with one
/// (`SELECT (SELECT MAX(u.n) FROM u WHERE u.t_id = t.id) AS m, COUNT(*) FROM
/// t GROUP BY m`): the same over a derived table of its rows, which has the
/// subquery computed as a column to group by, and the columns the rest
/// reads. `None` for any other query, and where the columns of its FROM are
/// not known without running it.
pub(super) async fn over_group_subqueries(
    db: &Session,
    query: &SqlQuery,
    select: &Select,
) -> Result<Option<SqlQuery>> {
    let GroupByExpr::Expressions(group_by, modifiers) = &select.group_by else {
        return Ok(None);
    };
    let alias_of = |expr: &Expr| -> Option<&Expr> {
        let ident = match expr {
            Expr::Identifier(ident) => ident,
            Expr::Nested(inner) => match inner.as_ref() {
                Expr::Identifier(ident) => ident,
                _ => return None,
            },
            _ => return None,
        };
        select.projection.iter().find_map(|item| match item {
            SelectItem::ExprWithAlias { expr, alias }
                if predicate::identifier_eq(&alias.value, &ident.value) =>
            {
                Some(expr)
            }
            _ => None,
        })
    };
    if !group_by
        .iter()
        .any(|expr| expr_has_subquery(expr) || alias_of(expr).is_some_and(expr_has_subquery))
    {
        return Ok(None);
    }
    let ctes = HashMap::new();
    let mut source = Schema::new(Vec::new());
    for table in &select.from {
        match Box::pin(static_from_item_schema(db, table, &source, None, &ctes)).await {
            Ok(schema) => source = combined_join_schema(&source, &schema),
            Err(_) => return Ok(None),
        }
    }
    // What each `GROUP BY` item is: the select list's by its alias where the
    // tables have no column by the name (or MySQL takes the item over it).
    let groups: Vec<Expr> = group_by
        .iter()
        .map(|expr| {
            let Some(item) = alias_of(expr) else {
                return expr.clone();
            };
            let column = match expr {
                Expr::Nested(inner) => inner,
                other => other,
            };
            let is_column = matches!(column, Expr::Identifier(ident)
                if predicate::resolve_index_parts(std::slice::from_ref(ident), &source).is_ok());
            if is_column && !alias_over_column(item, &select.from) {
                return expr.clone();
            }
            item.clone()
        })
        .collect();
    if !groups.iter().any(expr_has_subquery) {
        return Ok(None);
    }
    // A number too, by the alias of its item (`SELECT 3 AS v, (SELECT ...)
    // AS m ... GROUP BY v, m`): written in `GROUP BY` it is a position.
    let computed: Vec<Expr> = groups
        .iter()
        .zip(group_by)
        .filter(|(group, written)| {
            expr_has_subquery(group) || (is_number(group) && !is_number(written))
        })
        .map(|(group, _)| group.clone())
        .collect();
    let mut order = query.order_by.clone();
    let mut outer = crate::windowspec::inline_named_windows(
        select,
        order
            .iter_mut()
            .flat_map(|order| &mut order.exprs)
            .map(|o| &mut o.expr),
    )?;
    outer.named_window = Vec::new();
    outer.projection = expand_projection_stars(&outer.projection, &source);
    let outer_scope = NameScope {
        qualifiers: join_qualifiers(db, &select.from),
        columns: Some(source),
        aliases: Vec::new(),
    };
    let mut all: Vec<&Expr> = groups.iter().collect();
    for item in &select.projection {
        if let SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } = item {
            all.push(expr);
        }
    }
    all.extend(select.having.as_ref());
    all.extend(
        query
            .order_by
            .iter()
            .flat_map(|order| order.exprs.iter().map(|o| &o.expr)),
    );
    let scopes = subquery_scopes(db, &all).await;
    // An aggregate of this query is not one of its groups, in a subquery of
    // the item either (`(SELECT SUM(t.a)) AS m`).
    for (written, expr) in group_by.iter().zip(&groups) {
        let mut unused = Vec::new();
        let mut refs = GroupRefs::new(&mut unused, &outer_scope, &scopes);
        let _ = VisitMut::visit(&mut expr.clone(), &mut refs);
        if refs.outer_aggregate || group_aggregate_at(expr, false) {
            let name = select.projection.iter().find_map(|item| match item {
                SelectItem::ExprWithAlias { expr: item, alias } if item == expr => {
                    Some(alias.value.clone())
                }
                _ => None,
            });
            return Err(Error::CantGroupOn(
                name.unwrap_or_else(|| written.to_string()),
            ));
        }
    }

    let mut columns: Vec<Expr> = Vec::new();
    let mut read = |expr: &mut Expr, keep: &[String]| {
        let mut refs = GroupRefs::new(&mut columns, &outer_scope, &scopes);
        refs.rows = Some(&computed);
        refs.keep = keep;
        let _ = VisitMut::visit(expr, &mut refs);
    };
    // Each item keeps the name it has.
    let mut items: Vec<(String, Expr)> = Vec::with_capacity(outer.projection.len());
    for item in &mut outer.projection {
        let (name, mut expr) = match item {
            SelectItem::UnnamedExpr(expr) => {
                let name = ident_name(expr)
                    .map(str::to_owned)
                    .unwrap_or_else(|| expr.to_string());
                (name, expr.clone())
            }
            SelectItem::ExprWithAlias { expr, alias } => (alias.value.clone(), expr.clone()),
            _ => return Ok(None),
        };
        read(&mut expr, &[]);
        *item = SelectItem::ExprWithAlias {
            expr: expr.clone(),
            alias: Ident::with_quote('`', name.clone()),
        };
        items.push((name, expr));
    }
    let mut group_exprs = groups.clone();
    for expr in &mut group_exprs {
        read(expr, &[]);
    }
    let names: Vec<String> = items.iter().map(|(name, _)| name.clone()).collect();
    if let Some(having) = &mut outer.having {
        // A name is the select list's, but for a column `GROUP BY` names.
        let own: Vec<String> = names
            .iter()
            .filter(|name| {
                !groups.iter().any(|group| {
                    let column = match group {
                        Expr::Identifier(ident) => Some(ident),
                        Expr::CompoundIdentifier(parts) => parts.last(),
                        _ => None,
                    };
                    column.is_some_and(|c| predicate::identifier_eq(&c.value, name))
                })
            })
            .cloned()
            .collect();
        read(having, &own);
    }
    for o in order.iter_mut().flat_map(|order| &mut order.exprs) {
        if matches!(&o.expr, Expr::Identifier(_)) {
            read(&mut o.expr, &names);
            continue;
        }
        // Inside an expression a name is the tables' first, and then the
        // item's by it.
        let own: Vec<String> = names
            .iter()
            .filter(|name| outer_scope.has_column(name, false) != Some(true))
            .cloned()
            .collect();
        read(&mut o.expr, &own);
        o.expr = map_expr(&o.expr, &|e| match e {
            Expr::Identifier(ident) => items
                .iter()
                .find(|(name, _)| predicate::identifier_eq(name, &ident.value))
                .map(|(_, expr)| Expr::Nested(Box::new(expr.clone()))),
            _ => None,
        });
    }

    let mut rows = select.clone();
    rows.distinct = None;
    rows.having = None;
    rows.named_window = Vec::new();
    rows.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
    rows.projection = columns
        .into_iter()
        .enumerate()
        .map(|(at, expr)| SelectItem::ExprWithAlias {
            expr,
            alias: Ident::new(format!("__elyra_g{at}")),
        })
        .collect();
    let mut derived = query.clone();
    derived.order_by = None;
    derived.limit = None;
    derived.offset = None;
    *derived.body = SetExpr::Select(Box::new(rows));

    outer.selection = None;
    outer.group_by = GroupByExpr::Expressions(group_exprs, modifiers.clone());
    outer.from = vec![TableWithJoins {
        relation: TableFactor::Derived {
            lateral: false,
            subquery: Box::new(derived),
            alias: Some(TableAlias {
                name: Ident::new(ROWS),
                columns: Vec::new(),
            }),
        },
        joins: Vec::new(),
    }];
    let mut grouped = query.clone();
    grouped.locks = Vec::new();
    grouped.order_by = order;
    *grouped.body = SetExpr::Select(Box::new(outer));
    Ok(Some(grouped))
}

/// A query computed over its groups: a grouped query (by `GROUP BY`, an
/// aggregate, or an aggregate of it inside one of its subqueries) with
/// window functions, with a subquery that reads the group, or with a name
/// `GROUP BY` or `HAVING` reads otherwise than the grouped paths do; or a
/// query with window functions over anything but one stored table's rows (a
/// join, a derived table, a view, a CTE, no FROM), or with a subquery or a
/// `HAVING`. MySQL computes the windows, the subqueries, `HAVING` and `ORDER
/// BY` over the groups -- one row a group, after `HAVING` and `WITH ROLLUP`
/// -- or over the rows when there are none, which are read here as groups
/// are: by a query of the columns the rest needs.
///
/// `None` for any other query, which the other paths take.
pub(super) async fn over_groups(
    db: &Session,
    vindex: &VectorRegistry,
    query: &SqlQuery,
    select: &Select,
    offset: usize,
    limit: Option<usize>,
) -> Result<Option<QueryResult>> {
    let mut order: Vec<OrderByExpr> = query
        .order_by
        .as_ref()
        .map(|order_by| order_by.exprs.clone())
        .unwrap_or_default();
    let items: Vec<&Expr> = select
        .projection
        .iter()
        .filter_map(|item| match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => Some(expr),
            _ => None,
        })
        .collect();
    let mut exprs: Vec<&Expr> = items.clone();
    exprs.extend(select.having.as_ref());
    exprs.extend(order.iter().map(|o| &o.expr));
    let windowed =
        projection_has_window(&select.projection) || order.iter().any(|o| expr_has_window(&o.expr));
    let subqueries = exprs.iter().any(|expr| {
        let mut found = Vec::new();
        top_subqueries(expr, &mut found);
        !found.is_empty()
    });
    let group_by: &[Expr] = match &select.group_by {
        GroupByExpr::Expressions(exprs, _) => exprs,
        GroupByExpr::All(_) => return Ok(None),
    };
    let aliases: Vec<(String, Expr)> = select
        .projection
        .iter()
        .filter_map(|item| match item {
            SelectItem::ExprWithAlias { expr, alias } if !expr_has_window(expr) => {
                Some((alias.value.clone(), expr.clone()))
            }
            _ => None,
        })
        .collect();
    let alias_of = |name: &str| {
        aliases
            .iter()
            .find(|(alias, _)| predicate::identifier_eq(alias, name))
            .map(|(_, expr)| expr)
    };
    // A bare name that `GROUP BY` or `HAVING` reads where the grouped paths
    // read it otherwise: `GROUP BY name` over a derived table (a view, a
    // CTE) whose select-list item `name` MySQL may take over the column
    // (see `alias_over_column`), and `HAVING name` where `GROUP BY` names a
    // column `name` and the select list gives the name to an item.
    let bare = |expr: &Expr| match expr {
        Expr::Identifier(ident) => Some(ident.value.clone()),
        Expr::Nested(inner) => match inner.as_ref() {
            Expr::Identifier(ident) => Some(ident.value.clone()),
            _ => None,
        },
        _ => None,
    };
    let mut derived_from = false;
    for_each_relation(&select.from, &mut |relation| {
        derived_from |= matches!(relation, TableFactor::Derived { .. });
    });
    let group_column_named = |name: &str| {
        group_by.iter().any(|expr| {
            let last = match expr {
                Expr::Identifier(ident) => Some(ident),
                Expr::CompoundIdentifier(parts) => parts.last(),
                _ => None,
            };
            last.is_some_and(|ident| predicate::identifier_eq(&ident.value, name))
        })
    };
    let having_names_column = select.having.as_ref().is_some_and(|having| {
        let found = std::cell::Cell::new(false);
        let _ = map_expr(having, &|candidate| {
            if let Expr::Identifier(ident) = candidate {
                if alias_of(&ident.value).is_some() && group_column_named(&ident.value) {
                    found.set(true);
                }
            }
            if is_subquery_node(candidate) || is_group_aggregate(candidate) {
                return Some(candidate.clone());
            }
            None
        });
        found.get()
    });
    // `HAVING name` of a column `GROUP BY` names that the select list does
    // not have (no `*`, no item or alias by the name): the grouped paths
    // read HAVING over the select list's columns only.
    let having_hidden_column = !select.projection.iter().any(|item| {
        matches!(
            item,
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
        )
    }) && select.having.as_ref().is_some_and(|having| {
        let found = std::cell::Cell::new(false);
        let _ = map_expr(having, &|candidate| {
            if let Expr::Identifier(ident) = candidate {
                let name = &ident.value;
                let item_named = items.iter().any(|item| match item {
                    Expr::Identifier(item) => predicate::identifier_eq(&item.value, name),
                    Expr::CompoundIdentifier(parts) => parts
                        .last()
                        .is_some_and(|last| predicate::identifier_eq(&last.value, name)),
                    _ => false,
                });
                if alias_of(name).is_none() && !item_named && group_column_named(name) {
                    found.set(true);
                }
            }
            // `HAVING t.name` of a column `GROUP BY` names that is not an
            // item of the select list as written (`SELECT COUNT(*) ... GROUP
            // BY t.c HAVING t.c > 1`).
            if let Expr::CompoundIdentifier(parts) = candidate {
                let same = |item: &&Expr| match item {
                    Expr::CompoundIdentifier(item) => {
                        item.len() == parts.len()
                            && item
                                .iter()
                                .zip(parts)
                                .all(|(a, b)| predicate::identifier_eq(&a.value, &b.value))
                    }
                    _ => false,
                };
                let grouped = parts
                    .last()
                    .is_some_and(|last| group_column_named(&last.value));
                if grouped && !items.iter().any(same) {
                    found.set(true);
                }
            }
            if is_subquery_node(candidate) || is_group_aggregate(candidate) {
                return Some(candidate.clone());
            }
            None
        });
        found.get()
    });
    let named = having_hidden_column
        || (derived_from
            && group_by
                .iter()
                .any(|expr| bare(expr).is_some_and(|name| alias_of(&name).is_some())))
        || having_names_column;
    if !windowed && !subqueries && !named {
        return Ok(None);
    }
    // One stored table's rows, which `window_select` reads itself.
    let stored_table = matches!(select.from.as_slice(), [table]
        if table.joins.is_empty()
            && matches!(table.relation, TableFactor::Table { .. })
            && local_relation(db, &table.relation).is_none()
            && information_schema_view(&table.relation).is_none());
    let windows_over_rows = windowed
        && (!stored_table
            || subqueries
            || select.having.is_some()
            || select.selection.as_ref().is_some_and(expr_has_subquery));
    let aggregated = exprs
        .iter()
        .take(items.len() + usize::from(select.having.is_some()))
        .any(|expr| group_aggregate_at(expr, false));
    let maybe_outer_aggregate =
        subqueries && exprs.iter().any(|expr| group_aggregate_at(expr, true));
    let order_subquery = order.iter().any(|o| {
        let mut found = Vec::new();
        top_subqueries(&o.expr, &mut found);
        !found.is_empty()
    });
    if group_by.is_empty()
        && !aggregated
        && !maybe_outer_aggregate
        && !windows_over_rows
        && !order_subquery
    {
        return Ok(None);
    }

    // The tables' columns, for a `*`, for the outer query's names inside its
    // subqueries, and for what `GROUP BY` and `HAVING` read as a column
    // rather than a select-list name. A CTE is a derived table by now
    // (`select_inner` expands them first), read as one.
    let ctes = HashMap::new();
    let mut source = Some(Schema::new(Vec::new()));
    for table in &select.from {
        let left = source.clone().unwrap_or_default();
        match Box::pin(static_from_item_schema(db, table, &left, None, &ctes)).await {
            Ok(schema) => {
                source = source.map(|source| combined_join_schema(&source, &schema));
            }
            // Not known before the query runs, or an error the query
            // itself reports where it runs: no columns to go by.
            Err(_) => source = None,
        }
    }
    let mut select =
        crate::windowspec::inline_named_windows(select, order.iter_mut().map(|o| &mut o.expr))?;
    let star = select.projection.iter().any(|item| {
        matches!(
            item,
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
        )
    });
    if star {
        let Some(source) = &source else {
            if windowed {
                return Err(Error::Unsupported(
                    "a * in a query with window functions over this FROM".into(),
                ));
            }
            return Ok(None);
        };
        select.projection = expand_projection_stars(&select.projection, source);
    }

    let outer_scope = NameScope {
        qualifiers: join_qualifiers(db, &select.from),
        columns: source.clone(),
        aliases: Vec::new(),
    };
    let mut all: Vec<&Expr> = Vec::new();
    for item in &select.projection {
        if let SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } = item {
            all.push(expr);
        }
    }
    all.extend(select.having.as_ref());
    all.extend(order.iter().map(|o| &o.expr));
    let scopes = if subqueries {
        subquery_scopes(db, &all).await
    } else {
        HashMap::new()
    };

    // What a group gives the select list, `HAVING`, `ORDER BY` and the
    // windows, by name.
    let mut hidden: Vec<Expr> = Vec::new();
    let mut outer_aggregate = false;
    let mut outer = select.clone();
    let mut names = Vec::with_capacity(outer.projection.len());
    for item in &mut outer.projection {
        let (expr, name) = match item {
            SelectItem::UnnamedExpr(expr) => {
                let name = ident_name(expr)
                    .map(str::to_owned)
                    .unwrap_or_else(|| expr.to_string());
                (expr.clone(), name)
            }
            SelectItem::ExprWithAlias { expr, alias } => (expr.clone(), alias.value.clone()),
            _ => unreachable!("a * was expanded above"),
        };
        let mut expr = expr;
        let mut refs = GroupRefs::new(&mut hidden, &outer_scope, &scopes);
        let _ = VisitMut::visit(&mut expr, &mut refs);
        outer_aggregate |= refs.outer_aggregate;
        *item = SelectItem::ExprWithAlias {
            expr,
            alias: Ident::new(name.clone()),
        };
        names.push(name);
    }
    let mut order_exprs = Vec::with_capacity(order.len());
    // The first `ORDER BY` item with an aggregate of the query inside a
    // subquery.
    let mut order_aggregate = None;
    for (at, o) in order.iter().enumerate() {
        let mut expr = o.expr.clone();
        let mut refs = GroupRefs::new(&mut hidden, &outer_scope, &scopes);
        // Inside an expression a name is the tables' first.
        let whole = matches!(&o.expr, Expr::Identifier(_))
            || matches!(&o.expr, Expr::Nested(inner) if matches!(inner.as_ref(), Expr::Identifier(_)));
        let own: Vec<String>;
        refs.keep = if whole {
            &names
        } else {
            own = names
                .iter()
                .filter(|name| outer_scope.has_column(name, false) != Some(true))
                .cloned()
                .collect();
            &own
        };
        let _ = VisitMut::visit(&mut expr, &mut refs);
        if refs.outer_aggregate {
            order_aggregate.get_or_insert(at + 1);
        }
        order_exprs.push((expr, o.asc.unwrap_or(true)));
    }

    // The groups. A name the select list gives (`GROUP BY u`, `HAVING s >
    // 1`) is its item's expression there, unless it is a column of the
    // tables, which GROUP BY takes first -- but for an item that is a
    // merged derived table's plain column, which MySQL takes by its alias.
    let empty_source = Schema::new(Vec::new());
    let source = source.as_ref().unwrap_or(&empty_source);
    let is_column =
        |ident: &Ident| predicate::resolve_index_parts(std::slice::from_ref(ident), source).is_ok();
    let mut alias_took_name = false;
    let mut group_alias = |expr: &Expr| -> Option<Expr> {
        let ident = match expr {
            Expr::Identifier(ident) => ident,
            Expr::Nested(inner) => match inner.as_ref() {
                Expr::Identifier(ident) => ident,
                _ => return None,
            },
            _ => return None,
        };
        let item = alias_of(&ident.value)?;
        if is_column(ident) {
            let same = match item {
                Expr::Identifier(column) => predicate::identifier_eq(&column.value, &ident.value),
                Expr::CompoundIdentifier(parts) => parts
                    .last()
                    .is_some_and(|column| predicate::identifier_eq(&column.value, &ident.value)),
                _ => false,
            };
            if same || !alias_over_column(item, &select.from) {
                return None;
            }
            alias_took_name = true;
        }
        // A column stays one, which `WITH ROLLUP` sets NULL on its rows.
        Some(match item {
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => item.clone(),
            _ => Expr::Nested(Box::new(item.clone())),
        })
    };
    let mut inner_select = select.clone();
    inner_select.named_window = Vec::new();
    inner_select.distinct = None;
    inner_select.having = None;
    if let GroupByExpr::Expressions(exprs, _) = &mut inner_select.group_by {
        for expr in exprs {
            if let Some(item) = group_alias(expr) {
                *expr = item;
            }
        }
    }
    let group_columns: Vec<Expr> = match &inner_select.group_by {
        GroupByExpr::Expressions(exprs, _) => exprs
            .iter()
            .filter(|expr| matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)))
            .cloned()
            .collect(),
        GroupByExpr::All(_) => Vec::new(),
    };
    let having_names = HavingNames {
        aliases: aliases.clone(),
        group_columns,
    };
    let mut having_took_column = false;
    let having = match &select.having {
        Some(having) => {
            let mut having = having.clone();
            let mut refs = GroupRefs::new(&mut hidden, &outer_scope, &scopes);
            refs.having = Some(&having_names);
            let _ = VisitMut::visit(&mut having, &mut refs);
            outer_aggregate |= refs.outer_aggregate;
            having_took_column = refs.having_took_column;
            Some(having)
        }
        None => None,
    };

    // The subqueries: one that reads the group is run for each; one that
    // does not, once, here.
    let mut select_nodes = Vec::new();
    for item in &outer.projection {
        if let SelectItem::ExprWithAlias { expr, .. } = item {
            top_subqueries(expr, &mut select_nodes);
        }
    }
    let mut other_nodes = Vec::new();
    if let Some(having) = &having {
        top_subqueries(having, &mut other_nodes);
    }
    for (expr, _) in &order_exprs {
        top_subqueries(expr, &mut other_nodes);
    }
    let correlated = select_nodes.iter().chain(&other_nodes).any(reads_group);
    let grouped = !group_by.is_empty() || aggregated || outer_aggregate;
    // An aggregate of a query that is not aggregated otherwise, only in its
    // `ORDER BY`: MySQL refuses it (3029).
    if let (false, Some(at)) = (grouped, order_aggregate) {
        return Err(Error::AggregateOrderNonAggregated(at));
    }
    let taken = if grouped {
        windowed || correlated || alias_took_name || having_took_column || having_hidden_column
    } else if windowed {
        // Without grouping: what the window path over a stored table does
        // not read.
        windows_over_rows
    } else {
        // An `ORDER BY` subquery that reads the row, where nothing else
        // does: the paths that run a subquery for each row are for those of
        // the select list and WHERE.
        other_nodes.iter().any(reads_group)
            && !select_nodes.iter().any(reads_group)
            && !select.selection.as_ref().is_some_and(expr_has_subquery)
    };
    if !taken {
        return Ok(None);
    }
    let mut uncorrelated = Vec::new();
    for node in select_nodes.iter().chain(&other_nodes) {
        if !reads_group(node) && !uncorrelated.iter().any(|(seen, _)| seen == node) {
            let value = Box::pin(resolve_subqueries(db, vindex, node.clone())).await?;
            uncorrelated.push((node.clone(), value));
        }
    }
    select_nodes.retain(reads_group);
    other_nodes.retain(reads_group);
    let select_name = |at: usize| Expr::Identifier(Ident::new(format!("__elyra_s{at}")));
    let other_name =
        |at: usize| Expr::Identifier(Ident::new(format!("__elyra_s{}", select_nodes.len() + at)));
    for item in &mut outer.projection {
        if let SelectItem::ExprWithAlias { expr, .. } = item {
            *expr = replace_subqueries(expr, &select_nodes, &select_name, &uncorrelated);
        }
    }
    let having =
        having.map(|having| replace_subqueries(&having, &other_nodes, &other_name, &uncorrelated));
    for (expr, _) in &mut order_exprs {
        *expr = replace_subqueries(expr, &other_nodes, &other_name, &uncorrelated);
    }
    // An implicit group over no rows: MySQL's select list reads a subquery
    // of the group as NULL there.
    let implicit_count = (grouped && group_by.is_empty() && !select_nodes.is_empty()).then(|| {
        hidden.push(count_star());
        hidden.len() - 1
    });

    // `SELECT ROW_NUMBER() OVER () FROM t, u` reads no column, only rows.
    if hidden.is_empty() {
        hidden.push(Expr::Value(sqlparser::ast::Value::Number(
            "1".into(),
            false,
        )));
    }
    inner_select.projection = hidden
        .iter()
        .enumerate()
        .map(|(at, expr)| SelectItem::ExprWithAlias {
            expr: expr.clone(),
            alias: Ident::new(format!("__elyra_g{at}")),
        })
        .collect();
    let mut inner = query.clone();
    *inner.body = SetExpr::Select(Box::new(inner_select));
    inner.order_by = None;
    inner.limit = None;
    inner.offset = None;
    inner.limit_by = Vec::new();
    inner.fetch = None;
    let QueryResult::Rows(mut stream) = Box::pin(super::select(db, vindex, &inner)).await? else {
        return Err(Error::Query("the groups of a query gave no rows".into()));
    };
    let mut rows = Vec::new();
    loop {
        let batch = stream.next_batch(1024).await?;
        if batch.is_empty() {
            break;
        }
        rows.extend(batch);
    }
    let mut schema = stream.schema.clone();

    // Each subquery that reads the group, for each group.
    let nodes: Vec<(&Expr, bool)> = select_nodes
        .iter()
        .map(|node| (node, true))
        .chain(other_nodes.iter().map(|node| (node, false)))
        .collect();
    if !nodes.is_empty() {
        let mut check = db.cancel_check();
        let mut compared: Vec<Compared> = nodes.iter().map(|_| Compared::default()).collect();
        for row in &mut rows {
            check.tick()?;
            let empty = implicit_count
                .is_some_and(|at| matches!(row.get(at), Some(Value::Int(0) | Value::UInt(0))));
            let mut values = Vec::with_capacity(nodes.len());
            for ((node, in_select), compared) in nodes.iter().zip(&mut compared) {
                if empty && *in_select {
                    values.push(Value::Null);
                    continue;
                }
                let bound = with_group_values(node, &schema, row);
                let resolved = Box::pin(resolve_subqueries(db, vindex, bound)).await?;
                values.push(predicate::eval_row(&resolved, &schema, row)?);
                compared.see(resolved, &schema);
            }
            row.extend(values);
        }
        let width = schema.columns.len();
        let mut columns = schema.columns.clone();
        let mut tables = schema.tables.clone();
        for (at, (node, _)) in nodes.iter().enumerate() {
            let column = per_row_column(
                format!("__elyra_s{at}"),
                node,
                compared[at].form(node),
                None,
                rows.iter().filter_map(|row| row.get(width + at)),
                &|_| None,
                &schema,
            );
            columns.push(column);
            if !tables.is_empty() {
                tables.push(String::new());
            }
        }
        schema = Schema::with_tables(columns, tables);
    }
    if let Some(having) = &having {
        let mut kept = Vec::with_capacity(rows.len());
        for row in rows {
            if predicate::matches(having, &schema, &row)? {
                kept.push(row);
            }
        }
        rows = kept;
    }
    // The groups' columns say their table as a grouped query's do.
    cpu_bound(|| {
        windows::window_rows(
            &db.cancel_token(),
            &outer,
            rows,
            &schema,
            None,
            &order_exprs,
            offset,
            limit,
        )
    })
    .map(Some)
}

/// `COUNT(*)`.
pub(super) fn count_star() -> Expr {
    sqlparser::parser::Parser::new(&crate::dialect::MySqlDialect {})
        .try_with_sql("COUNT(*)")
        .and_then(|mut parser| parser.parse_expr())
        .expect("COUNT(*) parses")
}

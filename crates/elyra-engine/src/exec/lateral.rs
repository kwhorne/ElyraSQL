//! A `LATERAL` derived table that reads the tables before it in its FROM.
//!
//! Its query is read once by scope: every column that is not its own, nor a
//! query's inside it, but one of the rows joined so far is marked with that
//! column's position. For each of those rows the marks become its values and
//! the query is run; the results are then one relation, typed as the branches
//! of a `UNION ALL` are, which is joined to the rows they were computed for.

use super::*;
use sqlparser::ast::{
    GroupByExpr, NamedWindowDefinition, NamedWindowExpr, SelectItem, VisitMut, VisitorMut,
};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

type Ctes = HashMap<String, Schema>;
type Rows = Vec<Vec<Value>>;
/// Boxed: a query is marked through the queries inside it.
type Marking<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// The qualifier of a marked column, which no statement can write: it holds
/// a NUL. The column's position is its name.
const MARK: &str = "\0lateral";

/// How many results are found again by the values they were computed for.
const MEMO_MAX: usize = 4096;

/// How many schemas back a result's is looked for, to type each but once.
const SCHEMAS_SEEN: usize = 16;

/// A `LATERAL` derived table that reads columns of the rows joined so far.
pub(super) struct Lateral<'a> {
    factor: &'a TableFactor,
    subquery: &'a SqlQuery,
    /// `subquery` with those columns marked.
    marked: SqlQuery,
    /// Their positions, each once.
    used: Vec<usize>,
    /// The columns of the result as far as they are known without running it.
    described: Schema,
}

/// What `factor` reads besides its own relations if it is a `LATERAL` derived
/// table: `left`, the tables before it, then the queries around.
pub(super) fn seen_by(
    factor: &TableFactor,
    left: &Schema,
    outer: Option<&Schema>,
) -> Option<Schema> {
    matches!(factor, TableFactor::Derived { lateral: true, .. }).then(|| match outer {
        Some(outer) => scope_over(left, outer),
        None => left.clone(),
    })
}

/// The columns of the tables before `factor` in the FROM of `select`.
pub(super) async fn tables_before(
    db: &Session,
    select: &Select,
    factor: &TableFactor,
) -> Result<Schema> {
    let none = Ctes::new();
    let mut before = Schema::default();
    for table in &select.from {
        if std::ptr::eq(&table.relation, factor) {
            break;
        }
        let mut joins = table.joins.iter();
        let at = joins.position(|join| std::ptr::eq(&join.relation, factor));
        let mut item = table.clone();
        item.joins.truncate(at.unwrap_or(table.joins.len()));
        let schema = static_from_item_schema(db, &item, &before, None, &none);
        before = combined_join_schema(&before, &Box::pin(schema).await?);
        if at.is_some() {
            break;
        }
    }
    Ok(before)
}

/// The columns of `inner` and, where it does not hide them, those of `outer`.
fn scope_over(inner: &Schema, outer: &Schema) -> Schema {
    let same_name =
        |a: &ColumnDef, b: &ColumnDef| predicate::identifier_eq(column_name(a), column_name(b));
    let mut scope = inner.clone();
    scope.tables.clear();
    for (at, column) in outer.columns.iter().enumerate() {
        let hides = |own: &ColumnDef| {
            same_name(own, column)
                && match (own.qualifier.last(), column.qualifier.last()) {
                    (Some(own), Some(table)) => own.eq_ignore_ascii_case(table),
                    _ => false,
                }
        };
        if inner.columns.iter().any(hides) {
            continue;
        }
        let shadowed = inner
            .unqualified_indices()
            .any(|own| same_name(&inner.columns[own], column));
        scope.columns.push(column.clone());
        if shadowed || outer.is_hidden_from_unqualified(at) {
            scope.hide_from_unqualified(scope.columns.len() - 1);
        }
    }
    scope
}

/// Give each column of `output` that is just a column of a query around
/// (`LATERAL (SELECT t.a ...)`) that column's type: `source`, the FROM's own
/// columns, does not have it.
pub(super) fn type_outer_columns(
    projection: &[SelectItem],
    source: &Schema,
    outer: &Schema,
    output: &mut Schema,
) {
    if projection.len() != output.columns.len() {
        return;
    }
    for (item, column) in projection.iter().zip(&mut output.columns) {
        let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) = item else {
            return;
        };
        let Some(parts) = column_parts(expr) else {
            continue;
        };
        if matches!(column_reference_resolves(expr, source), Ok(false)) {
            if let Ok(at) = predicate::resolve_index_parts(parts, outer) {
                *column = renamed(&outer.columns[at], &column.name);
            }
        }
    }
}

fn renamed(column: &ColumnDef, name: &str) -> ColumnDef {
    ColumnDef {
        name: name.to_string(),
        qualifier: Vec::new(),
        ..column.clone()
    }
}

fn column_parts(expr: &Expr) -> Option<&[Ident]> {
    match expr {
        Expr::Identifier(name) => Some(std::slice::from_ref(name)),
        Expr::CompoundIdentifier(parts) => Some(parts),
        _ => None,
    }
}

/// `factor`, joined to rows of the columns `left`, if it is a `LATERAL`
/// derived table that reads them. Any other relation is the same for every
/// row, and is read once.
pub(super) async fn correlated<'a>(
    db: &Session,
    left: &Schema,
    factor: &'a TableFactor,
) -> Result<Option<Lateral<'a>>> {
    let TableFactor::Derived {
        lateral: true,
        subquery,
        alias: Some(_),
    } = factor
    else {
        return Ok(None);
    };
    let mut marked = (**subquery).clone();
    let mut marker = Marker {
        db,
        outer: left,
        used: Vec::new(),
    };
    let none = Ctes::new();
    match marker.query(&mut marked, &Schema::default(), &none).await {
        Ok(()) => {}
        // Not to be told without running it. Run by itself, it is refused if
        // it does read them.
        Err(Error::Unsupported(_)) => return Ok(None),
        Err(error) => return Err(error),
    }
    let used = marker.used;
    if used.is_empty() {
        return Ok(None);
    }
    let described = Box::pin(static_query_schema(db, subquery, Some(left))).await?;
    Ok(Some(Lateral {
        factor,
        subquery,
        marked,
        used,
        described,
    }))
}

/// Marks the columns of `outer` in a query.
struct Marker<'s> {
    db: &'s Session,
    outer: &'s Schema,
    used: Vec<usize>,
}

impl Marker<'_> {
    /// Mark `query`. `enclosing` has the columns of the queries around it up
    /// to the `LATERAL` one, whose names come before the marked ones.
    fn query<'a>(
        &'a mut self,
        query: &'a mut SqlQuery,
        enclosing: &'a Schema,
        inherited: &'a Ctes,
    ) -> Marking<'a, ()> {
        Box::pin(async move {
            let mut ctes = inherited.clone();
            if let Some(with) = &mut query.with {
                let scope = scope_over(enclosing, self.outer);
                let written = with.clone();
                for (at, cte) in with.cte_tables.iter_mut().enumerate() {
                    let mut known = written.clone();
                    known.cte_tables.truncate(at + 1);
                    let name = &written.cte_tables[at].alias.name;
                    let all = select_all(known, name)?;
                    let schema = static_query_schema_scoped(self.db, &all, Some(&scope), inherited);
                    let schema = Box::pin(schema).await?;
                    let name = name.value.to_ascii_lowercase();
                    // A recursive one reads itself.
                    if written.recursive {
                        ctes.insert(name.clone(), schema.clone());
                    }
                    self.query(&mut cte.query, enclosing, &ctes).await?;
                    ctes.insert(name, schema);
                }
            }
            let visible = self.body(&mut query.body, enclosing, &ctes).await?;
            if let (Some(order_by), Some(visible)) = (&mut query.order_by, visible) {
                for order in &mut order_by.exprs {
                    self.expr(&mut order.expr, &visible, enclosing, &ctes)
                        .await?;
                }
                // One value for all rows, which as a number would be a
                // position.
                order_by.exprs.retain(|order| marked(&order.expr).is_none());
                if order_by.exprs.is_empty() {
                    query.order_by = None;
                }
            }
            Ok(())
        })
    }

    /// Mark `body`; the columns an `ORDER BY` of it may name if it is a SELECT.
    fn body<'a>(
        &'a mut self,
        body: &'a mut SetExpr,
        enclosing: &'a Schema,
        ctes: &'a Ctes,
    ) -> Marking<'a, Option<Schema>> {
        Box::pin(async move {
            match body {
                SetExpr::Select(select) => {
                    return self.select(select, enclosing, ctes).await.map(Some)
                }
                SetExpr::SetOperation { left, right, .. } => {
                    self.body(left, enclosing, ctes).await?;
                    self.body(right, enclosing, ctes).await?;
                }
                SetExpr::Query(query) => self.query(query, enclosing, ctes).await?,
                _ => {
                    return Err(Error::Unsupported(
                        "this form of query in a LATERAL derived table".into(),
                    ))
                }
            }
            Ok(None)
        })
    }

    async fn select(
        &mut self,
        select: &mut Select,
        enclosing: &Schema,
        ctes: &Ctes,
    ) -> Result<Schema> {
        let scope = scope_over(enclosing, self.outer);
        // Checks every name too.
        let checked = static_select_schema(self.db, select, Some(&scope), ctes);
        let (_, visible) = Box::pin(checked).await?;
        let mut source = Schema::default();
        for table in &mut select.from {
            source = self.table(table, &source, enclosing, ctes).await?;
        }
        for item in &mut select.projection {
            let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) = item
            else {
                continue;
            };
            let written = expr.clone();
            self.expr(expr, &source, enclosing, ctes).await?;
            // The column keeps its name.
            if *expr != written {
                let expr = expr.clone();
                if let SelectItem::UnnamedExpr(_) = item {
                    let name = ident_name(&written).map(str::to_string);
                    let alias = Ident::new(name.unwrap_or_else(|| written.to_string()));
                    *item = SelectItem::ExprWithAlias { expr, alias };
                }
            }
        }
        if let Some(selection) = &mut select.selection {
            self.expr(selection, &source, enclosing, ctes).await?;
        }
        if let GroupByExpr::Expressions(groups, _) = &mut select.group_by {
            for group in groups {
                self.expr(group, &visible, enclosing, ctes).await?;
                // One group, which as a number would be a position.
                if marked(group).is_some() {
                    *group = Expr::Value(sqlparser::ast::Value::SingleQuotedString("outer".into()));
                }
            }
        }
        if let Some(having) = &mut select.having {
            self.expr(having, &visible, enclosing, ctes).await?;
        }
        for NamedWindowDefinition(_, window) in &mut select.named_window {
            if let NamedWindowExpr::WindowSpec(spec) = window {
                let order_by = spec.order_by.iter_mut().map(|order| &mut order.expr);
                for expr in spec.partition_by.iter_mut().chain(order_by) {
                    self.expr(expr, &source, enclosing, ctes).await?;
                }
            }
        }
        Ok(visible)
    }

    /// Mark one item of a FROM, after the items of `left`; the columns of both.
    async fn table(
        &mut self,
        table: &mut TableWithJoins,
        left: &Schema,
        enclosing: &Schema,
        ctes: &Ctes,
    ) -> Result<Schema> {
        let (db, scope) = (self.db, scope_over(enclosing, self.outer));
        // The item up to and including each of its joins.
        let mut written = table.clone();
        let joins = std::mem::take(&mut written.joins);
        self.factor(&mut table.relation, left, enclosing, ctes)
            .await?;
        let schema = static_from_item_schema(db, &written, left, Some(&scope), ctes);
        let mut before = combined_join_schema(left, &Box::pin(schema).await?);
        for (join, as_written) in table.joins.iter_mut().zip(joins) {
            written.joins.push(as_written);
            let schema = static_from_item_schema(db, &written, left, Some(&scope), ctes);
            let after = combined_join_schema(left, &Box::pin(schema).await?);
            let seen = match join_kind(&join.join_operator)?.0 {
                JoinKind::Inner | JoinKind::Left => before,
                _ => Schema::default(),
            };
            self.factor(&mut join.relation, &seen, enclosing, ctes)
                .await?;
            if let Some(on) = join_on_mut(&mut join.join_operator) {
                self.expr(on, &after, enclosing, ctes).await?;
            }
            before = after;
        }
        Ok(before)
    }

    /// Mark one relation, after those of `left`.
    fn factor<'a>(
        &'a mut self,
        factor: &'a mut TableFactor,
        left: &'a Schema,
        enclosing: &'a Schema,
        ctes: &'a Ctes,
    ) -> Marking<'a, ()> {
        Box::pin(async move {
            match factor {
                TableFactor::Derived {
                    lateral: true,
                    subquery,
                    ..
                } => {
                    let enclosing = scope_over(left, enclosing);
                    self.query(subquery, &enclosing, ctes).await
                }
                TableFactor::Derived { subquery, .. } => {
                    self.query(subquery, enclosing, ctes).await
                }
                TableFactor::JsonTable { json_expr, .. } => {
                    self.expr(json_expr, left, enclosing, ctes).await
                }
                TableFactor::NestedJoin {
                    table_with_joins, ..
                } => {
                    let none = Schema::default();
                    self.table(table_with_joins, &none, enclosing, ctes)
                        .await
                        .map(|_| ())
                }
                _ => Ok(()),
            }
        })
    }

    /// Mark `expr`, which reads `local`, and the queries in it.
    async fn expr(
        &mut self,
        expr: &mut Expr,
        local: &Schema,
        enclosing: &Schema,
        ctes: &Ctes,
    ) -> Result<()> {
        let mut replace = Replace::default();
        for reference in immediate_column_references(expr) {
            if column_reference_resolves(&reference, local)?
                || column_reference_resolves(&reference, enclosing)?
            {
                continue;
            }
            let found = column_parts(&reference)
                .and_then(|parts| predicate::resolve_index_parts(parts, self.outer).ok());
            let Some(at) = found else {
                continue;
            };
            if !self.used.contains(&at) {
                self.used.push(at);
            }
            let mark = vec![Ident::new(MARK), Ident::new(at.to_string())];
            replace
                .columns
                .push((reference, Expr::CompoundIdentifier(mark)));
        }
        let _ = VisitMut::visit(expr, &mut replace);
        let mut queries = replace.queries;
        if queries.is_empty() {
            return Ok(());
        }
        let enclosing = scope_over(local, enclosing);
        for query in &mut queries {
            self.query(query, &enclosing, ctes).await?;
        }
        let _ = VisitMut::visit(
            expr,
            &mut PutBack {
                queries: queries.into_iter(),
                depth: 0,
            },
        );
        Ok(())
    }
}

/// Replaces columns of an expression outside its queries, and collects those.
#[derive(Default)]
struct Replace {
    columns: Vec<(Expr, Expr)>,
    queries: Vec<SqlQuery>,
    depth: usize,
}

impl VisitorMut for Replace {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut SqlQuery) -> ControlFlow<()> {
        if self.depth == 0 {
            self.queries.push(query.clone());
        }
        self.depth += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if self.depth == 0 {
            if let Some((_, mark)) = self.columns.iter().find(|(column, _)| column == expr) {
                *expr = mark.clone();
            }
        }
        ControlFlow::Continue(())
    }
}

/// Puts the queries [`Replace`] collected back in their places.
struct PutBack {
    queries: std::vec::IntoIter<SqlQuery>,
    depth: usize,
}

impl VisitorMut for PutBack {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut SqlQuery) -> ControlFlow<()> {
        if self.depth == 0 {
            if let Some(marked) = self.queries.next() {
                *query = marked;
            }
        }
        self.depth += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }
}

/// `WITH ... SELECT * FROM name`.
fn select_all(with: sqlparser::ast::With, name: &Ident) -> Result<SqlQuery> {
    let mut query = parse_query("SELECT * FROM t")?;
    if let SetExpr::Select(select) = query.body.as_mut() {
        if let TableFactor::Table { name: table, .. } = &mut select.from[0].relation {
            *table = ObjectName(vec![name.clone()]);
        }
    }
    query.with = Some(with);
    Ok(query)
}

/// The position of the column `expr` is a mark of.
fn marked(expr: &Expr) -> Option<usize> {
    match expr {
        Expr::CompoundIdentifier(parts) => match parts.as_slice() {
            [mark, at] if mark.value == MARK => at.value.parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

/// Puts the values of `row` in the place of the marks.
struct Bind<'a> {
    schema: &'a Schema,
    row: &'a [Value],
}

impl VisitorMut for Bind<'_> {
    type Break = ();

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if let Some(at) = marked(expr) {
            *expr = column_value_to_expr(&self.row[at], &self.schema.columns[at]);
        }
        ControlFlow::Continue(())
    }
}

impl Lateral<'_> {
    /// `rows` of the columns `left` joined with what the derived table is for
    /// each of them.
    pub(super) async fn join(
        self,
        db: &Session,
        vindex: &VectorRegistry,
        left: &Schema,
        rows: Rows,
        operator: &JoinOperator,
    ) -> Result<(Schema, Rows)> {
        let (kind, on) = join_kind(operator)?;
        let direct = self.direct_columns();
        let repeats = !self.changes();
        // Each distinct result once, and which one each row has.
        let mut results: Vec<(Schema, Rows)> = Vec::new();
        let mut memo: HashMap<Vec<u8>, usize> = HashMap::new();
        let mut result_of = Vec::with_capacity(rows.len());
        let mut budget = JoinBudget::new();
        let mut held = 0;
        let mut check = db.cancel_check();
        for row in &rows {
            check.tick_now()?;
            db.check_stopped()?;
            let values: Vec<&Value> = self.used.iter().map(|&at| &row[at]).collect();
            let key = bincode::serialize(&values).map_err(|e| Error::Query(e.to_string()))?;
            if let Some(&seen) = memo.get(&key) {
                result_of.push(seen);
                continue;
            }
            let mut query = self.marked.clone();
            let _ = VisitMut::visit(&mut query, &mut Bind { schema: left, row });
            let (schema, mut found) = Box::pin(run_subquery_schema(db, vindex, &query)).await?;
            for of_result in &mut found {
                for &(column, at) in &direct {
                    of_result[column] = row[at].clone();
                }
            }
            if let Some(first) = found.first() {
                budget.sample(first);
            }
            held += found.len();
            budget.account(held)?;
            if repeats && memo.len() < MEMO_MAX {
                memo.insert(key, results.len());
            }
            result_of.push(results.len());
            results.push((schema, found));
        }

        let partner = self.relation(db, left, &direct, &mut results)?;
        let joined = combined_join_schema(left, &partner);
        let using = resolve_using_keys(operator, left, &partner)?;
        let on = match &using {
            Some(keys) => using_condition(keys, left, &partner),
            None => on,
        };
        let mut out: Rows = Vec::new();
        let mut budget = JoinBudget::new();
        if let Some(on) = on.as_ref().filter(|on| expr_has_subquery(on)) {
            for (row, result) in rows.into_iter().zip(result_of) {
                check.tick()?;
                let found = results[result].1.clone();
                let of_row =
                    join_on_row_subqueries(db, vindex, left, vec![row], &partner, found, kind, on);
                out.extend(Box::pin(of_row).await?.1);
                if let Some(first) = out.first() {
                    budget.sample(first);
                }
                budget.account(out.len())?;
            }
            return Ok((joined, out));
        }
        if let Some(on) = &on {
            validate_join_on_refs(on, &joined)?;
        }
        cpu_bound(|| -> Result<()> {
            for (left, result) in rows.into_iter().zip(result_of) {
                check.tick()?;
                let before = out.len();
                for right in &results[result].1 {
                    check.tick()?;
                    let mut row = Vec::with_capacity(joined.columns.len());
                    row.extend_from_slice(&left);
                    row.extend_from_slice(right);
                    if let Some(on) = &on {
                        if !predicate::matches(on, &joined, &row)? {
                            continue;
                        }
                    }
                    budget.sample(&row);
                    out.push(row);
                    budget.account(out.len())?;
                }
                if kind == JoinKind::Left && out.len() == before {
                    let mut row = left;
                    row.resize(joined.columns.len(), Value::Null);
                    budget.sample(&row);
                    out.push(row);
                    budget.account(out.len())?;
                }
            }
            Ok(())
        })?;
        Ok(match using {
            Some(keys) => coalesce_using_join(left, &partner, joined, out, kind, &keys),
            None => (joined, out),
        })
    }

    /// The result's columns that are just a column of the row: where each is,
    /// and the row's. They take its value and type as they are, which a value
    /// written into the query does not keep.
    fn direct_columns(&self) -> Vec<(usize, usize)> {
        let SetExpr::Select(select) = self.marked.body.as_ref() else {
            return Vec::new();
        };
        let mut direct = Vec::new();
        for (column, item) in select.projection.iter().enumerate() {
            match item {
                SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                    direct.extend(marked(expr).map(|at| (column, at)));
                }
                // How many columns it is, this does not tell.
                _ => return Vec::new(),
            }
        }
        // A subtotal's NULL is not the row's value.
        match &select.group_by {
            GroupByExpr::Expressions(_, modifiers) if modifiers.is_empty() => direct,
            _ => Vec::new(),
        }
    }

    /// Whether the query can be another for the same row: it is run for each.
    fn changes(&self) -> bool {
        sqlparser::ast::visit_expressions(&self.marked, |e| {
            match predicate::is_volatile(e) || crate::storedfn::calls(e) {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        })
        .is_break()
    }

    /// The columns of the derived table, of all its `results`, whose values
    /// are converted to them.
    fn relation(
        &self,
        db: &Session,
        left: &Schema,
        direct: &[(usize, usize)],
        results: &mut [(Schema, Rows)],
    ) -> Result<Schema> {
        // A computed column is typed by its values: one with none, or only
        // NULLs, tells nothing where another result has some.
        let mut branches: Vec<(&Schema, Vec<bool>)> = Vec::new();
        let any = results.iter().any(|(_, rows)| !rows.is_empty());
        for (schema, rows) in results.iter() {
            if any && rows.is_empty() {
                continue;
            }
            let nulls = (0..schema.columns.len())
                .map(|at| any && rows.iter().all(|row| row[at].is_null()))
                .collect();
            let branch = (schema, nulls);
            if !branches
                .iter()
                .rev()
                .take(SCHEMAS_SEEN)
                .any(|b| *b == branch)
            {
                branches.push(branch);
            }
        }
        let mut schema = match branches.is_empty() {
            true => self.described.clone(),
            false => crate::uniontype::set_operation_schema(&branches),
        };
        for (column, described) in schema.columns.iter_mut().zip(&self.described.columns) {
            column.name.clone_from(&described.name);
        }
        for &(column, at) in direct {
            let column = &mut schema.columns[column];
            *column = renamed(&left.columns[at], &column.name);
        }
        for (from, rows) in results {
            crate::uniontype::convert_rows(rows, from, &schema);
        }
        if !merged_by_mysql(self.subquery) {
            stored_interval_texts(&mut schema);
        }
        if let TableFactor::Derived {
            alias: Some(alias), ..
        } = self.factor
        {
            schema = apply_col_aliases(schema, &alias_column_names(alias))?;
        }
        let qualifier = factor_qualifier_object(db, self.factor).ok_or_else(no_derived_alias)?;
        Ok(Schema::new(qualify_columns(&schema, &qualifier)))
    }
}

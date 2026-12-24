//! Queries that read a row at a time, in order, because an expression of
//! theirs is another value each time it is computed: `RAND()`, `UUID()`, a
//! stored function, and what the statement assigns to a user variable
//! (`@n := @n + 1`).
//!
//! MySQL computes them in one of two orders, by the `ORDER BY`:
//!
//! - One that sorts by such a value (`SELECT RAND() r ... ORDER BY r`) sorts
//!   the finished rows: for each row read, the select list, then the keys that
//!   are not in it, and `HAVING` over the select list's values.
//! - Any other sorts what was read, and the select list is computed as the
//!   rows are returned: `LIMIT` stops it, and a row that `OFFSET` skips has
//!   none. `HAVING` computes the items it names a time of its own.

use super::*;
use sqlparser::ast::SelectItem;

/// Boxed, so that the statement's own future does not hold its type.
type Running<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>;

/// Whether `e` is another value each time it is computed.
fn volatile(e: &Expr) -> bool {
    predicate::is_random(e) || crate::storedfn::calls(e) || crate::uservar::reads(e)
}

/// [`volatile`], or assigns a variable.
fn changes(e: &Expr) -> bool {
    predicate::is_random(e) || crate::storedfn::calls(e) || crate::uservar::uses(e)
}

fn item_expr(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    }
}

/// Whether the query is one for [`run`]: without groups, aggregates and
/// windows, and with a variable it assigns, or an `ORDER BY` or a `HAVING`
/// that reads a value which is another each time.
pub(super) fn applies(query: &SqlQuery, select: &Select) -> bool {
    let order = query.order_by.iter().flat_map(|o| &o.exprs);
    if query.order_by.is_none() && select.having.is_none() && !diag::assigns() {
        return false;
    }
    let grouped = !matches!(&select.group_by, sqlparser::ast::GroupByExpr::Expressions(by, _) if by.is_empty());
    let mut read = select.projection.iter().filter_map(item_expr);
    if grouped
        || matches!(select.distinct, Some(sqlparser::ast::Distinct::Distinct))
        || read.any(|e| expr_has_window(e) || hybrid_call(e).is_some())
        || aggregate::projection_has_aggregate(&select.projection)
        || select.having.as_ref().is_some_and(|having| {
            aggregate::contains_aggregate(having) || groups::has_aggregate_in_subquery(having)
        })
        || order.clone().any(|o| expr_has_window(&o.expr))
    {
        return false;
    }
    let items = || select.projection.iter().filter_map(item_expr);
    if diag::assigns()
        && (items().any(crate::uservar::uses)
            || select.selection.as_ref().is_some_and(crate::uservar::uses)
            || select.having.as_ref().is_some_and(crate::uservar::uses))
    {
        return !select.from.is_empty() || select.having.is_some();
    }
    if select.from.is_empty() {
        return false;
    }
    if select.having.is_some() {
        return items().any(volatile) || select.having.as_ref().is_some_and(volatile);
    }
    // A `WHERE` that changes reads the rows in the order of the key.
    query.order_by.is_some()
        && (select.selection.as_ref().is_some_and(volatile)
            || items().any(volatile) && order_keys(query, select).iter().any(|(e, _)| volatile(e)))
}

/// The `ORDER BY` with its aliases and positions as what they stand for,
/// where they are no column of a `*`.
fn order_keys(query: &SqlQuery, select: &Select) -> Vec<(Expr, bool)> {
    let order: Vec<(Expr, bool)> = query
        .order_by
        .iter()
        .flat_map(|o| &o.exprs)
        .map(|o| (o.expr.clone(), o.asc.unwrap_or(true)))
        .collect();
    resolve_order_aliases(&order, &select.projection, &Schema::new(Vec::new()))
}

/// The rows a query reads, in the order it reads them.
struct Source {
    schema: Schema,
    rows: std::vec::IntoIter<Vec<Value>>,
    /// A table read in batches: its key prefix, and the last key read.
    scan: Option<(Vec<u8>, Option<Vec<u8>>)>,
    /// The name that a plain column's table goes by in the result.
    table: Option<String>,
    /// How a subquery names the row: the parts of its table's name, or, of a
    /// join, the qualifiers of `schema`.
    outer: Option<Vec<String>>,
}

impl Source {
    async fn next(&mut self, db: &Session) -> Result<Option<Vec<Value>>> {
        const BATCH: usize = 1024;
        if let Some(row) = self.rows.next() {
            return Ok(Some(row));
        }
        let Some((prefix, after)) = &mut self.scan else {
            return Ok(None);
        };
        let batch = db
            .statement_batch(prefix.clone(), after.clone(), BATCH)
            .await?;
        let rows = batch
            .iter()
            .map(|(_, bytes)| rowdec::decode_row(bytes))
            .collect::<Result<Vec<_>>>()?;
        match batch.into_iter().last() {
            Some((key, _)) if rows.len() == BATCH => *after = Some(key),
            _ => self.scan = None,
        }
        self.rows = rows.into_iter();
        Ok(self.rows.next())
    }
}

/// What the rows are evaluated in.
struct Reader<'a> {
    db: &'a Session,
    vindex: &'a VectorRegistry,
    schema: &'a Schema,
    outer: Option<&'a [String]>,
}

impl Reader<'_> {
    /// `e` for `row`, with the subqueries that read the row resolved.
    async fn bound(&self, e: &Expr, row: &[Value]) -> Result<Expr> {
        let bound = bind_in_subqueries(e, &|e| match self.outer {
            Some(outer) => Ok(bind_outer(self.db, e, outer, self.schema, row)),
            None => bind_row(self.db, e, self.schema, row),
        })?;
        resolve_subqueries_with_outer(self.db, self.vindex, bound, self.schema, row).await
    }

    async fn value(&self, e: &Expr, row: &[Value]) -> Result<Value> {
        if expr_has_subquery(e) {
            let resolved = self.bound(e, row).await?;
            return crate::uservar::eval_whole(&resolved, self.schema, row);
        }
        crate::uservar::eval_whole(e, self.schema, row)
    }

    async fn passes(&self, filter: Option<&Expr>, row: &[Value]) -> Result<bool> {
        match filter {
            None => Ok(true),
            Some(filter) if expr_has_subquery(filter) => {
                predicate::matches(&self.bound(filter, row).await?, self.schema, row)
            }
            Some(filter) => predicate::matches(filter, self.schema, row),
        }
    }
}

/// `e` with the subqueries that do not read the row resolved, once.
async fn resolved(db: &Session, vindex: &VectorRegistry, e: Expr) -> Result<Expr> {
    if !expr_has_subquery(&e) {
        return Ok(e);
    }
    match resolve_subqueries(db, vindex, e.clone()).await {
        Err(error) if error.mysql_code() == 1054 => Ok(e),
        other => other,
    }
}

/// The part of `filter` to read rows by: its conditions that are the same
/// each time, and stand before any that is not, unless an index finds the
/// rows by all of them.
fn read_by(def: Option<&TableDef>, filter: Option<&Expr>) -> Result<Option<Expr>> {
    let mut conjuncts = Vec::new();
    if let Some(filter) = filter {
        split_and(filter, &mut conjuncts);
    }
    let plain = |e: &Expr| !changes(e) && !expr_has_subquery(e);
    let all: Vec<Expr> = conjuncts.iter().filter(|e| plain(e)).cloned().collect();
    let first: Vec<Expr> = conjuncts.into_iter().take_while(plain).collect();
    if first.len() == all.len() {
        return Ok(and_all(all));
    }
    let (all, first) = (and_all(all), and_all(first));
    let Some(def) = def else {
        return Ok(first);
    };
    if accelerable(def, all.as_ref())? {
        if filter.is_some_and(crate::uservar::uses) && !accelerable(def, first.as_ref())? {
            return Err(crate::uservar::refused(
                "in a WHERE before a condition that an index can find rows by",
            ));
        }
        return Ok(all);
    }
    Ok(first)
}

fn and_all(conjuncts: Vec<Expr>) -> Option<Expr> {
    conjuncts.into_iter().reduce(|left, right| Expr::BinaryOp {
        left: Box::new(left),
        op: sqlparser::ast::BinaryOperator::And,
        right: Box::new(right),
    })
}

/// The rows of the `FROM`, those that `filter` can leave out left out.
async fn source(
    db: &Session,
    vindex: &VectorRegistry,
    query: &SqlQuery,
    select: &Select,
    filter: Option<&Expr>,
) -> Result<(Source, Option<TableDef>)> {
    let of_rows = |schema, rows: Vec<Vec<Value>>| Source {
        schema,
        rows: rows.into_iter(),
        scan: None,
        table: None,
        outer: None,
    };
    let [only] = select.from.as_slice() else {
        if select.from.is_empty() {
            return Ok((of_rows(Schema::new(Vec::new()), vec![Vec::new()]), None));
        }
        let mut conjuncts = Vec::new();
        if let Some(filter) = read_by(None, filter)? {
            split_and(&filter, &mut conjuncts);
        }
        let (schema, rows) = build_from(db, vindex, &select.from, &conjuncts).await?;
        return Ok((of_rows(schema, rows), None));
    };
    let relation = &only.relation;
    if !only.joins.is_empty() || computed_factor(relation) {
        let mut conjuncts = Vec::new();
        if let Some(filter) = read_by(None, filter)? {
            split_and(&filter, &mut conjuncts);
        }
        let (schema, rows) = build_from(db, vindex, &select.from, &conjuncts).await?;
        return Ok((of_rows(schema, rows), None));
    }
    let virtual_relation = match local_relation(db, relation) {
        Some(relation) => Some((relation.schema, (*relation.rows).clone())),
        None => match information_schema_view(relation) {
            Some(view) => {
                let named = filter.is_some_and(requests_information_schema_rows);
                Some(information_schema(db, vindex, &view, named).await?)
            }
            None => None,
        },
    };
    if let Some((schema, rows)) = virtual_relation {
        let qualifier = wildcard_schema_qualifier(db, relation)
            .ok_or_else(|| Error::Query("a relation without a name".into()))?;
        let schema = qualify_relation_schema(schema, &qualifier);
        return Ok((of_rows(schema, rows), None));
    }
    let TableFactor::Table { name, .. } = relation else {
        return Err(Error::Unsupported(
            "only plain table references are supported".into(),
        ));
    };
    let table = stored_table_ident(db, name)?;
    let def = catalog::load(db, &table).await?;
    let outer = factor_qualifier_object(db, relation)
        .map(|qualifier| object_name_parts(&qualifier))
        .unwrap_or_else(|| vec![table.clone()]);
    let found_by = read_by(Some(&def), filter)?;
    let locks = !query.locks.is_empty() && db.in_txn();
    let mut source = Source {
        schema: def.schema.clone(),
        rows: Vec::new().into_iter(),
        scan: None,
        table: single_relation_alias(select),
        outer: Some(outer),
    };
    if locks || accelerable(&def, found_by.as_ref())? {
        let (keys, rows): (Vec<_>, Vec<_>) = collect_matches(db, &def, found_by.as_ref(), None)
            .await?
            .into_iter()
            .unzip();
        if locks {
            db.lock_keys(&keys);
        }
        source.rows = rows.into_iter();
    } else {
        source.scan = Some((def.data_prefix(), None));
    }
    Ok((source, Some(def)))
}

/// Whether `order` is that of the table's primary key, all one way.
fn by_primary_key(def: &TableDef, order: &[(Expr, bool)]) -> bool {
    let column = |e: &Expr| expr_col_index(e, &def.schema);
    def.has_pk()
        && order.len() <= def.pk_cols.len()
        && order.windows(2).all(|pair| pair[0].1 == pair[1].1)
        && order
            .iter()
            .zip(&def.pk_cols)
            .all(|((e, _), key)| column(e) == Some(*key))
}

/// The rows of an implicit group that assigns variables, in the order read.
pub(super) fn grouped_rows<'a>(
    db: &'a Session,
    vindex: &'a VectorRegistry,
    query: &'a SqlQuery,
    select: &'a Select,
) -> Running<'a, (Schema, Vec<Vec<Value>>)> {
    Box::pin(grouped_rows_in_order(db, vindex, query, select))
}

async fn grouped_rows_in_order(
    db: &Session,
    vindex: &VectorRegistry,
    query: &SqlQuery,
    select: &Select,
) -> Result<(Schema, Vec<Vec<Value>>)> {
    let filter = match &select.selection {
        Some(filter) => Some(resolved(db, vindex, filter.clone()).await?),
        None => None,
    };
    let (mut source, _) = source(db, vindex, query, select, filter.as_ref()).await?;
    let schema = source.schema.clone();
    let outer = source.outer.clone();
    let reader = Reader {
        db,
        vindex,
        schema: &schema,
        outer: outer.as_deref(),
    };
    let mut kept = Vec::new();
    while let Some(row) = source.next(db).await? {
        if reader.passes(filter.as_ref(), &row).await? {
            kept.push(row);
        }
    }
    Ok((schema.clone(), kept))
}

pub(super) fn run<'a>(
    db: &'a Session,
    vindex: &'a VectorRegistry,
    query: &'a SqlQuery,
    select: &'a Select,
    order: &'a [(Expr, bool)],
    offset: usize,
    limit: Option<usize>,
) -> Running<'a, QueryResult> {
    Box::pin(run_in_order(
        db, vindex, query, select, order, offset, limit,
    ))
}

async fn run_in_order(
    db: &Session,
    vindex: &VectorRegistry,
    query: &SqlQuery,
    select: &Select,
    order: &[(Expr, bool)],
    offset: usize,
    limit: Option<usize>,
) -> Result<QueryResult> {
    let filter = match &select.selection {
        Some(filter) => Some(resolved(db, vindex, filter.clone()).await?),
        None => None,
    };
    let mut items = Vec::with_capacity(select.projection.len());
    for item in &select.projection {
        items.push(match item_expr(item) {
            Some(e) if expr_has_subquery(e) => match resolve_item(db, vindex, item).await {
                Err(error) if error.mysql_code() == 1054 => item.clone(),
                other => other?,
            },
            _ => item.clone(),
        });
    }
    let (mut source, def) = source(db, vindex, query, select, filter.as_ref()).await?;
    let schema = source.schema.clone();
    let table = source.table.clone();
    let (names, columns) = projected_columns(&items, &schema, table.as_deref())?;
    let mut output = Output {
        names,
        columns,
        schema: &schema,
        table: table.as_deref(),
        compared: Vec::new(),
        rows: Vec::new(),
    };
    output.compared = output.columns.iter().map(|_| Compared::default()).collect();
    let having = match &select.having {
        Some(having) => Some(resolved(db, vindex, having.clone()).await?),
        None => None,
    };
    // Where each key is: an output column, or what is computed for it.
    let (keys, _) = order_by_output_position(order, &items, Some(output.columns.len()));
    let expressions = resolve_order_aliases(order, &items, &schema);
    let collations = order_key_collations(&expressions, &schema);
    let ascending: Vec<bool> = order.iter().map(|(_, ascending)| *ascending).collect();
    let texts = predicate::interval_text_keys(expressions.iter().map(|(e, _)| e), &schema);
    let outer = source.outer.clone();
    let reader = Reader {
        db,
        vindex,
        schema: &schema,
        outer: outer.as_deref(),
    };
    let mut check = db.cancel_check();
    let max_rows = crate::sort::sort_max_rows();

    if expressions.iter().any(|(e, _)| volatile(e)) {
        let mut finished = Vec::new();
        let sorter = |offset, limit| {
            crate::sort::Sorter::new(
                ascending.clone(),
                collations.clone(),
                offset,
                limit,
                max_rows,
            )
        };
        let mut sorted = sorter(offset, limit);
        while let Some(row) = source.next(db).await? {
            check.tick()?;
            if !reader.passes(filter.as_ref(), &row).await? {
                continue;
            }
            let values = output.project(&reader, &row).await?;
            let mut key = Vec::with_capacity(keys.len());
            for (at, ((place, _), (e, _))) in keys.iter().zip(&expressions).enumerate() {
                let value = match order_ordinal(place).and_then(|n| values.get(n.checked_sub(1)?)) {
                    Some(value) => value.clone(),
                    None => reader.value(e, &row).await?,
                };
                key.push(predicate::text_key(texts.as_deref(), at, value));
            }
            match having {
                Some(_) => finished.push((key, values)),
                None => sorted.push(key, values)?,
            }
        }
        if let Some(having) = &having {
            let mut rows: Vec<Vec<Value>> = Vec::with_capacity(finished.len());
            let mut order = Vec::with_capacity(finished.len());
            for (key, row) in finished {
                order.push(key);
                rows.push(row);
            }
            let described = output.describe(&mut rows);
            let (filter, positional) = having_of_output(having, &described, &items)?;
            for (key, row) in order.into_iter().zip(rows) {
                if predicate::matches(&filter, &positional, &row)? {
                    sorted.push(key, row)?;
                }
            }
        }
        output.rows = sorted.finish()?;
        return Ok(output.finish());
    }

    // HAVING reads an item as the item, computed again.
    let having = match having {
        Some(having) => {
            let described = output.describe(&mut []);
            let having = having_over_output(&having, &described, &items)?;
            Some(map_expr(&having, &|e| {
                let Expr::Identifier(name) = e else {
                    return None;
                };
                let at: usize = name.value.strip_prefix("__elyra_having_")?.parse().ok()?;
                projection_item_at(&items, &schema, at + 1).map(|e| Expr::Nested(Box::new(e)))
            }))
        }
        None => None,
    };
    let filtering = filter.as_ref().is_some_and(changes) || having.as_ref().is_some_and(changes);
    let mut order = expressions;
    if filtering && !order.is_empty() {
        let assigns = [&filter, &having]
            .into_iter()
            .flatten()
            .any(crate::uservar::uses);
        match &def {
            // The rows are read in that order.
            Some(def) if by_primary_key(def, &order) => {
                let descends = !order[0].1;
                let mut rows = Vec::new();
                while let Some(row) = source.next(db).await? {
                    rows.push(row);
                }
                if descends {
                    rows.reverse();
                }
                source.rows = rows.into_iter();
                order.clear();
            }
            Some(def) if assigns && ordered_by_index(def, &order) => {
                return Err(crate::uservar::refused(
                    "in a WHERE or HAVING with an ORDER BY of an indexed column",
                ));
            }
            _ => {}
        }
    }
    if order.is_empty() {
        let mut skip = offset;
        while limit.is_none_or(|limit| output.rows.len() < limit) {
            let Some(row) = source.next(db).await? else {
                break;
            };
            check.tick()?;
            if !reader.passes(filter.as_ref(), &row).await?
                || !reader.passes(having.as_ref(), &row).await?
            {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let values = output.project(&reader, &row).await?;
            output.rows.push(values);
        }
        return Ok(output.finish());
    }
    let mut sorted = crate::sort::Sorter::new(ascending, collations, offset, limit, max_rows);
    while let Some(row) = source.next(db).await? {
        check.tick()?;
        if !reader.passes(filter.as_ref(), &row).await?
            || !reader.passes(having.as_ref(), &row).await?
        {
            continue;
        }
        let mut key = Vec::with_capacity(order.len());
        for (at, (e, _)) in order.iter().enumerate() {
            let value = reader.value(e, &row).await?;
            key.push(predicate::text_key(texts.as_deref(), at, value));
        }
        sorted.push(key, row)?;
    }
    for row in sorted.finish()? {
        check.tick()?;
        let values = output.project(&reader, &row).await?;
        output.rows.push(values);
    }
    Ok(output.finish())
}

/// Whether an index has its first column first in `order`.
fn ordered_by_index(def: &TableDef, order: &[(Expr, bool)]) -> bool {
    let first = order
        .first()
        .and_then(|(e, _)| expr_col_index(e, &def.schema));
    first.is_some()
        && def
            .indexes
            .iter()
            .any(|index| index.cols.first() == first.as_ref())
}

/// `HAVING` over the values of the output, and the schema it reads them by.
fn having_of_output(
    having: &Expr,
    output: &Schema,
    projection: &[SelectItem],
) -> Result<(Expr, Schema)> {
    // An item put in where HAVING names it (`selectref::resolve`): its
    // column, which has it computed for the row.
    let items = having_items(projection, output);
    let having = map_expr(having, &|e| {
        let Expr::Nested(inner) = e else { return None };
        let written = inner.to_string();
        let at = items.as_ref()?.iter().position(|item| *item == written)?;
        Some(Expr::Identifier(Ident::new(format!("__elyra_having_{at}"))))
    });
    let filter = having_over_output(&having, output, projection)?;
    let columns = output.columns.iter().enumerate();
    let positional = Schema::new(
        columns
            .map(|(i, column)| ColumnDef {
                name: format!("__elyra_having_{i}"),
                qualifier: Vec::new(),
                ..column.clone()
            })
            .collect(),
    );
    Ok((filter, positional))
}

/// The rows of the result, and what describes them.
struct Output<'a> {
    names: Vec<String>,
    columns: Vec<Proj<'a>>,
    schema: &'a Schema,
    table: Option<&'a str>,
    /// How a column with a subquery in it compares.
    compared: Vec<Compared>,
    rows: Vec<Vec<Value>>,
}

impl Output<'_> {
    async fn project(&mut self, reader: &Reader<'_>, row: &[Value]) -> Result<Vec<Value>> {
        let mut values = Vec::with_capacity(self.columns.len());
        for (column, compared) in self.columns.iter().zip(&mut self.compared) {
            values.push(match column {
                Proj::Expr(e) if expr_has_subquery(e) => {
                    let resolved = reader.bound(e, row).await?;
                    let value = crate::uservar::eval_whole(&resolved, self.schema, row)?;
                    compared.see(resolved, self.schema);
                    value
                }
                Proj::Expr(e) => crate::uservar::eval_whole(e, self.schema, row)?,
                Proj::Col(i) => row[*i].clone(),
            });
        }
        Ok(values)
    }

    fn describe(&self, rows: &mut [Vec<Value>]) -> Schema {
        let mut described =
            describe_projection(&self.names, &self.columns, self.schema, rows, self.table);
        let column_of =
            |e: &Expr| expr_col_index(e, self.schema).map(|i| self.schema.columns[i].clone());
        for (at, column) in self.columns.iter().enumerate() {
            let Proj::Expr(e) = column else { continue };
            if !expr_has_subquery(e) {
                continue;
            }
            let mut column = per_row_column(
                self.names[at].clone(),
                e,
                self.compared[at].form(e),
                None,
                rows.iter().map(|row| &row[at]),
                &column_of,
                self.schema,
            );
            crate::hybrid::settle(&mut column, e, &column_of, rows, at);
            described.columns[at] = column;
        }
        described
    }

    fn finish(mut self) -> QueryResult {
        let mut rows = std::mem::take(&mut self.rows);
        let schema = self.describe(&mut rows);
        QueryResult::Rows(RowStream::literal(schema, rows))
    }
}

/// `query` with the derived tables that set variables before the rows are
/// read (`(SELECT @n := 0) i`) as their values. MySQL reads those first,
/// wherever they are in the `FROM`.
pub(super) fn read_initial_values<'a>(
    db: &'a Session,
    vindex: &'a VectorRegistry,
    query: &'a SqlQuery,
) -> Running<'a, Option<SqlQuery>> {
    Box::pin(read_initial_values_in_order(db, vindex, query))
}

async fn read_initial_values_in_order(
    db: &Session,
    vindex: &VectorRegistry,
    query: &SqlQuery,
) -> Result<Option<SqlQuery>> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Ok(None);
    };
    let factors = |select: &Select| -> usize {
        select
            .from
            .iter()
            .flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)))
            .filter(|relation| crate::uservar::sets_initial(relation))
            .count()
    };
    if factors(select) == 0 {
        return Ok(None);
    }
    let mut query = query.clone();
    if let SetExpr::Select(select) = query.body.as_mut() {
        for t in &mut select.from {
            let joins = t.joins.iter_mut().map(|j| &mut j.relation);
            for relation in std::iter::once(&mut t.relation).chain(joins) {
                if !crate::uservar::sets_initial(relation) {
                    continue;
                }
                let TableFactor::Derived { subquery, .. } = relation else {
                    continue;
                };
                **subquery = literal_query(db, vindex, subquery).await?;
            }
        }
    }
    Ok(Some(query))
}

/// The query of one row, `query`, as its values.
async fn literal_query(
    db: &Session,
    vindex: &VectorRegistry,
    query: &SqlQuery,
) -> Result<SqlQuery> {
    let QueryResult::Rows(mut stream) = Box::pin(select(db, vindex, query)).await? else {
        return Err(Error::Query("a derived table without rows".into()));
    };
    let columns = stream.schema.columns.clone();
    let rows = stream.next_batch(2).await?;
    let nulls = vec![Value::Null; columns.len()];
    let items: Vec<String> = columns
        .iter()
        .zip(rows.first().unwrap_or(&nulls))
        .map(|(column, value)| {
            let name = column.name.replace('`', "``");
            format!("{} AS `{name}`", typed_sql_literal(value))
        })
        .collect();
    let none = if rows.is_empty() { " LIMIT 0" } else { "" };
    parse_query(&format!("SELECT {}{none}", items.join(", ")))
}

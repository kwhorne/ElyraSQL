//! Window functions over materialised rows: the rows of a stored table, or
//! whatever another FROM, a grouping or a `HAVING` left ([`groups`] reads
//! those). One evaluator for all of them, so a window means the same over a
//! table and over a join.
//!
//! The rows are kept in an order of their own. Each window sorts them by its
//! `PARTITION BY` and `ORDER BY`, and they stay in the last window's order:
//! what MySQL returns without an `ORDER BY`, and how it breaks its ties.

use super::*;
use crate::predicate::KeyForm;
use crate::uniontype;
use crate::windowspec::{self, bound_distance, frame_bounds, UNNAMED};
use elyra_core::cancel::{CancelCheck, QueryCancel};
use sqlparser::ast::{
    Function, SelectItem, WindowFrame, WindowFrameBound, WindowFrameUnits, WindowSpec, WindowType,
};
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// Bytes of JSON one window function may make: `JSON_ARRAYAGG(x) OVER (ORDER
/// BY k)` writes the rows so far for every row.
const JSON_MAX_BYTES: usize = 1 << 30;

/// Additions one window function makes frame by frame, each frame from its
/// first row on as MySQL adds them, before it sums over a tree instead: a
/// wide moving frame over many floats would take the square of the rows.
const FLOAT_SUM_MAX: usize = 200_000_000;

/// A window function to compute.
struct Call {
    /// As the select list or `ORDER BY` has it.
    expr: Expr,
    spec: WindowSpec,
}

impl Call {
    fn function(&self) -> Result<&Function> {
        match &self.expr {
            Expr::Function(f) => Ok(f),
            _ => Err(Error::Unsupported("expected a window function".into())),
        }
    }

    /// What MySQL's errors call its window.
    fn window(&self) -> &str {
        self.spec
            .window_name
            .as_ref()
            .map_or(UNNAMED, |name| name.value.as_str())
    }

    /// What the rows are sorted by: the partitions, then their order.
    fn sort_keys(&self) -> Vec<(Expr, bool)> {
        self.spec
            .partition_by
            .iter()
            .map(|expr| (expr.clone(), true))
            .chain(
                self.spec
                    .order_by
                    .iter()
                    .map(|o| (o.expr.clone(), o.asc.unwrap_or(true))),
            )
            .collect()
    }
}

/// `expr` with `with` put in for each node it gives one for, outside the
/// expression's subqueries.
fn replace_nodes(expr: &mut Expr, with: &dyn Fn(&Expr) -> Option<Expr>) {
    struct Replace<'a> {
        with: &'a dyn Fn(&Expr) -> Option<Expr>,
        queries: usize,
    }
    impl VisitorMut for Replace<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
            self.queries += 1;
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &mut SqlQuery) -> ControlFlow<()> {
            self.queries -= 1;
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if self.queries == 0 {
                if let Some(new) = (self.with)(expr) {
                    *expr = new;
                }
            }
            ControlFlow::Continue(())
        }
    }
    let _ = VisitMut::visit(expr, &mut Replace { with, queries: 0 });
}

/// The column the `at`th window function's values are.
fn window_column(at: usize) -> Expr {
    Expr::Identifier(Ident::new(format!("__elyra_w{at}")))
}

/// The window functions of `select`'s projection and of `order_exprs` (their
/// windows inline, see [`windowspec::inline_named_windows`]) over `rows` of
/// `schema`, then the projection, the `ORDER BY` and the page: the tail of
/// [`window_select`], shared with [`groups::over_groups`].
/// `default_table` names the source table of the columns `schema` does not.
#[allow(clippy::too_many_arguments)]
pub(super) fn window_rows(
    cancel: &Arc<QueryCancel>,
    select: &Select,
    mut rows: Vec<Vec<Value>>,
    schema: &Schema,
    default_table: Option<String>,
    order_exprs: &[(Expr, bool)],
    offset: usize,
    limit: Option<usize>,
) -> Result<QueryResult> {
    let mut projection = expand_projection_stars(&select.projection, schema);
    let calls = window_calls(&projection, order_exprs)?;
    let mut check = CancelCheck::new(cancel.clone());
    let mut perm: Vec<usize> = (0..rows.len()).collect();
    let mut computed: Vec<Option<(ColumnDef, Vec<Value>)>> = calls.iter().map(|_| None).collect();
    for (keys, members) in sort_groups(&calls, &select.named_window) {
        let sorted = Sorted::new(&keys, &mut perm, &rows, schema, &mut check)?;
        let mut frames = FrameCache::default();
        for at in members {
            let window = Partitioned::new(&calls[at], &sorted, &perm, &rows, schema);
            computed[at] = Some(window.compute(&mut frames, &mut check)?);
        }
    }

    // Each function's values are a column of the rows from here on.
    let mut extended = schema.clone();
    let width = schema.columns.len();
    for (at, column) in computed.into_iter().enumerate() {
        let Some((mut column, values)) = column else {
            return Err(Error::Query("a window function was not computed".into()));
        };
        column.name = format!("__elyra_w{at}");
        column.qualifier = Vec::new();
        extended.columns.push(column);
        if !extended.tables.is_empty() {
            extended.tables.push(String::new());
        }
        for (row, value) in rows.iter_mut().zip(values) {
            row.push(value);
        }
    }
    let computed = |expr: &Expr| {
        calls
            .iter()
            .position(|call| call.expr == *expr)
            .map(window_column)
    };
    for item in &mut projection {
        if let SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } = item {
            replace_nodes(expr, &computed);
        }
    }
    // In the last window's order, which breaks an ORDER BY's ties: that one
    // sorts the rows as they lie in memory, by their places in it.
    if order_exprs.is_empty() {
        rows = perm.iter().map(|&i| std::mem::take(&mut rows[i])).collect();
    }

    let (mut out_schema, mut out_rows) = project_exprs(
        &projection,
        &extended,
        &rows,
        default_table.as_deref(),
        &mut check,
    )?;
    let column_of = |expr: &Expr| match expr {
        Expr::Identifier(ident) => {
            predicate::resolve_index_parts(std::slice::from_ref(ident), &extended).ok()
        }
        Expr::CompoundIdentifier(parts) => predicate::resolve_index_parts(parts, &extended).ok(),
        _ => None,
    };
    for (at, item) in projection.iter().enumerate() {
        let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) = item else {
            continue;
        };
        let direct = column_of(expr);
        if direct.is_some_and(|i| i < width) {
            continue;
        }
        // A computed column has no source table.
        if let Some(table) = out_schema.tables.get_mut(at) {
            table.clear();
        }
        let column = &mut out_schema.columns[at];
        if direct.is_some() {
            continue;
        }
        // MySQL has written the rows to a temporary table: `YEAR(d)` there
        // is an integer.
        column.result_metadata.year = false;
        column.result_metadata.bit = None;
        column.result_metadata.bit_item = None;
        // `COALESCE(LAG(d) OVER w, 0)`: MySQL's type where its rules give a
        // number, not the first row's.
        if let Some(ty) = crate::viewtype::numeric_result_type(expr, &|e| {
            column_of(e).map(|i| extended.columns[i].ty.clone())
        }) {
            let from = Schema::new(vec![ColumnDef::new("", column.ty.clone(), true)]);
            let to = Schema::new(vec![ColumnDef::new("", ty.clone(), true)]);
            if column.ty != ty {
                for row in &mut out_rows {
                    let mut value = [vec![std::mem::replace(&mut row[at], Value::Null)]];
                    uniontype::convert_rows(&mut value, &from, &to);
                    let [mut value] = value;
                    row[at] = value.pop().unwrap_or(Value::Null);
                }
                column.ty = ty;
            }
        }
    }
    stored_interval_texts(&mut out_schema);

    if !order_exprs.is_empty() {
        let order: Vec<(Expr, bool)> = order_exprs
            .iter()
            .map(|(expr, asc)| {
                let mut expr = expr.clone();
                replace_nodes(&mut expr, &computed);
                (expr, *asc)
            })
            .collect();
        out_rows = sort_output(
            &order,
            &projection,
            (&extended, &rows, width),
            &perm,
            &out_schema,
            out_rows,
            &mut check,
        )?;
    }
    apply_offset_limit(&mut out_rows, offset, limit);
    Ok(QueryResult::Rows(RowStream::literal(out_schema, out_rows)))
}

/// The distinct window functions of the select list, then of `ORDER BY`.
fn window_calls(projection: &[SelectItem], order: &[(Expr, bool)]) -> Result<Vec<Call>> {
    let mut calls: Vec<Call> = Vec::new();
    let mut failure = None;
    let mut collect = |expr: &Expr| {
        windowspec::for_each_window(expr, &mut |expr, f| {
            if calls.iter().any(|call| call.expr == *expr) {
                return;
            }
            let spec = windowspec::check_call(f).and_then(|()| match &f.over {
                Some(WindowType::WindowSpec(spec)) => Ok(spec.clone()),
                _ => Err(Error::Unsupported("a named window was not resolved".into())),
            });
            match spec {
                Ok(spec) => calls.push(Call {
                    expr: expr.clone(),
                    spec,
                }),
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        });
    };
    for item in projection {
        if let SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } = item {
            collect(expr);
        }
    }
    for (expr, _) in order {
        collect(expr);
    }
    failure.map_or(Ok(calls), Err)
}

/// The sorts the windows take, in MySQL's order, each with the calls (of
/// `calls`) it serves: the windows of the `WINDOW` clause as defined there,
/// then the others as written; one that sorts as an earlier one does is
/// computed with it. One that does not sort takes the rows as they are then.
#[allow(clippy::type_complexity)]
fn sort_groups(
    calls: &[Call],
    named: &[sqlparser::ast::NamedWindowDefinition],
) -> Vec<(Vec<(Expr, bool)>, Vec<usize>)> {
    let mut order: Vec<usize> = (0..calls.len()).collect();
    order.sort_by_key(|&at| {
        calls[at]
            .spec
            .window_name
            .as_ref()
            .and_then(|name| {
                named
                    .iter()
                    .position(|w| w.0.value.eq_ignore_ascii_case(&name.value))
            })
            .unwrap_or(named.len())
    });
    let mut groups: Vec<(Vec<(Expr, bool)>, Vec<usize>)> = Vec::new();
    for at in order {
        let keys = calls[at].sort_keys();
        let same = groups
            .iter()
            .position(|(seen, _)| !keys.is_empty() && *seen == keys);
        match same {
            Some(group) => groups[group].1.push(at),
            None => groups.push((keys, vec![at])),
        }
    }
    groups
}

/// The rows sorted by one key list, and the keys.
struct Sorted {
    keys: Vec<(Expr, bool)>,
    collations: Vec<elyra_core::Collation>,
    /// The keys of the `i`th row, in the sorted order, at `i * keys.len()`.
    values: Vec<Value>,
}

impl Sorted {
    /// Sort `perm` by `keys`, rows that tie as they were.
    fn new(
        keys: &[(Expr, bool)],
        perm: &mut [usize],
        rows: &[Vec<Value>],
        schema: &Schema,
        check: &mut CancelCheck,
    ) -> Result<Self> {
        let collations: Vec<_> = keys
            .iter()
            .map(|(expr, _)| collationfn::of(expr, schema))
            .collect();
        let mut values = Vec::with_capacity(rows.len().saturating_mul(keys.len()));
        if !keys.is_empty() {
            let forms = predicate::key_forms(keys.iter().map(|(e, _)| e), schema);
            for row in rows {
                check.tick()?;
                for (at, (expr, _)) in keys.iter().enumerate() {
                    let value = predicate::eval_row(expr, schema, row)?;
                    values.push(predicate::sort_key(forms.as_deref(), at, value));
                }
            }
        }
        for at in 0..keys.len() {
            one_type(&mut values, at, keys.len());
        }
        let mut sorted = Sorted {
            keys: keys.to_vec(),
            collations,
            values,
        };
        if keys.is_empty() {
            return Ok(sorted);
        }
        match sorted.codes(rows.len(), check)? {
            Some(codes) => {
                // With the place each row had, so rows that tie keep it.
                let mut order: Vec<(u128, usize, usize)> = perm
                    .iter()
                    .enumerate()
                    .map(|(place, &row)| (codes[row], place, row))
                    .collect();
                check.tick_now()?;
                order.sort_unstable();
                for (to, (_, _, row)) in perm.iter_mut().zip(order) {
                    *to = row;
                }
            }
            None => perm.sort_by(|&a, &b| sorted.compare(a, b, 0, keys.len())),
        }
        check.tick_now()?;
        // From the rows' order to the sorted one, to be read in a row.
        let mut values = Vec::with_capacity(sorted.values.len());
        for &row in perm.iter() {
            let from = row * keys.len();
            values.extend(
                sorted.values[from..from + keys.len()]
                    .iter_mut()
                    .map(|value| std::mem::replace(value, Value::Null)),
            );
        }
        sorted.values = values;
        Ok(sorted)
    }

    /// A number for each row that sorts as its keys do, when they fit in one:
    /// comparing the rows' own values reads all over memory, and took most of
    /// a window's time.
    fn codes(&self, rows: usize, check: &mut CancelCheck) -> Result<Option<Vec<u128>>> {
        let mut codes = vec![0u128; rows];
        // How many numbers the keys so far take.
        let mut taken = 1u128;
        for (at, (_, ascending)) in self.keys.iter().enumerate() {
            check.tick_now()?;
            let column = || (0..rows).map(|row| self.key(row, at));
            let numbers: Vec<Option<i128>> =
                if column().all(|value| matches!(value, Value::Text(_) | Value::Null)) {
                    self.text_ranks(rows, at)
                } else {
                    match whole_numbers(column()) {
                        Some(numbers) => numbers,
                        None => return Ok(None),
                    }
                };
            let (least, most) = numbers
                .iter()
                .flatten()
                .fold((i128::MAX, i128::MIN), |(least, most), &n| {
                    (least.min(n), most.max(n))
                });
            // NULL is the first.
            let size = if least > most {
                1
            } else {
                match most
                    .checked_sub(least)
                    .and_then(|range| u128::try_from(range).ok()?.checked_add(2))
                {
                    Some(size) => size,
                    None => return Ok(None),
                }
            };
            taken = match taken.checked_mul(size) {
                Some(taken) => taken,
                None => return Ok(None),
            };
            for (code, number) in codes.iter_mut().zip(numbers) {
                let place = number.map_or(0, |n| (n - least) as u128 + 1);
                let place = if *ascending { place } else { size - 1 - place };
                *code = *code * size + place;
            }
        }
        Ok(Some(codes))
    }

    /// Each row's place among the distinct texts of the `at`th key.
    fn text_ranks(&self, rows: usize, at: usize) -> Vec<Option<i128>> {
        let collation = self.collations[at];
        let mut distinct: std::collections::HashMap<Vec<u8>, usize> =
            std::collections::HashMap::new();
        let mut texts: Vec<&Value> = Vec::new();
        let mut of_row = Vec::with_capacity(rows);
        let mut key = Vec::new();
        for row in 0..rows {
            let value = self.key(row, at);
            if value.is_null() {
                of_row.push(None);
                continue;
            }
            key.clear();
            value.push_collation_key_coll(&mut key, collation);
            let seen = match distinct.get(key.as_slice()) {
                Some(&seen) => seen,
                None => {
                    distinct.insert(key.clone(), texts.len());
                    texts.push(value);
                    texts.len() - 1
                }
            };
            of_row.push(Some(seen));
        }
        let mut order: Vec<usize> = (0..texts.len()).collect();
        order.sort_by(|&a, &b| texts[a].total_cmp_coll(texts[b], collation));
        let mut ranks = vec![0i128; texts.len()];
        let mut rank = 0;
        for pair in order.windows(2) {
            if texts[pair[0]].total_cmp_coll(texts[pair[1]], collation) != Ordering::Equal {
                rank += 1;
            }
            ranks[pair[1]] = rank;
        }
        of_row
            .into_iter()
            .map(|seen| seen.map(|seen| ranks[seen]))
            .collect()
    }

    fn key(&self, row: usize, at: usize) -> &Value {
        &self.values[row * self.keys.len() + at]
    }

    /// Rows `a` and `b` by the keys `from..to`.
    fn compare(&self, a: usize, b: usize, from: usize, to: usize) -> Ordering {
        for at in from..to {
            let order = self
                .key(a, at)
                .total_cmp_coll(self.key(b, at), self.collations[at]);
            if order != Ordering::Equal {
                return if self.keys[at].1 {
                    order
                } else {
                    order.reverse()
                };
            }
        }
        Ordering::Equal
    }
}

/// The `at`th of every `width` values as text, when some are and some are
/// not (`IF(a, 'x', 1)`): MySQL's type for them, and one that has an order.
/// Whether it changed any.
fn one_type(values: &mut [Value], at: usize, width: usize) -> bool {
    let is_text = |value: &Value| matches!(value, Value::Text(_));
    let column = || values.iter().skip(at).step_by(width);
    if !column().any(is_text) || column().all(|value| is_text(value) || value.is_null()) {
        return false;
    }
    for value in values.iter_mut().skip(at).step_by(width) {
        if !is_text(value) {
            if let Some(text) = value.to_wire_string() {
                *value = Value::Text(text);
            }
        }
    }
    true
}

/// `values` as whole numbers that sort as they do, when all are of one kind
/// that has them; `None` for a NULL.
fn whole_numbers<'v>(values: impl Iterator<Item = &'v Value>) -> Option<Vec<Option<i128>>> {
    let mut kind = None;
    values
        .map(|value| {
            let (own, number) = match value {
                Value::Null => return Some(None),
                Value::Bool(b) => ((0, 0), i128::from(*b)),
                Value::Int(n) => ((0, 0), i128::from(*n)),
                Value::UInt(n) => ((0, 0), i128::from(*n)),
                Value::Decimal(units, scale) => ((1, *scale), *units),
                Value::Date(days) => ((2, 0), i128::from(*days)),
                Value::DateTime(micros) => ((3, 0), i128::from(*micros)),
                Value::Time(micros) => ((4, 0), i128::from(*micros)),
                _ => return None,
            };
            (*kind.get_or_insert(own) == own).then_some(Some(number))
        })
        .collect()
}

/// `[start, end)` in the sorted rows. An empty frame has `start >= end`.
type Span = (usize, usize);

/// The frames of windows over one sort, kept for the functions that share
/// them.
#[derive(Default)]
struct FrameCache(Vec<(usize, Option<WindowFrame>, Rc<Vec<Span>>)>);

/// One window over the sorted rows.
struct Partitioned<'a> {
    call: &'a Call,
    sorted: &'a Sorted,
    /// The rows, in the window's order.
    perm: &'a [usize],
    rows: &'a [Vec<Value>],
    schema: &'a Schema,
    /// Each partition, in positions of `perm`.
    partitions: Vec<Span>,
}

impl<'a> Partitioned<'a> {
    fn new(
        call: &'a Call,
        sorted: &'a Sorted,
        perm: &'a [usize],
        rows: &'a [Vec<Value>],
        schema: &'a Schema,
    ) -> Self {
        let mut window = Partitioned {
            call,
            sorted,
            perm,
            rows,
            schema,
            partitions: Vec::new(),
        };
        window.partitions = window.runs((0, perm.len()), 0, call.spec.partition_by.len());
        window
    }

    /// `span` split where the keys `from..to` change.
    fn runs(&self, span: Span, from: usize, to: usize) -> Vec<Span> {
        let mut out = Vec::new();
        let mut start = span.0;
        for at in span.0..span.1 {
            let ends =
                at + 1 == span.1 || self.sorted.compare(at, at + 1, from, to) != Ordering::Equal;
            if ends {
                out.push((start, at + 1));
                start = at + 1;
            }
        }
        out
    }

    /// The rows of `partition` that tie in the window's `ORDER BY`: all of
    /// them without one.
    fn peers(&self, partition: Span) -> Vec<Span> {
        self.runs(
            partition,
            self.call.spec.partition_by.len(),
            self.sorted.keys.len(),
        )
    }

    /// The function's column, and its value for each row, by the row's place
    /// in `rows`.
    fn compute(
        &self,
        frames: &mut FrameCache,
        check: &mut CancelCheck,
    ) -> Result<(ColumnDef, Vec<Value>)> {
        let f = self.call.function()?;
        let name = windowspec::function_name(f);
        validate_window_function_arity(&name, function_argument_count(f)?)?;
        let args = windowspec::arguments(f);
        // MySQL checks a frame where the function takes none, too.
        let spans = self.frames(frames, check)?;
        match name.as_str() {
            "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" => {
                Ok(self.rank(&name))
            }
            "ntile" => self.ntile(count_argument(&args, 0, 1, "ntile")?),
            "lag" | "lead" => self.neighbour(&name, &args, check),
            "first_value" | "last_value" | "nth_value" => {
                let nth = match name.as_str() {
                    "nth_value" => count_argument(&args, 1, 1, "nth_value")?,
                    _ => 1,
                };
                let (column, values) = self.argument(&args, 0, check)?;
                let picked = |&(start, end): &Span| {
                    let at = if name == "last_value" {
                        end.checked_sub(1)
                    } else {
                        usize::try_from(nth - 1)
                            .ok()
                            .and_then(|skip| start.checked_add(skip))
                    };
                    at.filter(|&at| at >= start && at < end)
                        .map_or(Value::Null, |at| values[self.perm[at]].clone())
                };
                let mut out = vec![Value::Null; self.rows.len()];
                for (at, span) in spans.iter().enumerate() {
                    out[self.perm[at]] = picked(span);
                }
                Ok((column, out))
            }
            _ => self.aggregate(&name, f, &args, &spans, check),
        }
    }

    /// The `at`th argument: its column, nullable, and its value for each row.
    fn argument(
        &self,
        args: &[&Expr],
        at: usize,
        check: &mut CancelCheck,
    ) -> Result<(ColumnDef, Vec<Value>)> {
        let Some(expr) = args.get(at) else {
            return Err(Error::Unsupported("a window function's argument".into()));
        };
        let item = [SelectItem::UnnamedExpr((*expr).clone())];
        let (mut schema, rows) = project_exprs(&item, self.schema, self.rows, None, check)?;
        let mut column = schema
            .columns
            .pop()
            .ok_or_else(|| Error::Query("a window function's argument has no column".into()))?;
        let mut values: Vec<Value> = rows
            .into_iter()
            .map(|mut row| match row.pop() {
                // A predicate's TRUE is the integer 1, as in MySQL.
                Some(Value::Bool(b)) if column.ty != ColumnType::Bool => Value::Int(i64::from(b)),
                Some(value) => value,
                None => Value::Null,
            })
            .collect();
        if one_type(&mut values, 0, 1) {
            column = ColumnDef::new(column.name, ColumnType::Text, true);
        }
        column.nullable = true;
        let metadata = &mut column.result_metadata;
        // An INT is a BIGINT here, and no key of its table.
        metadata.declared_int = None;
        metadata.bit = None;
        metadata.bit_item = None;
        metadata.number = metadata.number.map(elyra_core::DeclaredNumber::of_value);
        metadata.primary_key = false;
        metadata.unique_key = false;
        metadata.auto_increment = false;
        if metadata.interval_text.is_some() {
            // The text MySQL wrote to its temporary table.
            column.result_metadata = predicate::stored_interval_text(column.result_metadata);
            values.iter_mut().for_each(interval_text_value);
        }
        Ok((column, values))
    }

    /// `ROW_NUMBER`, `RANK`, `DENSE_RANK`, `PERCENT_RANK` and `CUME_DIST`.
    fn rank(&self, name: &str) -> (ColumnDef, Vec<Value>) {
        let mut out = vec![Value::Null; self.rows.len()];
        for &partition in &self.partitions {
            let (start, end) = partition;
            let rows = end - start;
            for (group, (first, last)) in self.peers(partition).into_iter().enumerate() {
                let rank = first - start;
                for at in first..last {
                    out[self.perm[at]] = match name {
                        "row_number" => Value::UInt((at - start) as u64 + 1),
                        "rank" => Value::UInt(rank as u64 + 1),
                        "dense_rank" => Value::UInt(group as u64 + 1),
                        "percent_rank" if rows == 1 => Value::Float(0.0),
                        "percent_rank" => Value::Float(rank as f64 / (rows - 1) as f64),
                        _ => Value::Float((last - start) as f64 / rows as f64),
                    };
                }
            }
        }
        let ty = match name {
            "percent_rank" | "cume_dist" => ColumnType::Float,
            _ => ColumnType::UInt,
        };
        (ColumnDef::new("", ty, false), out)
    }

    /// `NTILE(buckets)`: the first `rows % buckets` buckets have one row more.
    /// Computed for each row, never for each bucket: `buckets` is the
    /// query's, and may be any number.
    fn ntile(&self, buckets: u64) -> Result<(ColumnDef, Vec<Value>)> {
        let mut out = vec![Value::Null; self.rows.len()];
        for &(start, end) in &self.partitions {
            let rows = (end - start) as u64;
            let small = rows / buckets;
            let larger = rows % buckets;
            let in_larger = larger * (small + 1);
            for at in start..end {
                let row = (at - start) as u64;
                let bucket = if row < in_larger {
                    row / (small + 1)
                } else {
                    // `small` is 0 only when every row is in a larger bucket.
                    (row - in_larger)
                        .checked_div(small)
                        .map_or(row, |bucket| larger + bucket)
                };
                out[self.perm[at]] = Value::UInt(bucket + 1);
            }
        }
        Ok((ColumnDef::new("", ColumnType::UInt, false), out))
    }

    /// `LAG` and `LEAD`: the value so many rows away, or the default, which
    /// is the current row's. The column is of both types, as MySQL aggregates
    /// them for a `CASE`.
    fn neighbour(
        &self,
        name: &str,
        args: &[&Expr],
        check: &mut CancelCheck,
    ) -> Result<(ColumnDef, Vec<Value>)> {
        let away = match args.len() {
            0 | 1 => 1,
            _ => count_argument(args, 1, 0, name)?,
        };
        let away = usize::try_from(away).unwrap_or(usize::MAX);
        let (mut column, values) = self.argument(args, 0, check)?;
        let default = match args.get(2) {
            Some(_) => Some(self.argument(args, 2, check)?),
            None => None,
        };
        let mut values: Vec<Vec<Value>> = values.into_iter().map(|v| vec![v]).collect();
        let mut defaults: Vec<Vec<Value>> = Vec::new();
        if let Some((default_column, default_values)) = default {
            defaults = default_values.into_iter().map(|v| vec![v]).collect();
            let is_null =
                |at: usize| vec![matches!(args[at], Expr::Value(sqlparser::ast::Value::Null))];
            let own = Schema::new(vec![column.clone()]);
            let other = Schema::new(vec![default_column]);
            let both = uniontype::set_operation_schema(&[(&own, is_null(0)), (&other, is_null(2))]);
            uniontype::convert_rows(&mut values, &own, &both);
            uniontype::convert_rows(&mut defaults, &other, &both);
            if let Some(merged) = both.columns.into_iter().next() {
                column = merged;
            }
            column.nullable = true;
        }
        let mut out = vec![Value::Null; self.rows.len()];
        for &(start, end) in &self.partitions {
            for at in start..end {
                let target = if name == "lag" {
                    at.checked_sub(away).filter(|&to| to >= start)
                } else {
                    at.checked_add(away).filter(|&to| to < end)
                };
                let row = self.perm[at];
                out[row] = match target {
                    Some(to) => values[self.perm[to]].first().cloned(),
                    None => defaults.get_mut(row).and_then(Vec::pop),
                }
                .unwrap_or(Value::Null);
            }
        }
        Ok((column, out))
    }

    /// An aggregate over each row's frame.
    fn aggregate(
        &self,
        name: &str,
        f: &Function,
        args: &[&Expr],
        spans: &[Span],
        check: &mut CancelCheck,
    ) -> Result<(ColumnDef, Vec<Value>)> {
        // The column is the aggregate's own, over a group.
        let mut plain = f.clone();
        plain.over = None;
        let item = SelectItem::UnnamedExpr(Expr::Function(plain));
        let plan = aggregate::build_plan(self.schema, std::slice::from_ref(&item), &[])?;
        let mut column = plan
            .out_schema()
            .columns
            .first()
            .cloned()
            .ok_or_else(|| Error::Query("a window aggregate has no column".into()))?;
        column.result_metadata.declared_int = None;
        column.nullable = !matches!(name, "count" | "bit_and" | "bit_or" | "bit_xor");

        let mut out = vec![Value::Null; self.rows.len()];
        if name == "count" && args.is_empty() {
            for (at, &(start, end)) in spans.iter().enumerate() {
                out[self.perm[at]] = Value::Int(end.saturating_sub(start) as i64);
            }
            return Ok((column, out));
        }
        // A BIT in a document is one of it: `JSON_ARRAYAGG(b) OVER ()`.
        let document = match (name, args) {
            ("json_arrayagg", [e]) | ("json_objectagg", [_, e]) => {
                aggregate::bit_document(e, self.schema)
            }
            _ => None,
        };
        let documents: Vec<&Expr>;
        let args = match (&document, args) {
            (Some(document), [key, _]) => {
                documents = vec![key, document];
                &documents
            }
            (Some(document), _) => {
                documents = vec![document];
                &documents
            }
            _ => args,
        };
        let (argument, values) = self.argument(args, 0, check)?;
        // In the window's order, so a frame is a slice.
        let values: Vec<Value> = {
            let mut values = values;
            self.perm
                .iter()
                .map(|&row| std::mem::replace(&mut values[row], Value::Null))
                .collect()
        };
        let values = match (crate::hexlit::number_arguments(name), args.first()) {
            (Some(_), Some(e)) if crate::predicate::is_member_column(e, self.schema) => values
                .into_iter()
                .map(|v| crate::predicate::number_of(v, e, self.schema))
                .collect(),
            _ => values,
        };
        let mut put = |at: usize, value: Value| out[self.perm[at]] = value;
        match name {
            "count" => {
                let mut seen = Vec::with_capacity(values.len() + 1);
                seen.push(0i64);
                for value in &values {
                    seen.push(seen[seen.len() - 1] + i64::from(!value.is_null()));
                }
                for (at, &(start, end)) in spans.iter().enumerate() {
                    put(at, Value::Int(seen[end.max(start)] - seen[start]));
                }
            }
            "sum" | "avg" => {
                let numbers = Numbers::new(&values)?;
                let mut exact = false;
                numbers.each(spans, name == "avg", check, &mut |at, value| {
                    exact |= matches!(value, Value::Decimal(..));
                    put(at, value);
                })?;
                // An expression whose type is not known until its values are:
                // the exact sum is a DECIMAL.
                if exact && column.ty == ColumnType::Float {
                    let scale = numbers.scale().unwrap_or(0);
                    let digits = if name == "avg" {
                        elyra_core::DIV_SCALE_INCREMENT
                    } else {
                        0
                    };
                    column.ty = ColumnType::Decimal(65, scale.saturating_add(digits));
                }
            }
            "min" | "max" => {
                column = ColumnDef {
                    collation: argument.collation,
                    // The text, no member any more.
                    result_metadata: elyra_core::ResultColumnMetadata {
                        members: None,
                        ..argument.result_metadata
                    },
                    ..column
                };
                let least = name == "min";
                extremes(&values, spans, least, column.collation, check, &mut put)?;
            }
            "json_arrayagg" | "json_objectagg" => {
                let members = match name {
                    "json_objectagg" => {
                        let (_, mut second) = self.argument(args, 1, check)?;
                        Some(
                            self.perm
                                .iter()
                                .map(|&row| std::mem::replace(&mut second[row], Value::Null))
                                .collect::<Vec<_>>(),
                        )
                    }
                    _ => None,
                };
                json_frames(&values, members.as_deref(), spans, check, &mut put)?;
            }
            "bit_and" | "bit_or" | "bit_xor" => {
                running(spans, check, &mut put, &mut Bits::new(name, &values))?;
            }
            _ => running(spans, check, &mut put, &mut Variance::new(name, &values))?,
        }
        Ok((column, out))
    }

    /// The frame of each row, in positions of `perm`.
    fn frames(&self, cache: &mut FrameCache, check: &mut CancelCheck) -> Result<Rc<Vec<Span>>> {
        let partition_keys = self.call.spec.partition_by.len();
        let frame = &self.call.spec.window_frame;
        if let Some((_, _, spans)) = cache
            .0
            .iter()
            .find(|(keys, seen, _)| *keys == partition_keys && seen == frame)
        {
            return Ok(spans.clone());
        }
        let bounds = match frame {
            Some(frame) => {
                let (start, end) = frame_bounds(frame);
                Some((
                    frame.units,
                    self.bound(frame, start)?,
                    self.bound(frame, end)?,
                ))
            }
            None => None,
        };
        let distances = match &bounds {
            Some((WindowFrameUnits::Range, start, end)) => match (start, end) {
                (Bound::Away { .. }, _) | (_, Bound::Away { .. }) => {
                    Some(Distances::new(self, [start, end])?)
                }
                _ => None,
            },
            _ => None,
        };
        let mut spans = Vec::with_capacity(self.perm.len());
        for &partition in &self.partitions {
            let peers = self.peers(partition);
            match &bounds {
                Some((WindowFrameUnits::Rows, start, end)) => {
                    for at in partition.0..partition.1 {
                        spans.push((start.first_row(at, partition), end.row_after(at, partition)));
                    }
                }
                // `GROUPS`, which MySQL refuses: `ROWS` that counts ties once.
                Some((WindowFrameUnits::Groups, start, end)) => {
                    let groups = (0, peers.len());
                    for (at, peer) in peers.iter().enumerate() {
                        let first = peers
                            .get(start.first_row(at, groups))
                            .map_or(partition.1, |group| group.0);
                        let last = end
                            .row_after(at, groups)
                            .checked_sub(1)
                            .and_then(|at| peers.get(at))
                            .map_or(partition.0, |group| group.1);
                        spans.extend((peer.0..peer.1).map(|_| (first, last)));
                    }
                }
                // The default is `RANGE UNBOUNDED PRECEDING`: to the last
                // row that ties, or all of them without an ORDER BY.
                None => {
                    for (first, last) in peers {
                        spans.extend((first..last).map(|_| (partition.0, last)));
                    }
                }
                Some((WindowFrameUnits::Range, start, end)) => {
                    for peer in peers {
                        check.tick()?;
                        let span = match &distances {
                            Some(distances) => distances.span(self, partition, peer, start, end)?,
                            None => (
                                if matches!(start, Bound::First) {
                                    partition.0
                                } else {
                                    peer.0
                                },
                                if matches!(end, Bound::Last) {
                                    partition.1
                                } else {
                                    peer.1
                                },
                            ),
                        };
                        spans.extend((peer.0..peer.1).map(|_| span));
                    }
                }
            }
        }
        let spans = Rc::new(spans);
        cache.0.push((partition_keys, frame.clone(), spans.clone()));
        Ok(spans)
    }

    /// A bound of `frame`, its distance evaluated.
    fn bound(&self, frame: &WindowFrame, bound: &WindowFrameBound) -> Result<Bound> {
        let invalid = || windowspec::frame_bound_error(self.call.window());
        let back = matches!(bound, WindowFrameBound::Preceding(_));
        let Some(distance) = bound_distance(bound) else {
            return Ok(match bound {
                WindowFrameBound::CurrentRow => Bound::Current,
                _ if back => Bound::First,
                _ => Bound::Last,
            });
        };
        match frame.units {
            WindowFrameUnits::Rows | WindowFrameUnits::Groups => match constant(distance)? {
                Value::Int(n) => usize::try_from(n).map_err(|_| invalid()),
                Value::UInt(n) => Ok(usize::try_from(n).unwrap_or(usize::MAX)),
                _ => Err(invalid()),
            }
            .map(|rows| Bound::Rows { rows, back }),
            WindowFrameUnits::Range => {
                let distance = match distance {
                    Expr::Interval(interval) => {
                        match predicate::constant_interval_step(interval)? {
                            Some(step) if step.n >= 0 => Distance::Interval(step),
                            _ => return Err(invalid()),
                        }
                    }
                    other => match constant(other)? {
                        value @ (Value::Int(_)
                        | Value::UInt(_)
                        | Value::Decimal(..)
                        | Value::Float(_))
                            if value.as_f64().is_some_and(|n| n >= 0.0) =>
                        {
                            Distance::Number(value)
                        }
                        _ => return Err(invalid()),
                    },
                };
                Ok(Bound::Away { distance, back })
            }
        }
    }
}

/// A frame's bound.
enum Bound {
    First,
    Last,
    Current,
    /// So many rows away.
    Rows {
        rows: usize,
        back: bool,
    },
    /// So far away in the `ORDER BY` value.
    Away {
        distance: Distance,
        back: bool,
    },
}

enum Distance {
    Number(Value),
    Interval(crate::interval::Step),
}

impl Bound {
    /// The first row of a `ROWS` frame that starts here, seen from `at`; or
    /// the first group of a `GROUPS` one.
    fn first_row(&self, at: usize, partition: Span) -> usize {
        match self {
            Bound::First => partition.0,
            Bound::Last => partition.1,
            Bound::Rows { rows, back: true } => at.saturating_sub(*rows).max(partition.0),
            Bound::Rows { rows, back: false } => at.saturating_add(*rows).min(partition.1),
            _ => at,
        }
    }

    /// The row after the last of a `ROWS` frame that ends here.
    fn row_after(&self, at: usize, partition: Span) -> usize {
        match self {
            Bound::First => partition.0,
            Bound::Last => partition.1,
            Bound::Rows { rows, back: true } => (at + 1).saturating_sub(*rows).max(partition.0),
            Bound::Rows { rows, back: false } => {
                at.saturating_add(1).saturating_add(*rows).min(partition.1)
            }
            _ => at + 1,
        }
    }
}

/// A place on the line a `RANGE` frame measures along: the units of a common
/// decimal scale, microseconds, or a DOUBLE.
#[derive(Clone, Copy)]
enum Point {
    Exact(i128),
    Float(f64),
}

impl Point {
    fn as_f64(self) -> f64 {
        match self {
            Point::Exact(n) => n as f64,
            Point::Float(n) => n,
        }
    }

    fn cmp(self, other: Point) -> Ordering {
        match (self, other) {
            (Point::Exact(a), Point::Exact(b)) => a.cmp(&b),
            (a, b) => a.as_f64().total_cmp(&b.as_f64()),
        }
    }

    fn moved(self, by: Point, back: bool) -> Point {
        match (self, by) {
            (Point::Exact(a), Point::Exact(b)) => Point::Exact(if back {
                a.saturating_sub(b)
            } else {
                a.saturating_add(b)
            }),
            (a, b) if back => Point::Float(a.as_f64() - b.as_f64()),
            (a, b) => Point::Float(a.as_f64() + b.as_f64()),
        }
    }
}

/// `value`, a number, in units of `scale`, or `None` when it is no exact one.
fn exact_units(value: &Value, scale: u8) -> Option<i128> {
    let (units, own) = match value {
        Value::Bool(b) => (i128::from(*b), 0),
        Value::Int(n) => (i128::from(*n), 0),
        Value::UInt(n) => (i128::from(*n), 0),
        Value::Decimal(units, own) => (*units, *own),
        _ => return None,
    };
    10i128
        .checked_pow(u32::from(scale.checked_sub(own)?))?
        .checked_mul(units)
}

/// A date's or time's place, in microseconds.
fn moment(value: &Value) -> Option<Point> {
    Some(Point::Exact(match value {
        Value::Date(days) => i128::from(*days) * 86_400_000_000,
        Value::DateTime(micros) | Value::Time(micros) => i128::from(*micros),
        _ => return None,
    }))
}

/// The `ORDER BY` values a `RANGE` frame measures from.
struct Distances {
    /// Each row's, in the window's order; `None` for NULL.
    points: Vec<Option<Point>>,
    ascending: bool,
    /// The decimal scale of exact numbers; `None` for floats.
    scale: Option<u8>,
}

impl Distances {
    fn new(window: &Partitioned<'_>, bounds: [&Bound; 2]) -> Result<Self> {
        let name = window.call.window();
        let at = window.call.spec.partition_by.len();
        let [(expr, ascending)] = &window.sorted.keys[at..] else {
            return Err(windowspec::range_order_error(name));
        };
        let places = 0..window.perm.len();
        let key = |place: usize| window.sorted.key(place, at);
        let distances = || {
            bounds.into_iter().filter_map(|bound| match bound {
                Bound::Away { distance, .. } => Some(distance),
                _ => None,
            })
        };
        // What the key is, by its first value; by its column when there is
        // none.
        let first = places.clone().map(key).find(|value| !value.is_null());
        let ty = match first {
            Some(value) => Some(infer_val(value)),
            None => match expr {
                Expr::Identifier(ident) => Some(std::slice::from_ref(ident)),
                Expr::CompoundIdentifier(parts) => Some(parts.as_slice()),
                _ => None,
            }
            .and_then(|parts| predicate::resolve_index_parts(parts, window.schema).ok())
            .map(|i| window.schema.columns[i].ty.clone()),
        };
        match ty {
            Some(ColumnType::Date | ColumnType::DateTime | ColumnType::Time) => {
                if distances().any(|d| matches!(d, Distance::Number(_))) {
                    return Err(windowspec::range_temporal_error(name));
                }
                return Ok(Distances {
                    points: places.map(|place| moment(key(place))).collect(),
                    ascending: *ascending,
                    scale: None,
                });
            }
            Some(
                ColumnType::Int
                | ColumnType::UInt
                | ColumnType::Bool
                | ColumnType::Float
                | ColumnType::Decimal(..),
            ) => {
                if distances().any(|d| matches!(d, Distance::Interval(_))) {
                    return Err(windowspec::range_numeric_error(name));
                }
            }
            Some(_) => return Err(windowspec::range_order_error(name)),
            None => {}
        }
        let numbers = || {
            places
                .clone()
                .map(key)
                .chain(distances().filter_map(|d| match d {
                    Distance::Number(value) => Some(value),
                    Distance::Interval(_) => None,
                }))
                .filter(|value| !value.is_null())
        };
        let scale = numbers()
            .map(|value| match value {
                Value::Decimal(_, scale) => *scale,
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        let scale = numbers()
            .all(|value| exact_units(value, scale).is_some())
            .then_some(scale);
        Ok(Distances {
            points: places
                .clone()
                .map(|place| {
                    let value = key(place);
                    match scale {
                        Some(scale) => exact_units(value, scale).map(Point::Exact),
                        None => value.as_mysql_f64().map(Point::Float),
                    }
                })
                .collect(),
            ascending: *ascending,
            scale,
        })
    }

    /// Where `bound` is, seen from the rows at `at`. `None` for a date out
    /// of range.
    fn target(&self, window: &Partitioned<'_>, at: usize, bound: &Bound) -> Result<Option<Point>> {
        let (Bound::Away { distance, back }, Some(point)) = (bound, self.points[at]) else {
            return Ok(None);
        };
        let back = *back == self.ascending;
        Ok(match distance {
            Distance::Number(value) => {
                let by = match self.scale {
                    Some(scale) => exact_units(value, scale).map(Point::Exact),
                    None => value.as_mysql_f64().map(Point::Float),
                };
                by.map(|by| point.moved(by, back))
            }
            Distance::Interval(step) => {
                let key = window.sorted.key(at, window.call.spec.partition_by.len());
                let step = if back { step.negated() } else { *step };
                let moved = predicate::moved(key.clone(), step)?;
                // A TIME that a day moves is no TIME any more.
                let comparable = matches!(key, Value::Time(_)) == matches!(moved, Value::Time(_));
                moment(&moved).filter(|_| comparable)
            }
        })
    }

    /// The frame of the rows `peer` of `partition`, which tie. NULLs are
    /// only as far from each other as they are.
    fn span(
        &self,
        window: &Partitioned<'_>,
        partition: Span,
        peer: Span,
        start: &Bound,
        end: &Bound,
    ) -> Result<Span> {
        let null = self.points[peer.0].is_none();
        // The first row of the partition that `passed` is false for: it is
        // true for some first rows, and for no other.
        let search = |passed: &dyn Fn(Option<Point>) -> bool| {
            partition.0
                + self.points[partition.0..partition.1].partition_point(|&point| passed(point))
        };
        let order = |point: Point, target: Point| {
            let order = point.cmp(target);
            if self.ascending {
                order
            } else {
                order.reverse()
            }
        };
        let first = match start {
            Bound::First => partition.0,
            Bound::Away { .. } if !null => match self.target(window, peer.0, start)? {
                Some(target) => search(&|point| match point {
                    // NULLs sort first, or last when descending.
                    None => self.ascending,
                    Some(point) => order(point, target) == Ordering::Less,
                }),
                None => return Ok((partition.1, partition.1)),
            },
            _ => peer.0,
        };
        let last = match end {
            Bound::Last => partition.1,
            Bound::Away { .. } if !null => match self.target(window, peer.0, end)? {
                Some(target) => search(&|point| match point {
                    None => self.ascending,
                    Some(point) => order(point, target) != Ordering::Greater,
                }),
                None => partition.1,
            },
            _ => peer.1,
        };
        Ok((first, last))
    }
}

/// A distance or a count, which names no column.
fn constant(expr: &Expr) -> Result<Value> {
    predicate::eval_row(expr, &Schema::new(Vec::new()), &[])
}

/// The `at`th argument of `function`, a number of rows from `least` up:
/// MySQL 1210 for any other value.
fn count_argument(args: &[&Expr], at: usize, least: u64, function: &str) -> Result<u64> {
    let value = args.get(at).and_then(|expr| constant(expr).ok());
    match value {
        Some(Value::Int(n)) => u64::try_from(n).ok(),
        Some(Value::UInt(n)) => Some(n),
        _ => None,
    }
    .filter(|&n| n >= least)
    .ok_or_else(|| windowspec::incorrect_arguments(function))
}

/// The numbers `SUM` and `AVG` add, in the window's order. Exact ones by
/// their running sums, so any frame is one subtraction and as exact as over
/// a group; floats are added frame by frame, first row to last, as MySQL
/// adds them.
struct Numbers {
    /// How many of the rows before each have a number.
    counts: Vec<i64>,
    sums: Sums,
}

enum Sums {
    /// The sums before each row, in units of a decimal scale.
    Exact(u8, Vec<i128>),
    Float(Vec<f64>),
}

impl Numbers {
    fn new(values: &[Value]) -> Result<Self> {
        // A date or a time is its number, `YYYYMMDD`.
        let values: Vec<Value> = values
            .iter()
            .map(|value| match value {
                Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
                    value.temporal_number().unwrap_or(Value::Null)
                }
                other => other.clone(),
            })
            .collect();
        let mut counts = Vec::with_capacity(values.len() + 1);
        counts.push(0i64);
        for value in &values {
            crate::convert::check_double(value)?;
            counts.push(counts[counts.len() - 1] + i64::from(value.as_mysql_f64().is_some()));
        }
        let scale = values.iter().try_fold(0u8, |widest, value| match value {
            Value::Decimal(_, scale) => Some(widest.max(*scale)),
            Value::Bool(_) | Value::Int(_) | Value::UInt(_) | Value::Null => Some(widest),
            _ => None,
        });
        let Some(scale) = scale else {
            let floats = values
                .iter()
                .map(|value| value.as_mysql_f64().unwrap_or(0.0))
                .collect();
            return Ok(Numbers {
                counts,
                sums: Sums::Float(floats),
            });
        };
        let mut sums = Vec::with_capacity(values.len() + 1);
        sums.push(0i128);
        for value in &values {
            let units = if value.is_null() {
                Some(0)
            } else {
                exact_units(value, scale)
            };
            let sum = units
                .and_then(|units| units.checked_add(sums[sums.len() - 1]))
                .ok_or_else(|| Error::OutOfRange("window DECIMAL sum overflowed".into()))?;
            sums.push(sum);
        }
        Ok(Numbers {
            counts,
            sums: Sums::Exact(scale, sums),
        })
    }

    /// The scale of an exact sum.
    fn scale(&self) -> Option<u8> {
        match &self.sums {
            Sums::Exact(scale, _) => Some(*scale),
            Sums::Float(_) => None,
        }
    }

    /// The sum or the average of each of `spans`.
    fn each(
        &self,
        spans: &[Span],
        average: bool,
        check: &mut CancelCheck,
        put: &mut dyn FnMut(usize, Value),
    ) -> Result<()> {
        let floats = match &self.sums {
            Sums::Exact(scale, sums) => {
                for (at, &(start, end)) in spans.iter().enumerate() {
                    let count = self.counts[end.max(start)] - self.counts[start];
                    if count == 0 {
                        put(at, Value::Null);
                        continue;
                    }
                    let units = sums[end]
                        .checked_sub(sums[start])
                        .ok_or_else(|| Error::OutOfRange("window DECIMAL sum overflowed".into()))?;
                    put(
                        at,
                        if average {
                            elyra_olap::exact_avg(units, *scale, count).ok_or_else(|| {
                                Error::OutOfRange("window DECIMAL average overflowed".into())
                            })?
                        } else {
                            Value::Decimal(units, *scale)
                        },
                    );
                }
                return Ok(());
            }
            Sums::Float(floats) => floats,
        };
        let mut additions = 0usize;
        let mut previous: Span = (0, 0);
        for &(start, end) in spans {
            let kept = if start == previous.0 && end >= previous.1 {
                previous.1
            } else {
                start
            };
            additions = additions.saturating_add(end.saturating_sub(kept));
            previous = (start, end);
        }
        let tree = (additions > FLOAT_SUM_MAX).then(|| NumericRangeSums::new(floats));
        let mut summed: Span = (0, 0);
        let mut sum = 0.0;
        for (at, &(start, end)) in spans.iter().enumerate() {
            check.tick()?;
            let count = self.counts[end.max(start)] - self.counts[start];
            if count == 0 {
                put(at, Value::Null);
                continue;
            }
            let total = match &tree {
                Some(tree) => tree.sum(start, end),
                None => {
                    if start != summed.0 || end < summed.1 {
                        summed = (start, start);
                        sum = 0.0;
                    }
                    for (added, number) in floats[summed.1..end].iter().enumerate() {
                        if added % 4096 == 4095 {
                            check.tick()?;
                        }
                        sum += number;
                    }
                    summed.1 = end;
                    sum
                }
            };
            put(
                at,
                Value::Float(if average { total / count as f64 } else { total }),
            );
        }
        Ok(())
    }
}

/// Sums of any run of floats, each of at most twice the logarithm of the
/// rows.
struct NumericRangeSums {
    leaf_count: usize,
    tree: Vec<f64>,
}

impl NumericRangeSums {
    fn new(values: &[f64]) -> Self {
        let leaf_count = values.len().next_power_of_two().max(1);
        let mut tree = vec![0.0; leaf_count * 2];
        tree[leaf_count..leaf_count + values.len()].copy_from_slice(values);
        for index in (1..leaf_count).rev() {
            tree[index] = tree[index * 2] + tree[index * 2 + 1];
        }
        Self { leaf_count, tree }
    }

    fn sum(&self, mut start: usize, mut end: usize) -> f64 {
        start += self.leaf_count;
        end += self.leaf_count;
        let mut left_sum = 0.0;
        let mut right_sum = 0.0;
        while start < end {
            if start % 2 == 1 {
                left_sum += self.tree[start];
                start += 1;
            }
            if end % 2 == 1 {
                end -= 1;
                right_sum += self.tree[end];
            }
            start /= 2;
            end /= 2;
        }
        left_sum + right_sum
    }
}

/// `MIN` (`least`) or `MAX` of each of `spans`; of values that tie, the
/// first. A frame never moves back within a partition, so the values that
/// can still be one are kept in order, and each is added and dropped once.
fn extremes(
    values: &[Value],
    spans: &[Span],
    least: bool,
    collation: elyra_core::Collation,
    check: &mut CancelCheck,
    put: &mut dyn FnMut(usize, Value),
) -> Result<()> {
    let worst = if least {
        Ordering::Greater
    } else {
        Ordering::Less
    };
    let mut candidates: VecDeque<usize> = VecDeque::new();
    let mut seen: Span = (0, 0);
    for (at, &(start, end)) in spans.iter().enumerate() {
        check.tick()?;
        if start >= end {
            put(at, Value::Null);
            continue;
        }
        if start < seen.0 || end < seen.1 || start > seen.1 {
            candidates.clear();
            seen = (start, start);
        }
        while candidates.front().is_some_and(|&first| first < start) {
            candidates.pop_front();
        }
        for next in seen.1..end {
            let value = &values[next];
            if value.is_null() {
                continue;
            }
            while candidates
                .back()
                .is_some_and(|&last| values[last].total_cmp_coll(value, collation) == worst)
            {
                candidates.pop_back();
            }
            candidates.push_back(next);
        }
        seen = (start, end);
        put(
            at,
            candidates
                .front()
                .map_or(Value::Null, |&first| values[first].clone()),
        );
    }
    Ok(())
}

/// An aggregate that takes rows but gives none back: a frame that only grows
/// is continued, any other computed anew, as MySQL does.
trait Accumulator {
    fn clear(&mut self);
    fn add(&mut self, at: usize) -> Result<()>;
    fn value(&self) -> Result<Value>;
}

fn running(
    spans: &[Span],
    check: &mut CancelCheck,
    put: &mut dyn FnMut(usize, Value),
    state: &mut dyn Accumulator,
) -> Result<()> {
    let mut seen: Option<(Span, Value)> = None;
    for (at, &(start, end)) in spans.iter().enumerate() {
        check.tick()?;
        let span = (start, end.max(start));
        let from = match &seen {
            Some((same, value)) if *same == span => {
                put(at, value.clone());
                continue;
            }
            Some((before, _)) if before.0 == span.0 && before.1 <= span.1 => before.1,
            _ => {
                state.clear();
                span.0
            }
        };
        for row in from..span.1 {
            check.tick()?;
            state.add(row)?;
        }
        let value = state.value()?;
        put(at, value.clone());
        seen = Some((span, value));
    }
    Ok(())
}

/// `BIT_AND`, `BIT_OR` and `BIT_XOR`.
struct Bits<'a> {
    name: &'a str,
    values: Vec<Option<u64>>,
    bits: u64,
}

impl<'a> Bits<'a> {
    fn new(name: &'a str, values: &[Value]) -> Self {
        let values = values
            .iter()
            .map(|value| match value {
                Value::Int(n) => Some(*n as u64),
                Value::UInt(n) => Some(*n),
                other => other.as_mysql_f64().map(|n| {
                    if n >= 0.0 {
                        n.round() as u64
                    } else {
                        n.round() as i64 as u64
                    }
                }),
            })
            .collect();
        let mut state = Bits {
            name,
            values,
            bits: 0,
        };
        state.clear();
        state
    }
}

impl Accumulator for Bits<'_> {
    fn clear(&mut self) {
        self.bits = if self.name == "bit_and" { u64::MAX } else { 0 };
    }

    fn add(&mut self, at: usize) -> Result<()> {
        if let Some(bits) = self.values[at] {
            match self.name {
                "bit_and" => self.bits &= bits,
                "bit_or" => self.bits |= bits,
                _ => self.bits ^= bits,
            }
        }
        Ok(())
    }

    fn value(&self) -> Result<Value> {
        Ok(Value::UInt(self.bits))
    }
}

/// The variances and standard deviations, by the recurrence MySQL uses
/// (Welford's), which gives its last digits.
struct Variance<'a> {
    name: &'a str,
    values: Vec<Option<f64>>,
    count: u64,
    mean: f64,
    squares: f64,
}

impl<'a> Variance<'a> {
    fn new(name: &'a str, values: &[Value]) -> Self {
        Variance {
            name,
            values: values
                .iter()
                .map(|value| match value {
                    Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
                        value.temporal_number().and_then(|n| n.as_mysql_f64())
                    }
                    other => other.as_mysql_f64(),
                })
                .collect(),
            count: 0,
            mean: 0.0,
            squares: 0.0,
        }
    }
}

impl Accumulator for Variance<'_> {
    fn clear(&mut self) {
        self.count = 0;
        self.mean = 0.0;
        self.squares = 0.0;
    }

    fn add(&mut self, at: usize) -> Result<()> {
        let Some(value) = self.values[at] else {
            return Ok(());
        };
        self.count += 1;
        if self.count == 1 {
            self.mean = value;
            return Ok(());
        }
        let mean = self.mean;
        self.mean = mean + (value - mean) / self.count as f64;
        self.squares += (value - mean) * (value - self.mean);
        Ok(())
    }

    fn value(&self) -> Result<Value> {
        let sample = matches!(self.name, "var_samp" | "stddev_samp");
        let over = self.count.saturating_sub(u64::from(sample));
        if over == 0 {
            return Ok(Value::Null);
        }
        let variance = self.squares / over as f64;
        Ok(Value::Float(
            if matches!(self.name, "variance" | "var_pop" | "var_samp") {
                variance
            } else {
                variance.sqrt()
            },
        ))
    }
}

/// `JSON_ARRAYAGG`, or `JSON_OBJECTAGG` of `values` as the keys with their
/// `members`.
struct JsonAggregate<'a> {
    values: &'a [Value],
    members: Option<&'a [Value]>,
    json: elyra_core::json::Json,
}

impl Accumulator for JsonAggregate<'_> {
    fn clear(&mut self) {
        self.json = match self.members {
            Some(_) => elyra_core::json::Json::Obj(Vec::new()),
            None => elyra_core::json::Json::Arr(Vec::new()),
        };
    }

    fn add(&mut self, at: usize) -> Result<()> {
        use elyra_core::json::Json;
        match &mut self.json {
            Json::Arr(items) => items.push(Json::from_value(&self.values[at])),
            Json::Obj(items) => {
                let key = self.values[at].to_wire_string().ok_or_else(|| {
                    Error::Json(
                        elyra_core::JsonError::NullKey,
                        "JSON documents may not contain NULL member names.".into(),
                    )
                })?;
                let value = self.members.and_then(|members| members.get(at));
                items.push((key, Json::from_value(value.unwrap_or(&Value::Null))));
            }
            _ => {}
        }
        Ok(())
    }

    fn value(&self) -> Result<Value> {
        use elyra_core::json::Json;
        Ok(match &self.json {
            Json::Arr(items) if items.is_empty() => Value::Null,
            Json::Obj(items) if items.is_empty() => Value::Null,
            json => Value::Json(json.to_json_string()),
        })
    }
}

fn json_frames(
    values: &[Value],
    members: Option<&[Value]>,
    spans: &[Span],
    check: &mut CancelCheck,
    put: &mut dyn FnMut(usize, Value),
) -> Result<()> {
    let mut state = JsonAggregate {
        values,
        members,
        json: elyra_core::json::Json::Null,
    };
    state.clear();
    // Frame by frame, so that the bytes made are counted as they are made.
    let mut bytes = 0usize;
    let mut seen: Option<Span> = None;
    let mut last = Value::Null;
    for (at, &(start, end)) in spans.iter().enumerate() {
        let span = (start, end.max(start));
        if seen != Some(span) {
            let grows = seen.is_some_and(|before| before.0 == span.0 && before.1 <= span.1);
            let from = match seen {
                Some(before) if grows => before.1,
                _ => {
                    state.clear();
                    span.0
                }
            };
            for row in from..span.1 {
                check.tick()?;
                state.add(row)?;
            }
            last = state.value()?;
            seen = Some(span);
        }
        check.tick()?;
        if let Value::Json(text) = &last {
            bytes = bytes.saturating_add(text.len());
            if bytes > JSON_MAX_BYTES {
                return Err(Error::Query(format!(
                    "a JSON window function made more than {JSON_MAX_BYTES} bytes"
                )));
            }
        }
        put(at, last.clone());
    }
    Ok(())
}

/// The projected rows sorted by the query's `ORDER BY` (`order`, its windows
/// the columns they were computed into). A key is read from the output
/// first, so an alias wins as elsewhere, then from the row it was made of:
/// `ORDER BY` may name a column that is not selected. `source` is those
/// rows, with their schema and the number of columns the windows were added
/// to; `ties`, those rows in the order that breaks a tie.
fn sort_output(
    order: &[(Expr, bool)],
    projection: &[SelectItem],
    source: (&Schema, &[Vec<Value>], usize),
    ties: &[usize],
    out_schema: &Schema,
    mut out_rows: Vec<Vec<Value>>,
    check: &mut CancelCheck,
) -> Result<Vec<Vec<Value>>> {
    let (schema, rows, width) = source;
    /// Where a key is read.
    enum Key {
        /// `ORDER BY 2`, or a window function itself.
        Output(usize),
        Source(usize),
        /// An expression of the output, or else of the row it was made of.
        Either(Expr),
        /// One with a window function in it: of the row.
        Row(Expr),
    }
    let resolve =
        |ident: &Ident| predicate::resolve_index_parts(std::slice::from_ref(ident), schema).ok();
    let mut keys = Vec::with_capacity(order.len());
    let mut forms = Vec::with_capacity(order.len());
    let mut collations = Vec::with_capacity(order.len());
    for (expr, _) in order {
        let position = match expr {
            Expr::Value(sqlparser::ast::Value::Number(n, _)) => n
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|&at| at < out_schema.columns.len()),
            _ => None,
        };
        if let Some(at) = position {
            let column = &out_schema.columns[at];
            forms.push(KeyForm::of_column(column));
            collations.push(column.collation);
            keys.push(Key::Output(at));
            continue;
        }
        let window_at = |expr: &Expr| match expr {
            Expr::Identifier(ident) => resolve(ident).filter(|&at| at >= width),
            _ => None,
        };
        let windowed = {
            let found = std::cell::Cell::new(false);
            replace_nodes(&mut expr.clone(), &|node| {
                found.set(found.get() || window_at(node).is_some());
                None
            });
            found.get()
        };
        forms.push(match KeyForm::of(expr, out_schema) {
            KeyForm::AsIs => KeyForm::of(expr, schema),
            form => form,
        });
        let collation = collationfn::of(expr, out_schema);
        collations.push(if collation != elyra_core::Collation::Ci {
            collation
        } else {
            collationfn::of(expr, schema)
        });
        keys.push(if let Some(at) = window_at(expr) {
            Key::Source(at)
        } else if windowed {
            // `ORDER BY x + ROW_NUMBER() OVER ()` where `x` is an alias.
            let mut expr = expr.clone();
            replace_nodes(&mut expr, &|node| {
                let Expr::Identifier(name) = node else {
                    return None;
                };
                if resolve(name).is_some() {
                    return None;
                }
                projection.iter().find_map(|item| match item {
                    SelectItem::ExprWithAlias { expr, alias }
                        if predicate::identifier_eq(&alias.value, &name.value) =>
                    {
                        Some(Expr::Nested(Box::new(expr.clone())))
                    }
                    _ => None,
                })
            });
            Key::Row(expr)
        } else {
            Key::Either(expr.clone())
        });
    }
    let mut keyed: Vec<(Vec<Value>, usize)> = Vec::with_capacity(out_rows.len());
    for (i, (out, row)) in out_rows.iter().zip(rows).enumerate() {
        check.tick()?;
        let mut values = Vec::with_capacity(keys.len());
        for (at, key) in keys.iter().enumerate() {
            let value = match key {
                Key::Output(at) => out[*at].clone(),
                Key::Source(at) => row[*at].clone(),
                Key::Row(expr) => predicate::eval_row(expr, schema, row)?,
                Key::Either(expr) => match predicate::eval_row(expr, out_schema, out) {
                    Ok(value) => value,
                    Err(_) => predicate::eval_row(expr, schema, row)?,
                },
            };
            values.push(forms[at].apply(value));
        }
        keyed.push((values, i));
    }
    let mut place = vec![0usize; ties.len()];
    for (at, &row) in ties.iter().enumerate() {
        place[row] = at;
    }
    keyed.sort_by(|(a, i), (b, j)| {
        cmp_order_keys(a, b, order, &collations).then_with(|| place[*i].cmp(&place[*j]))
    });
    check.tick_now()?;
    Ok(keyed
        .into_iter()
        .map(|(_, i)| std::mem::take(&mut out_rows[i]))
        .collect())
}

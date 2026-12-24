//! SQL-level aggregation planning over the [`elyra_olap`] kernel.
//!
//! This module turns a projection + `GROUP BY` into an [`AggPlan`] that can
//! be executed either in memory (`run`) or by streaming batches into a
//! [`GroupAggregator`] (the OLAP path in `exec`). The mergeable aggregation
//! kernel itself lives in `elyra-olap`.

use crate::collationfn;
use crate::predicate::KeyForm;
use elyra_core::{ColumnDef, ColumnType, Error, Result, Schema, Value};
use elyra_olap::{AggFunc, AggSpec, GroupAggregator};
use sqlparser::ast::{Expr, FunctionArg, FunctionArgExpr, FunctionArguments, SelectItem};

use crate::exec::unqualified_wildcard_indices;

/// An output column: a (grouped) source column, an aggregate result, or a
/// scalar expression evaluated per group over the group columns + aggregate
/// results (e.g. `ROUND(SUM(x), 2)`, `SUM(a)/COUNT(*)`, `UPPER(status)`).
enum OutCol {
    Column(usize),
    Agg(usize),
    Computed(Box<Expr>),
    /// An expression that is grouped by and is another value each time
    /// (`RAND() > 0.5`): what the group has, at its place in the row read.
    Key(usize, Box<Expr>),
}

/// A planned aggregation: group columns, aggregates, output layout and schema.
pub struct AggPlan {
    group_cols: Vec<usize>,
    /// Text collation per group column (parallel to `group_cols`), so GROUP BY on
    /// a `_bin` column distinguishes case.
    group_collations: Vec<elyra_core::Collation>,
    aggs: Vec<AggSpec>,
    plan: Vec<OutCol>,
    out_schema: Schema,
    /// Aggregate-argument expressions appended as virtual columns after the
    /// input schema (for conditional aggregates like `SUM(CASE ...)`).
    arg_exprs: Vec<Expr>,
    input_schema: Schema,
    /// Schema for evaluating `Computed` output columns: the input columns
    /// followed by one `__agg_i` column per aggregate result.
    eval_schema: Schema,
}

impl AggPlan {
    /// A fresh, empty aggregator for this plan (used per parallel worker).
    pub fn new_aggregator(&self) -> GroupAggregator {
        GroupAggregator::new(
            self.group_cols.clone(),
            self.aggs.clone(),
            self.group_collations.clone(),
        )
    }

    /// Capture the per-session GROUP_CONCAT byte cap for all GROUP_CONCAT
    /// aggregates in this plan.
    pub fn set_group_concat_max_len(&mut self, max_len: usize) {
        for aggregate in &mut self.aggs {
            if aggregate.func == elyra_olap::AggFunc::GroupConcat {
                aggregate.group_concat_max_len = Some(max_len);
            }
        }
    }

    /// The aggregate-argument expressions to append as virtual columns.
    pub fn group_cols(&self) -> &[usize] {
        &self.group_cols
    }

    /// Whether any aggregate cannot be computed by merging independent partial
    /// results, so the aggregation must stay single-pass.
    ///
    /// Only `DISTINCT` aggregates are at risk, and only some of them. Merging
    /// unions the distinct *set*, so `COUNT(DISTINCT x)` is safe: its result is the
    /// size of that union. But `SUM`/`AVG`/`GROUP_CONCAT` accumulate a value
    /// alongside the set and merge it additively, so a value seen by two partials
    /// would be added twice -- those must not be split.
    pub fn has_unmergeable_distinct(&self) -> bool {
        use elyra_olap::AggFunc::*;
        self.aggs.iter().any(|a| {
            a.distinct
                && matches!(
                    a.func,
                    Sum | Avg | GroupConcat | StddevPop | StddevSamp | VarPop | VarSamp
                )
        })
    }

    pub fn arg_exprs(&self) -> &[Expr] {
        &self.arg_exprs
    }

    /// True when this plan is exactly `COUNT(*)` with no GROUP BY and no other
    /// aggregates -- so its value is just the matching row count, which a
    /// covering index can supply without fetching any rows.
    pub fn is_count_star_only(&self) -> bool {
        !self.reads_sample()
            && self.group_cols.is_empty()
            && self.arg_exprs.is_empty()
            && self.aggs.len() == 1
            && matches!(self.aggs[0].func, elyra_olap::AggFunc::CountStar)
    }

    /// Eligibility for the vectorised (columnar) scalar-aggregate fast path:
    /// no GROUP BY, no argument expressions, no DISTINCT, and every aggregate
    /// is `COUNT(*)`/`COUNT`/`SUM`/`AVG`/`MIN`/`MAX` over a base `Int`/`Float`
    /// column. Returns `(func, arg column, is_integer_column)` per aggregate
    /// slot, or `None` to fall back.
    #[allow(clippy::type_complexity)]
    pub fn scalar_agg_plan(
        &self,
        schema: &Schema,
    ) -> Option<Vec<(elyra_olap::AggFunc, Option<usize>, bool)>> {
        use elyra_olap::AggFunc::*;
        if !self.group_cols.is_empty() || !self.arg_exprs.is_empty() {
            return None;
        }
        let base = self.input_schema.columns.len();
        let mut out = Vec::with_capacity(self.aggs.len());
        for spec in &self.aggs {
            if spec.distinct {
                return None;
            }
            match spec.func {
                CountStar => out.push((spec.func, None, true)),
                Count | Sum | Avg | Min | Max => {
                    let c = spec.arg_col?;
                    if c >= base {
                        return None;
                    }
                    let is_int = match schema.columns.get(c).map(|col| &col.ty) {
                        Some(ColumnType::Int) => true,
                        Some(ColumnType::Float) => false,
                        _ => return None,
                    };
                    out.push((spec.func, Some(c), is_int));
                }
                _ => return None,
            }
        }
        Some(out)
    }

    /// Eligibility for the vectorised (columnar) *grouped* aggregate fast path
    /// (OLAP phase 3): exactly one GROUP BY column, that column a base
    /// `Int`/`Float` (so its key can be kept exactly -- integer bits or
    /// canonical float bits), no argument expressions, and every aggregate a
    /// numeric `COUNT(*)`/`COUNT`/`SUM`/`AVG`/`MIN`/`MAX` (no DISTINCT). Returns
    /// the group column index and `(func, arg column, is_integer_column)` per
    /// aggregate slot, or `None` to fall back to the general grouping path.
    #[allow(clippy::type_complexity)]
    pub fn columnar_group_plan(
        &self,
        schema: &Schema,
    ) -> Option<(usize, Vec<(elyra_olap::AggFunc, Option<usize>, bool)>)> {
        use elyra_olap::AggFunc::*;
        if self.group_cols.len() != 1 || !self.arg_exprs.is_empty() {
            return None;
        }
        let gc = self.group_cols[0];
        if self.plan.iter().any(|column| match column {
            OutCol::Column(index) => *index != gc,
            OutCol::Computed(_) | OutCol::Key(..) => true,
            OutCol::Agg(_) => false,
        }) {
            return None;
        }
        match schema.columns.get(gc).map(|c| &c.ty) {
            Some(ColumnType::Int) | Some(ColumnType::Float) => {}
            _ => return None,
        }
        let base = self.input_schema.columns.len();
        let mut out = Vec::with_capacity(self.aggs.len());
        for spec in &self.aggs {
            if spec.distinct {
                return None;
            }
            match spec.func {
                CountStar => out.push((spec.func, None, true)),
                Count | Sum | Avg | Min | Max => {
                    let c = spec.arg_col?;
                    if c >= base {
                        return None;
                    }
                    let is_int = match schema.columns.get(c).map(|col| &col.ty) {
                        Some(ColumnType::Int) => true,
                        Some(ColumnType::Float) => false,
                        _ => return None,
                    };
                    out.push((spec.func, Some(c), is_int));
                }
                _ => return None,
            }
        }
        Some((gc, out))
    }

    /// Project pre-aggregated `(group sample row, aggregate results)` tuples
    /// (e.g. from the columnar grouped path) into output rows, reusing the
    /// normal per-group projection.
    pub fn project_grouped(
        &self,
        groups: Vec<(Vec<Value>, Vec<Value>)>,
    ) -> Result<(Schema, Vec<Vec<Value>>)> {
        let mut out = Vec::with_capacity(groups.len());
        for (sample, results) in groups {
            out.push(self.project_group(&sample, &results)?);
        }
        Ok((self.out_schema.clone(), out))
    }

    /// Project a single output row from pre-computed scalar aggregate results
    /// (one per aggregate slot), reusing the normal projection so
    /// `COUNT(*)+1`, `SUM(a)/COUNT(*)`, etc. still work.
    pub fn project_scalar(&self, results: Vec<Value>) -> Result<(Schema, Vec<Vec<Value>>)> {
        let sample = vec![Value::Null; self.input_schema.columns.len()];
        let row = self.project_group(&sample, &results)?;
        Ok((self.out_schema.clone(), vec![row]))
    }

    /// Base-table column indices that aggregators read *directly* (e.g. the
    /// `age` in `SUM(age)`), excluding appended virtual argument columns. Used
    /// to compute which columns a scan must decode.
    pub fn agg_input_cols(&self) -> Vec<usize> {
        let base = self.input_schema.columns.len();
        self.aggs
            .iter()
            // An aggregate reads its argument column and, for an ordered
            // GROUP_CONCAT, its sort-key columns. Both bypass `arg_exprs`, so both
            // must be declared here or the scan decodes them as NULL -- which for
            // the sort keys made every key compare equal and silently left the
            // values in scan order. `JSON_OBJECTAGG`'s value column likewise.
            .flat_map(|a| {
                a.arg_col
                    .into_iter()
                    .chain(a.value_col)
                    .chain(a.order.iter().map(|&(c, _)| c))
            })
            .filter(|&c| c < base)
            .collect()
    }

    /// Base-table columns copied from a representative row into the grouped
    /// projection. Scans must decode these even when they are not group keys or
    /// aggregate arguments.
    pub fn sample_input_cols(&self) -> Vec<usize> {
        self.plan
            .iter()
            .filter_map(|column| match column {
                OutCol::Column(index) => Some(*index),
                OutCol::Agg(_) | OutCol::Computed(_) | OutCol::Key(..) => None,
            })
            .collect()
    }

    /// The select-list expressions computed per group over its sample row
    /// and the aggregate results, with the schema they read: the input
    /// columns, then the results (`__agg_i`).
    pub fn computed_exprs(&self) -> (impl Iterator<Item = &Expr>, &Schema) {
        let exprs = self.plan.iter().filter_map(|column| match column {
            OutCol::Computed(expr) | OutCol::Key(_, expr) => Some(&**expr),
            OutCol::Column(_) | OutCol::Agg(_) => None,
        });
        (exprs, &self.eval_schema)
    }

    /// Whether the output reads a table column of a group's sample row,
    /// directly or in a computed item (`SELECT a, COUNT(*)` without
    /// ONLY_FULL_GROUP_BY, `ANY_VALUE(a)`): a path that keeps no row of the
    /// table cannot answer it. An expression that cannot be resolved counts.
    pub fn reads_sample(&self) -> bool {
        let base = self.input_schema.columns.len();
        self.plan.iter().any(|column| match column {
            OutCol::Column(_) | OutCol::Key(..) => true,
            OutCol::Agg(_) => false,
            OutCol::Computed(expr) => {
                let mut reads = false;
                let _ = sqlparser::ast::visit_expressions(&**expr, |e| {
                    let parts = match e {
                        Expr::Identifier(id) => std::slice::from_ref(id),
                        Expr::CompoundIdentifier(parts) => parts.as_slice(),
                        _ => return std::ops::ControlFlow::Continue(()),
                    };
                    match crate::predicate::resolve_index_parts(parts, &self.eval_schema) {
                        Ok(i) if i >= base => std::ops::ControlFlow::Continue(()),
                        _ => {
                            reads = true;
                            std::ops::ControlFlow::Break(())
                        }
                    }
                });
                reads
            }
        })
    }

    /// Append the evaluated argument expressions to a row (if any).
    pub fn extend_row(&self, row: &[Value]) -> Result<Vec<Value>> {
        let mut r = Vec::new();
        self.extend_row_into(row, &mut r)?;
        Ok(r)
    }

    /// [`extend_row`](Self::extend_row) into a caller-owned buffer, so a scan or
    /// join can reuse one allocation across every row it feeds.
    pub fn extend_row_into(&self, row: &[Value], out: &mut Vec<Value>) -> Result<()> {
        out.clear();
        out.reserve(row.len() + self.arg_exprs.len());
        out.extend_from_slice(row);
        for e in &self.arg_exprs {
            out.push(crate::predicate::eval_row(e, &self.input_schema, row)?);
        }
        Ok(())
    }

    /// The columns the plan gives, whatever the rows are.
    pub fn out_schema(&self) -> &Schema {
        &self.out_schema
    }

    /// Finalise an aggregator into output rows in projection order.
    pub fn finalize(&self, agg: GroupAggregator) -> Result<(Schema, Vec<Vec<Value>>)> {
        if agg.json_null_key() {
            return Err(Error::Json(
                elyra_core::JsonError::NullKey,
                "JSON documents may not contain NULL member names.".into(),
            ));
        }
        let empty = agg.empty_result();
        let group_by_empty = self.group_cols.is_empty();
        let mut cut = Vec::new();
        let groups = agg.into_groups(|value| cut.push(value));
        for value in cut {
            crate::diag::warn_or_fail(1260, || format!("Row {value} was cut by GROUP_CONCAT()"))?;
        }
        let base_len = self.input_schema.columns.len();

        let mut out = Vec::with_capacity(groups.len().max(1));
        if groups.is_empty() && group_by_empty && !self.aggs.is_empty() {
            // Bare aggregate over zero rows still yields one row (COUNT(*)->0).
            let sample = vec![Value::Null; base_len];
            out.push(self.project_group(&sample, &empty)?);
        } else {
            for (sample, results) in groups {
                out.push(self.project_group(&sample, &results)?);
            }
        }
        Ok((self.out_schema.clone(), out))
    }

    /// Build one output row for a group from its sample row + aggregate results.
    fn project_group(&self, sample: &[Value], results: &[Value]) -> Result<Vec<Value>> {
        let base_len = self.input_schema.columns.len();
        self.plan
            .iter()
            .map(|o| match o {
                OutCol::Column(i) => Ok(sample.get(*i).cloned().unwrap_or(Value::Null)),
                OutCol::Agg(j) => Ok(results.get(*j).cloned().unwrap_or(Value::Null)),
                OutCol::Key(i, _) if *i < sample.len() => Ok(sample[*i].clone()),
                OutCol::Computed(expr) | OutCol::Key(_, expr) => {
                    // Row = base input columns of the sample, then the aggregate
                    // results (named `__agg_i` in `eval_schema`).
                    let mut row: Vec<Value> = if sample.len() >= base_len {
                        sample[..base_len].to_vec()
                    } else {
                        let mut r = sample.to_vec();
                        r.resize(base_len, Value::Null);
                        r
                    };
                    row.extend(results.iter().cloned());
                    crate::predicate::eval_row(expr, &self.eval_schema, &row)
                }
            })
            .collect()
    }
}

/// Recognise an aggregate function call. One with `OVER` is a window
/// function, which is computed for each row (`exec::windows`) and never here:
/// taken for the aggregate, `COUNT(*) OVER ()` over a derived table collapsed
/// the rows to one.
fn agg_of(expr: &Expr) -> Option<(AggFunc, &sqlparser::ast::Function)> {
    let Expr::Function(f) = expr else { return None };
    if f.over.is_some() {
        return None;
    }
    let name = f.name.0.last()?.value.to_ascii_lowercase();
    let func = match name.as_str() {
        "count" => AggFunc::Count,
        "sum" => AggFunc::Sum,
        "avg" => AggFunc::Avg,
        "min" => AggFunc::Min,
        "max" => AggFunc::Max,
        "group_concat" => AggFunc::GroupConcat,
        "stddev" | "std" | "stddev_pop" => AggFunc::StddevPop,
        "stddev_samp" => AggFunc::StddevSamp,
        "variance" | "var_pop" => AggFunc::VarPop,
        "var_samp" => AggFunc::VarSamp,
        "bit_or" => AggFunc::BitOr,
        "bit_and" => AggFunc::BitAnd,
        "bit_xor" => AggFunc::BitXor,
        "facet" => AggFunc::Facet,
        "percentile" | "quantile" | "median" => AggFunc::Percentile,
        "json_arrayagg" => AggFunc::JsonArrayAgg,
        "json_objectagg" => AggFunc::JsonObjectAgg,
        _ => return None,
    };
    Some((func, f))
}

/// Whether `expr` is a call of an aggregate function.
pub(crate) fn is_aggregate_call(expr: &Expr) -> bool {
    agg_of(expr).is_some()
}

pub(crate) fn validate_function_arity(name: &str, arity: usize) -> Result<()> {
    let valid = match name {
        "group_concat" => arity >= 1,
        "facet" => (1..=2).contains(&arity),
        "percentile" | "quantile" | "json_objectagg" => arity == 2,
        "json_arrayagg" => arity == 1,
        // `COUNT(DISTINCT a, b)`; without DISTINCT it is refused with the
        // call at hand (`check_arguments`).
        "count" => arity >= 1,
        "sum" | "avg" | "min" | "max" | "stddev" | "std" | "stddev_pop" | "stddev_samp"
        | "variance" | "var_pop" | "var_samp" | "bit_or" | "bit_and" | "bit_xor" | "median" => {
            arity == 1
        }
        _ => {
            return Err(Error::Unsupported(format!(
                "unknown aggregate function: {name}"
            )))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(Error::Query(format!(
            "invalid argument count for {}",
            name.to_ascii_uppercase()
        )))
    }
}

/// Does this projection contain any aggregate function (including nested in an
/// expression, e.g. `ROUND(SUM(x), 2)`)?
pub fn projection_has_aggregate(projection: &[SelectItem]) -> bool {
    projection.iter().any(|item| match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
            contains_aggregate(e)
        }
        _ => false,
    })
}

fn item_expr_and_alias(item: &SelectItem) -> Result<(&Expr, Option<String>)> {
    match item {
        SelectItem::UnnamedExpr(e) => Ok((e, None)),
        SelectItem::ExprWithAlias { expr, alias } => Ok((expr, Some(alias.value.clone()))),
        other => Err(Error::Unsupported(format!(
            "projection item not supported with aggregation: {other}"
        ))),
    }
}

fn ident_index(expr: &Expr, schema: &Schema) -> Option<usize> {
    match expr {
        Expr::Identifier(identifier) => {
            crate::predicate::resolve_index_parts(std::slice::from_ref(identifier), schema).ok()
        }
        Expr::CompoundIdentifier(parts) => {
            crate::predicate::resolve_index_parts(parts, schema).ok()
        }
        _ => None,
    }
}

fn column_name(column: &ColumnDef) -> &str {
    if column.qualifier.is_empty() {
        return &column.name;
    }
    let qualifier_len = column.qualifier.iter().map(String::len).sum::<usize>()
        + column.qualifier.len().saturating_sub(1);
    column.name.get(qualifier_len + 1..).unwrap_or(&column.name)
}

fn qualifier_matches(qualifier: &[String], requested: &sqlparser::ast::ObjectName) -> bool {
    requested.0.len() <= qualifier.len()
        && qualifier[qualifier.len() - requested.0.len()..]
            .iter()
            .zip(&requested.0)
            .all(|(stored, requested)| stored == &requested.value)
}

fn resolve_group_alias<'a>(
    expr: &'a Expr,
    schema: &Schema,
    projection: &'a [SelectItem],
) -> &'a Expr {
    let Expr::Identifier(id) = expr else {
        return expr;
    };
    let source_column_exists = schema
        .columns
        .iter()
        .any(|column| crate::predicate::identifier_eq(column_name(column), &id.value));
    if source_column_exists {
        return expr;
    }
    projection
        .iter()
        .find_map(|item| match item {
            SelectItem::ExprWithAlias { expr, alias }
                if crate::predicate::identifier_eq(&alias.value, &id.value) =>
            {
                Some(expr)
            }
            _ => None,
        })
        .unwrap_or(expr)
}

/// Extract a GROUP_CONCAT `SEPARATOR '...'` clause, if present.
/// The optional top-N cap in `FACET(col, n)` (its second argument, a positive
/// integer literal). `None` = return every facet value.
fn facet_top_of(f: &sqlparser::ast::Function) -> Option<usize> {
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    match list.args.get(1) {
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
            sqlparser::ast::Value::Number(n, _),
        )))) => n.parse::<usize>().ok().filter(|&n| n > 0),
        _ => None,
    }
}

/// The fraction in `PERCENTILE(col, p)` / `QUANTILE(col, p)` (0..1), or 0.5 for
/// `MEDIAN(col)`. Defaults to 0.5 if the second argument is missing/unparseable.
fn percentile_of(f: &sqlparser::ast::Function) -> Option<f64> {
    let name = f
        .name
        .0
        .last()
        .map(|p| p.value.to_ascii_lowercase())
        .unwrap_or_default();
    if name == "median" {
        return Some(0.5);
    }
    if !(name == "percentile" || name == "quantile") {
        return None;
    }
    let FunctionArguments::List(list) = &f.args else {
        return Some(0.5);
    };
    match list.args.get(1) {
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
            sqlparser::ast::Value::Number(n, _),
        )))) => Some(n.parse::<f64>().unwrap_or(0.5)),
        _ => Some(0.5),
    }
}

fn agg_separator(f: &sqlparser::ast::Function) -> Option<String> {
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    for c in &list.clauses {
        if let sqlparser::ast::FunctionArgumentClause::Separator(v) = c {
            return match v {
                sqlparser::ast::Value::SingleQuotedString(s)
                | sqlparser::ast::Value::DoubleQuotedString(s) => Some(s.clone()),
                other => Some(other.to_string()),
            };
        }
    }
    None
}

/// The `ORDER BY` inside an aggregate call, e.g.
/// `GROUP_CONCAT(s ORDER BY s DESC)`. Returned as (expression, ascending) pairs.
fn agg_order(f: &sqlparser::ast::Function) -> Vec<(Expr, bool)> {
    let FunctionArguments::List(list) = &f.args else {
        return Vec::new();
    };
    for c in &list.clauses {
        if let sqlparser::ast::FunctionArgumentClause::OrderBy(items) = c {
            return items
                .iter()
                .map(|o| (o.expr.clone(), o.asc.unwrap_or(true)))
                .collect();
        }
    }
    Vec::new()
}

/// Only `COUNT(DISTINCT ...)` and `GROUP_CONCAT` take several arguments, and
/// `COUNT(DISTINCT *)` is no call. MySQL's grammar has neither.
pub(crate) fn check_arguments(f: &sqlparser::ast::Function) -> Result<()> {
    let FunctionArguments::List(list) = &f.args else {
        return Ok(());
    };
    let name = f.name.0.last().map_or("", |n| n.value.as_str());
    let distinct = matches!(
        list.duplicate_treatment,
        Some(sqlparser::ast::DuplicateTreatment::Distinct)
    );
    let takes_distinct = ["count", "sum", "avg", "min", "max", "group_concat"];
    if distinct && !takes_distinct.iter().any(|n| name.eq_ignore_ascii_case(n)) {
        let near = f.args.to_string();
        let near = near.trim_start_matches('(');
        return Err(Error::Parse(crate::sqllex::syntax_error_text(near, 1)));
    }
    let near = match list.args.as_slice() {
        [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)] if distinct => "*)".to_string(),
        [_, second, ..] => {
            let counts = name.eq_ignore_ascii_case("count");
            let one = [
                "sum",
                "avg",
                "min",
                "max",
                "std",
                "stddev",
                "stddev_pop",
                "stddev_samp",
                "variance",
                "var_pop",
                "var_samp",
                "bit_or",
                "bit_and",
                "bit_xor",
            ];
            if !(counts && !distinct || one.iter().any(|n| name.eq_ignore_ascii_case(n))) {
                return Ok(());
            }
            format!(", {second}")
        }
        _ => return Ok(()),
    };
    Err(Error::Parse(crate::sqllex::syntax_error_text(&near, 1)))
}

/// All of a call's arguments that are expressions.
fn agg_args(f: &sqlparser::ast::Function) -> Vec<&Expr> {
    let FunctionArguments::List(list) = &f.args else {
        return Vec::new();
    };
    list.args
        .iter()
        .filter_map(|arg| match arg {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
            _ => None,
        })
        .collect()
}

/// The digits of the integer `e` is written as, in parentheses or not.
fn position(e: &Expr) -> Option<&str> {
    match e {
        Expr::Nested(e) => position(e),
        Expr::Value(sqlparser::ast::Value::Number(n, _))
            if n.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Some(n)
        }
        _ => None,
    }
}

fn agg_arg(f: &sqlparser::ast::Function) -> (Option<&Expr>, bool) {
    let FunctionArguments::List(list) = &f.args else {
        return (None, false);
    };
    let distinct = matches!(
        list.duplicate_treatment,
        Some(sqlparser::ast::DuplicateTreatment::Distinct)
    );
    let arg = match list.args.first() {
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(e))) => Some(e),
        _ => None,
    };
    (arg, distinct)
}

/// Build an [`AggPlan`] from a projection and `GROUP BY` expressions.
pub fn build_plan(
    schema: &Schema,
    projection: &[SelectItem],
    group_by: &[Expr],
) -> Result<AggPlan> {
    /*
     * Refused here, while the plan is being built, rather than when a row
     * arrives.
     *
     * Uncorrelated subqueries in the projection are resolved before this runs,
     * so one still standing is correlated: it would have to be evaluated per
     * row, and the row evaluator has no notion of a query. It used to find that
     * out one row at a time -- which meant the same statement was *accepted* on
     * an empty table, because nothing ever reached the expression, and refused
     * on the first row that did.
     *
     * That is worse than the missing feature. A limitation that only appears
     * once there is data cannot be caught by a test fixture, an empty
     * development database or a CI run; it is discovered in production, on the
     * largest table, by whoever is unlucky. A report shipped against this
     * engine 500-ed for exactly that reason while passing every test.
     *
     * `join_correlated_select` already refuses the same shape up front. This is
     * the single-table path saying the same thing.
     */
    for item in projection {
        let expr = match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => e,
            _ => continue,
        };
        if crate::exec::expr_has_subquery(expr) {
            return Err(Error::Unsupported(format!(
                "a correlated subquery in an aggregate expression is not supported: {expr}"
            )));
        }
    }

    let mut aggs = Vec::new();
    let mut agg_types: Vec<ColumnType> = Vec::new();
    let mut plan = Vec::new();
    let mut out_cols = Vec::new();
    let mut arg_exprs: Vec<Expr> = Vec::new();

    // Group columns: a plain column groups by its index; a non-column expression
    // (e.g. `DATE_FORMAT(ts, ...)` for time-bucketing, `status DIV 100`) is
    // registered as a computed column appended after the base columns, and the
    // group key is taken from that appended position. `extend_row` evaluates it
    // per row; the projection of the same expression re-evaluates it on the
    // group's sample row (all rows in a group share the value).
    let mut group_cols = Vec::new();
    for g in group_by {
        let g = resolve_group_alias(g, schema, projection);
        match ident_index(g, schema) {
            Some(idx) => group_cols.push(idx),
            None => {
                let idx = schema.columns.len() + arg_exprs.len();
                arg_exprs.push(g.clone());
                group_cols.push(idx);
            }
        }
    }
    let ci = elyra_core::Collation::Ci;

    for item in projection {
        match item {
            SelectItem::Wildcard(_) => {
                for idx in unqualified_wildcard_indices(schema) {
                    let column = &schema.columns[idx];
                    out_cols.push(ColumnDef {
                        name: column_name(column).to_owned(),
                        ty: column.ty.clone(),
                        nullable: column.nullable,
                        collation: column.collation,
                        qualifier: column.qualifier.clone(),
                        result_metadata: column.result_metadata,
                    });
                    plan.push(OutCol::Column(idx));
                }
                continue;
            }
            SelectItem::QualifiedWildcard(object, _) => {
                let unqualified_schema = schema
                    .columns
                    .iter()
                    .all(|column| column.qualifier.is_empty());
                let before = plan.len();
                for (idx, column) in schema.columns.iter().enumerate() {
                    let name = if unqualified_schema || qualifier_matches(&column.qualifier, object)
                    {
                        column_name(column)
                    } else {
                        continue;
                    };
                    out_cols.push(ColumnDef {
                        name: name.to_owned(),
                        ty: column.ty.clone(),
                        nullable: column.nullable,
                        collation: column.collation,
                        qualifier: if column.qualifier.is_empty() {
                            object.0.iter().map(|part| part.value.clone()).collect()
                        } else {
                            column.qualifier.clone()
                        },
                        result_metadata: column.result_metadata,
                    });
                    plan.push(OutCol::Column(idx));
                }
                if plan.len() == before {
                    return Err(Error::Unsupported(format!(
                        "qualified wildcard {object}.* matched no relation"
                    )));
                }
                continue;
            }
            SelectItem::UnnamedExpr(_) | SelectItem::ExprWithAlias { .. } => {}
        }
        let (expr, alias) = item_expr_and_alias(item)?;

        // 1) A bare aggregate: SUM(x), COUNT(*), ...
        if let Some((func, f)) = agg_of(expr) {
            let slot = register_agg(func, f, schema, &mut aggs, &mut arg_exprs, &mut agg_types)?;
            out_cols.push(ColumnDef {
                name: alias.unwrap_or_else(|| expr.to_string()),
                ty: agg_types[slot].clone(),
                nullable: true,
                // `MAX(doc->>'$.s')` keeps the `_bin` of its argument.
                collation: ci,
                qualifier: Vec::new(),
                // `MAX(b)` over a `DATETIME(3)` is a `DATETIME(3)` too, and
                // `MAX(v + INTERVAL 1 DAY)` over a VARCHAR an interval's text.
                result_metadata: {
                    let metadata = elyra_core::ResultColumnMetadata {
                        fractional_digits: match func {
                            AggFunc::Min | AggFunc::Max => agg_arg(f).0.and_then(|arg| {
                                ident_index(arg, schema)
                                    .and_then(|i| {
                                        schema.columns[i].result_metadata.fractional_digits
                                    })
                                    .or_else(|| crate::predicate::cast_fractional_digits(arg))
                            }),
                            _ => None,
                        },
                        // `MIN(y)` over a YEAR is a YEAR.
                        year: matches!(func, AggFunc::Min | AggFunc::Max)
                            && agg_arg(f).0.is_some_and(|arg| {
                                ident_index(arg, schema)
                                    .is_some_and(|i| schema.columns[i].result_metadata.year)
                                    || crate::predicate::is_year_expr(arg)
                            }),
                        bit: match func {
                            AggFunc::Min | AggFunc::Max => agg_arg(f).0.and_then(|arg| {
                                ident_index(arg, schema)
                                    .and_then(|i| schema.columns[i].result_metadata.bit)
                            }),
                            _ => None,
                        },
                        // `MAX(t)` over a TINYINT or an INT is one too.
                        declared_int: match func {
                            AggFunc::Min | AggFunc::Max => agg_arg(f).0.and_then(|arg| {
                                ident_index(arg, schema)
                                    .and_then(|i| schema.columns[i].result_metadata.declared_int)
                            }),
                            _ => None,
                        },
                        // `MIN(d)` over a DECIMAL UNSIGNED is one, without the
                        // zeros of a ZEROFILL.
                        number: match func {
                            AggFunc::Min | AggFunc::Max => agg_arg(f)
                                .0
                                .and_then(|arg| ident_index(arg, schema))
                                .and_then(|i| schema.columns[i].result_metadata.number)
                                .map(elyra_core::DeclaredNumber::of_value),
                            _ => None,
                        },
                        ..Default::default()
                    };
                    let mut metadata = metadata;
                    if let (AggFunc::Min | AggFunc::Max, Some(arg)) = (func, agg_arg(f).0) {
                        if let Some(typed) = crate::hybrid::column_type(arg, &|e| {
                            ident_index(e, schema).map(|i| schema.columns[i].clone())
                        }) {
                            crate::hybrid::describe(&mut metadata, &typed);
                            crate::hybrid::store_bit(&mut metadata);
                        }
                    }
                    match (func, agg_arg(f).0) {
                        (AggFunc::Min | AggFunc::Max, Some(arg)) => {
                            crate::predicate::with_interval_text(
                                arg,
                                &|e| ident_index(e, schema).map(|i| schema.columns[i].clone()),
                                metadata,
                            )
                        }
                        _ => metadata,
                    }
                },
            });
            describe_last(&mut out_cols, expr, schema);
            plan.push(OutCol::Agg(slot));
            continue;
        }

        // 2/3) No aggregate anywhere: a plain group column, or a scalar
        // expression over the group columns (e.g. UPPER(status)).
        if !contains_aggregate(expr) {
            if let Some(idx) = ident_index(expr, schema) {
                out_cols.push(ColumnDef {
                    name: alias.unwrap_or_else(|| column_name(&schema.columns[idx]).to_owned()),
                    ty: schema.columns[idx].ty.clone(),
                    nullable: schema.columns[idx].nullable,
                    collation: schema.columns[idx].collation,
                    qualifier: schema.columns[idx].qualifier.clone(),
                    result_metadata: schema.columns[idx].result_metadata,
                });
                plan.push(OutCol::Column(idx));
            } else {
                out_cols.push(ColumnDef {
                    name: alias.unwrap_or_else(|| expr.to_string()),
                    ty: infer_computed_type(expr, schema),
                    nullable: true,
                    collation: ci,
                    qualifier: Vec::new(),
                    // `YEAR(d)` here is an integer: grouped, MySQL sends it
                    // as one, not as a YEAR. `v + INTERVAL 1 DAY` over a
                    // grouped VARCHAR is a VARCHAR(29), as MySQL's temporary
                    // table makes it, no longer the STRING.
                    result_metadata: {
                        let metadata = elyra_core::ResultColumnMetadata {
                            hybrid: crate::predicate::is_hybrid_expr(expr),
                            fractional_digits: crate::predicate::fractional_digits_with(
                                expr,
                                &|arg| ident_index(arg, schema).map(|i| schema.columns[i].clone()),
                            ),
                            ..Default::default()
                        };
                        if crate::predicate::is_interval_text(expr, &|arg| {
                            ident_index(arg, schema).map(|i| schema.columns[i].clone())
                        }) {
                            crate::predicate::stored_interval_text(metadata)
                        } else {
                            metadata
                        }
                    },
                });
                settle_hybrid(&mut out_cols, expr, &|e| {
                    ident_index(e, schema).map(|i| schema.columns[i].clone())
                });
                // An integer in MySQL's temporary table.
                if let Some(column) = out_cols.last_mut() {
                    column.result_metadata.bit_item = None;
                }
                describe_last(&mut out_cols, expr, schema);
                let key = group_cols.iter().find(|&&at| {
                    at.checked_sub(schema.columns.len())
                        .and_then(|at| arg_exprs.get(at))
                        .is_some_and(|key| key == expr)
                });
                let random = crate::predicate::is_random(expr) || crate::storedfn::calls(expr);
                plan.push(match key {
                    Some(at) if random => OutCol::Key(*at, Box::new(expr.clone())),
                    _ => OutCol::Computed(Box::new(expr.clone())),
                });
            }
            continue;
        }

        // 4) A scalar expression *containing* aggregates: ROUND(SUM(x), 2),
        // SUM(a)/COUNT(*), COALESCE(SUM(x), 0), ... Rewrite each aggregate to a
        // `__agg_i` reference and evaluate the rest per group.
        let rewritten =
            rewrite_aggregates(expr, schema, &mut aggs, &mut arg_exprs, &mut agg_types)?;
        // MySQL's type where its rules give a number; the values are
        // encoded to it on the wire.
        let ty = crate::viewtype::numeric_result_type(expr, &|e| {
            ident_index(e, schema).map(|i| schema.columns[i].ty.clone())
        })
        .unwrap_or_else(|| infer_computed_type(expr, schema));
        out_cols.push(ColumnDef {
            name: alias.unwrap_or_else(|| expr.to_string()),
            ty,
            nullable: true,
            collation: ci,
            qualifier: Vec::new(),
            // `MAX(v) + INTERVAL 1 DAY` over a VARCHAR is an interval's text.
            result_metadata: crate::predicate::with_interval_text(
                expr,
                &|arg| ident_index(arg, schema).map(|i| schema.columns[i].clone()),
                Default::default(),
            ),
        });
        // `COALESCE(MAX(d), MAX(dt))`: over the types of the aggregates.
        settle_hybrid(&mut out_cols, &rewritten, &|e| match e {
            Expr::Identifier(id) if id.value.starts_with("__agg_") => {
                let slot: usize = id.value["__agg_".len()..].parse().ok()?;
                aggregate_column(slot, &aggs, &arg_exprs, &agg_types, schema)
            }
            _ => ident_index(e, schema).map(|i| schema.columns[i].clone()),
        });
        describe_last(&mut out_cols, expr, schema);
        plan.push(OutCol::Computed(Box::new(rewritten)));
    }

    // Evaluation schema for Computed columns: input columns, then one
    // `__agg_i` column per aggregate.
    let mut eval_schema = schema.clone();
    for (i, t) in agg_types.iter().enumerate() {
        eval_schema.columns.push(
            aggregate_column(i, &aggs, &arg_exprs, &agg_types, schema)
                .unwrap_or_else(|| ColumnDef::new(format!("__agg_{i}"), t.clone(), true)),
        );
    }

    let group_collations: Vec<elyra_core::Collation> = group_cols
        .iter()
        .map(|&c| match schema.columns.get(c) {
            Some(col) => col.collation,
            // An appended computed group column has that of its expression.
            None => arg_exprs
                .get(c - schema.columns.len())
                .map_or(ci, |e| collationfn::of(e, schema)),
        })
        .collect();
    let out_tables = plan
        .iter()
        .zip(&out_cols)
        .map(|(planned, column)| match planned {
            OutCol::Column(index) => schema
                .table_of(*index)
                .map(str::to_owned)
                .or_else(|| column.qualifier.last().cloned())
                .unwrap_or_default(),
            OutCol::Agg(_) | OutCol::Computed(_) | OutCol::Key(..) => String::new(),
        })
        .collect();
    for column in &mut out_cols {
        column.qualifier.clear();
    }
    Ok(AggPlan {
        group_cols,
        group_collations,
        aggs,
        plan,
        out_schema: Schema::with_tables(out_cols, out_tables),
        arg_exprs,
        input_schema: schema.clone(),
        eval_schema,
    })
}

/// Register an aggregate call, returning its slot in `aggs` (its type is pushed
/// to `agg_types`). Shared by bare aggregates and aggregates nested in
/// expressions.
/// The argument a numeric aggregate reads in place of `e`, a column of an
/// interval's text that is still the interval (a merged derived table's,
/// view's or CTE's): its date's number, as MySQL's `SUM`, `AVG`, `STD`,
/// `VAR_*` and `BIT_*` read the interval (`SUM(x)` over 2024-02-01 and
/// 2024-02-29 05:06:07 is 20240249290808), a DOUBLE but for the bit
/// aggregates. Its text's number was summed: 4048. `DISTINCT` reads the
/// text MySQL wrote to a temporary table, as `MIN`/`MAX` return it.
fn interval_number(func: AggFunc, distinct: bool, e: &Expr, schema: &Schema) -> Option<Expr> {
    use sqlparser::ast::{BinaryOperator, CastKind, DataType, Value as SqlValue};
    let numeric = matches!(
        func,
        AggFunc::Sum
            | AggFunc::Avg
            | AggFunc::StddevPop
            | AggFunc::StddevSamp
            | AggFunc::VarPop
            | AggFunc::VarSamp
    );
    let bits = matches!(func, AggFunc::BitOr | AggFunc::BitAnd | AggFunc::BitXor);
    let item = ident_index(e, schema).is_some_and(|ci| {
        let column = &schema.columns[ci];
        column.ty == ColumnType::Text
            && column.result_metadata.interval_text == Some(elyra_core::IntervalText::Item)
    });
    // The distinct numbers of an ENUM or SET, which are otherwise read where
    // they are added up.
    let member = distinct && matches!(KeyForm::of(e, schema), KeyForm::Number(_));
    if !(numeric || bits) || !(member || (item && !distinct)) {
        return None;
    }
    // `x + 0` reads the text as the interval's date (see
    // `predicate::member_number`).
    let number = Expr::BinaryOp {
        left: Box::new(e.clone()),
        op: BinaryOperator::Plus,
        right: Box::new(Expr::Value(SqlValue::Number("0".into(), false))),
    };
    Some(if bits {
        number
    } else {
        Expr::Cast {
            kind: CastKind::Cast,
            expr: Box::new(number),
            data_type: DataType::Double,
            format: None,
        }
    })
}

/// Whether the aggregate `f` has an `ORDER BY`: `GROUP_CONCAT(b ORDER BY id)`
/// joins a BIT's digits, which MySQL has sorted as such.
fn is_ordered(f: &sqlparser::ast::Function) -> bool {
    use sqlparser::ast::FunctionArgumentClause;
    matches!(&f.args, FunctionArguments::List(list)
        if list.clauses.iter().any(|c| matches!(c, FunctionArgumentClause::OrderBy(_))))
}

/// The BIT `e` as the value it is in a document: `CAST(e AS JSON)`. `None`
/// for anything else.
pub(crate) fn bit_document(e: &Expr, schema: &Schema) -> Option<Expr> {
    if !crate::hybrid::is_bit(e, schema) {
        return None;
    }
    Some(Expr::Cast {
        kind: sqlparser::ast::CastKind::Cast,
        expr: Box::new(e.clone()),
        data_type: sqlparser::ast::DataType::JSON,
        format: None,
    })
}

/// The argument `e` of `func` as the number the function reads it as, when it
/// is a string: `e + 0e0`, or `e | 0` for the bits, which gives MySQL's 1292
/// for one that is not all a number.
fn text_number(func: AggFunc, e: &Expr, schema: &Schema) -> Result<Option<Expr>> {
    use sqlparser::ast::{BinaryOperator, Value as SqlValue};
    let (op, zero) = match func {
        AggFunc::Sum
        | AggFunc::Avg
        | AggFunc::StddevPop
        | AggFunc::StddevSamp
        | AggFunc::VarPop
        | AggFunc::VarSamp => (BinaryOperator::Plus, "0e0"),
        AggFunc::BitOr | AggFunc::BitAnd | AggFunc::BitXor => (BinaryOperator::BitwiseOr, "0"),
        AggFunc::JsonArrayAgg => return Ok(bit_document(e, schema)),
        AggFunc::GroupConcat => {
            let bytes = crate::hybrid::bit_width(e, schema).is_some();
            return Ok(
                (bytes && crate::hybrid::joins_bytes(e)).then(|| Expr::Cast {
                    kind: sqlparser::ast::CastKind::Cast,
                    expr: Box::new(e.clone()),
                    data_type: sqlparser::ast::DataType::Binary(None),
                    format: None,
                }),
            );
        }
        _ => return Ok(None),
    };
    let bits = zero == "0";
    let column_of = |e: &Expr| ident_index(e, schema).map(|i| schema.columns[i].clone());
    if bits && crate::hybrid::expression_type(e, &column_of) == Some(ColumnType::Bytes) {
        return Err(Error::Unsupported(
            "BIT_AND, BIT_OR and BIT_XOR over binary strings".into(),
        ));
    }
    // An ENUM or SET is its index.
    let op = match bits && crate::predicate::is_member_column(e, schema) {
        true => BinaryOperator::Plus,
        false => op,
    };
    let text = matches!(
        crate::hybrid::expression_type(e, &column_of),
        Some(ColumnType::Text | ColumnType::Bytes)
    );
    let whole = ident_index(e, schema).is_some_and(|i| {
        matches!(
            schema.columns[i].ty,
            ColumnType::Int | ColumnType::UInt | ColumnType::Bool
        )
    });
    // The bits of any number are those `|` reads.
    Ok((text || bits && !whole).then(|| Expr::BinaryOp {
        left: Box::new(Expr::Nested(Box::new(e.clone()))),
        op,
        right: Box::new(Expr::Value(SqlValue::Number(zero.into(), false))),
    }))
}

fn register_agg(
    mut func: AggFunc,
    f: &sqlparser::ast::Function,
    schema: &Schema,
    aggs: &mut Vec<AggSpec>,
    arg_exprs: &mut Vec<Expr>,
    agg_types: &mut Vec<ColumnType>,
) -> Result<usize> {
    let name = f
        .name
        .0
        .last()
        .map(|identifier| identifier.value.to_ascii_lowercase())
        .unwrap_or_default();
    let arity = match &f.args {
        FunctionArguments::None => 0,
        FunctionArguments::List(arguments) => arguments.args.len(),
        FunctionArguments::Subquery(_) => {
            return Err(Error::Unsupported("subquery aggregate argument".into()))
        }
    };
    validate_function_arity(&name, arity)?;
    check_arguments(f)?;
    let (arg_expr, distinct) = agg_arg(f);
    let args = agg_args(f);
    let several = args.len() > 1 && matches!(func, AggFunc::Count | AggFunc::GroupConcat);
    let joined;
    let arg_expr = match func {
        AggFunc::Count if several => {
            joined = crate::rowkey::call(&args, schema);
            Some(&joined)
        }
        AggFunc::GroupConcat if several => {
            let args = args.iter().map(|e| (*e).clone()).collect();
            joined = crate::sessfn::call_expr("concat", args);
            Some(&joined)
        }
        _ => arg_expr,
    };
    let reread;
    let arg_expr = match arg_expr.and_then(|e| interval_number(func, distinct, e, schema)) {
        Some(number) => {
            reread = number;
            Some(&reread)
        }
        // `GROUP_CONCAT(dt)` over a DATETIME(3) writes its three digits.
        None => match arg_expr {
            Some(e)
                if func == AggFunc::GroupConcat
                    && ident_index(e, schema).is_some_and(|i| {
                        let digits = schema.columns[i].result_metadata.fractional_digits;
                        digits.is_some_and(|n| n > 0)
                    }) =>
            {
                reread = crate::sessfn::call_expr("concat", vec![e.clone()]);
                Some(&reread)
            }
            e => e,
        },
    };
    let number;
    // MySQL has no warning for a string of `SUM(DISTINCT s)`.
    let read = arg_expr
        .filter(|_| !distinct && !(func == AggFunc::GroupConcat && is_ordered(f)))
        .map(|e| text_number(func, e, schema))
        .transpose()?;
    let arg_expr = match read.flatten() {
        Some(e) => {
            number = e;
            Some(&number)
        }
        None => arg_expr,
    };
    if arg_expr
        .is_some_and(|expression| contains_aggregate(expression) || contains_window(expression))
    {
        return Err(Error::Query(format!(
            "aggregate function {name} cannot contain an aggregate or window function"
        )));
    }
    let mut expression_digits = None;
    let (arg, arg_ty): (Option<usize>, Option<ColumnType>) = match arg_expr {
        None => (None, None),
        Some(e) => match ident_index(e, schema) {
            Some(ci) => (Some(ci), Some(schema.columns[ci].ty.clone())),
            None => {
                let ci = schema.columns.len() + arg_exprs.len();
                // An expression argument still has a knowable exactness:
                // SUM(p * 3) over a DECIMAL column is DECIMAL, and declaring it
                // Float would send an exactly-computed sum as a DOUBLE. The same
                // holds for an integer expression: SUM(a * 3) over BIGINT is an
                // exact DECIMAL in MySQL, and MIN/MAX of it a BIGINT.
                // Checked first, so MIN/MAX of an integer expression is BIGINT
                // rather than a scale-0 DECIMAL.
                let column_of =
                    |e: &Expr| ident_index(e, schema).map(|i| schema.columns[i].clone());
                let ty = if let Some(typed) = crate::hybrid::column_type(e, &column_of) {
                    // `MAX(COALESCE(u, 0))` over a BIGINT UNSIGNED is the
                    // DECIMAL the COALESCE is.
                    Some(typed.ty)
                } else if is_integer_expr(e, schema) {
                    Some(ColumnType::Int)
                } else {
                    decimal_scale_of(e, schema)
                        .map(|scale| ColumnType::Decimal(MAX_DECIMAL_PRECISION, scale))
                        .or_else(|| {
                            let typed = crate::hybrid::expression_typed(e, &column_of)?;
                            expression_digits = typed.digits;
                            match typed.ty {
                                ColumnType::Text | ColumnType::Bytes | ColumnType::Json => None,
                                ty => Some(ty),
                            }
                        })
                };
                arg_exprs.push(e.clone());
                (Some(ci), ty)
            }
        },
    };
    if func == AggFunc::Count && arg.is_none() {
        func = AggFunc::CountStar;
    }
    let binary = func == AggFunc::GroupConcat
        && arg_expr.is_some_and(|e| {
            collationfn::is_binary_text(e, schema)
                && (crate::hybrid::joins_bytes(e) || !crate::hybrid::is_bit(e, schema))
        });
    // A `DATETIME(3)` sums at scale 3, as MySQL's does: its fraction is the
    // number's (`20240115103000.125`).
    let temporal_digits = arg
        .and_then(|ci| schema.columns.get(ci))
        .and_then(|c| c.result_metadata.fractional_digits)
        .or(expression_digits)
        .unwrap_or(0);
    let ty = match func {
        AggFunc::CountStar | AggFunc::Count => ColumnType::Int,
        // AVG divides, so over an exact input it follows the division rule:
        // the argument's scale plus `div_precision_increment`.
        AggFunc::Avg => match arg_ty {
            Some(ColumnType::Decimal(_, scale)) => ColumnType::Decimal(
                MAX_DECIMAL_PRECISION,
                scale.saturating_add(elyra_core::DIV_SCALE_INCREMENT),
            ),
            // An integer is exact at scale 0, so its average is DECIMAL at
            // scale 4, as in MySQL. Declaring it Float threw away the exact
            // quotient every path computes: 2251799813685256.2500 came back as
            // 2251799813685256.
            Some(ColumnType::Int) | Some(ColumnType::UInt) | Some(ColumnType::Bool) => {
                ColumnType::Decimal(MAX_DECIMAL_PRECISION, elyra_core::DIV_SCALE_INCREMENT)
            }
            // A date or time averages as its number (`YYYYMMDD`, ...), exactly.
            Some(ColumnType::Date) | Some(ColumnType::DateTime) | Some(ColumnType::Time) => {
                ColumnType::Decimal(
                    MAX_DECIMAL_PRECISION,
                    temporal_digits.saturating_add(elyra_core::DIV_SCALE_INCREMENT),
                )
            }
            _ => ColumnType::Float,
        },
        AggFunc::StddevPop | AggFunc::StddevSamp | AggFunc::VarPop | AggFunc::VarSamp => {
            ColumnType::Float
        }
        AggFunc::GroupConcat if binary => ColumnType::Bytes,
        AggFunc::GroupConcat => ColumnType::Text,
        AggFunc::Facet | AggFunc::JsonArrayAgg | AggFunc::JsonObjectAgg => ColumnType::Json,
        AggFunc::Percentile => ColumnType::Float,
        AggFunc::BitOr | AggFunc::BitAnd | AggFunc::BitXor => ColumnType::UInt,
        // MySQL widens SUM over any exact input to DECIMAL, because the total
        // can exceed the column's own range: SUM over INT is DECIMAL, not
        // BIGINT. MIN and MAX cannot overflow, so they keep the input type.
        AggFunc::Sum => match arg_ty {
            Some(ColumnType::Decimal(_, scale)) => {
                ColumnType::Decimal(MAX_DECIMAL_PRECISION, scale)
            }
            Some(ColumnType::Int) | Some(ColumnType::UInt) | Some(ColumnType::Bool) => {
                ColumnType::Decimal(MAX_DECIMAL_PRECISION, 0)
            }
            // A date or time sums as its number, as in MySQL: `SUM(d)` over
            // 2024-01-15 is 20240115. Declared DATE, the sum ended the
            // connection when it came back as a number.
            Some(ColumnType::Date) | Some(ColumnType::DateTime) | Some(ColumnType::Time) => {
                ColumnType::Decimal(MAX_DECIMAL_PRECISION, temporal_digits)
            }
            // Text sums as the numbers it reads as, a DOUBLE in MySQL. Typed
            // as text, `SUM(v)` over a VARCHAR was sent as a string.
            Some(ColumnType::Text) | Some(ColumnType::Bytes) => ColumnType::Float,
            other => other.unwrap_or(ColumnType::Float),
        },
        // MIN and MAX return one of their values, so they are typed as the
        // argument. An expression that is not numeric was declared DOUBLE, and
        // `MAX(UPPER(s))` ended the connection when a string came back.
        AggFunc::Min | AggFunc::Max => arg_ty.unwrap_or_else(|| {
            arg_expr
                .map(|e| infer_computed_type(e, schema))
                .unwrap_or(ColumnType::Float)
        }),
    };
    let mut order = Vec::new();
    let mut order_collations = Vec::new();
    let mut fed = |e: Expr| match ident_index(&e, schema) {
        Some(i) => i,
        None => {
            let i = schema.columns.len() + arg_exprs.len();
            arg_exprs.push(e);
            i
        }
    };
    let mut keys = agg_order(f);
    if func == AggFunc::GroupConcat {
        for (e, _) in &mut keys {
            // `ORDER BY 2` is the second argument.
            if let Some(n) = position(e) {
                let argument = n
                    .parse()
                    .ok()
                    .and_then(|n: usize| args.get(n.checked_sub(1)?));
                *e = argument
                    .map(|e| (*e).clone())
                    .ok_or_else(|| Error::UnknownColumnIn(n.to_string(), "order clause"))?;
            }
        }
        // With DISTINCT alone MySQL gives them in their order.
        if distinct && keys.is_empty() {
            keys = args.iter().map(|e| ((*e).clone(), true)).collect();
        }
    }
    for (e, asc) in keys {
        order_collations.push(collationfn::of(&e, schema));
        // An ENUM or SET by its number.
        let e = match KeyForm::of(&e, schema) {
            KeyForm::Number(_) => Expr::BinaryOp {
                left: Box::new(e),
                op: sqlparser::ast::BinaryOperator::Plus,
                right: Box::new(Expr::Value(sqlparser::ast::Value::Number(
                    "0".into(),
                    false,
                ))),
            },
            _ => e,
        };
        order.push((fed(e), asc));
    }
    // `('1', '12')` and `('11', '2')` are two.
    let distinct_col = (distinct && several && func == AggFunc::GroupConcat)
        .then(|| fed(crate::rowkey::call(&args, schema)));
    let collation = arg_expr.map_or_else(Default::default, |e| collationfn::of(e, schema));
    // `JSON_OBJECTAGG(k, v)`: `v` is a second fed column.
    let value_col = match (func, &f.args) {
        (AggFunc::JsonObjectAgg, FunctionArguments::List(list)) => match list.args.get(1) {
            Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(e))) => {
                if contains_aggregate(e) || contains_window(e) {
                    return Err(Error::Query(format!(
                        "aggregate function {name} cannot contain an aggregate or window function"
                    )));
                }
                let document = bit_document(e, schema);
                let e = document.as_ref().unwrap_or(e);
                Some(match ident_index(e, schema) {
                    Some(ci) => ci,
                    None => {
                        let ci = schema.columns.len() + arg_exprs.len();
                        arg_exprs.push(e.clone());
                        ci
                    }
                })
            }
            _ => None,
        },
        _ => None,
    };
    let slot = aggs.len();
    aggs.push(AggSpec {
        func,
        arg_col: arg,
        distinct,
        distinct_col,
        binary,
        collation,
        separator: agg_separator(f),
        group_concat_max_len: None,
        facet_top: facet_top_of(f),
        percentile: percentile_of(f),
        order,
        order_collations,
        value_col,
    });
    agg_types.push(ty);
    Ok(slot)
}

/// Does `expr` contain an aggregate function anywhere?
pub(crate) fn contains_aggregate(expr: &Expr) -> bool {
    agg_of(expr).is_some()
        || crate::operands::of(expr).is_some_and(|ops| ops.into_iter().any(contains_aggregate))
}

fn contains_window(expr: &Expr) -> bool {
    use sqlparser::ast::{Visit, Visitor};
    use std::ops::ControlFlow;

    #[derive(Default)]
    struct WindowFinder {
        found: bool,
    }

    impl Visitor for WindowFinder {
        type Break = ();

        fn pre_visit_expr(&mut self, expression: &Expr) -> ControlFlow<Self::Break> {
            if matches!(expression, Expr::Function(function) if function.over.is_some()) {
                self.found = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }

    let mut finder = WindowFinder::default();
    let _ = expr.visit(&mut finder);
    finder.found
}

/// Replace every aggregate call in `expr` with an `__agg_i` identifier
/// (registering the aggregate), leaving the surrounding scalar expression
/// intact so it can be evaluated per group.
fn rewrite_aggregates(
    expr: &Expr,
    schema: &Schema,
    aggs: &mut Vec<AggSpec>,
    arg_exprs: &mut Vec<Expr>,
    agg_types: &mut Vec<ColumnType>,
) -> Result<Expr> {
    if let Some((func, f)) = agg_of(expr) {
        let slot = register_agg(func, f, schema, aggs, arg_exprs, agg_types)?;
        return Ok(Expr::Identifier(sqlparser::ast::Ident::new(format!(
            "__agg_{slot}"
        ))));
    }
    if !contains_aggregate(expr) {
        return Ok(expr.clone());
    }
    let mut e = expr.clone();
    // `contains_aggregate` found one among the operands, so there are some.
    let Some(ops) = crate::operands::of_mut(&mut e) else {
        return Err(Error::Unsupported(
            "aggregate nested in an unsupported expression".into(),
        ));
    };
    for op in ops {
        *op = rewrite_aggregates(op, schema, aggs, arg_exprs, agg_types)?;
    }
    Ok(e)
}

/// Best-effort column type for a computed output column (the runtime `Value`
/// carries the true type; this only affects result metadata).
/// MySQL's maximum DECIMAL precision. Computed columns can widen past their
/// inputs, and the declared precision only sizes the client's buffer, so
/// saturating here is safe and keeps the arithmetic below simple.
const MAX_DECIMAL_PRECISION: u8 = 65;

/// Whether `expr` is a predicate: a comparison, `AND`/`OR`/`XOR`/`NOT`,
/// `IS [NOT] NULL`/`TRUE`/`FALSE`, `BETWEEN`, `IN`, `LIKE`, `REGEXP`,
/// `MEMBER OF`, `EXISTS` or `TRUE`/`FALSE`. Its value is 1, 0 or NULL, and MySQL
/// types it as an integer: `SUM(status = 'paid')` is an exact DECIMAL and
/// `MAX(n > 4)` a BIGINT.
pub(crate) fn is_predicate(expr: &Expr) -> bool {
    use sqlparser::ast::BinaryOperator::*;
    match expr {
        Expr::Nested(e) => is_predicate(e),
        Expr::BinaryOp { op, .. } => {
            matches!(
                op,
                Eq | NotEq | Lt | LtEq | Gt | GtEq | Spaceship | And | Or | Xor
            ) || crate::jsonvalue::is_member_of(op)
        }
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Not | sqlparser::ast::UnaryOperator::BangNot,
            ..
        } => true,
        Expr::IsNull(_)
        | Expr::IsNotNull(_)
        | Expr::IsTrue(_)
        | Expr::IsNotTrue(_)
        | Expr::IsFalse(_)
        | Expr::IsNotFalse(_)
        | Expr::IsUnknown(_)
        | Expr::IsNotUnknown(_)
        | Expr::IsDistinctFrom(..)
        | Expr::IsNotDistinctFrom(..)
        | Expr::InList { .. }
        | Expr::InSubquery { .. }
        | Expr::Between { .. }
        | Expr::Like { .. }
        | Expr::ILike { .. }
        | Expr::RLike { .. }
        | Expr::SimilarTo { .. }
        | Expr::Exists { .. }
        | Expr::Value(sqlparser::ast::Value::Boolean(_)) => true,
        Expr::Function(f) => crate::rowcmp::reads_subqueries(f),
        _ => false,
    }
}

/// Built-in functions whose result is always an integer, whatever their
/// arguments: `LENGTH(s)` is a BIGINT even though `s` is text.
fn is_integer_function(name: &str) -> bool {
    matches!(
        name,
        "count"
            | "grouping"
            | "isnull"
            | "regexp_like"
            | "length"
            | "char_length"
            | "character_length"
            | "octet_length"
            | "bit_length"
            | "instr"
            | "locate"
            | "position"
            | "ascii"
            | "ord"
            | "field"
            | "find_in_set"
            | "bit_count"
            | "crc32"
            | "to_days"
            | "to_seconds"
            | "microsecond"
            | "datediff"
            | "day"
            | "dayofmonth"
            | "dayofweek"
            | "dayofyear"
            | "month"
            | "year"
            | "hour"
            | "minute"
            | "second"
            | "week"
            | "weekday"
            | "quarter"
            | "strcmp"
            | "sign"
            | "json_length"
            | "json_depth"
            | "json_valid"
            | "json_contains"
            | "json_overlaps"
            | "json_contains_path"
    )
}

/// The expressions a conditional can return: `IF`'s two branches, every
/// argument of `IFNULL`, `COALESCE`, `GREATEST` and `LEAST`, `NULLIF`'s
/// first, and each `THEN` and the `ELSE` of a `CASE`. MySQL types the
/// conditional by combining them, so it is as exact as they are.
fn branches(expr: &Expr) -> Option<Vec<&Expr>> {
    match expr {
        Expr::Case {
            results,
            else_result,
            ..
        } => Some(
            results
                .iter()
                .chain(else_result.iter().map(|e| e.as_ref()))
                .collect(),
        ),
        Expr::Function(f) => {
            let name = f.name.0.last()?.value.to_ascii_lowercase();
            let FunctionArguments::List(list) = &f.args else {
                return None;
            };
            let args: Vec<&Expr> = list
                .args
                .iter()
                .map(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                    _ => None,
                })
                .collect::<Option<_>>()?;
            match name.as_str() {
                "if" if args.len() == 3 => Some(args[1..].to_vec()),
                "nullif" if args.len() == 2 => Some(args[..1].to_vec()),
                "ifnull" | "coalesce" | "greatest" | "least" if !args.is_empty() => Some(args),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_null_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(e) => is_null_literal(e),
        Expr::Value(sqlparser::ast::Value::Null) => true,
        _ => false,
    }
}

/// Whether `expr` is an exact integer: integer columns and literals under `+`,
/// `-`, `*`, `%` and `DIV`, a predicate, an integer function, or a conditional
/// whose branches all are (NULL aside). MySQL types such an expression as
/// `BIGINT`, so `MIN`/`MAX` over it is `BIGINT` and `SUM`/`AVG` an exact
/// `DECIMAL`.
fn is_integer_expr(expr: &Expr, schema: &Schema) -> bool {
    use sqlparser::ast::BinaryOperator::*;
    match expr {
        Expr::Nested(e) | Expr::Collate { expr: e, .. } => is_integer_expr(e, schema),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Plus | sqlparser::ast::UnaryOperator::Minus,
            expr: e,
        } => is_integer_expr(e, schema),
        Expr::Value(sqlparser::ast::Value::Number(text, _)) => !text.contains(['.', 'e', 'E']),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            let name = match expr {
                Expr::Identifier(i) => &i.value,
                Expr::CompoundIdentifier(parts) => match parts.last() {
                    Some(p) => &p.value,
                    None => return false,
                },
                _ => return false,
            };
            schema
                .columns
                .iter()
                .find(|c| crate::predicate::identifier_eq(column_name(c), name))
                .is_some_and(|c| {
                    matches!(c.ty, ColumnType::Int | ColumnType::UInt | ColumnType::Bool)
                })
        }
        _ if is_predicate(expr) => true,
        Expr::BinaryOp { left, op, right } => {
            matches!(op, Plus | Minus | Multiply | Modulo | MyIntegerDivide)
                && is_integer_expr(left, schema)
                && is_integer_expr(right, schema)
        }
        _ => {
            if let Some(branches) = branches(expr) {
                return branches.iter().any(|b| !is_null_literal(b))
                    && branches
                        .iter()
                        .all(|b| is_null_literal(b) || is_integer_expr(b, schema));
            }
            match expr {
                Expr::Function(f) => {
                    let name = f
                        .name
                        .0
                        .last()
                        .map(|i| i.value.to_ascii_lowercase())
                        .unwrap_or_default();
                    match name.as_str() {
                        "abs" => agg_arg(f).0.is_some_and(|e| is_integer_expr(e, schema)),
                        _ => is_integer_function(&name),
                    }
                }
                _ => false,
            }
        }
    }
}

/// Scale of `expr`'s result if it is DECIMAL, else `None`.
///
/// Only the numeric shapes matter: the declared type decides the wire type, so
/// answering `Float` for `AVG` over a DECIMAL column sends an exact value as a
/// DOUBLE and the client sees binary rounding on a figure the engine computed
/// exactly.
fn decimal_scale_of(expr: &Expr, schema: &Schema) -> Option<u8> {
    use sqlparser::ast::BinaryOperator::*;
    match expr {
        Expr::Nested(e) | Expr::Collate { expr: e, .. } => decimal_scale_of(e, schema),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Plus | sqlparser::ast::UnaryOperator::Minus,
            expr: e,
        } => decimal_scale_of(e, schema),
        // A decimal literal carries its scale in its own text: 1.50 has scale 2.
        Expr::Value(sqlparser::ast::Value::Number(text, _)) => text
            .split_once('.')
            .map(|(_, frac)| frac.len().min(30) as u8),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            let name = match expr {
                Expr::Identifier(i) => i.value.clone(),
                Expr::CompoundIdentifier(parts) => parts.last()?.value.clone(),
                _ => return None,
            };
            let column = schema
                .columns
                .iter()
                .find(|c| crate::predicate::identifier_eq(column_name(c), &name))?;
            match column.ty {
                ColumnType::Decimal(_, scale) => Some(scale),
                _ => None,
            }
        }
        Expr::BinaryOp { left, op, right } => {
            let (ls, rs) = (
                decimal_scale_of(left, schema),
                decimal_scale_of(right, schema),
            );
            // An integer operand keeps the result exact; anything else (a float,
            // a string) drops it off the decimal path entirely.
            let integral = |e: &Expr| matches!(infer_computed_type(e, schema), ColumnType::Int);
            let scale_of = |side: Option<u8>, e: &Expr| match side {
                Some(s) => Some(s),
                None if integral(e) => Some(0),
                None => None,
            };
            // No DECIMAL on either side: integers stay integers (`n + 0` is a
            // BIGINT), but `n / 2` is a DECIMAL, as MySQL divides.
            if ls.is_none() && rs.is_none() && !matches!(op, Divide) {
                return None;
            }
            let (ls, rs) = (scale_of(ls, left), scale_of(rs, right));
            if ls.is_none() && rs.is_none() {
                return None;
            }
            let (ls, rs) = (ls?, rs?);
            match op {
                Plus | Minus | Modulo => Some(ls.max(rs)),
                Multiply => Some(ls.saturating_add(rs)),
                Divide => Some(ls.saturating_add(elyra_core::DIV_SCALE_INCREMENT)),
                _ => None,
            }
        }
        // A conditional with a DECIMAL branch is DECIMAL at the widest
        // branch's scale; an integer branch is exact at scale 0 and a NULL
        // adds nothing. One inexact branch makes the whole inexact, and one
        // with integers alone is an integer, not a DECIMAL.
        _ if branches(expr).is_some() => {
            let branches = branches(expr)?;
            let mut widest = None;
            for b in branches {
                if is_null_literal(b) {
                    continue;
                }
                match decimal_scale_of(b, schema) {
                    Some(scale) if !is_integer_expr(b, schema) => {
                        widest = Some(widest.map_or(scale, |w: u8| w.max(scale)));
                    }
                    _ if is_integer_expr(b, schema) => {}
                    _ => return None,
                }
            }
            widest
        }
        Expr::Function(f) => {
            let name = f
                .name
                .0
                .last()
                .map(|i| i.value.to_ascii_lowercase())
                .unwrap_or_default();
            if name == "json_value" {
                return match crate::jsonvalue::returning(f) {
                    crate::jsonvalue::Ret::Decimal(_, scale) => Some(scale),
                    _ => None,
                };
            }
            let (first, _) = agg_arg(f);
            let first = first?;
            match name.as_str() {
                // MIN/MAX/ABS pass the argument's exactness through. SUM also
                // widens an integral argument to DECIMAL, since the total can
                // exceed the column's own range.
                "min" | "max" | "abs" => decimal_scale_of(first, schema),
                "sum" => decimal_scale_of(first, schema).or_else(|| {
                    (is_integer_expr(first, schema)
                        || matches!(infer_computed_type(first, schema), ColumnType::Int))
                    .then_some(0)
                }),
                // AVG divides, so it follows the division rule; an integer
                // argument is exact at scale 0.
                "avg" => Some(
                    decimal_scale_of(first, schema)
                        .or_else(|| is_integer_expr(first, schema).then_some(0))?
                        .saturating_add(elyra_core::DIV_SCALE_INCREMENT),
                ),
                // ROUND/TRUNCATE keep the narrower of the requested digits and
                // the argument's own scale, and never go below zero.
                "round" | "truncate" => {
                    let scale = decimal_scale_of(first, schema)?;
                    let digits = second_arg_int(f).unwrap_or(0);
                    Some(digits.clamp(0, i64::from(scale)) as u8)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The second argument of a call, when it is a plain integer literal — the
/// digit count of `ROUND(x, 2)`. A non-constant one leaves the scale unknown,
/// which is fine: the caller then declines the decimal path.
fn second_arg_int(f: &sqlparser::ast::Function) -> Option<i64> {
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    match list.args.get(1) {
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
            sqlparser::ast::Value::Number(text, _),
        )))) => text.parse().ok(),
        Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr,
        }))) => match expr.as_ref() {
            Expr::Value(sqlparser::ast::Value::Number(text, _)) => {
                text.parse::<i64>().ok().map(|v| -v)
            }
            _ => None,
        },
        _ => None,
    }
}

/// The column the aggregate in `slot` is to an expression over it: of its
/// type, with the digits `MIN` and `MAX` keep of a DATETIME or TIME column, and
/// text with the collation of what it is made of.
fn aggregate_column(
    slot: usize,
    aggs: &[AggSpec],
    arg_exprs: &[Expr],
    agg_types: &[ColumnType],
    schema: &Schema,
) -> Option<ColumnDef> {
    let ty = agg_types.get(slot)?.clone();
    let mut column = ColumnDef::new(format!("__agg_{slot}"), ty, true);
    let spec = aggs.get(slot)?;
    if let Some(arg) = spec.arg_col {
        match schema.columns.get(arg) {
            Some(c) => {
                column.collation = c.collation;
                column.result_metadata.coercibility = c.result_metadata.coercibility;
            }
            None => collationfn::describe(
                &mut column,
                arg_exprs.get(arg - schema.columns.len())?,
                schema,
            ),
        }
    }
    if matches!(spec.func, AggFunc::Min | AggFunc::Max) {
        let arg = spec.arg_col?;
        match schema.columns.get(arg) {
            Some(c) => {
                column.result_metadata.bit = c.result_metadata.bit;
                column.result_metadata.bit_item = c.result_metadata.bit_item;
            }
            None => {
                let arg = arg_exprs.get(arg - schema.columns.len())?;
                let column_of =
                    |e: &Expr| ident_index(e, schema).map(|i| schema.columns[i].clone());
                if let Some(typed) = crate::hybrid::column_type(arg, &column_of) {
                    column.result_metadata.bit_item = crate::hybrid::bit_item(&typed);
                }
            }
        }
        crate::hybrid::store_bit(&mut column.result_metadata);
        column.result_metadata.fractional_digits = match schema.columns.get(arg) {
            Some(c) => c.result_metadata.fractional_digits,
            None => crate::predicate::fractional_digits_with(
                arg_exprs.get(arg - schema.columns.len())?,
                &|e| ident_index(e, schema).map(|i| schema.columns[i].clone()),
            ),
        };
    }
    Some(column)
}

/// Give the last of `out_cols` the collation of `expr`, which it holds.
fn describe_last(out_cols: &mut [ColumnDef], expr: &Expr, schema: &Schema) {
    if let Some(column) = out_cols.last_mut() {
        collationfn::describe(column, expr, schema);
    }
}

/// Type the last of `out_cols`, computed by `expr`, by the type its branches
/// share when it is a `COALESCE`, `IF`, `CASE` or the like and that is known.
fn settle_hybrid(
    out_cols: &mut [ColumnDef],
    expr: &Expr,
    column_of: crate::predicate::ColumnOf<'_>,
) {
    let Some(column) = out_cols.last_mut() else {
        return;
    };
    if let Some(typed) = crate::hybrid::column_type(expr, column_of) {
        crate::hybrid::describe(&mut column.result_metadata, &typed);
        column.ty = typed.ty;
    }
}

/// The type of `expr`, a bit operator: bytes between binary strings.
fn static_or_uint(expr: &Expr, schema: &Schema) -> ColumnType {
    let column_of = |e: &Expr| ident_index(e, schema).map(|i| schema.columns[i].clone());
    crate::hybrid::expression_type(expr, &column_of).unwrap_or(ColumnType::UInt)
}

fn infer_computed_type(expr: &Expr, schema: &Schema) -> ColumnType {
    // `MAX(COALESCE(d, dt))` is a DATETIME, whichever of the two it found.
    if let Some(typed) = crate::hybrid::column_type(expr, &|arg| {
        ident_index(arg, schema).map(|i| schema.columns[i].clone())
    }) {
        return typed.ty;
    }
    // An exact-decimal result must be declared as one, or the wire sends it as a
    // DOUBLE and the client re-introduces the binary rounding the engine avoided.
    if let Some(scale) = decimal_scale_of(expr, schema) {
        return ColumnType::Decimal(MAX_DECIMAL_PRECISION, scale);
    }
    // A predicate or an integer conditional is a BIGINT: `MAX(n) > 1` is the
    // number 1, not the string "1". A column keeps its own type.
    if !matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_))
        && is_integer_expr(expr, schema)
    {
        return ColumnType::Int;
    }
    // `ADDTIME(t, '1:00')` over a TIME is a TIME, `TIMESTAMP(d)` a DATETIME.
    if let Some(ty) = crate::predicate::time_arith_type(expr, &|arg| {
        ident_index(arg, schema).map(|i| schema.columns[i].clone())
    }) {
        return ty;
    }
    // An interval not typed as a date or time by its operand is text: over
    // a VARCHAR it is in MySQL. `MAX(v) + INTERVAL 1 DAY` was a DOUBLE, and
    // its value, a date, could not be sent as one, which took the
    // connection.
    if crate::predicate::is_interval_expr(expr) {
        return ColumnType::Text;
    }
    match expr {
        Expr::BinaryOp { op, .. } => {
            use sqlparser::ast::BinaryOperator::*;
            match op {
                Plus | Minus | Multiply | Divide | Modulo => ColumnType::Float,
                MyIntegerDivide => ColumnType::Int,
                BitwiseAnd | BitwiseOr | BitwiseXor | PGBitwiseShiftLeft | PGBitwiseShiftRight => {
                    static_or_uint(expr, schema)
                }
                _ => ColumnType::Text,
            }
        }
        Expr::UnaryOp { op, expr: e } => {
            use sqlparser::ast::UnaryOperator::*;
            match op {
                // MySQL exposes logical negation as an integer result. This is
                // especially important for native prepared statements, whose
                // binary rows must agree with the declared result metadata.
                Not | BangNot => ColumnType::Int,
                PGBitwiseNot => static_or_uint(expr, schema),
                PGSquareRoot | PGCubeRoot => ColumnType::Float,
                Plus | Minus | PGPostfixFactorial | PGPrefixFactorial | PGAbs => {
                    infer_computed_type(e, schema)
                }
            }
        }
        Expr::Nested(e) | Expr::Collate { expr: e, .. } => infer_computed_type(e, schema),
        // A cast to a date or time is that type; it was declared text, so
        // `CAST(x AS TIME)` and a `TIME '…'` literal in a grouped query went
        // out as strings.
        Expr::Cast {
            data_type: sqlparser::ast::DataType::Date,
            ..
        } => ColumnType::Date,
        Expr::Cast {
            data_type:
                sqlparser::ast::DataType::Datetime(_) | sqlparser::ast::DataType::Timestamp(..),
            ..
        } => ColumnType::DateTime,
        Expr::Cast {
            data_type: sqlparser::ast::DataType::Time(..),
            ..
        } => ColumnType::Time,
        Expr::Cast {
            data_type: sqlparser::ast::DataType::Custom(name, _),
            ..
        } if crate::exec::is_year_type(name) => ColumnType::Int,
        // `CAST(x AS SIGNED)` beside an aggregate is a BIGINT; it was text.
        Expr::Cast { data_type, .. } => {
            crate::hybrid::cast_type(data_type).unwrap_or(ColumnType::Text)
        }
        // A CASE is as exact as the branch it returns; take the first branch
        // that says anything definite, which is how the value will be typed too.
        Expr::Case {
            results,
            else_result,
            ..
        } => results
            .iter()
            .chain(else_result.iter().map(|e| e.as_ref()))
            .map(|e| infer_computed_type(e, schema))
            .find(|t| !matches!(t, ColumnType::Text))
            .unwrap_or(ColumnType::Text),
        // Numeric literals: an integer one keeps an exact expression exact.
        Expr::Value(sqlparser::ast::Value::Number(text, _)) => {
            if text.contains('.') {
                ColumnType::Float
            } else {
                ColumnType::Int
            }
        }
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            let name = match expr {
                Expr::Identifier(i) => i.value.clone(),
                Expr::CompoundIdentifier(parts) => {
                    parts.last().map(|p| p.value.clone()).unwrap_or_default()
                }
                _ => String::new(),
            };
            schema
                .columns
                .iter()
                .find(|c| crate::predicate::identifier_eq(column_name(c), &name))
                .map(|c| c.ty.clone())
                .unwrap_or(ColumnType::Text)
        }
        Expr::Function(f) => {
            let n = f
                .name
                .0
                .last()
                .map(|i| i.value.to_ascii_lowercase())
                .unwrap_or_default();
            match n.as_str() {
                "json_value" => crate::jsonvalue::returning(f).column_type(),
                "round" | "abs" | "ceil" | "ceiling" | "floor" | "sqrt" | "pow" | "power"
                | "sum" | "avg" | "min" | "max" | "truncate" | "mod" => ColumnType::Float,
                // Functions that return an integer even though their argument is
                // text. Without this they defaulted to `Text`, so e.g.
                // `LENGTH(GROUP_CONCAT(s))` came back to the client as the string
                // "23" instead of the number 23.
                // COUNT is an integer; `register_agg` already types it that
                // way, and calling it a float here made `SUM(x) / COUNT(*)`
                // look inexact and fall off the decimal path.
                // `grouping` is the rollup level bits; MySQL types it BIGINT.
                "unix_timestamp" => ColumnType::Int,
                _ if is_integer_function(&n) => ColumnType::Int,
                // A JSON document, as over a JSON aggregate:
                // `JSON_OBJECT('ids', JSON_ARRAYAGG(id))`.
                "json_extract"
                | "json_object"
                | "json_array"
                | "json_set"
                | "json_insert"
                | "json_replace"
                | "json_remove"
                | "json_merge_patch"
                | "json_merge_preserve"
                | "json_merge"
                | "json_array_append"
                | "json_array_insert"
                | "json_keys"
                | "json_search" => ColumnType::Json,
                _ => {
                    let column_of =
                        |e: &Expr| ident_index(e, schema).map(|i| schema.columns[i].clone());
                    crate::hybrid::expression_type(expr, &column_of).unwrap_or(ColumnType::Text)
                }
            }
        }
        _ => ColumnType::Text,
    }
}

/// In-memory aggregation over a fully materialised row set.
pub fn run(
    schema: &Schema,
    projection: &[SelectItem],
    group_by: &[Expr],
    rows: Vec<Vec<Value>>,
    group_concat_max_len: usize,
) -> Result<(Schema, Vec<Vec<Value>>)> {
    let mut plan = build_plan(schema, projection, group_by)?;
    plan.set_group_concat_max_len(group_concat_max_len);
    let mut agg = plan.new_aggregator();
    if plan.arg_exprs().is_empty() {
        for row in &rows {
            agg.feed(row);
        }
    } else {
        for row in &rows {
            agg.feed(&plan.extend_row(row)?);
        }
    }
    if agg.overflowed() {
        return Err(Error::Query(format!(
            "GROUP BY produced too many distinct groups (limit {}); add a more \
             selective WHERE or raise ELYRASQL_GROUP_MAX_GROUPS",
            elyra_olap::default_max_groups()
        )));
    }
    plan.finalize(agg)
}

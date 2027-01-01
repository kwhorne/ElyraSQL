//! A table's `PARTITION BY`: read, shown, and turned into the condition a
//! partition's rows meet. A partitioned table is stored as one, so dropping,
//! emptying or selecting a partition is that condition on the rows.
//!
//! It must never be a guess. A bound that is no plain number used to be
//! stored as none, which is `MAXVALUE`: `DROP PARTITION` of a table
//! partitioned by dates deleted every row. A table made by such a version has
//! lost its bounds, and its partitions are refused ([`condition`]).

use std::ops::ControlFlow;

use elyra_core::{Error, Result, Schema, Value};
use sqlparser::ast::{ColumnDef, Expr, Ident, ObjectName, VisitMut, VisitorMut};

use crate::catalog::{PartitionDef, PartitionSource, PartitionSpec};
use crate::{exec, partroute, spanned_tokens, sqllex, Session, SpanTok};

pub(crate) const MAXVALUE: &str = "MAXVALUE";

/// Reads a `PARTITION BY` clause, from its method on.
pub(crate) struct Reader<'a> {
    sql: &'a str,
    tokens: Vec<(SpanTok, std::ops::Range<usize>)>,
    pub(crate) at: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(sql: &'a str) -> Self {
        Reader {
            sql,
            tokens: spanned_tokens(sql),
            at: 0,
        }
    }

    pub(crate) fn text(&self, at: usize) -> &'a str {
        self.tokens
            .get(at)
            .map_or("", |(_, range)| &self.sql[range.clone()])
    }

    pub(crate) fn is(&self, word: &str) -> bool {
        matches!(self.tokens.get(self.at), Some((SpanTok::Word, _)))
            && self.text(self.at).eq_ignore_ascii_case(word)
    }

    pub(crate) fn is_punct(&self, byte: u8) -> bool {
        matches!(self.tokens.get(self.at), Some((SpanTok::Punct(b), _)) if *b == byte)
    }

    pub(crate) fn take(&mut self, word: &str) -> bool {
        let taken = self.is(word);
        self.at += usize::from(taken);
        taken
    }

    pub(crate) fn error(&self) -> Error {
        let at = self
            .tokens
            .get(self.at)
            .map_or(self.sql.len(), |(_, range)| range.start);
        Error::Parse(sqllex::syntax_error_at(self.sql, at))
    }

    pub(crate) fn expect(&mut self, word: &str) -> Result<()> {
        match self.take(word) {
            true => Ok(()),
            false => Err(self.error()),
        }
    }

    /// The items of the parenthesised group that starts here, as written.
    pub(crate) fn group(&mut self) -> Result<Vec<&'a str>> {
        if !self.is_punct(b'(') {
            return Err(self.error());
        }
        let mut items = Vec::new();
        let mut depth = 0usize;
        let mut from = self.tokens[self.at].1.end;
        while let Some((kind, range)) = self.tokens.get(self.at) {
            let ends = match kind {
                SpanTok::Punct(b'(') => {
                    depth += 1;
                    false
                }
                SpanTok::Punct(b')') => {
                    depth -= 1;
                    depth == 0
                }
                SpanTok::Punct(b',') => depth == 1,
                _ => false,
            };
            if ends {
                let item = self.sql[from..range.start].trim();
                if item.is_empty() {
                    return Err(self.error());
                }
                items.push(item);
                from = range.end;
            }
            self.at += 1;
            if depth == 0 {
                return Ok(items);
            }
        }
        Err(self.error())
    }

    pub(crate) fn name(&mut self) -> Result<String> {
        let name = match self.tokens.get(self.at) {
            Some((SpanTok::Word, _)) => self.text(self.at).to_string(),
            Some((SpanTok::Quoted, _)) => {
                let text = self.text(self.at);
                text[1..text.len() - 1].replace("``", "`")
            }
            _ => return Err(self.error()),
        };
        self.at += 1;
        Ok(name)
    }

    /// Pass what follows a partition's bound (`ENGINE = InnoDB`, `COMMENT =
    /// '...'`, subpartitions): `true` at a comma, `false` at the list's end.
    fn next_partition(&mut self) -> Result<bool> {
        while self.at < self.tokens.len() {
            if self.is_punct(b'(') {
                self.group()?;
                continue;
            }
            let (more, end) = (self.is_punct(b','), self.is_punct(b')'));
            self.at += 1;
            if more || end {
                return Ok(more);
            }
        }
        Err(self.error())
    }

    /// Where the token it is at starts.
    pub(crate) fn start(&self) -> usize {
        let token = self.tokens.get(self.at);
        token.map_or(self.sql.len(), |(_, range)| range.start)
    }

    pub(crate) fn rest(&self) -> &'a str {
        self.sql[self.start()..].trim()
    }

    /// Whether the statement ends here.
    pub(crate) fn done(&self) -> bool {
        self.rest().trim_end_matches(';').trim().is_empty()
    }

    pub(crate) fn number(&mut self) -> Result<u32> {
        let n = self.text(self.at).parse().map_err(|_| self.error())?;
        self.at += 1;
        Ok(n)
    }
}

/// Read the `clause` after `PARTITION BY`. A bound is computed here, once, as
/// in MySQL.
pub(crate) fn read(sess: &Session, clause: &str) -> Result<PartitionSpec> {
    let mut r = Reader::new(clause);
    let method = r.text(0).to_ascii_uppercase();
    if !matches!(method.as_str(), "RANGE" | "LIST" | "HASH") {
        return Err(Error::Unsupported(format!(
            "unsupported partition method: {method}"
        )));
    }
    r.at = 1;
    let columns = method != "HASH" && r.take("columns");
    let expr = r.group()?.join(", ");

    let mut hash_count = None;
    while r.at < r.tokens.len() && !r.is_punct(b'(') {
        if r.take("partitions") {
            let count = r.text(r.at).parse::<u32>().map_err(|_| r.error())?;
            if count == 0 {
                return Err(Error::Raised(
                    1504,
                    "Number of partitions = 0 is not an allowed value".into(),
                ));
            }
            hash_count = Some(count);
        }
        if r.is("subpartition") {
            // `SUBPARTITION BY HASH (...)`: the list comes after it.
            while r.at < r.tokens.len() && !r.is_punct(b'(') {
                r.at += 1;
            }
            r.group()?;
            continue;
        }
        r.at += 1;
    }

    let mut parts: Vec<PartitionDef> = Vec::new();
    let mut bounds = Vec::new();
    if r.is_punct(b'(') {
        r.at += 1;
        loop {
            r.expect("partition")?;
            let name = r.name()?;
            if parts.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
                return Err(Error::Raised(
                    1517,
                    format!("Duplicate partition name {name}"),
                ));
            }
            let bound = match method.as_str() {
                "RANGE" => {
                    r.expect("values")?;
                    r.expect("less")?;
                    r.expect("than")?;
                    match r.take(MAXVALUE) {
                        true => vec![MAXVALUE.to_string()],
                        false => own(r.group()?),
                    }
                }
                "LIST" => {
                    r.expect("values")?;
                    r.expect("in")?;
                    own(r.group()?)
                }
                _ => Vec::new(),
            };
            let (part, bound) = match columns || method == "HASH" {
                true => (
                    PartitionDef {
                        name,
                        // Not read here. An older version, which reads no
                        // source, would take none for MAXVALUE and delete
                        // every row; with one it fails, by `stored_column`.
                        less_than: (bound != [MAXVALUE]).then_some(0),
                        list_values: Vec::new(),
                    },
                    bound
                        .into_iter()
                        .map(|text| match text.to_ascii_uppercase().as_str() {
                            word @ (MAXVALUE | "NULL") => word.to_string(),
                            _ => text,
                        })
                        .collect(),
                ),
                false => whole_numbers(sess, name, method == "LIST", bound)?,
            };
            parts.push(part);
            bounds.push(bound);
            if !r.next_partition()? {
                break;
            }
        }
    }
    if method == "HASH" {
        // Every one is `p0`, `p1`, ...: names given to them are not kept.
        let given = u32::try_from(parts.len()).unwrap_or(0);
        return Ok(PartitionSpec {
            method,
            column: stored_column(&expr, false),
            parts: Vec::new(),
            hash_count: hash_count.unwrap_or(given.max(1)),
            source: Some(PartitionSource {
                expr,
                columns,
                bounds: Vec::new(),
            }),
        });
    }
    if parts.is_empty() {
        return Err(Error::Raised(
            1492,
            format!("For {method} partitions each partition must be defined"),
        ));
    }
    if method == "RANGE" {
        let last = bounds.len() - 1;
        if bounds[..last].iter().any(|b| *b == [MAXVALUE]) {
            return Err(Error::Raised(
                1481,
                "MAXVALUE can only be used in last partition definition".into(),
            ));
        }
        let grows = |pair: &[PartitionDef]| match (pair[0].less_than, pair[1].less_than) {
            (Some(low), Some(high)) => low < high,
            _ => true,
        };
        // Those of `COLUMNS` are compared in `check_columns`.
        if !columns && !parts.windows(2).all(grows) {
            return Err(not_increasing());
        }
    }
    let listed: Vec<&String> = match method == "LIST" {
        true => bounds.iter().flatten().collect(),
        false => Vec::new(),
    };
    if (1..listed.len()).any(|i| listed[..i].contains(&listed[i])) {
        return Err(Error::Raised(
            1495,
            "Multiple definition of same constant in list partitioning".into(),
        ));
    }
    Ok(PartitionSpec {
        method,
        column: stored_column(&expr, columns),
        parts,
        hash_count: 0,
        source: Some(PartitionSource {
            expr,
            columns,
            bounds,
        }),
    })
}

pub(crate) fn own(items: Vec<&str>) -> Vec<String> {
    items.into_iter().map(str::to_string).collect()
}

/// What a version that reads no [`PartitionSource`] takes for the column. For
/// anything but one it has to be no column's name: that version then fails
/// to drop a partition, where it would delete other rows.
fn stored_column(expr: &str, columns: bool) -> String {
    match plain_name(expr) {
        Some(name) if !columns => name,
        _ => format!("({expr})"),
    }
}

/// The name `expr` is, if it is one.
fn plain_name(expr: &str) -> Option<String> {
    let mut r = Reader::new(expr);
    let name = r.name().ok()?;
    (r.tokens.len() == 1).then_some(name)
}

/// A partition whose bound's values are whole numbers, or, in a list, NULL.
fn whole_numbers(
    sess: &Session,
    name: String,
    list: bool,
    bound: Vec<String>,
) -> Result<(PartitionDef, Vec<String>)> {
    let mut part = PartitionDef {
        name,
        less_than: None,
        list_values: Vec::new(),
    };
    if !list && bound.len() == 1 && bound[0].eq_ignore_ascii_case(MAXVALUE) {
        return Ok((part, vec![MAXVALUE.to_string()]));
    }
    let mut null = false;
    for text in &bound {
        match exec::eval_scalar_as(sess, text)? {
            Value::Int(n) => part.list_values.push(n),
            Value::Null if list => null = true,
            Value::Null => {
                return Err(Error::Raised(
                    1566,
                    "Not allowed to use NULL value in VALUES LESS THAN".into(),
                ))
            }
            Value::UInt(n) => part.list_values.push(i64::try_from(n).map_err(|_| {
                Error::Unsupported(format!("the partition bound {n}, over BIGINT's range"))
            })?),
            _ => {
                return Err(Error::Raised(
                    1697,
                    format!(
                        "VALUES value for partition '{}' must have type INT",
                        part.name
                    ),
                ))
            }
        }
    }
    part.list_values.sort_unstable();
    let numbers = part.list_values.iter().map(i64::to_string);
    let null = null.then(|| "NULL".to_string());
    let bound: Vec<String> = null.into_iter().chain(numbers).collect();
    if !list {
        // `LESS THAN (1, 2)` is COLUMNS'.
        let [one] = part.list_values[..] else {
            return Err(Error::Raised(
                1653,
                "Inconsistency in usage of column lists for partitioning".into(),
            ));
        };
        part.less_than = Some(one);
        part.list_values = Vec::new();
    }
    Ok((part, bound))
}

fn not_increasing() -> Error {
    Error::Raised(
        1493,
        "VALUES LESS THAN value must be strictly increasing for each partition".into(),
    )
}

/// Check that the partitioning of a table with `columns` is over them, and
/// that the bounds of `RANGE COLUMNS` grow as values of its column.
pub(crate) fn check_columns(
    sess: &Session,
    spec: &PartitionSpec,
    columns: &[ColumnDef],
) -> Result<()> {
    let find = |name: &String| {
        columns
            .iter()
            .find(|c| c.name.value.eq_ignore_ascii_case(name))
    };
    let names = partition_columns(spec)?;
    check_names(spec, columns.iter().map(|c| c.name.value.as_str()))?;
    let ty = |name| find(name).map_or(String::new(), |c| c.data_type.to_string().to_uppercase());
    check_increasing(sess, spec, &names.iter().map(ty).collect::<Vec<_>>())
}

/// That the bounds of `RANGE COLUMNS` grow, as values of its columns, whose
/// types are `types`, in capitals.
pub(crate) fn check_increasing(
    sess: &Session,
    spec: &PartitionSpec,
    types: &[String],
) -> Result<()> {
    let Some(source) = &spec.source else {
        return Ok(());
    };
    if !source.columns || spec.method != "RANGE" {
        return Ok(());
    }
    for pair in source.bounds.windows(2) {
        if !increases(sess, &pair[0], &pair[1], types)? {
            return Err(not_increasing());
        }
    }
    Ok(())
}

/// Whether the bound `low` comes before `high`, item by item.
pub(crate) fn increases(
    sess: &Session,
    low: &[String],
    high: &[String],
    types: &[String],
) -> Result<bool> {
    let holds = |sql: &str| -> Result<bool> {
        let value = exec::eval_scalar_as(sess, sql)?;
        Ok(matches!(value, Value::Int(1) | Value::Bool(true)))
    };
    for (at, (low, high)) in low.iter().zip(high).enumerate() {
        match (low == MAXVALUE, high == MAXVALUE) {
            (true, true) => continue,
            (is, _) if is || high == MAXVALUE => return Ok(!is),
            _ => {}
        }
        let ty = types.get(at).map_or("", String::as_str);
        let (less, same) = if ty.starts_with("DATE") || ty.starts_with("TIME") {
            let to = match ty.starts_with("TIME") && !ty.starts_with("TIMESTAMP") {
                true => "TIME(6)",
                false => "DATETIME(6)",
            };
            let (low, high) = (
                format!("CAST({low} AS {to})"),
                format!("CAST({high} AS {to})"),
            );
            (format!("{low} < {high}"), format!("{low} = {high}"))
        } else if ty.contains("CHAR") {
            // Whichever collation the column has.
            (
                format!("{low} < {high} OR {low} COLLATE utf8mb4_bin < {high}"),
                format!("{low} = {high}"),
            )
        } else {
            (format!("{low} < {high}"), format!("{low} = {high}"))
        };
        if holds(&less)? {
            return Ok(true);
        }
        if !holds(&same)? {
            return Ok(false);
        }
    }
    Ok(false)
}

/// MySQL's 1054 when the partitioning is over a column not in `columns`.
pub(crate) fn check_names<'a>(
    spec: &PartitionSpec,
    columns: impl Iterator<Item = &'a str> + Clone,
) -> Result<()> {
    for name in partition_columns(spec)? {
        if !columns.clone().any(|c| c.eq_ignore_ascii_case(&name)) {
            return Err(Error::Raised(
                1054,
                format!("Unknown column '{name}' in 'partition function'"),
            ));
        }
    }
    Ok(())
}

/// The columns the partitioning is over.
pub(crate) fn partition_columns(spec: &PartitionSpec) -> Result<Vec<String>> {
    let Some(source) = &spec.source else {
        return Ok(vec![spec.column.clone()]);
    };
    let mut names = Vec::new();
    for item in sqllex::split_top_level(&source.expr, ',') {
        let mut expr = exec::parse_scalar_expr(&item)?;
        each_column(&mut expr, &mut |e| {
            if let Expr::Identifier(name) = e {
                names.push(name.value.clone());
            }
        });
    }
    Ok(names)
}

fn each_column(expr: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    struct Each<'a>(&'a mut dyn FnMut(&mut Expr));
    impl VisitorMut for Each<'_> {
        type Break = ();
        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if matches!(expr, Expr::Identifier(_)) {
                (self.0)(expr);
            }
            ControlFlow::Continue(())
        }
    }
    let _ = expr.visit(&mut Each(f));
}

/// `expr`, a [`condition`], over the columns of `qualifier`.
pub(crate) fn qualified(mut expr: Expr, qualifier: Option<&Ident>) -> Expr {
    if let Some(qualifier) = qualifier {
        each_column(&mut expr, &mut |e| {
            if let Expr::Identifier(name) = e {
                *e = Expr::CompoundIdentifier(vec![qualifier.clone(), name.clone()]);
            }
        });
    }
    expr
}

/// The condition the rows of the partition `name` of `table` meet; `None` when
/// it has no such partition. An error when that is not known.
pub(crate) fn condition(
    spec: &PartitionSpec,
    table: &str,
    schema: &Schema,
    name: &str,
) -> Result<Option<Expr>> {
    let lost = || {
        Error::Unsupported(format!(
            "partitions of '{table}': the version of ElyraSQL that created it did not keep how \
             it is partitioned. Name the rows in a WHERE, or create the table again"
        ))
    };
    let several = spec.source.is_some() && items(spec).len() > 1;
    let expr = match &spec.source {
        Some(source) => format!("({})", source.expr),
        None => {
            let is = |c: &elyra_core::ColumnDef| c.name.eq_ignore_ascii_case(&spec.column);
            if !schema.columns.iter().any(is) {
                return Err(lost());
            }
            format!("`{}`", spec.column.replace('`', "``"))
        }
    };
    let sql = if spec.method == "HASH" {
        let count = spec.hash_count;
        let is = |n: &u32| name.eq_ignore_ascii_case(&format!("p{n}"));
        let Some(number) = (0..count).find(is) else {
            return Ok(None);
        };
        // NULL is hashed as the smallest BIGINT, so it is seldom in `p0`.
        let null = i64::MIN.unsigned_abs() % u64::from(count);
        format!("COALESCE(ABS({expr}) % {count}, {null}) = {number}")
    } else {
        let named = |p: &PartitionDef| p.name.eq_ignore_ascii_case(name);
        let Some(at) = spec.parts.iter().position(named) else {
            return Ok(None);
        };
        let bounds = bounds(spec).ok_or_else(lost)?;
        let mut any = Vec::new();
        if several && spec.method == "LIST" {
            any.push(partroute::listed(&items(spec), bounds[at].iter()));
        } else if several {
            let below = |at: usize| {
                partroute::below(&items(spec), &bounds[at]).unwrap_or_else(|| "1 = 1".into())
            };
            any.push(match at.checked_sub(1) {
                Some(low) => format!("({} AND NOT {})", below(at), below(low)),
                None => below(at),
            });
        } else if spec.method == "LIST" {
            let (nulls, values): (Vec<_>, Vec<_>) = bounds[at]
                .iter()
                .map(String::as_str)
                .partition(|v| *v == "NULL");
            if !values.is_empty() {
                any.push(format!("{expr} IN ({})", values.join(", ")));
            }
            if !nulls.is_empty() {
                any.push(format!("{expr} IS NULL"));
            }
        } else {
            let bound = |at: usize| match bounds[at].as_slice() {
                [one] if one == MAXVALUE => Ok(None),
                [one] => Ok(Some(one)),
                _ => Err(lost()),
            };
            let mut all = Vec::new();
            if let Some(low) = at.checked_sub(1).map(bound).transpose()?.flatten() {
                all.push(format!("{expr} >= {low}"));
            }
            if let Some(high) = bound(at)? {
                all.push(format!("{expr} < {high}"));
            }
            if all.is_empty() {
                all.push("1 = 1".into());
            }
            any.push(format!("({})", all.join(" AND ")));
            // NULL is in the first partition.
            if at == 0 {
                any.push(format!("{expr} IS NULL"));
            }
        }
        any.join(" OR ")
    };
    exec::parse_scalar_expr(&format!("({sql})")).map(Some)
}

/// Each partition's bounds as SQL; `None` when they are not known.
pub(crate) fn bounds(spec: &PartitionSpec) -> Option<Vec<Vec<String>>> {
    match &spec.source {
        Some(source) => (source.bounds.len() == spec.parts.len()).then(|| source.bounds.clone()),
        None => stored_bounds(spec),
    }
}

/// What the table is partitioned by: an expression, or the columns of
/// `COLUMNS`.
pub(crate) fn items(spec: &PartitionSpec) -> Vec<String> {
    match &spec.source {
        Some(source) => sqllex::split_top_level(&source.expr, ',')
            .iter()
            .map(|item| item.trim().to_string())
            .collect(),
        None => vec![format!("`{}`", spec.column.replace('`', "``"))],
    }
}

/// The bounds of a table made before [`PartitionSource`], `None` when one is
/// lost: only the last may be `MAXVALUE`, and another without a number was
/// not understood.
fn stored_bounds(spec: &PartitionSpec) -> Option<Vec<Vec<String>>> {
    let last = spec.parts.len().checked_sub(1)?;
    let bound = |(at, part): (usize, &PartitionDef)| match spec.method.as_str() {
        "LIST" if part.list_values.is_empty() => None,
        "LIST" => Some(part.list_values.iter().map(i64::to_string).collect()),
        _ => match part.less_than {
            Some(high) => Some(vec![high.to_string()]),
            None if at == last => Some(vec![MAXVALUE.into()]),
            None => None,
        },
    };
    spec.parts.iter().enumerate().map(bound).collect()
}

/// Which partitions an `ALTER TABLE ... {DROP | TRUNCATE} PARTITION` names:
/// none for `ALL`.
pub(crate) struct Change {
    pub(crate) table: ObjectName,
    pub(crate) names: Vec<String>,
    pub(crate) drop: bool,
}

/// The `WHERE` of the rows `change` deletes from `table`, and the partitioning
/// it leaves.
pub(crate) fn changed(
    spec: PartitionSpec,
    table: &str,
    schema: &Schema,
    change: &Change,
) -> Result<(Expr, PartitionSpec)> {
    if change.drop && spec.method == "HASH" {
        return Err(Error::Raised(
            1512,
            "DROP PARTITION can only be used on RANGE/LIST partitions".into(),
        ));
    }
    let mut rows: Option<Expr> = None;
    for name in &change.names {
        let Some(condition) = condition(&spec, table, schema, name)? else {
            return Err(match change.drop {
                true => Error::Raised(1507, "Error in list of partitions to DROP".into()),
                false => unknown(name, table),
            });
        };
        rows = Some(match rows {
            None => condition,
            Some(rows) => Expr::BinaryOp {
                left: Box::new(rows),
                op: sqlparser::ast::BinaryOperator::Or,
                right: Box::new(condition),
            },
        });
    }
    let mut left = spec;
    if change.drop {
        let kept: Vec<bool> = (left.parts.iter())
            .map(|p| !change.names.iter().any(|n| p.name.eq_ignore_ascii_case(n)))
            .collect();
        if !kept.contains(&true) {
            return Err(Error::Raised(
                1508,
                "Cannot remove all partitions, use DROP TABLE instead".into(),
            ));
        }
        let mut keep = kept.iter();
        left.parts.retain(|_| keep.next() == Some(&true));
        if let Some(source) = &mut left.source {
            let mut keep = kept.iter();
            source.bounds.retain(|_| keep.next() == Some(&true));
        }
    }
    let rows = match rows {
        Some(rows) => rows,
        None => exec::parse_scalar_expr("1 = 1")?,
    };
    Ok((rows, left))
}

/// MySQL's 1735.
pub(crate) fn unknown(name: &str, table: &str) -> Error {
    Error::Raised(
        1735,
        format!("Unknown partition '{name}' in table '{table}'"),
    )
}

/// `information_schema.partitions`' method, expression, and each partition's
/// name and description.
pub(crate) fn described(spec: &PartitionSpec) -> (String, String, Vec<(String, Value)>) {
    let columns = spec.source.as_ref().is_some_and(|s| s.columns);
    let method = match columns {
        true => format!("{} COLUMNS", spec.method),
        false => spec.method.clone(),
    };
    let mut partitions = Vec::new();
    if spec.method == "HASH" && spec.parts.is_empty() {
        partitions.extend((0..spec.hash_count).map(|i| (format!("p{i}"), Value::Null)));
    }
    for (at, part) in spec.parts.iter().enumerate() {
        partitions.push((part.name.clone(), Value::Text(shown_bound(spec, at))));
    }
    (method, shown_expr(spec), partitions)
}

/// The partitioning expression, as MySQL shows a plain column: quoted.
fn shown_expr(spec: &PartitionSpec) -> String {
    let quote = |name: &str| format!("`{}`", name.replace('`', "``"));
    match &spec.source {
        None => quote(&spec.column),
        Some(source) => {
            let items = sqllex::split_top_level(&source.expr, ',');
            let shown = items.iter().map(|item| {
                let item = item.trim();
                plain_name(item).map_or_else(|| item.to_string(), |name| quote(&name))
            });
            shown.collect::<Vec<_>>().join(",")
        }
    }
}

fn shown_bound(spec: &PartitionSpec, at: usize) -> String {
    if let Some(bound) = spec.source.as_ref().and_then(|s| s.bounds.get(at)) {
        return bound.join(",");
    }
    let part = &spec.parts[at];
    match (spec.method.as_str(), part.less_than) {
        ("LIST", _) => {
            let values = part.list_values.iter().map(i64::to_string);
            values.collect::<Vec<_>>().join(",")
        }
        (_, Some(high)) => high.to_string(),
        (_, None) => MAXVALUE.into(),
    }
}

/// A table's `PARTITION BY` clause in MySQL's `SHOW CREATE TABLE` form.
pub(crate) fn clause_sql(spec: &PartitionSpec) -> String {
    let columns = spec.source.as_ref().is_some_and(|s| s.columns);
    let expr = shown_expr(spec);
    let head = match columns {
        true => format!("\n/*!50500 PARTITION BY {}  COLUMNS({expr})", spec.method),
        false => format!("\n/*!50100 PARTITION BY {} ({expr})", spec.method),
    };
    if spec.method == "HASH" && spec.parts.is_empty() {
        return format!("{head}\nPARTITIONS {} */", spec.hash_count);
    }
    // MySQL quotes a partition's name only where it has to.
    let plain = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && (name.len() == 1
                || sqlparser::keywords::ALL_KEYWORDS
                    .binary_search(&name.to_ascii_uppercase().as_str())
                    .is_err())
    };
    let shown = |(at, part): (usize, &PartitionDef)| {
        let bound = shown_bound(spec, at);
        let values = match spec.method.as_str() {
            "LIST" => format!("IN ({bound})"),
            _ if bound == MAXVALUE && !columns => format!("LESS THAN {MAXVALUE}"),
            _ => format!("LESS THAN ({bound})"),
        };
        let name = match plain(&part.name) {
            true => part.name.clone(),
            false => format!("`{}`", part.name.replace('`', "``")),
        };
        format!("PARTITION {name} VALUES {values} ENGINE = InnoDB")
    };
    let parts: Vec<String> = spec.parts.iter().enumerate().map(shown).collect();
    format!("{head}\n({}) */", parts.join(",\n "))
}

//! Which rows and keys a partitioned table takes: a row belongs to one of its
//! partitions (1526), and a primary or unique key has every partitioning
//! column (1503).
//!
//! Partitions are conditions on rows stored as one table (see `partdef`), so
//! nothing else notices a row that is in none of them: no `PARTITION (p)`
//! would find it, and no `DROP PARTITION` delete it.

use elyra_core::{Error, Result, Schema, Value};
use sqlparser::ast::Expr;

use crate::catalog::{self, PartitionSpec, TableDef};
use crate::partdef::{self, MAXVALUE};
use crate::{exec, predicate, sqllex, Session};

/// The rows a table's partitions take together; only a table that does not
/// take them all has one.
pub(crate) struct Placement {
    takes: Expr,
    /// The partitioning expression, to name its value; not for `COLUMNS`.
    value: Option<Expr>,
    /// The columns it reads.
    columns: Vec<usize>,
}

impl Placement {
    /// That of the stored table `def`.
    pub(crate) async fn load(db: &Session, def: &TableDef) -> Result<Option<Self>> {
        match catalog::load_partspec(db, &def.name).await? {
            Some(spec) => Self::of(&spec, &def.schema),
            None => Ok(None),
        }
    }

    pub(crate) fn of(spec: &PartitionSpec, schema: &Schema) -> Result<Option<Self>> {
        // The table of a version that kept no bounds takes what it did.
        let Some(bounds) = partdef::bounds(spec) else {
            return Ok(None);
        };
        let columns: Vec<usize> = partdef::partition_columns(spec)?
            .iter()
            .filter_map(|name| {
                let is = |c: &elyra_core::ColumnDef| predicate::identifier_eq(&c.name, name);
                schema.columns.iter().position(is)
            })
            .collect();
        let items = partdef::items(spec);
        if columns.is_empty() || spec.method == "HASH" {
            return Ok(None);
        }
        let takes = match spec.method.as_str() {
            "LIST" => listed(&items, bounds.iter().flatten()),
            _ => match bounds.last().and_then(|bound| below(&items, bound)) {
                Some(takes) => takes,
                None => return Ok(None),
            },
        };
        let over_columns = spec.source.as_ref().is_some_and(|s| s.columns);
        let value = (!over_columns).then(|| exec::parse_scalar_expr(&items.join(", ")));
        Ok(Some(Placement {
            takes: exec::parse_scalar_expr(&takes)?,
            value: value.transpose()?,
            columns,
        }))
    }

    /// 1526 for a row of no partition. A row an UPDATE leaves where it is,
    /// `old`, may be from before this was checked, and is left alone.
    pub(crate) fn check(
        &self,
        schema: &Schema,
        row: &[Value],
        old: Option<&[Value]>,
    ) -> Result<()> {
        if old.is_some_and(|old| self.columns.iter().all(|&at| old.get(at) == row.get(at))) {
            return Ok(());
        }
        if predicate::truthy(&predicate::eval_row(&self.takes, schema, row)?) {
            return Ok(());
        }
        let value = match &self.value {
            Some(value) => predicate::eval_row(value, schema, row)?
                .to_wire_string()
                .unwrap_or_else(|| "NULL".into()),
            None => "from column_list".into(),
        };
        Err(Error::Raised(
            1526,
            format!("Table has no partition for value {value}"),
        ))
    }
}

/// The condition of coming before `bound`, item by item as MySQL compares
/// several columns, NULL first; `None` when every row does. Never NULL itself,
/// so that it can be negated.
pub(crate) fn below(items: &[String], bound: &[String]) -> Option<String> {
    let (item, rest) = items.split_first()?;
    let (high, highs) = bound.split_first()?;
    if high.eq_ignore_ascii_case(MAXVALUE) {
        return None;
    }
    let less = format!("({item}) IS NULL OR ({item}) < {high}");
    Some(if rest.is_empty() {
        format!("({less})")
    } else {
        // `None` for the rest: any value there is less than MAXVALUE.
        let then = below(rest, highs).unwrap_or_else(|| "1 = 1".into());
        format!("({less} OR (({item}) = {high} AND {then}))")
    })
}

/// The condition of being one of `values`, each as its partition lists it.
pub(crate) fn listed<'a>(items: &[String], values: impl Iterator<Item = &'a String>) -> String {
    let is = |item: &str, value: &str| match value.eq_ignore_ascii_case("NULL") {
        true => format!("({item}) IS NULL"),
        false => format!("({item}) = {value}"),
    };
    if let [item] = items {
        let (nulls, values): (Vec<&String>, Vec<&String>) =
            values.partition(|v| v.eq_ignore_ascii_case("NULL"));
        let mut any: Vec<String> = nulls.first().map(|v| is(item, v)).into_iter().collect();
        if !values.is_empty() {
            let values: Vec<&str> = values.iter().map(|v| v.as_str()).collect();
            any.push(format!("({item}) IN ({})", values.join(", ")));
        }
        return format!("({})", any.join(" OR "));
    }
    let any: Vec<String> = values
        .map(|tuple| {
            let inner = tuple.trim();
            let inner = inner.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
            let values = sqllex::split_top_level(inner.unwrap_or(tuple), ',');
            let each = items.iter().zip(&values);
            let all: Vec<String> = each.map(|(item, v)| is(item, v.trim())).collect();
            format!("({})", all.join(" AND "))
        })
        .collect();
    format!("({})", any.join(" OR "))
}

/// MySQL's 1503 for a primary or unique key of `after` without all of the
/// partitioning columns. A key `before` has already is left alone: a table of
/// an earlier version may have one.
pub(crate) fn check_keys(
    spec: &PartitionSpec,
    before: Option<&TableDef>,
    after: &TableDef,
) -> Result<()> {
    let over: Vec<usize> = partdef::partition_columns(spec)?
        .iter()
        .filter_map(|name| {
            let is = |c: &elyra_core::ColumnDef| predicate::identifier_eq(&c.name, name);
            after.schema.columns.iter().position(is)
        })
        .collect();
    let whole = |name: &str, cols: &[usize]| {
        let parts = after.extras.index(name).map(|extra| extra.parts.as_slice());
        let prefixed = |at: usize| {
            parts
                .and_then(|parts| parts.get(at))
                .is_some_and(|(length, _)| length.is_some())
        };
        over.iter().all(|column| {
            cols.iter()
                .enumerate()
                .any(|(at, col)| col == column && !prefixed(at))
        })
    };
    let names = |def: &TableDef, cols: &[usize]| -> Vec<String> {
        let name = |&at: &usize| def.schema.columns[at].name.to_lowercase();
        cols.iter().map(name).collect()
    };
    let refused = |kind: &str| {
        Err(Error::Raised(
            1503,
            format!(
                "A {kind} must include all columns in the table's partitioning function \
                 (prefixed columns are not considered)."
            ),
        ))
    };
    let had_primary = |b: &TableDef| names(b, &b.pk_cols) == names(after, &after.pk_cols);
    if after.has_pk() && !whole("PRIMARY", &after.pk_cols) && !before.is_some_and(had_primary) {
        return refused("PRIMARY KEY");
    }
    for index in after.indexes.iter().filter(|index| index.unique) {
        let had = before.is_some_and(|b| {
            let same =
                |i: &catalog::IndexDef| i.unique && names(b, &i.cols) == names(after, &index.cols);
            b.indexes.iter().any(same)
        });
        if !had && !whole(&index.name, &index.cols) {
            return refused("UNIQUE INDEX");
        }
    }
    Ok(())
}

/// [`check_keys`] of the stored table `after`.
pub(crate) async fn check_stored_keys(
    db: &Session,
    before: &TableDef,
    after: &TableDef,
) -> Result<()> {
    match catalog::load_partspec(db, &after.name).await? {
        Some(spec) => check_keys(&spec, Some(before), after),
        None => Ok(()),
    }
}

//! What one `ALTER TABLE` does to a table's columns as a whole: which of them
//! its clauses name, where each ends up, and the rows rewritten to match.
//!
//! MySQL reads every clause against the table as it was: `CHANGE a b INT,
//! CHANGE b a INT` swaps two columns' names, and `DROP a, ADD a ...` drops the
//! old one. The new column list is then built from the old one -- less the
//! dropped, under the new names -- and the clauses with a position are placed
//! in it in the order written: `FIRST` in front, `AFTER c` behind the `c` the
//! list has at that moment (1054 when it has none).
//!
//! A row is stored as its values in column order, and a definition names
//! columns by position, so a new order rewrites both, in the statement's
//! transaction: all of it is there after a crash, or none.

use super::*;
use sqlparser::ast::MySQLColumnPosition;

/// Where the columns of an `ALTER TABLE` end up, and which its clauses mean.
pub(super) struct ColumnPlan {
    /// The columns' names, in the order the table ends with.
    pub order: Vec<String>,
    /// The columns dropped, by name.
    dropped: Vec<String>,
    /// The columns renamed: old name, new name.
    renames: Vec<(String, String)>,
}

impl ColumnPlan {
    /// The name column `name` of the table as it was has once the renames are
    /// done.
    pub fn current_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.renames
            .iter()
            .find(|(old, _)| predicate::identifier_eq(old, name))
            .map_or(name, |(_, new)| new)
    }

    /// The name column `name` had before the renames.
    pub fn earlier_name(&self, name: &str) -> String {
        self.renames
            .iter()
            .find(|(_, new)| predicate::identifier_eq(new, name))
            .map_or(name, |(old, _)| old)
            .to_string()
    }
}

fn unknown_column(def: &TableDef, column: &str) -> Error {
    Error::Raised(
        1054,
        format!("Unknown column '{column}' in '{}'", client_table_name(def)),
    )
}

fn position_of(def: &TableDef, column: &str) -> Option<usize> {
    def.schema
        .columns
        .iter()
        .position(|c| predicate::identifier_eq(&c.name, column))
}

/// Read `ops` against `def`, the table as it was, with MySQL's errors for a
/// column that is not there, is there twice, or that something depends on.
pub(super) fn plan(def: &TableDef, ops: &[AlterTableOperation]) -> Result<ColumnPlan> {
    use AlterTableOperation as Op;
    let existing = |column: &Ident| {
        position_of(def, &column.value).ok_or_else(|| unknown_column(def, &column.value))
    };
    let mut dropped = Vec::new();
    let mut renames: Vec<(usize, String)> = Vec::new();
    let mut defined = Vec::new();
    for op in ops {
        if let Op::DropColumn { column_name, .. } = op {
            match position_of(def, &column_name.value) {
                Some(at) if !dropped.contains(&at) => dropped.push(at),
                _ => {
                    return Err(Error::Raised(
                        1091,
                        format!(
                            "Can't DROP '{}'; check that column/key exists",
                            column_name.value
                        ),
                    ))
                }
            }
        }
    }
    for op in ops {
        let (column, new_name) = match op {
            Op::RenameColumn {
                old_column_name,
                new_column_name,
            } => (old_column_name, Some(new_column_name)),
            Op::ChangeColumn {
                old_name, new_name, ..
            } => (old_name, Some(new_name)),
            Op::ModifyColumn { col_name, .. } => (col_name, None),
            Op::AlterColumn { column_name, .. } => {
                let at = existing(column_name)?;
                if dropped.contains(&at) {
                    return Err(unknown_column(def, &column_name.value));
                }
                continue;
            }
            _ => continue,
        };
        let at = existing(column)?;
        if dropped.contains(&at) || defined.contains(&at) {
            return Err(unknown_column(def, &column.value));
        }
        defined.push(at);
        if let Some(name) = new_name {
            if name.value != def.schema.columns[at].name {
                renames.push((at, name.value.clone()));
            }
        }
    }

    let new_name = |at: usize| {
        renames
            .iter()
            .find(|(renamed, _)| *renamed == at)
            .map_or(&def.schema.columns[at].name, |(_, name)| name)
            .clone()
    };
    let mut order: Vec<String> = (0..def.schema.columns.len())
        .filter(|at| !dropped.contains(at))
        .map(new_name)
        .collect();
    let duplicate = |order: &[String]| {
        order.iter().enumerate().find_map(|(i, name)| {
            order[..i]
                .iter()
                .any(|earlier| predicate::identifier_eq(earlier, name))
                .then(|| {
                    Error::Duplicate(
                        DuplicateError::ColumnName,
                        format!("Duplicate column name '{name}'"),
                    )
                })
        })
    };
    if let Some(error) = duplicate(&order) {
        return Err(error);
    }
    for op in ops {
        let (name, position, new) = match op {
            Op::AddColumn {
                column_def,
                column_position,
                ..
            } => (&column_def.name.value, column_position, true),
            Op::ChangeColumn {
                new_name,
                column_position,
                ..
            } => (&new_name.value, column_position, false),
            Op::ModifyColumn {
                col_name,
                column_position,
                ..
            } => (&col_name.value, column_position, false),
            _ => continue,
        };
        let named = |order: &[String], name: &str| {
            order
                .iter()
                .position(|column| predicate::identifier_eq(column, name))
        };
        if !new {
            if position.is_none() {
                continue;
            }
            if let Some(at) = named(&order, name) {
                order.remove(at);
            }
        }
        let at = match position {
            None => order.len(),
            Some(MySQLColumnPosition::First) => 0,
            Some(MySQLColumnPosition::After(after)) => {
                named(&order, &after.value).ok_or_else(|| unknown_column(def, &after.value))? + 1
            }
        };
        order.insert(at, name.clone());
    }
    if let Some(error) = duplicate(&order) {
        return Err(error);
    }
    if order.is_empty() {
        return Err(Error::Raised(
            1090,
            "You can't delete all columns with ALTER TABLE; use DROP TABLE instead".into(),
        ));
    }

    let old_name = |at: usize| def.schema.columns[at].name.clone();
    Ok(ColumnPlan {
        order,
        dropped: dropped.into_iter().map(old_name).collect(),
        renames: renames
            .into_iter()
            .map(|(at, new)| (old_name(at), new))
            .collect(),
    })
}

/// Drop and rename the columns `plan` has for it, before the other clauses
/// work on the table that leaves.
pub(super) async fn prepare_columns(
    db: &Session,
    def: &mut TableDef,
    plan: &ColumnPlan,
) -> Result<()> {
    let dropped: Vec<usize> = plan
        .dropped
        .iter()
        .filter_map(|name| position_of(def, name))
        .collect();
    let renames = |def: &TableDef| -> Vec<(usize, String)> {
        plan.renames
            .iter()
            .filter_map(|(old, new)| Some((position_of(def, old)?, new.clone())))
            .collect()
    };
    let renamed = renames(def);
    check_dependents(db, def, &dropped, &renamed).await?;
    for name in &plan.dropped {
        alter_drop_column(db, def, name).await?;
    }
    let renamed = renames(def);
    rename_columns(db, def, &renamed).await
}

/// `ALTER TABLE ... DROP CONSTRAINT name`: a CHECK, a foreign key or a unique
/// key, else 3940. `DROP INDEX`, `DROP FOREIGN KEY` and `DROP CHECK` come here
/// too, marked with which it must be (see `indexddl`).
pub(super) async fn drop_constraint(db: &Session, def: &mut TableDef, name: &str) -> Result<()> {
    use crate::indexddl::{DROPPED_CHECK, DROPPED_FOREIGN_KEY, DROPPED_INDEX, ROW_ORDER};
    if let Some(list) = name.strip_prefix(ROW_ORDER) {
        return order_rows(db, def, &crate::indexddl::read_row_order(list)).await;
    }
    let missing = |name: &str| {
        Error::Raised(
            1091,
            format!("Can't DROP '{name}'; check that column/key exists"),
        )
    };
    let index_named = |def: &TableDef, name: &str, unique: bool| {
        def.indexes
            .iter()
            .find(|index| (index.unique || !unique) && index.name.eq_ignore_ascii_case(name))
            .map(|index| index.name.clone())
    };
    let drop_foreign_key = |def: &mut TableDef, name: &str| {
        let at = def
            .foreign_keys
            .iter()
            .position(|key| key.name.eq_ignore_ascii_case(name));
        at.map(|at| def.foreign_keys.remove(at)).is_some()
    };
    let index = if let Some(name) = name.strip_prefix(DROPPED_CHECK) {
        return match drop_check(def, name) {
            true => Ok(()),
            false => Err(Error::Raised(
                3821,
                format!("Check constraint '{name}' is not found in the table."),
            )),
        };
    } else if let Some(name) = name.strip_prefix(DROPPED_FOREIGN_KEY) {
        return match drop_foreign_key(def, name) {
            true => Ok(()),
            false => Err(missing(name)),
        };
    } else if let Some(name) = name.strip_prefix(DROPPED_INDEX) {
        index_named(def, name, false).ok_or_else(|| missing(name))?
    } else if drop_check(def, name) || drop_foreign_key(def, name) {
        return Ok(());
    } else {
        index_named(def, name, true)
            .ok_or_else(|| Error::Raised(3940, format!("Constraint '{name}' does not exist.")))?
    };
    save_definition(db, def).await?;
    remove_index(db, &def.name, &index, false).await?;
    *def = catalog::load(db, &def.name).await?;
    Ok(())
}

/// `ALTER TABLE ... ORDER BY`: the rows stored in this order, which a query
/// without an `ORDER BY` then gives them in. A table with a primary key is
/// stored by that, and stays so with a warning, as in MySQL.
async fn order_rows(db: &Session, def: &TableDef, order: &[(&str, bool)]) -> Result<()> {
    let clustered = |index: &&IndexDef| {
        let required = |&at: &usize| !def.schema.columns[at].nullable;
        index.unique && index.cols.iter().all(required)
    };
    if def.has_pk() || def.indexes.iter().any(|index| clustered(&index)) {
        diag::warning(1105, || {
            format!(
                "ORDER BY ignored as there is a user-defined clustered index in the table '{}'",
                client_table_name(def)
            )
        });
        return Ok(());
    }
    let mut keys = Vec::with_capacity(order.len());
    for (name, _) in order {
        keys.push(position_of(def, name).ok_or_else(|| {
            Error::Raised(1054, format!("Unknown column '{name}' in 'order clause'"))
        })?);
    }
    let columns = &def.schema.columns;
    let mut sorter = crate::sort::Sorter::new(
        order.iter().map(|(_, descending)| !descending).collect(),
        keys.iter().map(|&at| columns[at].collation).collect(),
        0,
        None,
        crate::sort::sort_max_rows(),
    );
    let rows = collect_matches(db, def, None, None).await?;
    let mut places = Vec::with_capacity(rows.len());
    let mut deletes = Vec::new();
    for (key, row) in rows {
        deletes.extend(index::entry_keys_for_row(def, &row, &key)?);
        let by = keys
            .iter()
            .map(|&at| member_order(&columns[at], row.get(at).unwrap_or(&Value::Null)))
            .collect();
        places.push(key);
        sorter.push(by, row)?;
    }
    places.sort();
    let mut puts = Vec::with_capacity(places.len());
    for (key, row) in places.into_iter().zip(sorter.finish()?) {
        puts.extend(index::entries_for_row(def, &row, &key)?);
        puts.push((
            key,
            bincode::serialize(&row).map_err(|e| Error::Storage(e.to_string()))?,
        ));
    }
    puts.push(bump_wcount(db, &def.name).await?);
    db.commit_write(puts, deletes).await
}

/// `value` as `column` sorts it: an ENUM by its number, a SET by its bits.
fn member_order(column: &ColumnDef, value: &Value) -> Value {
    let (Some(members), Value::Text(text)) = (&column.result_metadata.members, value) else {
        return value.clone();
    };
    let number = |name: &str| {
        members
            .names
            .iter()
            .position(|m| m.eq_ignore_ascii_case(name))
    };
    match members.set {
        false => Value::UInt(number(text).map_or(0, |at| at as u64 + 1)),
        true => Value::UInt(
            text.split(',')
                .filter_map(number)
                .fold(0, |bits, at| bits | 1 << at.min(63)),
        ),
    }
}

/// The order `ops` run in, whatever order they were written in, as in MySQL:
/// what is dropped first, then the changes to the columns there are, the new
/// columns, the new keys and constraints -- over the table's new columns --
/// and a new table name last.
pub(super) fn phase(op: &AlterTableOperation) -> u8 {
    use AlterTableOperation as Op;
    match op {
        Op::DropConstraint { .. } | Op::DropPrimaryKey => 0,
        Op::DropColumn { .. } => 1,
        Op::RenameColumn { .. }
        | Op::ChangeColumn { .. }
        | Op::ModifyColumn { .. }
        | Op::AlterColumn { .. } => 2,
        Op::AddColumn { .. } => 3,
        Op::RenameTable { .. } => 5,
        _ => 4,
    }
}

/// Whether `expr`, SQL text a definition stores, names column `column`.
fn names_column(expr: &str, column: &str) -> Result<bool> {
    let expr = parse_scalar_expr(expr)?;
    let found = sqlparser::ast::visit_expressions(&expr, |e| {
        let name = match e {
            Expr::Identifier(name) => Some(name),
            Expr::CompoundIdentifier(parts) => parts.last(),
            _ => None,
        };
        match name {
            Some(name) if predicate::identifier_eq(&name.value, column) => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    });
    Ok(found.is_break())
}

/// Refuse to drop or rename columns an expression of the definition reads, as
/// MySQL does: a CHECK (3959), another column's generated value (3108) or
/// default (3774), or the partitioning (3855). A CHECK over a dropped column
/// alone goes with it. Renamed anyway, every later write failed on the name
/// that was gone.
async fn check_dependents(
    db: &Session,
    def: &mut TableDef,
    dropped: &[usize],
    renames: &[(usize, String)],
) -> Result<()> {
    let columns: Vec<String> = def.schema.columns.iter().map(|c| c.name.clone()).collect();
    let affected: Vec<usize> = dropped
        .iter()
        .copied()
        .chain(
            renames
                .iter()
                .filter(|(at, name)| !predicate::identifier_eq(&columns[*at], name))
                .map(|(at, _)| *at),
        )
        .collect();
    if affected.is_empty() {
        return Ok(());
    }
    let mut gone = Vec::new();
    for (name, text) in declared_checks(def) {
        let mut reads = Vec::new();
        for (at, column) in columns.iter().enumerate() {
            if names_column(text, column)? {
                reads.push(at);
            }
        }
        match reads.as_slice() {
            [only] if dropped.contains(only) => gone.push(name),
            reads => {
                if let Some(&at) = reads.iter().find(|at| affected.contains(at)) {
                    return Err(Error::Raised(
                        3959,
                        format!(
                            "Check constraint '{name}' uses column '{}', hence column cannot be dropped or renamed.",
                            columns[at]
                        ),
                    ));
                }
            }
        }
    }
    for &at in &affected {
        let column = &columns[at];
        for i in (0..columns.len()).filter(|i| !dropped.contains(i)) {
            let meta = def.meta(i);
            if let Some(generated) = &meta.generated {
                if names_column(generated, column)? {
                    return Err(Error::Raised(
                        3108,
                        format!("Column '{column}' has a generated column dependency."),
                    ));
                }
            }
            if let Some(default) = &meta.default {
                if names_column(default, column)? {
                    return Err(Error::Raised(
                        3774,
                        format!("Column '{column}' has a default value expression dependency and cannot be dropped or renamed."),
                    ));
                }
            }
        }
        if let Some(spec) = catalog::load_partspec(db, &def.name).await? {
            let over = crate::partdef::partition_columns(&spec)?;
            if over.iter().any(|c| predicate::identifier_eq(c, column)) {
                return Err(Error::Raised(
                    3855,
                    format!("Column '{column}' has a partitioning function dependency and cannot be dropped or renamed."),
                ));
            }
        }
    }
    for name in gone {
        drop_check(def, &name);
    }
    Ok(())
}

/// Remove the CHECK constraint `name`; whether there was one.
fn drop_check(def: &mut TableDef, name: &str) -> bool {
    // The others keep the names they go by, which their numbers would change.
    let names: Vec<(String, String)> = declared_checks(def)
        .into_iter()
        .map(|(name, text)| (text.to_string(), name))
        .collect();
    let Some(at) = names.iter().position(|(_, n)| n.eq_ignore_ascii_case(name)) else {
        return false;
    };
    let mut declared = 0;
    let mut index = None;
    for (i, text) in def.checks.iter().enumerate() {
        if member_check_column(def, text).is_none() {
            if declared == at {
                index = Some(i);
                break;
            }
            declared += 1;
        }
    }
    if let Some(i) = index {
        def.checks.remove(i);
    }
    def.extras.check_names = names;
    def.extras.check_names.remove(at);
    true
}

/// Give columns new names, all at once, wherever the definitions keep a name:
/// the column's ENUM or SET check, what the table's extras say of it, the
/// foreign keys that reference it and its statistics.
pub(super) async fn rename_columns(
    db: &Session,
    def: &mut TableDef,
    renames: &[(usize, String)],
) -> Result<()> {
    if renames.is_empty() {
        return Ok(());
    }
    let old_names: Vec<String> = def.schema.columns.iter().map(|c| c.name.clone()).collect();
    let renamed = |name: &str| {
        renames
            .iter()
            .find(|(at, _)| predicate::identifier_eq(&old_names[*at], name))
            .map(|(_, new)| new.clone())
    };
    for check in &mut def.checks {
        let Some(at) = old_names
            .iter()
            .position(|name| is_member_check_of(name, check))
        else {
            continue;
        };
        if let Some((_, new)) = renames.iter().find(|(i, _)| *i == at) {
            *check = renamed_member_check(check, &old_names[at], new);
        }
    }
    let extras: Vec<(String, Option<catalog::ColumnExtra>)> = renames
        .iter()
        .map(|(at, new)| (new.clone(), def.extras.column(&old_names[*at]).cloned()))
        .collect();
    for (at, _) in renames {
        def.extras
            .set_column(&old_names[*at], catalog::ColumnExtra::default());
    }
    for (name, extra) in extras {
        if let Some(extra) = extra {
            def.extras.set_column(&name, extra);
        }
    }
    for (at, new) in renames {
        def.schema.columns[*at].name = new.clone();
    }
    let table = def.name.clone();
    let rename_references = |foreign_keys: &mut Vec<ForeignKey>| {
        let mut changed = false;
        for foreign_key in foreign_keys {
            if foreign_key.ref_table.eq_ignore_ascii_case(&table) {
                for column in &mut foreign_key.ref_columns {
                    if let Some(new) = renamed(column) {
                        *column = new;
                        changed = true;
                    }
                }
            }
        }
        changed
    };
    rename_references(&mut def.foreign_keys);
    let mut puts = Vec::new();
    for other in catalog::list_tables(db).await? {
        if other.eq_ignore_ascii_case(&table) {
            continue;
        }
        let mut child = catalog::load(db, &other).await?;
        if rename_references(&mut child.foreign_keys) {
            puts.push((catalog_key(&other), child.encode()?));
        }
    }
    if let Some(mut stats) = catalog::load_stats(db, &def.name).await? {
        for column in &mut stats.columns {
            if let Some(new) = renamed(&column.name) {
                column.name = new;
            }
        }
        puts.push((
            stats_key(&def.name),
            bincode::serialize(&stats).map_err(|e| Error::Storage(e.to_string()))?,
        ));
    }
    let (definition, deletes) = def.stored()?;
    puts.extend(definition);
    db.commit_write(puts, deletes).await
}

/// Bring the columns into `order` and, with `regenerate`, compute the
/// generated columns again, whose sources or expressions the statement
/// changed. Rows, positions in the definition and the declarations kept
/// beside it change together.
pub(super) async fn settle(
    db: &Session,
    def: &mut TableDef,
    order: &[String],
    regenerate: bool,
) -> Result<()> {
    let from: Vec<usize> = order
        .iter()
        .map(|name| position_of(def, name).ok_or_else(|| unknown_column(def, name)))
        .collect::<Result<_>>()?;
    let generated: Vec<(usize, Expr)> = match regenerate {
        true => (0..def.schema.columns.len())
            .filter_map(|i| def.meta(i).generated.map(|text| (i, text)))
            .map(|(i, text)| Ok((i, parse_scalar_expr(&text)?)))
            .collect::<Result<_>>()?,
        false => Vec::new(),
    };
    let moved = from.iter().enumerate().any(|(to, &from)| to != from);
    if !moved && generated.is_empty() {
        return Ok(());
    }
    // Loaded, the columns have what their declarations say of them, which
    // the values computed again are converted by.
    let described = catalog::load(db, &def.name).await?.schema.columns;
    if def
        .pk_cols
        .iter()
        .any(|at| generated.iter().any(|(g, _)| g == at))
    {
        return Err(Error::Unsupported(
            "changing the columns of a table whose primary key is a generated column".into(),
        ));
    }
    let mut claimed: std::collections::HashSet<Vec<u8>> = Default::default();
    let unique = generated.iter().any(|(at, _)| {
        def.indexes
            .iter()
            .any(|index| index.unique && index.cols.contains(at))
    });

    const BATCH: usize = 4096;
    let prefix = def.data_prefix();
    let mut cursor: Option<Vec<u8>> = None;
    let mut check = db.cancel_check();
    let mut row_number = 0;
    loop {
        let batch = db
            .statement_batch(prefix.clone(), cursor.clone(), BATCH)
            .await?;
        let last = batch.len() < BATCH;
        cursor = batch.last().map(|(key, _)| key.clone());
        let mut puts = Vec::with_capacity(batch.len());
        let mut deletes = Vec::new();
        for (key, bytes) in batch {
            check.tick()?;
            row_number += 1;
            let mut row: Vec<Value> = rowdec::decode_row(&bytes)?;
            // A row from before the last columns were added ends early.
            row.resize(def.schema.columns.len(), Value::Null);
            if !generated.is_empty() {
                let old = row.clone();
                for (at, expression) in &generated {
                    let value = predicate::eval_row(expression, &def.schema, &row)?;
                    row[*at] = coerce_assigned(db, value, &described[*at], false, row_number)?;
                    if row[*at].is_null() && !def.schema.columns[*at].nullable {
                        return Err(Error::InvalidNull);
                    }
                }
                if unique {
                    for probe in index::unique_probe_keys(def, &row)? {
                        if !claimed.insert(probe.clone()) {
                            return Err(duplicate_entry(def, &row, &probe));
                        }
                    }
                }
                if row != old {
                    deletes.extend(index::entry_keys_for_row(def, &old, &key)?);
                    puts.extend(index::entries_for_row(def, &row, &key)?);
                }
            }
            if moved {
                row = from
                    .iter()
                    .map(|&at| std::mem::replace(&mut row[at], Value::Null))
                    .collect();
            }
            puts.push((
                key,
                bincode::serialize(&row).map_err(|e| Error::Storage(e.to_string()))?,
            ));
        }
        if !puts.is_empty() {
            db.commit_write(puts, deletes).await?;
        }
        if last {
            break;
        }
    }

    let mut puts = vec![bump_wcount(db, &def.name).await?];
    if moved {
        reorder_definition(def, &from);
        puts.extend(reordered_sidecars(db, def, &from).await?);
    }
    let (definition, deletes) = def.stored()?;
    puts.extend(definition);
    db.commit_write(puts, deletes).await
}

/// `list`, which goes with the columns by position, in their new order. One
/// from an older version may be shorter than the columns; `missing` is what
/// the rest have.
fn permuted<T: Clone>(list: &[T], from: &[usize], missing: impl Fn(usize) -> T) -> Vec<T> {
    from.iter()
        .enumerate()
        .map(|(to, &from)| list.get(from).cloned().unwrap_or_else(|| missing(to)))
        .collect()
}

fn reorder_definition(def: &mut TableDef, from: &[usize]) {
    let mut to = vec![0; from.len()];
    for (new, &old) in from.iter().enumerate() {
        to[old] = new;
    }
    def.schema.columns = from
        .iter()
        .map(|&at| def.schema.columns[at].clone())
        .collect();
    if !def.col_meta.is_empty() {
        def.col_meta = permuted(&def.col_meta, from, |_| ColMeta::default());
    }
    let positions = def
        .pk_cols
        .iter_mut()
        .chain(def.indexes.iter_mut().flat_map(|index| &mut index.cols))
        .chain(def.foreign_keys.iter_mut().flat_map(|fk| &mut fk.columns));
    for at in positions {
        *at = to[*at];
    }
}

/// What is kept beside the definition by column position, reordered. `def` has
/// the new order already.
async fn reordered_sidecars(
    db: &Session,
    def: &TableDef,
    from: &[usize],
) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let encode = |e: Box<bincode::ErrorKind>| Error::Storage(e.to_string());
    let table = def.name.as_str();
    let mut puts = Vec::new();
    if let Some(mut widths) = catalog::load_widths(db, table).await? {
        widths.bits = permuted(&widths.bits, from, |_| None);
        puts.push((
            catalog::colwidth_key(table),
            bincode::serialize(&widths).map_err(encode)?,
        ));
    }
    if let Some(mut declarations) = catalog::load_declarations(db, table).await? {
        declarations.columns = permuted(&declarations.columns, from, |to| {
            declaration_from_storage_type(&def.schema.columns[to].ty)
        });
        puts.push((catalog::coldecl_key(table), declarations.encode()?));
    }
    if let Some(mut stats) = catalog::load_stats(db, table).await? {
        if stats.columns.len() == from.len() {
            stats.columns = from.iter().map(|&at| stats.columns[at].clone()).collect();
            puts.push((
                stats_key(table),
                bincode::serialize(&stats).map_err(encode)?,
            ));
        }
    }
    Ok(puts)
}

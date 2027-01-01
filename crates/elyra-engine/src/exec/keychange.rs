//! Changes of a table's keys in an `ALTER TABLE`: the primary key dropped,
//! secondary indexes renamed or hidden, CHECKs turned on and off.

use super::*;
use crate::ddlclause::Clause;

/// `DROP PRIMARY KEY`: store the rows under row ids, in the order they had,
/// with their index entries, whose last part is the row's key. It is all one
/// write of the statement's transaction, as a row id may be another row's old
/// key.
pub(super) async fn drop_primary_key(db: &Session, def: &mut TableDef) -> Result<()> {
    let old = def.clone();
    without_primary_key(def)?;
    let budget = db.transaction_write_budget_remaining();
    let mut held = 0;
    let embedded = crate::embedix::list_for_table(db, &def.name).await?;
    let (mut puts, mut deletes) = def.stored()?;
    let (source, target) = (old.data_prefix(), def.data_prefix());
    let mut rowid = 0u64;
    let mut cursor = None;
    let mut cancel = db.cancel_check();
    loop {
        let batch = db
            .statement_batch(source.clone(), cursor.clone(), 4096)
            .await?;
        let last = batch.len() < 4096;
        cursor = batch.last().map(|(key, _)| key.clone());
        for (old_key, encoded) in batch {
            cancel.tick()?;
            rowid += 1;
            let mut row = rowdec::decode_row(&encoded)?;
            row.resize(def.schema.columns.len(), Value::Null);
            let mut key = target.clone();
            key.extend_from_slice(&keyenc::encode_rowid(rowid));
            let (from, to) = (puts.len(), deletes.len());
            deletes.extend(index::entry_keys_for_row(&old, &row, &old_key)?);
            puts.extend(index::entries_for_row(def, &row, &key)?);
            for index in &embedded {
                let (put, delete) = index.move_state(db, &old_key, &key).await?;
                puts.extend(put);
                deletes.extend(delete);
            }
            puts.push((key, encoded));
            deletes.push(old_key);
            let added = puts[from..]
                .iter()
                .map(|(key, value)| key.len() + value.len())
                .chain(deletes[to..].iter().map(Vec::len))
                .sum();
            held = reserve_alter_rewrite_bytes(held, added, budget)?;
        }
        if last {
            break;
        }
    }
    puts.push((rowid_key(&def.name), rowid.to_le_bytes().to_vec()));
    puts.push(bump_wcount(db, &def.name).await?);
    db.commit_write(puts, deletes).await
}

/// Take the primary key out of `def`. Its columns stay NOT NULL.
pub(super) fn without_primary_key(def: &mut TableDef) -> Result<()> {
    if !def.has_pk() {
        return Err(Error::Raised(
            1091,
            "Can't DROP 'PRIMARY'; check that column/key exists".into(),
        ));
    }
    def.pk_cols.clear();
    def.extras.set_index("PRIMARY", Default::default());
    Ok(())
}

/// MySQL's 1075 when `after` has no key that starts with the AUTO_INCREMENT
/// column, which `before` had.
pub(super) fn check_auto_column(before: &TableDef, after: &TableDef) -> Result<()> {
    // `None` without such a column.
    let keyed = |def: &TableDef| {
        let at = (0..def.schema.columns.len()).find(|&i| def.meta(i).auto_increment)?;
        let indexed =
            |index: &IndexDef| !index.fulltext && !index.vector && index.cols.first() == Some(&at);
        Some(def.pk_cols.first() == Some(&at) || def.indexes.iter().any(indexed))
    };
    match (keyed(before), keyed(after)) {
        (Some(true), Some(false)) => Err(Error::Raised(
            1075,
            "Incorrect table definition; there can be only one auto column and it must be \
             defined as a key"
                .into(),
        )),
        _ => Ok(()),
    }
}

fn no_such_key(def: &TableDef, name: &str) -> Error {
    Error::Raised(
        1176,
        format!(
            "Key '{name}' doesn't exist in table '{}'",
            client_table_name(def)
        ),
    )
}

/// Do what `clause` says to `def`, whose stored definition is the same.
pub(super) async fn apply(db: &Session, def: &mut TableDef, clause: Clause) -> Result<()> {
    match clause {
        Clause::RenameIndexes(names) => rename_indexes(db, def, &names).await,
        Clause::IndexVisible { index, visible } => set_visible(def, &index, visible),
        Clause::Enforced {
            check,
            constraint,
            enforced,
        } => set_enforced(db, def, &check, constraint, enforced).await,
    }
}

/// Where a clause goes among those that run first (see `altercols::phase`):
/// an index is renamed once those dropped are gone.
pub(super) fn rank(op: &AlterTableOperation) -> u8 {
    match Clause::of(op) {
        Some(Clause::RenameIndexes(_)) => 1,
        Some(Clause::IndexVisible { .. }) => 2,
        _ => 0,
    }
}

/// Give the indexes their new names, all at once. An index's entries are
/// stored under its name, so they are written again.
pub(super) async fn rename_indexes(
    db: &Session,
    def: &mut TableDef,
    names: &[(String, String)],
) -> Result<()> {
    let old = def.clone();
    let mut renamed: Vec<(usize, &str)> = Vec::new();
    for (from, to) in names {
        if [from, to].iter().any(|n| n.eq_ignore_ascii_case("PRIMARY")) {
            return Err(Error::Raised(1280, "Incorrect index name 'PRIMARY'".into()));
        }
        let at = old
            .indexes
            .iter()
            .position(|index| index.name.eq_ignore_ascii_case(from))
            .filter(|at| !renamed.iter().any(|(done, _)| done == at))
            .ok_or_else(|| no_such_key(&old, from))?;
        renamed.push((at, to));
    }
    for (at, to) in &renamed {
        def.extras
            .set_index(&old.indexes[*at].name, Default::default());
        def.indexes[*at].name = to.to_string();
    }
    for (at, to) in &renamed {
        let taken =
            |(i, index): (usize, &IndexDef)| i != *at && index.name.eq_ignore_ascii_case(to);
        if def.indexes.iter().enumerate().any(taken) {
            return Err(Error::Raised(1061, format!("Duplicate key name '{to}'")));
        }
        let extra = old.extras.index(&old.indexes[*at].name).cloned();
        def.extras.set_index(to, extra.unwrap_or_default());
    }
    let only = |from: &TableDef| TableDef {
        indexes: renamed
            .iter()
            .map(|(at, _)| from.indexes[*at].clone())
            .collect(),
        ..from.clone()
    };
    let (before, after) = (only(&old), only(def));
    let names: Vec<&str> = before.indexes.iter().map(|i| i.name.as_str()).collect();
    let mut deletes = collect_index_entry_keys(db, &def.name, &names).await?;
    let (mut puts, stale) = def.stored()?;
    deletes.extend(stale);
    for (key, row) in collect_matches(db, def, None, None).await? {
        puts.extend(index::entries_for_row(&after, &row, &key)?);
    }
    puts.push(bump_wcount(db, &def.name).await?);
    db.commit_write(puts, deletes).await
}

/// `ALTER INDEX name {VISIBLE | INVISIBLE}`. Kept and shown: it changes no
/// answer, and an invisible index is still used (see the limitations).
fn set_visible(def: &mut TableDef, name: &str, visible: bool) -> Result<()> {
    let required = |index: &IndexDef| {
        index.unique
            && index
                .cols
                .iter()
                .all(|&at| !def.schema.columns[at].nullable)
    };
    // Without a primary key the first unique one over NOT NULL columns is it.
    let primary = match def.has_pk() {
        true => "PRIMARY",
        false => def
            .indexes
            .iter()
            .find(|index| required(index))
            .map_or("", |index| &index.name),
    };
    if !primary.is_empty() && primary.eq_ignore_ascii_case(name) && !visible {
        return Err(Error::Raised(
            3522,
            "A primary key index cannot be invisible".into(),
        ));
    }
    let index = def
        .indexes
        .iter()
        .find(|index| index.name.eq_ignore_ascii_case(name))
        .map(|index| index.name.clone())
        .or_else(|| (def.has_pk() && name.eq_ignore_ascii_case("PRIMARY")).then(|| name.into()))
        .ok_or_else(|| no_such_key(def, name))?;
    let mut extra = def.extras.index(&index).cloned().unwrap_or_default();
    extra.invisible = !visible;
    def.extras.set_index(&index, extra);
    Ok(())
}

/// `ALTER {CHECK | CONSTRAINT} name [NOT] ENFORCED`: turned on, every row must
/// pass it (3819).
async fn set_enforced(
    db: &Session,
    def: &mut TableDef,
    name: &str,
    constraint: bool,
    enforced: bool,
) -> Result<()> {
    let found = declared_checks(def)
        .into_iter()
        .find(|(check, _)| check.eq_ignore_ascii_case(name))
        .map(|(check, text)| (check, text.to_string()));
    let Some((check, text)) = found else {
        if !constraint {
            return Err(Error::Raised(
                3821,
                format!("Check constraint '{name}' is not found in the table."),
            ));
        }
        let same = |other: &String| other.eq_ignore_ascii_case(name);
        let other = def.has_pk() && name.eq_ignore_ascii_case("PRIMARY")
            || def.foreign_keys.iter().any(|key| same(&key.name))
            || def.indexes.iter().any(|i| i.unique && same(&i.name));
        return Err(match other {
            true => Error::Raised(
                3941,
                format!(
                    "Altering constraint enforcement is not supported for the constraint \
                     '{name}'. Enforcement state alter is not supported for the PRIMARY, UNIQUE \
                     and FOREIGN KEY type constraints."
                ),
            ),
            false => Error::Raised(3940, format!("Constraint '{name}' does not exist.")),
        });
    };
    if enforced && !def.extras.enforces(&check) {
        refuse_failing_rows(db, def, &check, &parse_scalar_expr(&text)?).await?;
    }
    // A name by number would be another check's after the next DROP CHECK.
    let names = declared_checks(def)
        .into_iter()
        .map(|(name, text)| (text.to_string(), name))
        .collect();
    def.extras.check_names = names;
    def.extras.set_enforced(&check, enforced);
    Ok(())
}

/// 3819 when a row of the table fails the CHECK `name`.
pub(super) async fn refuse_failing_rows(
    db: &Session,
    def: &TableDef,
    name: &str,
    check: &Expr,
) -> Result<()> {
    for (_, row) in collect_matches(db, def, None, None).await? {
        if check_fails(&predicate::eval_row(check, &def.schema, &row)?) {
            return Err(Error::CheckViolated(name.into()));
        }
    }
    Ok(())
}

/// `ALTER TABLE ... ADD FULLTEXT [INDEX | KEY] [name] (columns)`.
pub(super) async fn add_fulltext(
    db: &Session,
    def: &TableDef,
    name: Option<&Ident>,
    columns: &[Ident],
) -> Result<()> {
    let (cols, extra) = key_columns(
        &def.schema.columns,
        columns.iter().map(|c| c.value.as_str()),
    )?;
    let name = match name {
        Some(name) => name.value.clone(),
        None => implicit_index_name(&def.schema.columns[cols[0]].name, |n| {
            index_name_taken(def, n)
        }),
    };
    let names: Vec<String> = cols
        .iter()
        .map(|&at| def.schema.columns[at].name.clone())
        .collect();
    create_fulltext_index(db, &name, &def.name, &names).await?;
    if extra != Default::default() {
        let mut def = catalog::load(db, &def.name).await?;
        def.extras.set_index(&name, extra);
        save_definition(db, &def).await?;
    }
    Ok(())
}

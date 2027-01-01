//! `RENAME TABLE a TO b [, c TO d]`, and the transaction a statement that
//! rewrites a table's definition runs in.

use super::*;

/// How often a change of a definition starts over after another session wrote
/// to the table meanwhile. From the second attempt on such writes wait.
const REWRITE_ATTEMPTS: usize = 10;

/// A change of table definitions that is made as a whole or not at all.
pub(super) enum Change<'a> {
    Alter(&'a ObjectName, &'a [AlterTableOperation]),
    /// `CONVERT TO CHARACTER SET`, of the table stored as this.
    Convert(&'a str, elyra_core::Collation),
    Rename(&'a [(String, String)]),
    /// Of the partitioning of the table stored as this.
    Partitions(&'a str, &'a crate::partalter::Change),
}

impl Change<'_> {
    async fn run(&self, db: &Session) -> Result<QueryResult> {
        match self {
            Change::Alter(name, ops) => alter_table_inner(db, name, ops).await,
            Change::Convert(table, collation) => {
                convert_table_collation_inner(db, table, *collation).await?;
                Ok(QueryResult::Affected(0))
            }
            Change::Rename(pairs) => rename_all(db, pairs).await,
            Change::Partitions(table, change) => {
                repartition::run(db, table, change).await?;
                Ok(QueryResult::Affected(0))
            }
        }
    }

    /// Have the commit fail if another session wrote to the table after the
    /// transaction's snapshot: its rows would keep keys of the old layout.
    fn validate(&self, db: &Session) -> Result<()> {
        match self {
            // Every write to the table counts it up, so that this is enough
            // for a table of any size: the rows are not read again.
            Change::Convert(table, _) | Change::Partitions(table, _) => {
                db.lock_keys(&[wcount_key(table), catalog_key(table)]);
                Ok(())
            }
            _ => db.require_serializable_validation(),
        }
    }

    fn tables(&self, db: &Session) -> Result<Vec<String>> {
        Ok(match self {
            Change::Alter(name, _) => vec![stored_table_ident(db, name)?],
            Change::Convert(table, _) | Change::Partitions(table, _) => vec![table.to_string()],
            Change::Rename(pairs) => pairs.iter().map(|(old, _)| old.clone()).collect(),
        })
    }

    /// Make the change in a transaction of its own, or behind a checkpoint
    /// of the open one: what it is made of is stored step by step, and a
    /// step that fails must leave nothing of those before it.
    pub(super) async fn apply(&self, db: &Session) -> Result<QueryResult> {
        if db.in_txn() {
            self.validate(db)?;
            let checkpoint = db.transaction_checkpoint()?;
            return match self.run(db).await {
                Ok(result) => {
                    db.release_transaction_checkpoint(checkpoint)?;
                    Ok(result)
                }
                Err(error) => {
                    db.rollback_transaction_checkpoint(checkpoint)?;
                    Err(error)
                }
            };
        }
        let mut _locks = Vec::new();
        let conditions = diag::current().map(|area| (area.snapshot(), area));
        for attempt in 1.. {
            db.begin()?;
            // A rewrite scans a snapshot before staging new keys. What it
            // scanned is validated at commit, so that a concurrent write
            // cannot survive in an obsolete row or key layout.
            self.validate(db)?;
            let result = match self.run(db).await {
                Ok(result) => db.commit().await.map(|()| result),
                Err(error) => {
                    db.rollback();
                    Err(error)
                }
            };
            match result {
                Err(Error::Conflict(_)) if attempt < REWRITE_ATTEMPTS => {}
                result => return result,
            }
            if let Some((before, area)) = &conditions {
                area.restore(before.clone());
            }
            // Under steady writes no attempt would ever get through.
            if _locks.is_empty() {
                let mut tables = self.tables(db)?;
                tables.sort();
                tables.dedup();
                _locks = db.lock_out_writers(&tables).await?;
            }
        }
        unreachable!("the last attempt returns")
    }
}

/// Rename the tables and views of `pairs`, one after the other, so that
/// `a TO tmp, b TO a, tmp TO b` swaps two.
pub async fn rename_tables(db: &Session, pairs: &[(String, String)]) -> Result<QueryResult> {
    // One table's rows are moved in a single write, whatever their size; a
    // transaction holds at most `ELYRASQL_TXN_MAX_BYTES`.
    if let ([(old, new)], false) = (pairs, db.in_txn()) {
        rename_one(db, old, new).await?;
    } else {
        Box::pin(Change::Rename(pairs).apply(db)).await?;
    }
    for (old, new) in pairs {
        db.rename_held_lock(old, new).await?;
    }
    Ok(QueryResult::Affected(0))
}

async fn rename_all(db: &Session, pairs: &[(String, String)]) -> Result<QueryResult> {
    for (old, new) in pairs {
        rename_one(db, old, new).await?;
    }
    Ok(QueryResult::Affected(0))
}

async fn rename_one(db: &Session, old: &str, new: &str) -> Result<()> {
    if crate::session::is_temp_table_name(new) || new.is_empty() || new.ends_with(' ') {
        return Err(Error::WrongTableName(new.to_string()));
    }
    refuse_taken_name(db, new).await?;
    let is_table = catalog::exists(db, old).await?;
    let view = match is_table {
        true => None,
        false => db.get(catalog::view_key(old)).await?,
    };
    if !is_table && view.is_none() {
        return Err(Error::Catalog(
            CatalogError::Missing,
            format!("no such table: {old}"),
        ));
    }
    let Some(view) = view else {
        let mut def = catalog::load(db, old).await?;
        return Box::pin(alter_rename_table(db, &mut def, new)).await;
    };
    let mut puts = vec![(catalog::view_key(new), view)];
    let security = crate::definer::view_security_key(old);
    if let Some(value) = db.get(security.clone()).await? {
        puts.push((crate::definer::view_security_key(new), value));
    }
    db.commit_write(puts, vec![catalog::view_key(old), security])
        .await
}

/// MySQL's 1050 when a table or a view is called `name`.
pub(super) async fn refuse_taken_name(db: &Session, name: &str) -> Result<()> {
    if catalog::exists(db, name).await? || db.get(catalog::view_key(name)).await?.is_some() {
        return Err(Error::Catalog(
            CatalogError::Exists,
            format!("table already exists: {name}"),
        ));
    }
    Ok(())
}

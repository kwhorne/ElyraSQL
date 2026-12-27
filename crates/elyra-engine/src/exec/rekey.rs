//! A new collation for text in a primary key.
//!
//! Rows are stored under their primary key, folded by its collation, and every
//! index entry ends in the key of its row. So where `CREATE INDEX` or a new
//! collation for another column writes index entries only, this moves the rows.

use super::*;

/// Store the rows of `old` under the keys they have in `def`, which differs
/// from it in the collation of some columns, with their index entries, and
/// write `def`.
///
/// Two rows of one key, primary or unique, are MySQL's 1062, and nothing is
/// written. It is all written at once, as a new key of one row may be the old
/// key of another; what it holds in memory is bounded by
/// `ELYRASQL_TXN_MAX_BYTES`.
pub(super) async fn move_rows(db: &Session, old: &TableDef, def: &TableDef) -> Result<()> {
    let (mut puts, mut deletes) = def.stored()?;
    let budget = db.transaction_write_budget_remaining();
    let mut held = 0;
    let embedded = crate::embedix::list_for_table(db, &def.name).await?;
    let collations = def.pk_collations();
    let source = old.data_prefix();
    let target = def.data_prefix();
    // Every key the table has afterwards that only one row may have.
    let mut taken = std::collections::HashSet::new();
    let mut cursor = None;
    loop {
        let batch = db
            .statement_batch(source.clone(), cursor.clone(), 4096)
            .await?;
        let last = batch.len() < 4096;
        cursor = batch.last().map(|(key, _)| key.clone());
        for (old_key, encoded) in batch {
            let row = rowdec::decode_row(&encoded)?;
            let mut key = target.clone();
            key.extend(keyenc::encode_columns_coll(
                &row,
                &def.pk_cols,
                &collations,
            )?);
            let (entries, unique) = index::partition_entries_for_row(def, &row, &key)?;
            for one in std::iter::once(&key).chain(unique.iter().map(|(entry, _)| entry)) {
                held += one.len();
                if !taken.insert(one.clone()) {
                    return Err(match index::key_owner(def, one).flatten() {
                        Some(index) => {
                            duplicate_entry_on(&def.name, &index.name, &index.cols, &row)
                        }
                        None => duplicate_entry_on(&def.name, "PRIMARY", &def.pk_cols, &row),
                    });
                }
            }
            let (from, to) = (puts.len(), deletes.len());
            deletes.extend(index::entry_keys_for_row(old, &row, &old_key)?);
            puts.extend(entries);
            puts.extend(unique);
            if key != old_key {
                for index in &embedded {
                    let (put, delete) = index.move_state(db, &old_key, &key).await?;
                    puts.extend(put);
                    deletes.extend(delete);
                }
                puts.push((key, encoded));
                deletes.push(old_key);
            }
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
    puts.push(bump_wcount(db, &def.name).await?);
    db.commit_write(puts, deletes).await
}

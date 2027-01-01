//! What `partalter` reads, done to a table.

use super::*;
use crate::partalter::{self, Change, Names};
use crate::partroute::{self, Placement};

/// Change the partitioning of the stored table `table`.
pub(crate) async fn change(db: &Session, table: &str, change: &Change) -> Result<()> {
    Box::pin(rename::Change::Partitions(table, change).apply(db))
        .await
        .map(|_| ())
}

fn not_partitioned() -> Error {
    Error::Raised(
        1505,
        "Partition management on a not partitioned table is not possible".into(),
    )
}

/// As a part of the transaction [`change`] runs in.
pub(super) async fn run(db: &Session, table: &str, change: &Change) -> Result<()> {
    let def = catalog::load(db, table).await?;
    let old = catalog::load_partspec(db, table).await?;
    let declared = catalog::load_declarations(db, table).await?;
    let types = |spec: &catalog::PartitionSpec| -> Result<Vec<String>> {
        let names = crate::partdef::partition_columns(spec)?;
        let ty = |name: &String| {
            let is = |c: &ColumnDef| predicate::identifier_eq(&c.name, name);
            let at = def.schema.columns.iter().position(is)?;
            let declaration = column_declaration(declared.as_ref(), &def.schema.columns[at], at);
            Some(declaration.data_type.to_uppercase())
        };
        Ok(names.iter().map(|n| ty(n).unwrap_or_default()).collect())
    };
    let new = match (change, &old) {
        (Change::By(clause), _) => {
            let new = crate::partdef::read(db, clause)?;
            let columns = def.schema.columns.iter().map(|c| c.name.as_str());
            crate::partdef::check_names(&new, columns)?;
            crate::partdef::check_increasing(db, &new, &types(&new)?)?;
            partroute::check_keys(&new, None, &def)?;
            new
        }
        (_, None) => return Err(not_partitioned()),
        (Change::Remove, Some(_)) => {
            return db
                .commit_write(
                    vec![bump_wcount(db, table).await?],
                    vec![partmeta_key(table)],
                )
                .await;
        }
        (Change::Rebuild(names), Some(spec)) => {
            return partalter::check_names(spec, names, "REBUILD");
        }
        (_, Some(spec)) => partalter::changed(db, spec, change, &types(spec)?)?,
    };
    // Every row belongs to one of them. MySQL deletes, without a word, those a
    // REORGANIZE of a LIST leaves out; they are refused here. A row that was
    // in no partition before, from a version that took it, is left alone.
    if let Some(placement) = Placement::of(&new, &def.schema)? {
        let before = match (&old, change) {
            (Some(spec), Change::Add(_) | Change::Reorganize { .. }) => {
                Placement::of(spec, &def.schema)?
            }
            _ => None,
        };
        for (_, row) in collect_matches(db, &def, None, None).await? {
            if let Err(error) = placement.check(&def.schema, &row, None) {
                let stray = before
                    .as_ref()
                    .is_some_and(|before| before.check(&def.schema, &row, None).is_err());
                if !stray {
                    return Err(error);
                }
            }
        }
    }
    let puts = vec![
        (partmeta_key(table), new.encode()?),
        bump_wcount(db, table).await?,
    ];
    db.commit_write(puts, Vec::new()).await
}

/// `ALTER TABLE t {ANALYZE | CHECK | OPTIMIZE | REPAIR} PARTITION`: of the
/// whole table, as it is stored as one.
pub(crate) async fn maintain(
    db: &Session,
    vindex: &VectorRegistry,
    name: &ObjectName,
    what: maintain::Maintenance,
    names: &Names,
) -> Result<QueryResult> {
    let table = stored_table_ident(db, name)?;
    let refused = match catalog::load_partspec(db, &table).await? {
        None => Some("Partition management on a not partitioned table is not possible".into()),
        Some(spec) => partalter::check_names(&spec, names, "").err().map(|_| {
            format!(
                "Error in list of partitions to {}",
                maintain::shown(db, name)
            )
        }),
    };
    // A repair of partitions looks at them, and has nothing to do to rows that
    // are whole.
    let repair = what == maintain::Maintenance::Repair;
    let run = match repair {
        true => maintain::Maintenance::Check,
        false => what,
    };
    let QueryResult::Rows(mut stream) =
        Box::pin(maintain::run(db, vindex, run, std::slice::from_ref(name))).await?
    else {
        return Err(Error::Query("a maintenance statement has rows".into()));
    };
    let schema = stream.schema.clone();
    let mut rows = Vec::new();
    loop {
        let batch = stream.next_batch(1024).await?;
        if batch.is_empty() {
            break;
        }
        rows.extend(batch);
    }
    for row in rows.iter_mut().filter(|_| repair) {
        row[1] = Value::Text("repair".into());
    }
    if let Some(message) = refused {
        let row = |kind: &str, message: String| {
            let first = rows.first().cloned().unwrap_or_default();
            let said = [Value::Text(kind.into()), Value::Text(message)];
            first.into_iter().take(2).chain(said).collect::<Vec<_>>()
        };
        rows = vec![
            row("Error", message),
            row("status", "Operation failed".into()),
        ];
    } else if what == maintain::Maintenance::Optimize {
        for row in &mut rows {
            if matches!(&row[2], Value::Text(kind) if kind == "note") {
                row[3] = Value::Text(
                    "Table does not support optimize on partitions. All partitions will be \
                     rebuilt and analyzed."
                        .into(),
                );
            }
        }
    }
    Ok(QueryResult::Rows(RowStream::literal(schema, rows)))
}

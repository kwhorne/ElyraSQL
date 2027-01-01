//! `CREATE TABLE t (columns, keys) [IGNORE | REPLACE] SELECT ...`: the table
//! made as one without a query is, and the query's rows inserted into it.

use super::*;
use crate::ddlclause::Duplicates;
use sqlparser::ast::{ColumnDef as SqlColumn, ColumnOptionDef, TableConstraint};

/// The result of a query, for a table to be made of.
pub(super) struct Selected {
    /// The stored table its rows go into.
    pub table: String,
    pub schema: Schema,
    pub rows: Vec<Vec<Value>>,
}

/// Create `selected.table` as `ct` declares it, with the query's columns
/// behind its own but for those of one name, and insert the rows: all of it
/// or, as at a duplicate key, nothing.
pub(super) async fn create(
    db: &Session,
    vindex: &VectorRegistry,
    ct: &CreateTable,
    query: &SqlQuery,
    selected: Selected,
    types: Vec<DataType>,
    extras: crate::ddlclause::CreateExtras,
) -> Result<QueryResult> {
    let foreign = |c: &TableConstraint| matches!(c, TableConstraint::ForeignKey { .. });
    if ct.constraints.iter().any(foreign) {
        return Err(Error::Raised(
            3978,
            "Foreign key creation is not allowed with CREATE TABLE as SELECT and CREATE TABLE \
             with START TRANSACTION statement."
                .into(),
        ));
    }
    let names: Vec<String> = selected
        .schema
        .columns
        .iter()
        .map(|c| column_name(c).to_owned())
        .collect();
    let mut columns: Vec<SqlColumn> = ct
        .columns
        .iter()
        .filter(|c| {
            !names
                .iter()
                .any(|n| predicate::identifier_eq(n, &c.name.value))
        })
        .cloned()
        .collect();
    for ((name, data_type), column) in names.iter().zip(types).zip(&selected.schema.columns) {
        let declared = ct
            .columns
            .iter()
            .find(|c| predicate::identifier_eq(&c.name.value, name));
        columns.push(declared.cloned().unwrap_or_else(|| {
            SqlColumn {
                name: Ident::with_quote('`', name),
                data_type,
                collation: (column.ty == ColumnType::Text
                    && column.collation != elyra_core::Collation::default())
                .then(|| ObjectName(vec![Ident::new(column.collation.name())])),
                options: Vec::<ColumnOptionDef>::new(),
            }
        }));
    }
    let table = CreateTable {
        columns,
        query: None,
        ..ct.clone()
    };
    let insert = Insert {
        ignore: extras.duplicates == Some(Duplicates::Ignore),
        replace_into: extras.duplicates == Some(Duplicates::Replace),
        columns: names.iter().map(|n| Ident::with_quote('`', n)).collect(),
        ..insert_of(&ct.name, query)?
    };
    let run = async {
        db.set_create_extras(crate::ddlclause::CreateExtras {
            duplicates: None,
            ..extras
        });
        Box::pin(create_table_named(
            db,
            vindex,
            selected.table.clone(),
            table,
        ))
        .await?;
        Box::pin(insert_from(db, vindex, insert, Some(selected))).await
    };
    if db.in_txn() {
        let checkpoint = db.transaction_checkpoint()?;
        let result = run.await;
        match &result {
            Ok(_) => db.release_transaction_checkpoint(checkpoint)?,
            Err(_) => db.rollback_transaction_checkpoint(checkpoint)?,
        }
        return result;
    }
    db.begin()?;
    match run.await {
        Ok(result) => db.commit().await.map(|()| result),
        Err(error) => {
            db.rollback();
            Err(error)
        }
    }
}

/// An `INSERT INTO table query`, to fill in.
fn insert_of(table: &ObjectName, query: &SqlQuery) -> Result<Insert> {
    let text = format!("INSERT INTO {table} SELECT 1");
    let parsed = crate::opprec::parse_sql(&crate::MySqlDialect {}, &text)
        .map_err(|error| Error::Parse(error.to_string()))?;
    match parsed.into_iter().next() {
        Some(sqlparser::ast::Statement::Insert(insert)) => Ok(Insert {
            source: Some(Box::new(query.clone())),
            ..insert
        }),
        _ => Err(Error::Parse("expected an INSERT".into())),
    }
}

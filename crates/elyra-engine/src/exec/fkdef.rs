//! What MySQL asks of a foreign key's definition: that the table and columns
//! it references are there, under a unique key, with types that compare, and
//! that no later statement takes any of that away.
//!
//! A key that breaks it cannot be enforced: over a column that is not there,
//! or not unique, every write to the child failed, and after `DROP INDEX` of
//! the parent's key so did every write that had worked before.
//!
//! The rules hold for what a statement changes. A key defined before they
//! were checked, `BIGINT` to `INT` say, stays as it is, and its tables can be
//! altered in every way that does not concern it.

use super::*;
use catalog::{ColumnDeclaration, ColumnDeclarations};

/// A table's definition with its columns' declared types.
pub(super) struct Defined {
    pub def: TableDef,
    declared: Option<ColumnDeclarations>,
}

impl Defined {
    pub async fn load(db: &Session, table: &str) -> Result<Defined> {
        let def = catalog::load(db, table).await?;
        let declared = catalog::load_declarations(db, table).await?;
        Ok(Defined { def, declared })
    }

    pub fn new(def: TableDef, declared: Option<ColumnDeclarations>) -> Defined {
        Defined { def, declared }
    }

    fn position(&self, column: &str) -> Option<usize> {
        self.def
            .schema
            .columns
            .iter()
            .position(|c| predicate::identifier_eq(&c.name, column))
    }

    fn declaration(&self, at: usize) -> Option<&ColumnDeclaration> {
        self.declared.as_ref()?.columns.get(at)
    }

    /// `None` for a column of a table from before types were recorded.
    fn storage(&self, at: usize) -> Option<Storage> {
        let column = self.def.schema.columns.get(at)?;
        Storage::of(self.declaration(at)?, column.collation)
    }

    /// The columns of the primary key and of each unique key.
    fn has_unique_key(&self, columns: &[usize]) -> bool {
        self.def.pk_cols == columns
            || self
                .def
                .indexes
                .iter()
                .any(|index| index.unique && !index.vector && index.cols == columns)
    }

    fn has_key_for(&self, columns: &[usize]) -> bool {
        self.def.pk_cols.starts_with(columns)
            || self
                .def
                .indexes
                .iter()
                .any(|index| fk_index_serves(index, columns))
    }
}

/// How InnoDB stores a column, which is what it compares two types by: a
/// `YEAR` is a `TINYINT UNSIGNED` and a `DECIMAL` bytes, as a `DATETIME` is.
#[derive(Debug, PartialEq)]
enum Storage {
    Integer { bytes: usize, unsigned: bool },
    Float,
    Double,
    Bytes,
    Text(elyra_core::Collation),
}

impl Storage {
    fn of(declared: &ColumnDeclaration, collation: elyra_core::Collation) -> Option<Storage> {
        let integer = |bytes| {
            Some(Storage::Integer {
                bytes,
                unsigned: declared.column_type.contains("unsigned"),
            })
        };
        let members = || -> usize { declared.members().map_or(0, |members| members.names.len()) };
        let unsigned = |bytes| {
            Some(Storage::Integer {
                bytes,
                unsigned: true,
            })
        };
        match declared.data_type.as_str() {
            "tinyint" => integer(1),
            "smallint" => integer(2),
            "mediumint" => integer(3),
            "int" => integer(4),
            "bigint" => integer(8),
            "year" => unsigned(1),
            "enum" => unsigned(if members() < 256 { 1 } else { 2 }),
            "set" => unsigned(match members().div_ceil(8) {
                bytes @ 0..=4 => bytes.max(1),
                _ => 8,
            }),
            "date" => Some(Storage::Integer {
                bytes: 3,
                unsigned: false,
            }),
            "float" => Some(Storage::Float),
            "double" => Some(Storage::Double),
            "decimal" | "bit" | "time" | "datetime" | "timestamp" | "binary" | "varbinary" => {
                Some(Storage::Bytes)
            }
            "char" | "varchar" => Some(Storage::Text(collation)),
            _ => None,
        }
    }
}

/// Whether a column of type `old` can become `new` while a foreign key uses
/// it: MySQL allows what leaves the stored rows alone.
fn rows_stay(old: &ColumnDeclaration, new: &ColumnDeclaration) -> bool {
    if old.data_type != new.data_type {
        return false;
    }
    match old.data_type.as_str() {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => true,
        "varchar" | "varbinary" => {
            let (Some(from), Some(to)) =
                (old.character_maximum_length, new.character_maximum_length)
            else {
                return old == new;
            };
            // One byte holds the length up to 255 bytes, two above that.
            let width = if old.data_type == "varchar" { 4 } else { 1 };
            to >= from && (from * width > 255) == (to * width > 255)
        }
        "enum" | "set" => match (old.members(), new.members()) {
            (Some(from), Some(to)) => {
                to.names.starts_with(&from.names)
                    && Storage::of(old, Default::default()) == Storage::of(new, Default::default())
            }
            _ => old == new,
        },
        _ => old == new,
    }
}

fn incompatible(key: &ForeignKey, column: &str, referenced: &str) -> Error {
    Error::Raised(
        3780,
        format!(
            "Referencing column '{column}' and referenced column '{referenced}' in foreign key \
             constraint '{}' are incompatible.",
            key.name
        ),
    )
}

fn index_needed(index: &str) -> Error {
    Error::Raised(
        1553,
        format!("Cannot drop index '{index}': needed in a foreign key constraint"),
    )
}

pub(super) fn unknown_key_column(name: &str) -> Error {
    Error::Raised(1072, format!("Key column '{name}' doesn't exist in table"))
}

/// A key names as many columns there as here.
pub(super) fn check_lengths(
    name: Option<&Ident>,
    columns: &[Ident],
    there: &[Ident],
) -> Result<()> {
    if columns.len() == there.len() {
        return Ok(());
    }
    Err(Error::Raised(
        1239,
        format!(
            "Incorrect foreign key definition for '{}': Key reference and table reference don't \
             match",
            name.map_or("foreign key without name", |name| &name.value)
        ),
    ))
}

/// [`unlike_columns`] after an ALTER: with `foreign_key_checks` off, MySQL
/// takes a change of the collation alone, so that both sides can be changed
/// one after the other.
fn made_unlike<'a>(
    db: &Session,
    child: &'a Defined,
    key: &'a ForeignKey,
    parent: &'a Defined,
) -> Option<(&'a str, &'a str)> {
    let texts = key
        .columns
        .iter()
        .zip(&key.ref_columns)
        .all(|(&at, referenced)| {
            let there = parent
                .position(referenced)
                .and_then(|at| parent.storage(at));
            match (child.storage(at), there) {
                (Some(Storage::Text(_)), Some(Storage::Text(_))) => true,
                (here, there) => here == there,
            }
        });
    if texts && !db.foreign_key_checks() {
        return None;
    }
    unlike_columns(child, key, parent)
}

/// The first pair of `key`'s columns whose types do not compare.
fn unlike_columns<'a>(
    child: &'a Defined,
    key: &'a ForeignKey,
    parent: &'a Defined,
) -> Option<(&'a str, &'a str)> {
    key.columns
        .iter()
        .zip(&key.ref_columns)
        .find_map(|(&at, referenced)| {
            let there = parent.position(referenced)?;
            let (a, b) = (child.storage(at)?, parent.storage(there)?);
            let column = &child.def.schema.columns[at].name;
            (a != b).then_some((column.as_str(), referenced.as_str()))
        })
}

/// Whether `column` of `table` is computed as it is read, as far as known.
fn is_virtual(table: &Defined, at: usize) -> bool {
    let def = &table.def;
    def.has_col_meta()
        && def.meta(at).generated.is_some()
        && def
            .extras
            .column(&def.schema.columns[at].name)
            .and_then(|extra| extra.stored)
            == Some(false)
}

/// `key` of `child` as a new key to `parent`, which is there.
fn check_new(child: &Defined, key: &ForeignKey, parent: &Defined) -> Result<()> {
    let name = &key.name;
    let parent_name = client_table_name(&parent.def);
    let uses_virtual = |column: &str| {
        Error::Raised(
            3733,
            format!("Foreign key '{name}' uses virtual column '{column}' which is not supported."),
        )
    };
    let mut referenced = Vec::with_capacity(key.ref_columns.len());
    for column in &key.ref_columns {
        let at = parent.position(column).ok_or_else(|| {
            Error::Raised(
                3734,
                format!(
                    "Failed to add the foreign key constraint. Missing column '{column}' for \
                     constraint '{name}' in the referenced table '{parent_name}'"
                ),
            )
        })?;
        if is_virtual(parent, at) {
            return Err(uses_virtual(column));
        }
        referenced.push(at);
    }
    if let Some((column, there)) = unlike_columns(child, key, parent) {
        return Err(incompatible(key, column, there));
    }
    if !parent.has_unique_key(&referenced) {
        return Err(Error::Raised(
            6125,
            format!(
                "Failed to add the foreign key constraint. Missing unique key for constraint \
                 '{name}' in the referenced table '{parent_name}'"
            ),
        ));
    }
    Ok(())
}

/// What `key`, new in `child`, asks of the child alone.
fn check_new_in_child(child: &Defined, key: &ForeignKey) -> Result<()> {
    let sets_null = [key.on_delete, key.on_update].contains(&RefAction::SetNull);
    for &at in &key.columns {
        let column = &child.def.schema.columns[at].name;
        if is_virtual(child, at) {
            return Err(Error::Raised(
                3733,
                format!(
                    "Foreign key '{}' uses virtual column '{column}' which is not supported.",
                    key.name
                ),
            ));
        }
        if sets_null && child.def.has_col_meta() && child.def.meta(at).generated.is_some() {
            let clause = match key.on_delete {
                RefAction::SetNull => "ON DELETE SET NULL",
                _ => "ON UPDATE SET NULL",
            };
            return Err(Error::Raised(
                3104,
                format!("Cannot define foreign key with {clause} clause on a generated column."),
            ));
        }
    }
    check_nullable(child, key)
}

/// A key that sets NULL needs columns that take it.
fn check_nullable(child: &Defined, key: &ForeignKey) -> Result<()> {
    if ![key.on_delete, key.on_update].contains(&RefAction::SetNull) {
        return Ok(());
    }
    match key
        .columns
        .iter()
        .map(|&at| &child.def.schema.columns[at])
        .find(|column| !column.nullable)
    {
        Some(column) => Err(Error::Raised(
            1830,
            format!(
                "Column '{}' cannot be NOT NULL: needed in a foreign key constraint '{}' SET NULL",
                column.name, key.name
            ),
        )),
        None => Ok(()),
    }
}

/// The key of `before` over `columns`, gone from `after`: the one a statement
/// may not drop.
fn dropped_key<'a>(before: &'a TableDef, after: &TableDef, columns: &[usize]) -> &'a str {
    before
        .indexes
        .iter()
        .find(|index| {
            fk_index_serves(index, columns)
                && !after
                    .indexes
                    .iter()
                    .any(|left| left.name.eq_ignore_ascii_case(&index.name))
        })
        .map_or("PRIMARY", |index| &index.name)
}

/// A new table: its own keys, and those other tables have to its name from
/// before it was there.
pub(super) async fn check_created(db: &Session, table: &Defined) -> Result<()> {
    for key in &table.def.foreign_keys {
        check_new_in_child(table, key)?;
        check_reference(db, table, key).await?;
    }
    check_as_parent(db, table).await
}

/// `table`, new under its name, against the keys other tables have to it.
pub(super) async fn check_as_parent(db: &Session, table: &Defined) -> Result<()> {
    for child in referencing_children(db, &table.def.name).await? {
        if child.name.eq_ignore_ascii_case(&table.def.name) {
            continue;
        }
        let child = Defined::load(db, &child.name).await?;
        for key in keys_to(&child.def, &table.def.name) {
            check_new(&child, key, table)?;
        }
    }
    Ok(())
}

fn keys_to<'a>(child: &'a TableDef, parent: &'a str) -> impl Iterator<Item = &'a ForeignKey> {
    child
        .foreign_keys
        .iter()
        .filter(move |key| key.ref_table.eq_ignore_ascii_case(parent))
}

/// `key` of `child` against the table it references. One that is not there is
/// 1824, unless foreign keys are not checked: a dump creates its tables in any
/// order.
async fn check_reference(db: &Session, child: &Defined, key: &ForeignKey) -> Result<()> {
    if key.ref_table.eq_ignore_ascii_case(&child.def.name) {
        return check_new(child, key, child);
    }
    if catalog::exists(db, &key.ref_table).await? {
        return check_new(child, key, &Defined::load(db, &key.ref_table).await?);
    }
    match db.foreign_key_checks() {
        true => Err(Error::Raised(
            1824,
            format!("Failed to open the referenced table '{}'", key.ref_table),
        )),
        false => Ok(()),
    }
}

/// What an `ALTER TABLE` or `DROP INDEX` made of `before`: its new keys are
/// checked as a new table's, and for those it had, that nothing they need is
/// gone. `was` gives the name a column of `after` had.
pub(super) async fn check_altered(
    db: &Session,
    before: &Defined,
    after: &Defined,
    was: impl Fn(&str) -> String,
) -> Result<()> {
    let table = &after.def.name;
    for key in &after.def.foreign_keys {
        let old = before
            .def
            .foreign_keys
            .iter()
            .find(|old| old.name == key.name);
        let Some(old) = old else {
            check_new_in_child(after, key)?;
            check_reference(db, after, key).await?;
            continue;
        };
        if before.has_key_for(&old.columns) && !after.has_key_for(&key.columns) {
            let index = dropped_key(&before.def, &after.def, &old.columns);
            return Err(index_needed(index));
        }
        if check_nullable(before, old).is_ok() {
            check_nullable(after, key)?;
        }
        // A key to the table itself is looked at from the other side below.
        if !key.ref_table.eq_ignore_ascii_case(table) && catalog::exists(db, &key.ref_table).await?
        {
            let parent = Defined::load(db, &key.ref_table).await?;
            if unlike_columns(before, old, &parent).is_none() {
                if let Some((column, there)) = made_unlike(db, after, key, &parent) {
                    return Err(incompatible(key, column, there));
                }
            }
        }
    }
    for child in referencing_children(db, table).await? {
        let own = child.name.eq_ignore_ascii_case(table);
        let child = match own {
            true => Defined::new(after.def.clone(), after.declared.clone()),
            false => Defined::load(db, &child.name).await?,
        };
        for key in keys_to(&child.def, table) {
            let old = ForeignKey {
                ref_columns: key.ref_columns.iter().map(|column| was(column)).collect(),
                ..key.clone()
            };
            let old_child = match own {
                true => match before.def.foreign_keys.iter().find(|k| k.name == key.name) {
                    Some(_) => before,
                    // New, and checked above.
                    None => continue,
                },
                false => &child,
            };
            if unlike_columns(old_child, &old, before).is_none() {
                if let Some((column, there)) = made_unlike(db, &child, key, after) {
                    return Err(incompatible(key, column, there));
                }
            }
            let (Some(from), Some(to)) = (
                referenced_column_indexes(&before.def, &old.ref_columns),
                referenced_column_indexes(&after.def, &key.ref_columns),
            ) else {
                continue;
            };
            if before.has_unique_key(&from) && !after.has_unique_key(&to) {
                return Err(index_needed(dropped_key(&before.def, &after.def, &from)));
            }
            if db.foreign_key_checks() {
                if let Some(at) = changed_column(before, &from, after, &to) {
                    return Err(Error::Raised(
                        1833,
                        format!(
                            "Cannot change column '{}': used in a foreign key constraint '{}' of \
                             table '{}.{}'",
                            before.def.schema.columns[at].name,
                            key.name,
                            db.database(),
                            client_table_name(&child.def)
                        ),
                    ));
                }
            }
        }
    }
    if !db.foreign_key_checks() {
        return Ok(());
    }
    for key in &after.def.foreign_keys {
        let old = before.def.foreign_keys.iter().find(|k| k.name == key.name);
        if let Some(at) =
            old.and_then(|old| changed_column(before, &old.columns, after, &key.columns))
        {
            return Err(Error::Raised(
                1832,
                format!(
                    "Cannot change column '{}': used in a foreign key constraint '{}'",
                    before.def.schema.columns[at].name, key.name
                ),
            ));
        }
    }
    Ok(())
}

/// The first of `before`'s columns `from`, `to` in `after`, that has another
/// type now.
fn changed_column(
    before: &Defined,
    from: &[usize],
    after: &Defined,
    to: &[usize],
) -> Option<usize> {
    from.iter()
        .zip(to)
        .find(
            |(&from, &to)| match (before.declaration(from), after.declaration(to)) {
                (Some(old), Some(new)) => !rows_stay(old, new),
                _ => false,
            },
        )
        .map(|(&from, _)| from)
}

/// A reason `table`'s primary key, or a column of it, may not go.
pub(super) async fn check_primary_key_drop(db: &Session, def: &TableDef) -> Result<()> {
    let needed = |key: &ForeignKey| {
        referenced_column_indexes(def, &key.ref_columns).is_some_and(|columns| {
            columns == def.pk_cols
                && !def
                    .indexes
                    .iter()
                    .any(|index| index.unique && index.cols == columns)
        })
    };
    for child in referencing_children(db, &def.name).await? {
        if keys_to(&child, &def.name).any(needed) {
            return Err(index_needed("PRIMARY"));
        }
    }
    Ok(())
}

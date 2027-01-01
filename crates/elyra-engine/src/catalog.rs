//! Table catalog: schema definitions persisted in the single DB file.
//!
//! Keyspace layout (all inside the one file):
//! * `catalog::<table>`     → serialized [`TableDef`]
//! * `meta::rowid::<table>` → u64 counter for hidden rowids
//! * `data::<table>::<key>` → serialized row (`Vec<Value>`)

use crate::session::Session;
use elyra_core::{CatalogError, Error, Result, ResultColumnMetadata, Schema};
use serde::{Deserialize, Serialize};

/// A secondary index over one or more columns.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexDef {
    pub name: String,
    /// Schema indices of the indexed columns (in key order).
    pub cols: Vec<usize>,
    pub unique: bool,
    /// A vector (HNSW ANN) index rather than a B-tree secondary index.
    #[serde(default)]
    pub vector: bool,
    /// A full-text (inverted, tokenized) index over a text column.
    #[serde(default)]
    pub fulltext: bool,
    /// Per-column text collation, positional with `cols` (empty ⇒ all `Ci`).
    #[serde(default)]
    pub col_collations: Vec<elyra_core::Collation>,
    /// Whether NULL-keyed rows are maintained as entries under the `indexnull::`
    /// keyspace (single-column B-tree indexes built by 1.4.7+). When set, an
    /// ordered `ORDER BY <col> LIMIT` walk over this index is a complete MySQL
    /// ordering (NULLs first for ASC, last for DESC) with no data scan or
    /// fallback. Older indexes deserialize this as `false` and keep the previous
    /// NULL handling.
    #[serde(default)]
    pub indexes_nulls: bool,
}

impl IndexDef {
    /// The single indexed column, if this is a one-column index.
    pub fn single_col(&self) -> Option<usize> {
        (self.cols.len() == 1).then(|| self.cols[0])
    }
}

/// Per-column defaults, auto-increment, and (stored) generated expressions.
/// Stored as SQL text and evaluated by the engine at write time.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ColMeta {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub auto_increment: bool,
    #[serde(default)]
    pub generated: Option<String>,
}

/// Definition of a table. `pk_cols` are the schema indices of the (possibly
/// composite) primary key, clustered in key order; empty means a hidden rowid.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableDef {
    pub name: String,
    pub schema: Schema,
    pub pk_cols: Vec<usize>,
    #[serde(default)]
    pub indexes: Vec<IndexDef>,
    /// Column metadata, parallel to `schema.columns`. May be shorter/empty for
    /// older catalogs or tables with no special columns.
    #[serde(default)]
    pub col_meta: Vec<ColMeta>,
    /// CHECK constraint expressions (SQL text), evaluated on INSERT/UPDATE.
    #[serde(default)]
    pub checks: Vec<String>,
    /// FOREIGN KEY constraints.
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKey>,
    /// Physical keyspace generation. It lives in a separate catalog key so the
    /// serialized `TableDef` remains backward compatible.
    #[serde(skip)]
    pub storage_generation: u64,
    /// What the statement that made the table said beyond the above; under a
    /// key of its own ([`tblextra_key`]) for the same reason.
    #[serde(skip)]
    pub extras: Box<TableExtras>,
}

/// The parts of a table's definition [`TableDef`] has no field for. Stored as
/// JSON under [`tblextra_key`], so a later field needs no new key, and by
/// name rather than position, so an older version's `ALTER TABLE`, which does
/// not know of it, leaves the rest of it true. A table from before it was
/// kept has none.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct TableExtras {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub columns: std::collections::BTreeMap<String, ColumnExtra>,
    /// The CHECK constraints' names with their expressions as in
    /// [`TableDef::checks`]. One without a name here goes by its number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check_names: Vec<(String, String)>,
    /// The names of the CHECK constraints that are `NOT ENFORCED`. An older
    /// version, which does not read this, enforces them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unenforced: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub indexes: std::collections::BTreeMap<String, IndexExtra>,
}

/// What an index was declared with that changes no answer: ElyraSQL indexes
/// whole values, read in either direction.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct IndexExtra {
    /// Each key part's prefix length, and whether it is `DESC`; empty when no
    /// part has either.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<(Option<u32>, bool)>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invisible: bool,
    /// Made for a foreign key that no index served; it goes when one does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub implied: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ColumnExtra {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    /// `ON UPDATE CURRENT_TIMESTAMP[(n)]`, as SQL text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_update: Option<String>,
    /// A generated column declared STORED or VIRTUAL; `None` where not known.
    /// Its values are stored either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<bool>,
}

impl TableExtras {
    pub fn is_empty(&self) -> bool {
        *self == TableExtras::default()
    }

    pub fn column(&self, name: &str) -> Option<&ColumnExtra> {
        self.columns.get(&name.to_lowercase())
    }

    pub fn index(&self, name: &str) -> Option<&IndexExtra> {
        self.indexes.get(&name.to_lowercase())
    }

    /// Whether the CHECK constraint `name` is enforced.
    pub fn enforces(&self, name: &str) -> bool {
        !self.unenforced.iter().any(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn set_enforced(&mut self, name: &str, enforced: bool) {
        self.unenforced.retain(|n| !n.eq_ignore_ascii_case(name));
        if !enforced {
            self.unenforced.push(name.to_string());
        }
    }

    /// Give the CHECK constraints `new` has a name for that name.
    pub fn rename_checks(&mut self, new: impl Fn(&str) -> Option<String>) {
        let names = self.check_names.iter_mut().map(|(_, name)| name);
        for name in names.chain(&mut self.unenforced) {
            if let Some(new) = new(name) {
                *name = new;
            }
        }
    }

    /// Record `extra` for index `name`, replacing what it had.
    pub fn set_index(&mut self, name: &str, extra: IndexExtra) {
        let name = name.to_lowercase();
        if extra == IndexExtra::default() {
            self.indexes.remove(&name);
        } else {
            self.indexes.insert(name, extra);
        }
    }

    /// Record `extra` for column `name`, replacing what it had.
    pub fn set_column(&mut self, name: &str, extra: ColumnExtra) {
        let name = name.to_lowercase();
        if extra == ColumnExtra::default() {
            self.columns.remove(&name);
        } else {
            self.columns.insert(name, extra);
        }
    }
}

/// Where a table's [`TableExtras`] are; absent when it has none.
pub fn tblextra_key(table: &str) -> Vec<u8> {
    format!("tblextra::{table}").into_bytes()
}

/// A FOREIGN KEY: `columns` in this table reference `ref_columns` of
/// `ref_table`, with the given referential actions.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<usize>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    #[serde(default)]
    pub on_delete: RefAction,
    #[serde(default)]
    pub on_update: RefAction,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
pub enum RefAction {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
}

/// Keys to write with their values, and keys to delete.
pub type Writes = (Vec<(Vec<u8>, Vec<u8>)>, Vec<Vec<u8>>);

impl TableDef {
    /// The writes that store this definition: the catalog entry, and its
    /// extras or their removal.
    pub fn stored(&self) -> Result<Writes> {
        let mut puts = vec![(catalog_key(&self.name), self.encode()?)];
        let mut deletes = Vec::new();
        let key = tblextra_key(&self.name);
        if self.extras.is_empty() {
            deletes.push(key);
        } else {
            let json = serde_json::to_vec(&self.extras)
                .map_err(|e| Error::Storage(format!("definition of '{}': {e}", self.name)))?;
            puts.push((key, json));
        }
        Ok((puts, deletes))
    }

    pub fn storage_name(&self) -> String {
        storage_name(&self.name, self.storage_generation)
    }

    pub fn data_prefix(&self) -> Vec<u8> {
        data_prefix_generation(&self.name, self.storage_generation)
    }

    pub fn data_key(&self, encoded: &[u8]) -> Vec<u8> {
        let mut key = self.data_prefix();
        key.extend_from_slice(encoded);
        key
    }

    pub fn has_pk(&self) -> bool {
        !self.pk_cols.is_empty()
    }

    /// Whether any of `cols` is a JSON column. MySQL refuses a key on one
    /// (3152); an index on JSON that an older ElyraSQL built keys documents
    /// by their text, so `1` and `1.0` miss each other, and the planner must
    /// not answer from it.
    pub fn has_json_col(&self, cols: &[usize]) -> bool {
        cols.iter().any(|&i| {
            self.schema
                .columns
                .get(i)
                .is_some_and(|c| matches!(c.ty, elyra_core::ColumnType::Json))
        })
    }

    /// Collation of column `i` (default `Ci`).
    pub fn collation_of(&self, i: usize) -> elyra_core::Collation {
        self.schema
            .columns
            .get(i)
            .map(|c| c.collation)
            .unwrap_or_default()
    }

    /// Collations of the given columns, in order.
    pub fn collations_of(&self, cols: &[usize]) -> Vec<elyra_core::Collation> {
        cols.iter().map(|&c| self.collation_of(c)).collect()
    }

    /// Collations of the primary-key columns, in key order.
    pub fn pk_collations(&self) -> Vec<elyra_core::Collation> {
        self.collations_of(&self.pk_cols)
    }

    /// Column metadata for column `i` (empty default if unset).
    pub fn meta(&self, i: usize) -> ColMeta {
        self.col_meta.get(i).cloned().unwrap_or_default()
    }

    /// True if any column has a default, auto-increment, or generated value.
    pub fn has_col_meta(&self) -> bool {
        self.col_meta
            .iter()
            .any(|m| m.default.is_some() || m.auto_increment || m.generated.is_some())
    }

    /// Reconstruct wire-only result metadata from persisted table attributes.
    ///
    /// The values themselves are transient because `TableDef` uses positional
    /// bincode encoding; source-key flags are derived each time a definition is
    /// decoded instead of changing the catalog format.
    fn hydrate_result_metadata(&mut self) {
        let metadata = (0..self.schema.columns.len())
            .map(|index| ResultColumnMetadata {
                primary_key: self.pk_cols.contains(&index),
                unique_key: !self.pk_cols.contains(&index)
                    && self
                        .indexes
                        .iter()
                        .any(|index_def| index_def.unique && index_def.cols == [index]),
                auto_increment: self
                    .col_meta
                    .get(index)
                    .is_some_and(|meta| meta.auto_increment),
                // Filled in by `load` from the declared-type sidecar, which is
                // a separate storage key and so not reachable from here.
                character_max_length: None,
                long_text: false,
                fractional_digits: None,
                year: false,
                bit: None,
                bit_item: None,
                zerofill: false,
                hybrid: false,
                declared_int: None,
                number: None,
                members: None,
                interval_text: None,
                coercibility: None,
            })
            .collect::<Vec<_>>();
        for (column, metadata) in self.schema.columns.iter_mut().zip(metadata) {
            column.result_metadata = metadata;
        }
    }
}

pub fn autoinc_key(table: &str) -> Vec<u8> {
    format!("meta::autoinc::{table}").into_bytes()
}

/// Prefix under which all secondary-index entries of a table live.
pub fn index_table_prefix(table: &str) -> Vec<u8> {
    format!("index::{table}::").into_bytes()
}

pub fn index_table_prefix_generation(table: &str, generation: u64) -> Vec<u8> {
    format!("index::{}::", storage_name(table, generation)).into_bytes()
}

/// Prefix under which all NULL-keyed index entries of a table live (see
/// [`IndexDef::indexes_nulls`]).
pub fn indexnull_table_prefix(table: &str) -> Vec<u8> {
    format!("indexnull::{table}::").into_bytes()
}

pub fn indexnull_table_prefix_generation(table: &str, generation: u64) -> Vec<u8> {
    format!("indexnull::{}::", storage_name(table, generation)).into_bytes()
}

pub fn catalog_key(table: &str) -> Vec<u8> {
    format!("catalog::{table}").into_bytes()
}

/// Per-column statistics collected by `ANALYZE TABLE`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColStat {
    pub name: String,
    /// Number of distinct non-null values (capped; see `ndv_capped`).
    pub ndv: u64,
    /// Whether `ndv` hit the counting cap (a lower bound if true).
    #[serde(default)]
    pub ndv_capped: bool,
    pub nulls: u64,
    pub min: Option<String>,
    pub max: Option<String>,
    /// Equi-height histogram boundaries (B+1 sorted values as wire strings; the
    /// B buckets each hold roughly `rows/B` values). Empty if not collected.
    #[serde(default)]
    pub hist: Vec<String>,
}

/// Numeric-aware comparison of two wire-string values (falls back to byte order).
fn cmp_wire(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.cmp(b),
    }
}

impl ColStat {
    /// Estimated fraction (0..=1) of non-null values strictly below `target`,
    /// from the equi-height histogram. `None` if no histogram is available.
    pub fn frac_below(&self, target: &str) -> Option<f64> {
        if self.hist.len() < 2 {
            return None;
        }
        let buckets = (self.hist.len() - 1) as f64;
        let below = self
            .hist
            .iter()
            .take_while(|b| cmp_wire(b, target) == std::cmp::Ordering::Less)
            .count();
        Some(((below as f64) / buckets).clamp(0.0, 1.0))
    }

    /// Estimated selectivity (0..=1) of `<column> op value` on this column.
    pub fn selectivity(&self, op: SelOp, value: &str) -> Option<f64> {
        match op {
            SelOp::Lt | SelOp::Le => self.frac_below(value),
            SelOp::Gt | SelOp::Ge => self.frac_below(value).map(|f| 1.0 - f),
            SelOp::Eq => {
                if self.ndv > 0 {
                    Some(1.0 / self.ndv as f64)
                } else {
                    None
                }
            }
        }
    }
}

/// Comparison kind for selectivity estimation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

/// Persisted table statistics (from `ANALYZE TABLE`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableStats {
    /// Row count at the last ANALYZE.
    pub rows: u64,
    /// Per-column statistics (positional with the table schema).
    #[serde(default)]
    pub columns: Vec<ColStat>,
}

pub fn stats_key(table: &str) -> Vec<u8> {
    format!("stats::{table}").into_bytes()
}

/// Key under which a stored procedure's body is stored.
pub fn proc_key(name: &str) -> Vec<u8> {
    format!("sys::proc::{}", name.to_ascii_lowercase()).into_bytes()
}

/// A stored procedure as it was written, kept beside [`crate::proc::ProcDef`]
/// under its own key: that definition is bincode-encoded, positionally, and has
/// no room for more, and it keeps only the parameters' names and modes. This
/// has what `SHOW CREATE PROCEDURE` gives back -- the parameter types among it
/// -- so a dump of the procedure recreates the same one. A procedure created
/// before this was recorded has none.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcSource {
    /// The name as written; the keys hold it lowercased.
    pub name: String,
    /// Everything after the name in `CREATE PROCEDURE`: the parameter list,
    /// any characteristics, and the body through its `END`.
    pub definition: String,
    /// When it was created, in whole seconds, as microseconds since the epoch.
    pub created: i64,
    /// The sql_mode of the session that created it, which its body runs
    /// under. `None` for one stored before ElyraSQL recorded it; see
    /// [`ProcSource::sql_mode`].
    pub sql_mode: Option<String>,
    /// The account it runs as with `SQL SECURITY DEFINER`, `user@host`.
    /// `None` for one stored before ElyraSQL recorded it, which runs with
    /// the rights of whoever calls it (see `runas`).
    pub definer: Option<String>,
    /// What `ALTER PROCEDURE` or `ALTER FUNCTION` changed of what
    /// `definition` says.
    pub altered: Altered,
    /// When that was, as `created` is; `None` if it never was.
    pub modified: Option<i64>,
}

/// The characteristics `ALTER PROCEDURE` and `ALTER FUNCTION` gave a routine:
/// `None` leaves what its `CREATE` said.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Altered {
    /// The COMMENT, a string literal as written.
    pub comment: Option<String>,
    /// `NO SQL`, `READS SQL DATA`, ...
    pub data_access: Option<String>,
    /// `SQL SECURITY INVOKER`, or `DEFINER`.
    pub invoker: Option<bool>,
}

/// [`ProcSource`] as ElyraSQL 1.13.35 to 1.13.41 stored it.
#[derive(Deserialize)]
struct ProcSourceV2 {
    name: String,
    definition: String,
    created: i64,
    sql_mode: Option<String>,
}

/// [`ProcSource`] as ElyraSQL 1.13.34 and older stored it. bincode encodes a
/// struct's fields one after the other, with nothing to mark a missing one,
/// so a record of this shape fails to decode as the new one -- it ends where
/// the mode would start -- and is read as this instead. An older version
/// reading a new record stops after `created` and never sees the mode.
#[derive(Deserialize)]
struct ProcSourceV1 {
    name: String,
    definition: String,
    created: i64,
}

impl ProcSource {
    /// The mode its body runs under: the one recorded, or for a procedure
    /// from before modes were recorded, the default of that time, which it
    /// has always run under.
    pub fn sql_mode(&self) -> &str {
        self.sql_mode
            .as_deref()
            .unwrap_or(crate::session::LEGACY_ROUTINE_SQL_MODE)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<ProcSource> {
        if let Ok(source) = bincode::deserialize::<ProcSource>(bytes) {
            return Some(source);
        }
        if let Ok(old) = bincode::deserialize::<ProcSourceV2>(bytes) {
            return Some(ProcSource {
                sql_mode: old.sql_mode,
                ..ProcSource::unrecorded(old.name, old.definition, old.created)
            });
        }
        let old: ProcSourceV1 = bincode::deserialize(bytes).ok()?;
        Some(ProcSource::unrecorded(
            old.name,
            old.definition,
            old.created,
        ))
    }

    /// A routine of which no more was recorded.
    pub(crate) fn unrecorded(name: String, definition: String, created: i64) -> ProcSource {
        ProcSource {
            name,
            definition,
            created,
            sql_mode: None,
            definer: None,
            altered: Altered::default(),
            modified: None,
        }
    }
}

/// The key of the stored function `name`: its [`ProcSource`], whose
/// definition is everything after the name in its `CREATE FUNCTION`.
pub fn func_key(name: &str) -> Vec<u8> {
    [FUNCTION_PREFIX, name.to_ascii_lowercase().as_bytes()].concat()
}

/// The prefix of every [`func_key`].
pub const FUNCTION_PREFIX: &[u8] = b"sys::func::";

pub fn procsrc_key(name: &str) -> Vec<u8> {
    format!("sys::procsrc::{}", name.to_ascii_lowercase()).into_bytes()
}

/// The recorded source of procedure `name`, if it has one.
pub async fn load_proc_source(db: &Session, name: &str) -> Result<Option<ProcSource>> {
    match db.get(procsrc_key(name)).await? {
        Some(bytes) => Ok(ProcSource::decode(&bytes)),
        None => Ok(None),
    }
}

/// The DML event a trigger fires on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrigEvent {
    Insert,
    Update,
    Delete,
}

/// A stored trigger definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerDef {
    pub name: String,
    pub table: String,
    /// true = BEFORE, false = AFTER.
    pub before: bool,
    pub event: TrigEvent,
    pub body: String,
    /// The sql_mode of the session that created it, which its body runs
    /// under; `None` for one stored before ElyraSQL recorded it. A record
    /// that ends before it is the older layout, [`TriggerDefV1`].
    pub sql_mode: Option<String>,
    /// The account it runs as, `user@host`; `None` for one stored before
    /// ElyraSQL recorded it, which runs as the server's administrator, as it
    /// always has.
    pub definer: Option<String>,
    /// When it was created, as microseconds since the epoch.
    pub created: Option<i64>,
    /// Its place among the table's triggers of its timing and event, from 1;
    /// 0 for one stored before ElyraSQL recorded it (see [`in_order`]).
    pub order: u32,
}

/// [`TriggerDef`] as ElyraSQL 1.13.35 to 1.13.41 stored it.
#[derive(Deserialize)]
struct TriggerDefV2 {
    name: String,
    table: String,
    before: bool,
    event: TrigEvent,
    body: String,
    sql_mode: Option<String>,
}

/// [`TriggerDef`] as ElyraSQL 1.13.34 and older stored it; see
/// [`ProcSourceV1`] for how the two layouts are told apart.
#[derive(Deserialize)]
struct TriggerDefV1 {
    name: String,
    table: String,
    before: bool,
    event: TrigEvent,
    body: String,
}

impl TriggerDef {
    /// The mode its body runs under: the one recorded, or for a trigger from
    /// before modes were recorded, the default of that time.
    pub fn sql_mode(&self) -> &str {
        self.sql_mode
            .as_deref()
            .unwrap_or(crate::session::LEGACY_ROUTINE_SQL_MODE)
    }

    /// A stored trigger, in either layout.
    pub fn decode(bytes: &[u8]) -> Option<TriggerDef> {
        if let Ok(trigger) = bincode::deserialize::<TriggerDef>(bytes) {
            return Some(trigger);
        }
        let old: TriggerDefV2 = bincode::deserialize(bytes).ok().or_else(|| {
            let old: TriggerDefV1 = bincode::deserialize(bytes).ok()?;
            Some(TriggerDefV2 {
                name: old.name,
                table: old.table,
                before: old.before,
                event: old.event,
                body: old.body,
                sql_mode: None,
            })
        })?;
        Some(TriggerDef {
            name: old.name,
            table: old.table,
            before: old.before,
            event: old.event,
            body: old.body,
            sql_mode: old.sql_mode,
            definer: None,
            created: None,
            order: 0,
        })
    }

    /// Whether it and `other` run for the same timing and event.
    fn runs_with(&self, other: &TriggerDef) -> bool {
        self.before == other.before && self.event == other.event
    }
}

/// A table's `triggers`, read by name, in the order they run in: BEFORE and
/// AFTER, INSERT, UPDATE and DELETE each by [`TriggerDef::order`], those
/// without one first, by name, as they ran before there was one.
pub(crate) fn in_order(mut triggers: Vec<TriggerDef>) -> Vec<TriggerDef> {
    // Stable: equal orders stay in the order of their names.
    triggers.sort_by_key(|t| (t.event as u8, !t.before, t.order));
    triggers
}

/// `t`'s place among `triggers`, those of its table and timing and event
/// numbered from 1: `ACTION_ORDER`.
pub(crate) fn action_order(triggers: &[TriggerDef], t: &TriggerDef) -> usize {
    1 + triggers
        .iter()
        .filter(|other| other.table.eq_ignore_ascii_case(&t.table) && other.runs_with(t))
        .take_while(|other| !other.name.eq_ignore_ascii_case(&t.name))
        .count()
}

/// Put `t` among `triggers`, its table's in order: last, or beside the one
/// `beside` names -- after it, or before it. Returns the ones whose place
/// changes, `t` among them; `None` when there is no such trigger of its
/// timing and event. A trigger of `t`'s own name is replaced, in its place
/// unless `beside` gives another.
pub(crate) fn place(
    triggers: &[TriggerDef],
    t: &TriggerDef,
    beside: Option<(bool, &str)>,
) -> Option<Vec<TriggerDef>> {
    let named = |other: &TriggerDef, name: &str| other.name.eq_ignore_ascii_case(name);
    let mut group: Vec<TriggerDef> = triggers
        .iter()
        .filter(|other| other.runs_with(t))
        .cloned()
        .collect();
    let replaced = group.iter().position(|other| named(other, &t.name));
    if let Some(at) = replaced {
        group.remove(at);
    }
    let at = match beside {
        Some((after, name)) => {
            let at = group.iter().position(|other| named(other, name))?;
            at + usize::from(after)
        }
        None => replaced.unwrap_or(group.len()),
    };
    group.insert(at, t.clone());
    Some(renumbered(group, Some(&t.name)))
}

/// The triggers whose place changes when `t` goes.
pub(crate) fn close_gap(triggers: &[TriggerDef], t: &TriggerDef) -> Vec<TriggerDef> {
    let group = triggers
        .iter()
        .filter(|other| other.runs_with(t) && !other.name.eq_ignore_ascii_case(&t.name))
        .cloned()
        .collect();
    renumbered(group, None)
}

/// `group` numbered from 1: the ones whose number was another, and `always`.
fn renumbered(group: Vec<TriggerDef>, always: Option<&str>) -> Vec<TriggerDef> {
    group
        .into_iter()
        .zip(1..)
        .filter_map(|(mut t, order)| {
            let changes = t.order != order || always == Some(t.name.as_str());
            t.order = order;
            changes.then_some(t)
        })
        .collect()
}

fn trigger_prefix(table: &str) -> Vec<u8> {
    format!("sys::trigger::{}::", table.to_ascii_lowercase()).into_bytes()
}

pub fn trigger_key(table: &str, name: &str) -> Vec<u8> {
    let mut k = trigger_prefix(table);
    k.extend_from_slice(name.to_ascii_lowercase().as_bytes());
    k
}

/// Index key mapping a trigger name to its table, so DROP TRIGGER is an O(1)
/// lookup instead of scanning every trigger.
pub fn trigname_key(name: &str) -> Vec<u8> {
    format!("sys::trigname::{}", name.to_ascii_lowercase()).into_bytes()
}

/// Load all triggers defined on `table`.
pub async fn load_triggers(db: &Session, table: &str) -> Result<Vec<TriggerDef>> {
    let epoch = cache_tag();
    let cache_key = (db.db_id(), table.to_ascii_lowercase());
    if db.schema_cache_ok() {
        if let Some((cached_epoch, triggers)) = trigger_cache().read().unwrap().get(&cache_key) {
            if *cached_epoch == epoch {
                return Ok((**triggers).clone());
            }
        }
    }
    let prefix = trigger_prefix(table);
    let batch = db.scan_batch(prefix, None, 4096).await?;
    let triggers = in_order(
        batch
            .iter()
            .filter_map(|(_, v)| TriggerDef::decode(v))
            .collect(),
    );
    if db.may_cache_schema(epoch.1) {
        trigger_cache()
            .write()
            .unwrap()
            .insert(cache_key, (epoch, std::sync::Arc::new(triggers.clone())));
    }
    Ok(triggers)
}

/// Every trigger stored on `table` with its key, read past the cache: what
/// `DROP TABLE` deletes and `RENAME TABLE` moves.
pub async fn stored_triggers(db: &Session, table: &str) -> Result<Vec<(Vec<u8>, TriggerDef)>> {
    let batch = db.scan_batch(trigger_prefix(table), None, 4096).await?;
    Ok(batch
        .into_iter()
        .filter_map(|(key, value)| Some((key, TriggerDef::decode(&value)?)))
        .collect())
}

/// Whether the name index points trigger `name` at `table`. A trigger created
/// before the index existed has no entry, and one whose name was reused on
/// another table points there; neither entry belongs to `table`.
pub async fn trigger_indexed_on(db: &Session, name: &str, table: &str) -> Result<bool> {
    Ok(db
        .get(trigname_key(name))
        .await?
        .is_some_and(|indexed| String::from_utf8_lossy(&indexed).eq_ignore_ascii_case(table)))
}

#[allow(clippy::type_complexity)]
fn trigger_cache() -> &'static std::sync::RwLock<
    std::collections::HashMap<(u64, String), (CacheTag, std::sync::Arc<Vec<TriggerDef>>)>,
> {
    use std::sync::{OnceLock, RwLock};
    static CACHE: OnceLock<
        RwLock<
            std::collections::HashMap<(u64, String), (CacheTag, std::sync::Arc<Vec<TriggerDef>>)>,
        >,
    > = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(std::collections::HashMap::new()))
}

/// Find a trigger by name (for DROP TRIGGER) via the name->table index — O(1),
/// no full scan. Falls back to a scan only for triggers created before the index
/// existed.
pub async fn find_trigger(db: &Session, name: &str) -> Result<Option<TriggerDef>> {
    if let Some(table) = db.get(trigname_key(name)).await? {
        let table = String::from_utf8_lossy(&table).into_owned();
        if let Some(v) = db.get(trigger_key(&table, name)).await? {
            return Ok(TriggerDef::decode(&v));
        }
    }
    // Legacy fallback: scan (bounded) for triggers without an index entry.
    let want = name.to_ascii_lowercase();
    let batch = db
        .scan_batch(b"sys::trigger::".to_vec(), None, 100_000)
        .await?;
    for (_, v) in &batch {
        if let Some(t) = TriggerDef::decode(v) {
            if t.name.eq_ignore_ascii_case(&want) {
                return Ok(Some(t));
            }
        }
    }
    Ok(None)
}

/// Load a table's statistics, if it has been analyzed.
pub async fn load_stats(db: &Session, table: &str) -> Result<Option<TableStats>> {
    match db.get(stats_key(table)).await? {
        Some(b) => Ok(bincode::deserialize(&b).ok()),
        None => Ok(None),
    }
}

pub fn rowid_key(table: &str) -> Vec<u8> {
    format!("meta::rowid::{table}").into_bytes()
}

/// Key under which a view's SQL definition is stored.
pub fn view_key(name: &str) -> Vec<u8> {
    format!("view::{name}").into_bytes()
}

/// Declared integer widths for a table's columns, keyed separately from
/// `TableDef`.
///
/// Every integer is stored as 64 bits, but MySQL refuses a value too wide for
/// the *declared* type, so the declaration has to survive `CREATE TABLE`. It
/// cannot live on `ColMeta`: `TableDef` is bincode-encoded, bincode is
/// positional rather than self-describing, and a new field would make every
/// existing catalog undecodable. A separate key sidesteps that entirely — a
/// table written before this existed simply has none, and keeps the old
/// behaviour of accepting any 64-bit value.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnWidths {
    /// Parallel to `schema.columns`; `None` where the column is not a
    /// width-constrained integer.
    pub bits: Vec<Option<u8>>,
}

pub fn colwidth_key(table: &str) -> Vec<u8> {
    format!("colwidth::{table}").into_bytes()
}

/// The MySQL declaration of every column in a table, stored separately from
/// [`TableDef`] so adding it does not change bincode's positional catalog
/// encoding. The execution schema intentionally remains compact: it records
/// only the storage type, while this sidecar retains the information schema
/// and `SHOW` need to report the original MySQL family and modifiers.
///
/// Stored as [`ColumnDeclarations::encode`] writes it: the declarations, then
/// one byte of flags per column (see [`ColumnDeclaration::unlimited_text`]).
/// A sidecar from before the flags is the declarations alone; it decodes with
/// every `text` unlimited. A release from before the flags reads the newer
/// layout too, as bincode leaves the trailing flags unread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnDeclarations {
    /// Parallel to `schema.columns`. An older sidecar may be shorter; callers
    /// fall back to the storage type for an absent entry.
    pub columns: Vec<ColumnDeclaration>,
}

/// [`ColumnDeclaration::unlimited_text`] in a column's flags byte.
const UNLIMITED_TEXT: u8 = 1;

impl ColumnDeclarations {
    /// The sidecar's stored bytes: the declarations, then their flags.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let flags: Vec<u8> = self
            .columns
            .iter()
            .map(|column| {
                if column.unlimited_text {
                    UNLIMITED_TEXT
                } else {
                    0
                }
            })
            .collect();
        bincode::serialize(&(&self.columns, flags))
            .map_err(|e| Error::Storage(format!("column declarations: {e}")))
    }

    /// A DOUBLE has 22 digits, as MySQL reports it. It was declared with 53,
    /// its bits.
    fn with_double_digits(mut self) -> Self {
        for column in &mut self.columns {
            if column.data_type == "double" && column.numeric_scale.is_none() {
                column.numeric_precision = Some(22);
            }
        }
        self
    }

    /// The declarations [`encode`](Self::encode) wrote, or a sidecar from
    /// before the flags: there a `text` was also what a spatial column, an
    /// ENUM or SET and some `CREATE TABLE ... SELECT` columns were declared
    /// as, so every `text` in it is unlimited. `None` for bytes that are
    /// neither.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        // The older layout ends where the flags would start, so it never
        // reads as the newer one.
        if let Ok((mut columns, flags)) =
            bincode::deserialize::<(Vec<ColumnDeclaration>, Vec<u8>)>(bytes)
        {
            for (i, column) in columns.iter_mut().enumerate() {
                column.unlimited_text = match flags.get(i) {
                    Some(flags) => flags & UNLIMITED_TEXT != 0,
                    None => column.data_type == "text",
                };
            }
            return Some(Self { columns }.with_double_digits());
        }
        let mut columns: Vec<ColumnDeclaration> = bincode::deserialize(bytes).ok()?;
        for column in &mut columns {
            column.unlimited_text = column.data_type == "text";
        }
        Some(Self { columns }.with_double_digits())
    }
}

/// The pieces of a declared MySQL type exposed by `SHOW COLUMNS` and
/// `information_schema.COLUMNS`.
///
/// Two declarations are equal when they describe the same type: the
/// [`unlimited_text`](Self::unlimited_text) flag is left out.
#[derive(Debug, Clone, Serialize, Deserialize, Eq)]
pub struct ColumnDeclaration {
    /// Canonical lowercase base type, such as `varchar` or `decimal`.
    pub data_type: String,
    /// Canonical lowercase complete type, such as `varchar(255)` or
    /// `decimal(16,2)`.
    pub column_type: String,
    /// Character count limit for character columns, when the type has one.
    pub character_maximum_length: Option<u64>,
    /// Decimal-digit precision for numeric columns, when defined.
    pub numeric_precision: Option<u64>,
    /// Decimal scale for exact numeric columns, when defined.
    pub numeric_scale: Option<u64>,
    /// A `text` that is not known to be a TEXT, so it holds a value of any
    /// length instead of 65,535 bytes: one from a sidecar written before
    /// spatial columns, ENUM/SET and `CREATE TABLE ... SELECT` columns had
    /// declarations of their own, or one typed only by its storage. Its
    /// rows may be a geometry's WKT longer than a TEXT holds. Not part of
    /// the declaration's own encoding ([`ColumnDeclarations`] stores it).
    #[serde(skip)]
    pub unlimited_text: bool,
}

impl PartialEq for ColumnDeclaration {
    fn eq(&self, other: &Self) -> bool {
        self.data_type == other.data_type
            && self.column_type == other.column_type
            && self.character_maximum_length == other.character_maximum_length
            && self.numeric_precision == other.numeric_precision
            && self.numeric_scale == other.numeric_scale
    }
}

impl ColumnDeclaration {
    /// Give `column`, a column of this type, what its results are sent with.
    pub(crate) fn describe(&self, column: &mut elyra_core::ColumnDef, time_marked: bool) {
        let metadata = &mut column.result_metadata;
        metadata.character_max_length = self
            .character_maximum_length
            .and_then(|length| u32::try_from(length).ok());
        metadata.long_text = self.data_type.ends_with("text") || self.data_type.ends_with("blob");
        metadata.fractional_digits = self.fractional_digits(time_marked);
        metadata.year = self.data_type == "year";
        metadata.zerofill = metadata.year;
        metadata.bit = match self.data_type.as_str() {
            "bit" => self.numeric_precision.and_then(|n| u8::try_from(n).ok()),
            _ => None,
        };
        metadata.declared_int = self.declared_int(&column.ty);
        metadata.number = crate::numtype::declared_number(self);
        metadata.members = self.members();
    }

    /// The narrower-than-BIGINT integer type of a column stored as an
    /// integer, and its display width as MySQL reports it: the `1` of
    /// `tinyint(1)`, else 4 for a `tinyint`, 6 for a `smallint`, 9 for a
    /// `mediumint` and 11 for an `int`, one less unsigned. `None` for a
    /// BIGINT, any other column, and a BOOL, which has its own type.
    /// An ENUM's or SET's members, read back from `enum('a','b')`.
    pub fn members(&self) -> Option<elyra_core::Members> {
        let set = match self.data_type.as_str() {
            "enum" => false,
            "set" => true,
            _ => return None,
        };
        let inner = self.column_type.split_once('(')?.1.strip_suffix(')')?;
        let mut names = Vec::new();
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\'' {
                continue;
            }
            let mut name = String::new();
            loop {
                match chars.next()? {
                    '\'' if chars.peek() == Some(&'\'') => {
                        chars.next();
                        name.push('\'');
                    }
                    '\'' => break,
                    c => name.push(c),
                }
            }
            names.push(name);
        }
        Some(elyra_core::Members::intern(set, names))
    }

    pub fn declared_int(&self, ty: &elyra_core::ColumnType) -> Option<elyra_core::DeclaredInt> {
        use elyra_core::IntKind;
        if !matches!(
            ty,
            elyra_core::ColumnType::Int | elyra_core::ColumnType::UInt
        ) {
            return None;
        }
        let (kind, signed_width) = match self.data_type.as_str() {
            "tinyint" => (IntKind::Tiny, 4),
            "smallint" => (IntKind::Short, 6),
            "mediumint" => (IntKind::Medium, 9),
            "int" => (IntKind::Long, 11),
            _ => return None,
        };
        let unsigned = self.column_type.contains("unsigned");
        let declared = self
            .column_type
            .strip_prefix(self.data_type.as_str())
            .and_then(|rest| rest.strip_prefix('('))
            .and_then(|rest| rest.split_once(')'))
            .and_then(|(width, _)| width.parse().ok());
        Some(elyra_core::DeclaredInt {
            kind,
            width: declared.unwrap_or(signed_width - u8::from(unsigned)),
        })
    }

    /// The fractional-second digits of a DATETIME, TIMESTAMP or TIME column:
    /// `n` of `datetime(n)`, 0 without one. `None` for any other type.
    /// `time_marked`: the table has [`coldecl_time_key`].
    pub fn fractional_digits(&self, time_marked: bool) -> Option<u8> {
        if !matches!(self.data_type.as_str(), "datetime" | "timestamp" | "time") {
            return None;
        }
        // Before 1.13.15 a `TIME(n)` was declared plain `time`, so in a table
        // from then a plain `time` may be one with digits: leave it unknown
        // rather than round a stored fraction away. `datetime` and
        // `timestamp` always kept theirs.
        if !time_marked && self.data_type == "time" && !self.column_type.contains('(') {
            return None;
        }
        Some(
            self.column_type
                .split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .and_then(|(digits, _)| digits.trim().parse::<u8>().ok())
                .map_or(0, |n| n.min(6)),
        )
    }
}

/// Marks a table whose declarations were written since 1.13.15, where a plain
/// `time` is a `TIME(0)`. Before, a `TIME(n)` was declared plain `time` too,
/// so without the mark a plain `time` has unknown fractional digits.
pub fn coldecl_time_key(table: &str) -> Vec<u8> {
    format!("coldecltime::{table}").into_bytes()
}

pub fn coldecl_key(table: &str) -> Vec<u8> {
    format!("coldecl::{table}").into_bytes()
}

/// A table's `COMMENT`, as UTF-8; absent when it has none.
pub fn tblcomment_key(table: &str) -> Vec<u8> {
    format!("tblcomment::{table}").into_bytes()
}

/// A table's collation (see [`tblcollation_value`]); absent for the default,
/// `utf8mb4_0900_ai_ci`.
pub fn tblcollation_key(table: &str) -> Vec<u8> {
    format!("tblcollation::{table}").into_bytes()
}

/// What [`tblcollation_key`] holds for `collation`, none for the default.
pub fn tblcollation_value(collation: elyra_core::Collation) -> Option<&'static [u8]> {
    match collation {
        elyra_core::Collation::Ci => None,
        elyra_core::Collation::Bin => Some(b"bin"),
        elyra_core::Collation::AsCi => Some(b"as_ci"),
        elyra_core::Collation::UnicodeCi => Some(b"unicode_ci"),
    }
}

/// `table`'s own collation, which its text columns take unless they name one.
pub async fn load_table_collation(db: &Session, table: &str) -> Result<elyra_core::Collation> {
    Ok(match db.get(tblcollation_key(table)).await? {
        Some(bytes) if bytes == b"bin" => elyra_core::Collation::Bin,
        Some(bytes) if bytes == b"as_ci" => elyra_core::Collation::AsCi,
        Some(bytes) if bytes == b"unicode_ci" => elyra_core::Collation::UnicodeCi,
        _ => elyra_core::Collation::Ci,
    })
}

/// `table`'s comment, or `""` when it has none, as MySQL shows it.
pub async fn load_table_comment(db: &Session, table: &str) -> Result<String> {
    Ok(db
        .get(tblcomment_key(table))
        .await?
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default())
}

/// The declared types of `table`, or `None` when the table predates this
/// metadata. Missing metadata is deliberately not an error: old catalog files
/// stay readable and retain their pre-existing storage semantics.
pub async fn load_declarations(db: &Session, table: &str) -> Result<Option<ColumnDeclarations>> {
    match crate::schemacache::get(db, coldecl_key(table)).await? {
        Some(bytes) => Ok(ColumnDeclarations::decode(&bytes)),
        None => Ok(None),
    }
}

/// The declared integer widths of `table`, or `None` when the table predates
/// this metadata (in which case width is not enforced for it).
pub async fn load_widths(db: &Session, table: &str) -> Result<Option<ColumnWidths>> {
    match crate::schemacache::get(db, colwidth_key(table)).await? {
        Some(bytes) => Ok(bincode::deserialize(&bytes).ok()),
        None => Ok(None),
    }
}

/// Storage key for a materialized view's defining query (the data itself lives
/// in a normal table of the same name).
pub fn matview_key(name: &str) -> Vec<u8> {
    format!("matview::{name}").into_bytes()
}

/// Storage key for the sql_mode a materialized view's query runs under on
/// every refresh: the one of the session that created it. A view stored
/// before it was recorded has none, and refreshes under the default of that
/// time ([`crate::session::LEGACY_ROUTINE_SQL_MODE`]). Not under `matview::`,
/// whose keys are the views.
pub fn matview_mode_key(name: &str) -> Vec<u8> {
    format!("matviewmode::{name}").into_bytes()
}

/// The sql_mode materialized view `name` refreshes under.
pub async fn matview_sql_mode(db: &Session, name: &str) -> Result<String> {
    Ok(match db.get(matview_mode_key(name)).await? {
        Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        None => crate::session::LEGACY_ROUTINE_SQL_MODE.to_string(),
    })
}

/// Storage key for a materialized view's base-table dependencies + the write
/// counters they had at the last refresh (used for auto-refresh on staleness).
pub fn matdep_key(name: &str) -> Vec<u8> {
    format!("matdep::{name}").into_bytes()
}

/// One partition of a partitioned table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionDef {
    pub name: String,
    /// RANGE upper bound (exclusive); `None` = `MAXVALUE`.
    pub less_than: Option<i64>,
    /// LIST membership values.
    #[serde(default)]
    pub list_values: Vec<i64>,
}

/// A table's partitioning scheme (over the primary-key column).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionSpec {
    /// `RANGE`, `LIST`, or `HASH` (upper-cased).
    pub method: String,
    pub column: String,
    pub parts: Vec<PartitionDef>,
    /// HASH partition count (0 for RANGE/LIST).
    #[serde(default)]
    pub hash_count: u32,
    /// The partitioning as it was written. `None` for a table made before
    /// 1.13.42, which kept only whole numbers over a column. Last, so an older
    /// version reads the record without it.
    pub source: Option<PartitionSource>,
}

impl PartitionSpec {
    pub fn encode(&self) -> Result<Vec<u8>> {
        bincode::serialize(self).map_err(|e| Error::Storage(e.to_string()))
    }
}

/// What `PARTITION BY` says (see `crate::partdef`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionSource {
    /// What is between its parentheses.
    pub expr: String,
    /// `RANGE COLUMNS` or `LIST COLUMNS`.
    pub columns: bool,
    /// Each RANGE or LIST partition's values, as SQL: `MAXVALUE` and `NULL`
    /// too.
    pub bounds: Vec<Vec<String>>,
}

/// [`PartitionSpec`] as versions before 1.13.42 stored it.
#[derive(Deserialize)]
struct PartitionSpecV1 {
    method: String,
    column: String,
    parts: Vec<PartitionDef>,
    hash_count: u32,
}

pub fn partmeta_key(table: &str) -> Vec<u8> {
    format!("partmeta::{table}").into_bytes()
}

/// Load a table's partitioning scheme, if partitioned.
pub async fn load_partspec(db: &Session, table: &str) -> Result<Option<PartitionSpec>> {
    // Every statement that writes to a table asks this.
    match crate::schemacache::get(db, partmeta_key(table)).await? {
        Some(b) => {
            if let Ok(spec) = bincode::deserialize(&b) {
                return Ok(Some(spec));
            }
            let old: PartitionSpecV1 =
                bincode::deserialize(&b).map_err(|e| Error::Storage(e.to_string()))?;
            Ok(Some(PartitionSpec {
                method: old.method,
                column: old.column,
                parts: old.parts,
                hash_count: old.hash_count,
                source: None,
            }))
        }
        None => Ok(None),
    }
}

/// Load a view's stored SELECT text, if it exists.
pub async fn load_view(db: &Session, name: &str) -> Result<Option<String>> {
    // Every table reference asks this, usually to learn "not a view".
    match crate::schemacache::get(db, view_key(name)).await? {
        Some(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        None => Ok(None),
    }
}

/// Monotonic write counter per table; bumped on every mutation. Used to
/// invalidate cached in-memory indexes (e.g. the vector HNSW).
pub fn wcount_key(table: &str) -> Vec<u8> {
    format!("meta::wcount::{table}").into_bytes()
}

pub fn generation_key(table: &str) -> Vec<u8> {
    format!("meta::generation::{table}").into_bytes()
}

pub fn storage_name(table: &str, generation: u64) -> String {
    if generation == 0 {
        table.to_string()
    } else {
        // A leading NUL cannot occur in a SQL identifier, making generated
        // physical names disjoint from every legacy generation-0 table name.
        format!("\0generation_{generation:016x}::{table}")
    }
}

pub fn data_prefix_generation(table: &str, generation: u64) -> Vec<u8> {
    format!("data::{}::", storage_name(table, generation)).into_bytes()
}

/// Prefix under which all rows of a table live.
pub fn data_prefix(table: &str) -> Vec<u8> {
    format!("data::{table}::").into_bytes()
}

/// Full data key = prefix ++ encoded clustered key.
pub fn data_key(table: &str, encoded: &[u8]) -> Vec<u8> {
    let mut k = data_prefix(table);
    k.extend_from_slice(encoded);
    k
}

impl TableDef {
    pub fn encode(&self) -> Result<Vec<u8>> {
        bincode::serialize(self).map_err(|e| Error::Catalog(CatalogError::Missing, e.to_string()))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut definition: Self = bincode::deserialize(bytes)
            .map_err(|e| Error::Catalog(CatalogError::Missing, e.to_string()))?;
        definition.hydrate_result_metadata();
        Ok(definition)
    }
}

/// Load a table definition, or error if it does not exist.
/// Bumped whenever any `catalog::` key is written, invalidating every cached
/// `TableDef` (they carry the epoch they were read at).
static CATALOG_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Invalidate all cached table definitions (called on any catalog write).
pub fn bump_epoch() {
    CATALOG_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// What a cached schema read is tagged with: the engine's catalog epoch and
/// the storage layer's schema generation, both loaded before the read. The
/// epoch is bumped by this engine's own writes -- eagerly, so a transaction's
/// uncommitted DDL is seen. The generation is bumped after the commit of a
/// schema write by *any* path, including the ones below the session: a
/// replica applying its primary's stream, a cluster follower. With the epoch
/// alone, a replica kept serving a table's old definition after the primary's
/// `ALTER TABLE` until it restarted.
pub type CacheTag = (u64, u64);

pub fn cache_tag() -> CacheTag {
    (
        CATALOG_EPOCH.load(std::sync::atomic::Ordering::Acquire),
        elyra_storage::schema_generation(),
    )
}

// --- Rarely-used-feature existence checks ----------------------------------
//
// Materialized-view auto-refresh and per-column masking otherwise cost a
// storage read on *every* SELECT. Whether any such key exists is cached per
// database, tagged with the storage schema generation, so the common path (no
// matviews, no column grants) skips those reads until a schema write lands.
//
// These were process-wide flags, set once by a startup scan and turned on only
// by writes that went through a session. A replica applies its primary's
// writes below the session, so a column grant created on the primary after the
// replica had looked was never enforced there: the restricted user could read
// every column. They were also shared by every database in the process.

const FEATURE_MATVIEWS: u8 = 0;
const FEATURE_COLGRANTS: u8 = 1;
const FEATURE_TRIGGERS: u8 = 2;

#[allow(clippy::type_complexity)]
fn feature_cache() -> &'static std::sync::RwLock<std::collections::HashMap<(u64, u8), (u64, bool)>>
{
    use std::sync::{OnceLock, RwLock};
    static C: OnceLock<RwLock<std::collections::HashMap<(u64, u8), (u64, bool)>>> = OnceLock::new();
    C.get_or_init(|| RwLock::new(std::collections::HashMap::new()))
}

/// Whether any key under `prefix` exists: committed, or written by this
/// session's open transaction. A failed scan answers `true`, so the guarded
/// check runs rather than being skipped.
async fn feature_exists(sess: &Session, feature: u8, prefix: &[u8]) -> bool {
    if sess.txn_touches_prefix(prefix) {
        return true;
    }
    let generation = elyra_storage::schema_generation();
    let key = (sess.db_id(), feature);
    if let Some((g, exists)) = feature_cache().read().unwrap().get(&key) {
        if *g == generation {
            return *exists;
        }
    }
    // Committed state only: a transaction's own writes were checked above, and
    // an answer that saw them must not be cached for other sessions.
    let exists = sess
        .raw_db()
        .scan_batch(prefix.to_vec(), None, 1)
        .await
        .map(|batch| !batch.is_empty())
        .unwrap_or(true);
    feature_cache()
        .write()
        .unwrap()
        .insert(key, (generation, exists));
    exists
}

/// Whether any materialized view exists.
pub async fn matviews_exist(sess: &Session) -> bool {
    feature_exists(sess, FEATURE_MATVIEWS, b"matview::").await
}

/// Whether any trigger exists.
pub async fn triggers_exist(sess: &Session) -> bool {
    feature_exists(sess, FEATURE_TRIGGERS, b"sys::trigger::").await
}

/// Whether any per-column grant exists.
pub async fn colgrants_exist(sess: &Session) -> bool {
    feature_exists(sess, FEATURE_COLGRANTS, b"sys::colgrant::").await
}

#[allow(clippy::type_complexity)]
fn catalog_cache() -> &'static std::sync::RwLock<
    std::collections::HashMap<(u64, String), (CacheTag, std::sync::Arc<TableDef>)>,
> {
    use std::sync::{OnceLock, RwLock};
    static C: OnceLock<
        RwLock<std::collections::HashMap<(u64, String), (CacheTag, std::sync::Arc<TableDef>)>>,
    > = OnceLock::new();
    C.get_or_init(|| RwLock::new(std::collections::HashMap::new()))
}

/// Load a table definition. In autocommit this is served from an in-memory
/// cache keyed by table name and validated against the catalog epoch, so the
/// common query path avoids a storage read + decode entirely. Inside a
/// transaction the definition is always read fresh (through the write overlay),
/// so uncommitted DDL is visible.
pub async fn load(db: &Session, table: &str) -> Result<TableDef> {
    let epoch = cache_tag();
    // Key the process-global cache by (database id, table name) so multiple Dbs
    // in one process never serve each other's schema for a same-named table.
    let ckey = (db.db_id(), table.to_string());
    if db.schema_cache_ok() {
        if let Some((e, def)) = catalog_cache().read().unwrap().get(&ckey) {
            if *e == epoch {
                return Ok((**def).clone());
            }
        }
    }
    let mut values = db
        .multi_get(vec![
            catalog_key(table),
            generation_key(table),
            tblextra_key(table),
        ])
        .await?
        .into_iter();
    let mut def = match values.next().flatten() {
        Some(bytes) => TableDef::decode(&bytes)?,
        None => {
            return Err(Error::Catalog(
                CatalogError::Missing,
                format!("no such table: {table}"),
            ))
        }
    };
    def.storage_generation = values
        .next()
        .flatten()
        .and_then(|bytes| bytes.as_slice().try_into().ok())
        .map(u64::from_le_bytes)
        .unwrap_or(0);
    if let Some(bytes) = values.next().flatten() {
        def.extras = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Storage(format!("definition of table '{table}': {e}")))?;
    }
    // Declared widths live in their own key, so they are merged in here rather
    // than in `TableDef::decode`. The result is cached with the definition, so
    // this costs one extra read per cache miss, not per query.
    if let Some(declarations) = load_declarations(db, table).await? {
        let time_marked = crate::schemacache::get(db, coldecl_time_key(table))
            .await?
            .is_some();
        for (column, declaration) in def
            .schema
            .columns
            .iter_mut()
            .zip(declarations.columns.iter())
        {
            declaration.describe(column, time_marked);
        }
    }
    if db.may_cache_schema(epoch.1) {
        catalog_cache()
            .write()
            .unwrap()
            .insert(ckey, (epoch, std::sync::Arc::new(def.clone())));
    }
    Ok(def)
}

/// The tables with a foreign key to `parent`, in order. Only a definition that
/// holds the name is decoded: a database has many tables, and every change of
/// one asks this.
pub async fn tables_referencing(db: &Session, parent: &str) -> Result<Vec<String>> {
    const BATCH: usize = 4096;
    let prefix = b"catalog::";
    let mut names = Vec::new();
    let mut after = None;
    loop {
        let batch = db.scan_batch(prefix.to_vec(), after.take(), BATCH).await?;
        let last = batch.len() < BATCH;
        after = batch.last().map(|(key, _)| key.clone());
        for (key, value) in batch {
            let holds_name = value
                .windows(parent.len().max(1))
                .any(|bytes| bytes.eq_ignore_ascii_case(parent.as_bytes()));
            if !holds_name {
                continue;
            }
            let name = String::from_utf8_lossy(&key[prefix.len()..]).into_owned();
            if name.starts_with("__cte_") || crate::session::is_temp_table_name(&name) {
                continue;
            }
            let references = TableDef::decode(&value)?
                .foreign_keys
                .iter()
                .any(|key| key.ref_table.eq_ignore_ascii_case(parent));
            if references {
                names.push(name);
            }
        }
        if last {
            return Ok(names);
        }
    }
}

/// List all user table names, sorted: not the internal relations, nor any
/// session's temporary tables, which no listing shows, as in MySQL.
pub async fn list_tables(db: &Session) -> Result<Vec<String>> {
    // UPDATE and DELETE call this to find the foreign keys that point at their
    // table; it used to scan every table definition each time.
    let prefix = b"catalog::";
    let mut names: Vec<String> = crate::schemacache::keys(db, prefix)
        .await?
        .iter()
        .map(|k| String::from_utf8_lossy(&k[prefix.len()..]).into_owned())
        .filter(|name| !name.starts_with("__cte_") && !crate::session::is_temp_table_name(name))
        .collect();
    names.sort();
    Ok(names)
}

/// Every view name, sorted.
pub async fn list_views(db: &Session) -> Result<Vec<String>> {
    let prefix = b"view::";
    let mut names: Vec<String> = crate::schemacache::keys(db, prefix)
        .await?
        .iter()
        .map(|k| String::from_utf8_lossy(&k[prefix.len()..]).into_owned())
        .collect();
    names.sort();
    Ok(names)
}

/// Check whether a table exists.
pub async fn exists(db: &Session, table: &str) -> Result<bool> {
    Ok(db.get(catalog_key(table)).await?.is_some())
}

#[cfg(test)]
mod fractional_digit_tests {
    use super::ColumnDeclaration;

    fn declared(data_type: &str, column_type: &str) -> ColumnDeclaration {
        ColumnDeclaration {
            data_type: data_type.into(),
            column_type: column_type.into(),
            character_maximum_length: None,
            numeric_precision: None,
            numeric_scale: None,
            unlimited_text: false,
        }
    }

    #[test]
    fn declared_digits_and_older_plain_time() {
        assert_eq!(
            declared("datetime", "datetime(3)").fractional_digits(false),
            Some(3)
        );
        assert_eq!(
            declared("datetime", "datetime").fractional_digits(false),
            Some(0)
        );
        assert_eq!(
            declared("timestamp", "timestamp(6)").fractional_digits(false),
            Some(6)
        );
        assert_eq!(
            declared("time", "time(2)").fractional_digits(false),
            Some(2)
        );
        // A table from before 1.13.15 declared `TIME(2)` as plain `time` too.
        assert_eq!(declared("time", "time").fractional_digits(false), None);
        assert_eq!(declared("time", "time").fractional_digits(true), Some(0));
        assert_eq!(declared("date", "date").fractional_digits(true), None);
        assert_eq!(
            declared("varchar", "varchar(3)").fractional_digits(true),
            None
        );
    }
}

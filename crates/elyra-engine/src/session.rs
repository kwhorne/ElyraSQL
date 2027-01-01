//! Per-connection session with snapshot-isolated transactions.
//!
//! A `Session` is the data-access authority the executor uses instead of the
//! raw [`Db`]. In autocommit mode it reads the latest committed state and
//! writes immediately. Inside a transaction (`BEGIN`) it reads from an MVCC
//! [`Snapshot`] taken at `BEGIN` (so reads are repeatable and never see other
//! transactions' concurrent commits) overlaid with the transaction's own
//! buffered writes (read-your-writes). Buffered writes are invisible to other
//! connections until `COMMIT`, which applies them atomically; `ROLLBACK`
//! discards them. This provides snapshot isolation.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use std::sync::Arc;

use elyra_core::{Error, Result, Value};
use elyra_storage::{Db, RangeSnapshot, Snapshot, Validation};

use crate::lockmgr::{LockGuard, LockManager, LockMode};

/// A result set a `CALL` returned: its columns and its rows.
type PartialResult = (elyra_core::Schema, Vec<Vec<Value>>);

/// Transaction isolation level.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    /// Snapshot reads + first-committer-wins write-conflict detection.
    Snapshot,
    /// Also validates the read set and scanned ranges at commit (prevents
    /// write skew and phantoms) at the cost of more aborts.
    Serializable,
}

struct TxnState {
    snapshot: Snapshot,
    /// Started `READ ONLY` (explicitly, or from the next-transaction or session
    /// access mode): every write statement is refused with MySQL 1792.
    read_only: bool,
    puts: BTreeMap<Vec<u8>, Vec<u8>>,
    deletes: BTreeSet<Vec<u8>>,
    /// Serializable bookkeeping (unused under snapshot isolation).
    serializable: bool,
    reads: BTreeSet<Vec<u8>>,
    ranges: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    /// Rows explicitly locked with SELECT ... FOR UPDATE / FOR SHARE. Always
    /// validated at commit, so a concurrent change aborts this transaction.
    locked: BTreeSet<Vec<u8>>,
    /// Named savepoints (markers into `undo`/`ranges`), innermost last.
    savepoints: Vec<Savepoint>,
    /// Engine-owned statement checkpoints currently keeping the undo log live.
    /// These are separate from named savepoints so SQL clients cannot collide
    /// with or release an internal marker.
    checkpoints: usize,
    /// Reversible log of buffered-write mutations, recorded only while at least
    /// one savepoint is active. Lets `ROLLBACK TO` revert in
    /// O(changes-since-savepoint) instead of cloning the whole staged write set
    /// per savepoint (which was O(writes x savepoints)).
    undo: Vec<UndoEntry>,
    /// Bytes retained by undo entries while savepoints/checkpoints are active.
    undo_mem: usize,
    /// Approximate bytes buffered by `puts` + `deletes`, maintained
    /// incrementally, to bound in-transaction memory (see `txn_max_bytes`).
    mem: usize,
    /// The schema caches' tag when the transaction began (see
    /// [`Session::schema_cache_ok`]).
    schema_tag: crate::catalog::CacheTag,
    /// The transaction wrote a schema key: its own reads of the schema must
    /// see that write, which no cache holds.
    schema_writes: bool,
    /// Whether a table's definition was being changed when the snapshot was
    /// taken, which the schema caches may not show.
    past_caches: bool,
    /// The transaction is one statement's own (see
    /// [`Session::begin_statement`]), not the client's.
    statement: bool,
}

/// A savepoint marker: positions into the undo log and range list rather than a
/// full copy of the staged transaction state.
struct Savepoint {
    name: String,
    undo_mark: usize,
    ranges_len: usize,
}

fn no_savepoint(name: &str) -> Error {
    Error::Raised(1305, format!("SAVEPOINT {name} does not exist"))
}

/// Opaque marker used to make an engine-internal operation atomic inside an
/// existing transaction without entering the user-visible savepoint namespace.
pub(crate) struct TransactionCheckpoint {
    undo_mark: usize,
    ranges_len: usize,
    savepoints_len: usize,
}

/// One reversible mutation to the buffered write set for a single key: the
/// state of that key (in `puts` / `deletes`) *before* the mutation.
struct UndoEntry {
    key: Vec<u8>,
    prev_put: Option<Vec<u8>>,
    prev_deleted: bool,
}

fn rollback_tx_to(tx: &mut TxnState, undo_mark: usize, ranges_len: usize) {
    while tx.undo.len() > undo_mark {
        let entry = tx.undo.pop().expect("undo length checked");
        tx.undo_mem -= undo_entry_size(&entry);
        let UndoEntry {
            key,
            prev_put,
            prev_deleted,
        } = entry;
        if let Some(value) = tx.puts.get(&key) {
            tx.mem -= key.len() + value.len();
        }
        if tx.deletes.contains(&key) {
            tx.mem -= key.len();
        }
        match prev_put {
            Some(value) => {
                tx.mem += key.len() + value.len();
                tx.puts.insert(key.clone(), value);
            }
            None => {
                tx.puts.remove(&key);
            }
        }
        if prev_deleted {
            tx.mem += key.len();
            tx.deletes.insert(key);
        } else {
            tx.deletes.remove(&key);
        }
    }
    // Ranges are append-only, so truncation restores them exactly. `reads`
    // and `locked` deliberately remain: they only make conflict validation
    // more conservative, never incorrect.
    tx.ranges.truncate(ranges_len);
}

fn coalesce_ranges(mut ranges: Vec<(Vec<u8>, Option<Vec<u8>>)>) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
    ranges.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut merged: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let Some((_, previous_end)) = merged.last_mut() else {
            merged.push((start, end));
            continue;
        };
        let overlaps = previous_end
            .as_ref()
            .is_none_or(|previous_end| start.as_slice() <= previous_end.as_slice());
        if !overlaps {
            merged.push((start, end));
            continue;
        }
        match (&*previous_end, end) {
            (None, _) => {}
            (_, None) => *previous_end = None,
            (Some(previous), Some(candidate)) if candidate > *previous => {
                *previous_end = Some(candidate);
            }
            _ => {}
        }
    }
    merged
}

fn undo_entry_size(entry: &UndoEntry) -> usize {
    entry.key.len() + entry.prev_put.as_ref().map_or(0, Vec::len) + 1
}

/// Guard from [`Session::internal_statements`].
pub(crate) struct InternalStatements<'a>(&'a Session);

/// Whether `SET time_zone` takes `zone`: a numeric offset, or UTC by a name.
pub(crate) fn check_time_zone(zone: &str) -> Result<()> {
    let zone = zone.trim();
    let utc = ["SYSTEM", "UTC", "GMT", "Z"];
    if utc.iter().any(|name| name.eq_ignore_ascii_case(zone))
        || parse_utc_offset_minutes(zone).is_some()
    {
        return Ok(());
    }
    Err(Error::Raised(
        1298,
        format!(
            "Unknown or incorrect time zone: '{zone}' (it takes a numeric offset like +02:00, \
             or SYSTEM/UTC)"
        ),
    ))
}

/// A session's temporary tables go when it does, as in MySQL. The drop runs
/// on a session of its own, after this one's transaction is gone: a table
/// created in it and never committed has nothing to drop. Without a runtime
/// (or if the drop fails) the tables stay until the next start, which drops
/// every temporary table (`Engine::drop_orphan_temp_tables`).
/// The global system variables `SET GLOBAL` changes, shared by a server's
/// sessions; a new session takes its own from them.
#[derive(Debug, Default)]
pub struct GlobalVars {
    /// The values set, by name. The others have their defaults.
    values: std::sync::RwLock<Arc<Kept>>,
}

/// Values of system variables, by name.
type Kept = std::collections::HashMap<&'static str, Value>;

impl GlobalVars {
    fn values(&self) -> Arc<Kept> {
        self.values
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The value of `name`, a variable `SET` takes.
    pub(crate) fn get(&self, name: &str) -> Option<Value> {
        let set = self.values().get(name).cloned();
        set.or_else(|| crate::setvar::default_value(name))
    }

    pub(crate) fn set(&self, setting: &crate::setvar::Setting) {
        let mut values = self.values.write().unwrap_or_else(|e| e.into_inner());
        Arc::make_mut(&mut values).insert(setting.name, setting.value.clone());
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.handle {
            return;
        }
        let stored = self.take_temp_tables();
        if stored.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let owner = Session::new(self.db.clone(), self.locks.clone());
        handle.spawn(async move {
            for name in stored {
                if let Err(e) = crate::exec::drop_temp_table_storage(&owner, &name).await {
                    tracing::warn!(table = %name, error = %e, "temporary table not dropped");
                }
            }
        });
    }
}

impl Drop for InternalStatements<'_> {
    fn drop(&mut self) {
        self.0
            .internal_statements
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Holds a session in a procedure's or trigger's definer context; see
/// [`Session::as_definer`].
pub struct DefinerGuard<'a>(&'a Session);

impl Drop for DefinerGuard<'_> {
    fn drop(&mut self) {
        let mut programs = self.0.programs.lock().unwrap_or_else(|e| e.into_inner());
        programs.pop();
        self.0
            .definer_depth
            .store(programs.len(), std::sync::atomic::Ordering::Relaxed);
    }
}

/// What the body of a stored program runs as, while it runs, when that is
/// not the session's account (see `crate::runas`).
#[derive(Debug)]
pub(crate) struct Program {
    /// What `CURRENT_USER()` answers, `user@host`.
    pub(crate) account: std::sync::Arc<str>,
    /// The stored account its statements run as, by id: its roles are its
    /// own here, not those the session has active. `None` for one that has
    /// none -- the server's administrator, or whoever called it.
    pub(crate) id: Option<std::sync::Arc<str>>,
    /// The most its statements may do, whatever the account holds.
    pub(crate) cap: elyra_core::Privilege,
    /// Its statements run with its caller's rights, whatever `CURRENT_USER()`
    /// answers: a routine from before definers were recorded.
    pub(crate) callers: bool,
    /// It is the server's own upkeep (a materialized view's refresh), which
    /// lends its rights to no function (see `crate::storedfn`).
    pub(crate) upkeep: bool,
    /// What `SET ROLE` in it made active of `id`'s roles.
    roles: RoleSelection,
    role_memo: Option<RoleMemo>,
}

impl Program {
    pub(crate) fn new(account: &str) -> Self {
        Program {
            account: account.into(),
            id: None,
            cap: elyra_core::Privilege::Admin,
            callers: false,
            upkeep: false,
            roles: RoleSelection::All,
            role_memo: None,
        }
    }
}

/// Holds what [`Session::use_tables`] noted.
pub(crate) struct UsedTables<'a>(&'a Session);

/// A call of a stored function, until it is dropped.
pub(crate) struct FunctionCall<'a>(&'a Session);

impl Drop for FunctionCall<'_> {
    fn drop(&mut self) {
        self.0
            .functions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop();
        self.0.leave_call();
    }
}

/// Taken shared by a commit of rows and exclusively by one that changes a
/// table's definition, so that rows laid out by a definition are never
/// committed after another has taken its place: an INSERT that ran beside
/// `ALTER TABLE t MODIFY c INT FIRST` would store its values in the wrong
/// columns.
static DEFINITIONS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// What a commit fails with whose rows another definition laid out.
fn definition_changed(table: &str) -> Error {
    Error::Conflict(format!("the definition of table '{table}' changed"))
}

/// Where the layout of a table's rows is stored: its definition, and the
/// generation of its keys.
fn definition_keys(table: &str) -> Vec<Vec<u8>> {
    vec![
        crate::catalog::catalog_key(table),
        crate::catalog::generation_key(table),
    ]
}

/// The table whose row `key` is, by the name its definition is stored under.
fn row_table(key: &[u8]) -> Option<&[u8]> {
    let split = |text: &'_ [u8]| text.windows(2).position(|w| w == b"::");
    let mut rest = key.strip_prefix(b"data::")?;
    if rest.starts_with(b"\0generation_") {
        rest = &rest[split(rest)? + 2..];
    }
    Some(&rest[..split(rest)?])
}

/// Whether a write of `key` changes the schema a cache may hold: a table, a
/// trigger or a stored function.
fn changes_schema(key: &[u8]) -> bool {
    [&b"catalog::"[..], b"sys::trigger::", b"sys::func::"]
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

impl Drop for UsedTables<'_> {
    fn drop(&mut self) {
        self.0
            .used_tables
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop();
    }
}

/// What `CURRENT_ROLE()` answers, and for whom and when it was read.
#[derive(Debug)]
struct RoleMemo {
    generation: u64,
    user: String,
    roles: std::sync::Arc<str>,
}

/// The roles active on a session, as MySQL keeps them: fixed when they are
/// activated -- at login, every role granted then
/// (`activate_all_roles_on_login=ON`), or by `SET ROLE` -- and counted only
/// as far as they are still granted. A role granted later is not active on
/// the session until `SET ROLE` or a new login; one revoked since gives
/// nothing from the next statement on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleSelection {
    /// Every role granted to the account, read fresh: a session that runs as
    /// an account without having logged in as it (the embedded API, the
    /// engine's own tests). A server connection activates its roles at login
    /// ([`Session::activate_login_roles`]).
    All,
    /// These roles, as `(name, host)`, as far as they are still granted.
    /// `CURRENT_ROLE()` lists them even after one is revoked, as MySQL does.
    Only(Vec<(String, String)>),
}

/// The sql_mode a session starts with, and `@@GLOBAL.sql_mode`: MySQL
/// 8.4's default, in its order.
pub const DEFAULT_SQL_MODE: &str = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,\
                                    NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";

/// The mode a stored procedure or trigger runs under when it has none
/// recorded: one stored by ElyraSQL 1.13.34 or older, which ran every body
/// under the default of that time. It keeps running exactly as it did.
pub const LEGACY_ROUTINE_SQL_MODE: &str = "STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION";

/// MySQL's modes in the order it lists them (the order of their bits), the
/// order a stored object's `sql_mode` is shown in.
const SQL_MODE_ORDER: [&str; 21] = [
    "REAL_AS_FLOAT",
    "PIPES_AS_CONCAT",
    "ANSI_QUOTES",
    "IGNORE_SPACE",
    "ONLY_FULL_GROUP_BY",
    "NO_UNSIGNED_SUBTRACTION",
    "NO_DIR_IN_CREATE",
    "ANSI",
    "NO_AUTO_VALUE_ON_ZERO",
    "NO_BACKSLASH_ESCAPES",
    "STRICT_TRANS_TABLES",
    "STRICT_ALL_TABLES",
    "NO_ZERO_IN_DATE",
    "NO_ZERO_DATE",
    "ALLOW_INVALID_DATES",
    "ERROR_FOR_DIVISION_BY_ZERO",
    "TRADITIONAL",
    "HIGH_NOT_PRECEDENCE",
    "NO_ENGINE_SUBSTITUTION",
    "PAD_CHAR_TO_FULL_LENGTH",
    "TIME_TRUNCATE_FRACTIONAL",
];

/// A mode list as MySQL records it with a stored object: upper case, each
/// mode once, in MySQL's order -- `SET sql_mode = 'strict_trans_tables,
/// only_full_group_by'` is stored as `ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES`.
/// A name MySQL does not have keeps its place after the known ones.
pub fn canonical_sql_mode(sql_mode: &str) -> String {
    let mut modes: Vec<String> = Vec::new();
    for item in sql_mode.split(',') {
        let item = item.trim().to_ascii_uppercase();
        if !item.is_empty() && !modes.contains(&item) {
            modes.push(item);
        }
    }
    let rank = |mode: &String| {
        SQL_MODE_ORDER
            .iter()
            .position(|known| known == mode)
            .unwrap_or(SQL_MODE_ORDER.len())
    };
    modes.sort_by_key(rank);
    modes.join(",")
}

/// Puts back the sql_mode [`Session::switch_sql_mode`] replaced.
pub struct SqlModeGuard<'a> {
    session: &'a Session,
    saved: String,
}

impl Drop for SqlModeGuard<'_> {
    fn drop(&mut self) {
        if self.session.sql_mode() != self.saved {
            self.session
                .apply_sql_mode(std::mem::take(&mut self.saved), false);
        }
    }
}

/// Ends what [`Session::prepared_group_check`] began, whether or not the
/// statement reached the check.
pub struct PreparedGroupCheck<'a> {
    session: &'a Session,
}

impl Drop for PreparedGroupCheck<'_> {
    fn drop(&mut self) {
        self.session.take_group_checked_at_prepare();
        self.session.take_parameter_names();
    }
}

/// A connection's session. What it holds is shared with the handles a
/// running statement gives the stored functions it calls (see
/// [`Session::handle`]); it ends with the session itself.
pub struct Session {
    state: Arc<State>,
    /// Whether this is a handle, and not the session.
    handle: bool,
}

impl std::ops::Deref for Session {
    type Target = State;

    fn deref(&self) -> &State {
        &self.state
    }
}

/// What a [`Session`] holds.
pub struct State {
    db: Db,
    txn: Mutex<Option<TxnState>>,
    isolation: Mutex<Isolation>,
    transaction_isolation: Mutex<String>,
    database: Mutex<String>,
    strict_sql_mode: std::sync::atomic::AtomicBool,
    sql_mode: Mutex<String>,
    /// `@@session.time_zone`, as the client spelled it. ElyraSQL evaluates every
    /// temporal function in UTC, so only spellings that *mean* UTC are accepted;
    /// see [`Session::set_time_zone`].
    time_zone: Mutex<String>,
    autocommit: std::sync::atomic::AtomicBool,
    /// The session's transaction access mode (`SET SESSION TRANSACTION READ
    /// ONLY`, `@@transaction_read_only`): applies to every transaction this
    /// session starts, and to autocommit statements.
    session_read_only: std::sync::atomic::AtomicBool,
    /// `SET TRANSACTION READ ONLY | READ WRITE` without a scope: the access mode
    /// of the next transaction only, then back to the session's.
    next_read_only: Mutex<Option<bool>>,
    /// Statements the engine runs for its own purposes (a materialized view's
    /// DROP + CREATE on refresh) are part of the operation that issued them,
    /// and must not commit the transaction it runs in.
    internal_statements: std::sync::atomic::AtomicUsize,
    foreign_key_checks: std::sync::atomic::AtomicBool,
    no_auto_value_on_zero: std::sync::atomic::AtomicBool,
    /// `ONLY_FULL_GROUP_BY` is in the sql_mode: see `crate::fullgroup`.
    only_full_group_by: std::sync::atomic::AtomicBool,
    /// The statement about to run is a prepared statement's, checked for
    /// `ONLY_FULL_GROUP_BY` when it was prepared: see
    /// [`Session::prepared_group_check`].
    group_checked_at_prepare: std::sync::atomic::AtomicBool,
    /// The names of the select items of the prepared statement being
    /// executed that hold a parameter: see [`Session::prepared_group_check`].
    parameter_names: Mutex<Option<crate::sqlprepare::ParameterNames>>,
    group_concat_max_len: std::sync::atomic::AtomicUsize,
    /// `@@cte_max_recursion_depth`: the iterations a recursive CTE may run.
    cte_max_recursion_depth: std::sync::atomic::AtomicUsize,
    /// Nested `CALL` depth (guards against runaway procedure recursion).
    call_depth: std::sync::atomic::AtomicUsize,
    /// The procedures being called, outermost first.
    procedures: Mutex<Vec<String>>,
    /// `@@max_sp_recursion_depth`: how often a procedure may be running
    /// inside itself.
    max_sp_recursion_depth: std::sync::atomic::AtomicUsize,
    /// The server's global system variables, which `SET GLOBAL` changes.
    globals: Arc<GlobalVars>,
    /// The values of variables that decide nothing here, which are shown: the
    /// global ones of when the session began, and those it set.
    kept_vars: std::sync::Mutex<Arc<Kept>>,
    /// The server's accounts that are stored nowhere, for whom a view's
    /// definer names.
    startup_accounts: crate::SharedStartupAccounts,
    /// Ready-to-run trigger-body SQL queued by the last DML, fired by the engine,
    /// each with the sql_mode its trigger was created under.
    pending_triggers: Mutex<Vec<crate::trigger::Queued>>,
    /// The engine that made this session, for the statements a trigger runs
    /// while the statement that fired it is writing its rows.
    engine: std::sync::OnceLock<crate::Engine>,
    /// The tables of each running statement that has fired a trigger,
    /// outermost first (see [`Session::use_tables`]).
    used_tables: Mutex<Vec<Vec<String>>>,
    /// The stored functions being called, innermost last, each with the
    /// session's `call_depth` in it.
    functions: Mutex<Vec<(String, usize)>>,
    /// See [`Session::take_results_before_error`].
    partial_results: Mutex<Vec<PartialResult>>,
    /// Statements made by SQL-level `PREPARE`, by lowercased name.
    sql_prepared:
        Mutex<std::collections::HashMap<String, std::sync::Arc<crate::sqlprepare::SqlPrepared>>>,
    /// Shared pessimistic table-lock manager.
    locks: Arc<LockManager>,
    /// Explicit `LOCK TABLES` guards held until `UNLOCK TABLES` or disconnect.
    held_locks: Mutex<Vec<LockGuard>>,
    /// The held locks are `FLUSH TABLES WITH READ LOCK`'s, not `LOCK TABLES`'.
    global_read_lock: std::sync::atomic::AtomicBool,
    /// `FLUSH TABLES WITH READ LOCK`'s locks while `LOCK TABLES ... READ`'s
    /// are the held ones: MySQL keeps the global lock until `UNLOCK
    /// TABLES`, and checks statements against the table locks.
    kept_global_locks: Mutex<Vec<LockGuard>>,
    /// `LAST_INSERT_ID()` -- first auto-generated id of the last INSERT.
    last_insert_id: std::sync::atomic::AtomicI64,
    /// `ROW_COUNT()` -- rows changed by the last DML (-1 after a SELECT/DDL).
    row_count: std::sync::atomic::AtomicI64,
    /// `FOUND_ROWS()`; the last result's stream counts in it as it is read.
    found_rows: Arc<std::sync::atomic::AtomicU64>,
    /// The client connected with `CLIENT_FOUND_ROWS`: an UPDATE, and an
    /// `ON DUPLICATE KEY UPDATE` that hits a row, count the rows they matched
    /// instead of the rows they changed (see [`Session::client_found_rows`]).
    client_found_rows: std::sync::atomic::AtomicBool,
    /// Cooperative cancellation for the statement currently running on this
    /// session: armed with the query timeout on entry, checked inside the hot row
    /// loops so a runaway statement stops burning CPU instead of running to
    /// completion after the client has already been given up on.
    cancel: Arc<elyra_core::cancel::QueryCancel>,
    /// Who is connected, for `USER()`, `CURRENT_USER()` and `CONNECTION_ID()`.
    identity: Mutex<crate::sessfn::Identity>,
    /// Whether a server logged a client in on this session
    /// ([`Session::set_identity`]). One that never was -- an embedded
    /// session -- runs as whatever account its caller names.
    logged_in: std::sync::atomic::AtomicBool,
    /// Set once the stored account the session logged in as is found gone
    /// -- dropped, or dropped and created again ([`Session::account_gone`]).
    account_gone: std::sync::atomic::AtomicBool,
    /// The login's own tier ([`Session::set_login_privilege`]).
    login_privilege: Mutex<elyra_core::Privilege>,
    /// The roles `SET ROLE` made active, with the account it was run for.
    /// `None` until then: every role granted to the account is active, as
    /// with MySQL's `activate_all_roles_on_login`.
    role_selection: Mutex<Option<(String, RoleSelection)>>,
    /// What `CURRENT_ROLE()` answers on this session, resolved before a
    /// statement runs (see [`Session::current_role`]).
    role_memo: Mutex<Option<RoleMemo>>,
    /// The stored programs running as another account than the session's,
    /// outermost first, and how many there are: every statement asks.
    programs: Mutex<Vec<Program>>,
    definer_depth: std::sync::atomic::AtomicUsize,
    /// Whom definers name, and what they may run (see `crate::runas`).
    pub(crate) run_as_memo: Mutex<crate::runas::Memo>,
    /// The definer clauses taken out of the statement being run, for the
    /// `CREATE VIEW` in it (see `crate::definer`).
    view_clauses: Mutex<Option<crate::definer::Clauses>>,
    /// What the `CREATE TABLE` that runs next says beyond what the parser
    /// reads: the table is stored with its `PARTITION BY` in one write.
    create_extras: Mutex<crate::ddlclause::CreateExtras>,
    /// The working relations of the `WITH RECURSIVE` statements running on
    /// this session, by name (see [`Session::local_relation`]).
    local_relations: Mutex<std::collections::HashMap<String, LocalRelation>>,
    /// This session's temporary tables: the name the client gives each, and
    /// the name it is stored under (see [`Session::temp_table`]).
    temp_tables: Mutex<std::collections::HashMap<String, String>>,
    /// Moved on whenever `temp_tables` changes: a name may then stand for
    /// another table (see [`Session::temp_tables_generation`]).
    temp_tables_generation: std::sync::atomic::AtomicU64,
    /// The temporary tables created in the open transaction, as (name, stored
    /// name): a rollback takes their storage with it, so it forgets them.
    temp_created_in_txn: Mutex<Vec<(String, String)>>,
    /// Stored names of temporary tables dropped in a transaction: a rollback
    /// brings their storage back, though they stay dropped, as in MySQL. They
    /// are dropped again when the session ends.
    temp_dropped_in_txn: Mutex<Vec<String>>,
    /// The notes, warnings and error of the last statement (see `crate::diag`).
    diagnostics: Arc<crate::diag::Diagnostics>,
}

/// The stored names of temporary tables start with this. `$` keeps them plain
/// identifiers, and a client cannot create a table whose name starts with it.
pub const TEMP_TABLE_PREFIX: &str = "elyra$tmp$";

/// Whether `stored` is a temporary table's stored name, of any session.
pub fn is_temp_table_name(stored: &str) -> bool {
    stored.starts_with(TEMP_TABLE_PREFIX)
}

/// The name a client gave the temporary table stored as `stored`
/// (`elyra$tmp$<id>$<name>`); `stored` itself if it is not one.
pub fn temp_table_client_name(stored: &str) -> &str {
    stored
        .strip_prefix(TEMP_TABLE_PREFIX)
        .and_then(|rest| rest.split_once('$'))
        .map_or(stored, |(_, name)| name)
}

/// Every stored temporary-table name in `text` written as the name the client
/// gave it, so an error never shows the stored one.
pub fn client_table_names(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(TEMP_TABLE_PREFIX) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(TEMP_TABLE_PREFIX) {
        out.push_str(&rest[..at]);
        let after = &rest[at + TEMP_TABLE_PREFIX.len()..];
        match after.find('$') {
            Some(end)
                if after[..end]
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b'_') =>
            {
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(TEMP_TABLE_PREFIX);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// A stored name for a new temporary table called `name`: unique to this
/// process run and to this creation, so no two tables, of any session or of
/// a crashed run, ever share one.
fn new_temp_table_name(name: &str) -> String {
    static RUN: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let run = *RUN.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64)
    });
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{TEMP_TABLE_PREFIX}{run:x}_{n:x}${name}")
}

/// A relation that exists only while one statement runs: a recursive CTE's
/// rows, read as a virtual relation (as `information_schema`'s are) instead of
/// a table in storage.
#[derive(Clone)]
pub struct LocalRelation {
    pub schema: elyra_core::Schema,
    pub rows: Arc<Vec<Vec<Value>>>,
}

fn is_meta(k: &[u8]) -> bool {
    k.starts_with(b"meta::")
}

/// Upper bound on bytes buffered by an uncommitted transaction before writes
/// are rejected (default 1 GiB), preventing a single runaway transaction from
/// exhausting server memory. Override with `ELYRASQL_TXN_MAX_BYTES`.
fn txn_max_bytes() -> usize {
    std::env::var("ELYRASQL_TXN_MAX_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1usize << 30)
}

/// Max rows in a single scanned range that a SERIALIZABLE commit will
/// materialize for phantom validation (`ELYRASQL_SERIALIZABLE_MAX_RANGE`,
/// default 5,000,000). A larger range aborts the commit rather than risking OOM.
fn serializable_max_range() -> usize {
    std::env::var("ELYRASQL_SERIALIZABLE_MAX_RANGE")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(5_000_000)
}

fn txn_overflow(budget: usize) -> Error {
    Error::Query(format!(
        "transaction write buffer exceeded {budget} bytes; COMMIT or ROLLBACK \
         (raise ELYRASQL_TXN_MAX_BYTES to allow larger transactions)"
    ))
}

impl Session {
    pub fn new(db: Db, locks: Arc<LockManager>) -> Self {
        let cancel = Arc::new(elyra_core::cancel::QueryCancel::new());
        let diagnostics: Arc<crate::diag::Diagnostics> = Arc::default();
        diagnostics.set_cancel(cancel.clone());
        let state = State {
            db,
            txn: Mutex::new(None),
            isolation: Mutex::new(Isolation::Snapshot),
            transaction_isolation: Mutex::new("REPEATABLE-READ".into()),
            database: Mutex::new("elyra".into()),
            strict_sql_mode: std::sync::atomic::AtomicBool::new(true),
            sql_mode: Mutex::new(DEFAULT_SQL_MODE.into()),
            time_zone: Mutex::new("SYSTEM".into()),
            autocommit: std::sync::atomic::AtomicBool::new(true),
            session_read_only: std::sync::atomic::AtomicBool::new(false),
            next_read_only: Mutex::new(None),
            internal_statements: std::sync::atomic::AtomicUsize::new(0),
            foreign_key_checks: std::sync::atomic::AtomicBool::new(true),
            no_auto_value_on_zero: std::sync::atomic::AtomicBool::new(false),
            only_full_group_by: std::sync::atomic::AtomicBool::new(
                DEFAULT_SQL_MODE
                    .split(',')
                    .any(|mode| mode == "ONLY_FULL_GROUP_BY"),
            ),
            group_checked_at_prepare: std::sync::atomic::AtomicBool::new(false),
            parameter_names: Mutex::new(None),
            group_concat_max_len: std::sync::atomic::AtomicUsize::new(1024),
            cte_max_recursion_depth: std::sync::atomic::AtomicUsize::new(1000),
            call_depth: std::sync::atomic::AtomicUsize::new(0),
            procedures: Mutex::new(Vec::new()),
            max_sp_recursion_depth: std::sync::atomic::AtomicUsize::new(0),
            globals: Arc::new(GlobalVars::default()),
            kept_vars: Default::default(),
            startup_accounts: Default::default(),
            pending_triggers: Mutex::new(Vec::new()),
            partial_results: Mutex::default(),
            sql_prepared: Mutex::new(std::collections::HashMap::new()),
            locks,
            held_locks: Mutex::new(Vec::new()),
            global_read_lock: std::sync::atomic::AtomicBool::new(false),
            kept_global_locks: Mutex::new(Vec::new()),
            last_insert_id: std::sync::atomic::AtomicI64::new(0),
            row_count: std::sync::atomic::AtomicI64::new(-1),
            found_rows: Arc::default(),
            client_found_rows: std::sync::atomic::AtomicBool::new(false),
            cancel,
            identity: Mutex::new(crate::sessfn::Identity::default()),
            logged_in: std::sync::atomic::AtomicBool::new(false),
            account_gone: std::sync::atomic::AtomicBool::new(false),
            login_privilege: Mutex::new(elyra_core::Privilege::Read),
            role_selection: Mutex::new(None),
            role_memo: Mutex::new(None),
            programs: Mutex::default(),
            definer_depth: std::sync::atomic::AtomicUsize::new(0),
            run_as_memo: Mutex::default(),
            view_clauses: Mutex::new(None),
            create_extras: Mutex::default(),
            local_relations: Mutex::new(std::collections::HashMap::new()),
            temp_tables: Mutex::new(std::collections::HashMap::new()),
            temp_tables_generation: std::sync::atomic::AtomicU64::new(0),
            temp_created_in_txn: Mutex::new(Vec::new()),
            temp_dropped_in_txn: Mutex::new(Vec::new()),
            diagnostics,
            engine: std::sync::OnceLock::new(),
            used_tables: Mutex::new(Vec::new()),
            functions: Mutex::new(Vec::new()),
        };
        Session {
            state: Arc::new(state),
            handle: false,
        }
    }

    /// Another handle on this session, for a stored function a statement of
    /// it calls: the call runs its own statements in the session, from
    /// inside an expression, which knows only the statement.
    pub(crate) fn handle(&self) -> Session {
        Session {
            state: self.state.clone(),
            handle: true,
        }
    }

    /// What a session that is being made holds.
    fn state_mut(&mut self) -> &mut State {
        Arc::get_mut(&mut self.state).expect("a new session has no other handle")
    }

    pub(crate) fn with_engine(self, engine: crate::Engine) -> Self {
        let _ = self.engine.set(engine);
        self
    }

    /// The engine that made this session; `None` for one made without
    /// (`Session::new`), whose BEFORE triggers can run no SQL statements.
    pub(crate) fn engine(&self) -> Option<&crate::Engine> {
        self.engine.get()
    }

    /// Note, until the guard is dropped, that the running statement uses
    /// `tables`: what its triggers run may not write them (1442).
    pub(crate) fn use_tables(&self, tables: Vec<String>) -> UsedTables<'_> {
        self.used_tables
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tables);
        UsedTables(self)
    }

    /// Whether a running statement, one around the statement asking, uses
    /// `table`.
    pub(crate) fn table_in_use(&self, table: &str) -> bool {
        self.used_tables
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .flatten()
            .any(|t| t.eq_ignore_ascii_case(table))
    }

    /// This session's diagnostics area (see `crate::diag`).
    pub fn diagnostics(&self) -> &Arc<crate::diag::Diagnostics> {
        &self.diagnostics
    }

    /// The stored name of this session's temporary table `name`, if it has
    /// one. A temporary table hides a table of the same name, as in MySQL.
    pub fn temp_table(&self, name: &str) -> Option<String> {
        let tables = self.temp_tables.lock().unwrap();
        if tables.is_empty() {
            return None;
        }
        tables.get(name).cloned()
    }

    /// Whether this session has any temporary table.
    pub fn has_temp_tables(&self) -> bool {
        !self.temp_tables.lock().unwrap().is_empty()
    }

    /// A count of the changes to this session's set of temporary tables:
    /// while it stays, every name resolves as it did (a temporary table's
    /// own definition moves the catalog's tag, as any table's does).
    pub(crate) fn temp_tables_generation(&self) -> u64 {
        self.temp_tables_generation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn temp_tables_changed(&self) {
        self.temp_tables_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// A stored name for this session's new temporary table `name`; it is
    /// this session's once [`Session::register_temp_table`] records it.
    pub fn new_temp_table_name(&self, name: &str) -> String {
        new_temp_table_name(name)
    }

    /// Record `stored` as this session's temporary table `name`.
    pub fn register_temp_table(&self, name: &str, stored: &str) {
        self.temp_tables
            .lock()
            .unwrap()
            .insert(name.to_string(), stored.to_string());
        self.temp_tables_changed();
    }

    /// Record `stored`, just created, as this session's temporary table
    /// `name`; if a transaction is open, a rollback forgets it again.
    pub fn register_new_temp_table(&self, name: &str, stored: &str) {
        self.register_temp_table(name, stored);
        if self.in_txn() {
            self.temp_created_in_txn
                .lock()
                .unwrap()
                .push((name.to_string(), stored.to_string()));
        }
    }

    /// Forget this session's temporary table `name` (it was renamed).
    pub fn forget_temp_table(&self, name: &str) -> Option<String> {
        let forgotten = self.temp_tables.lock().unwrap().remove(name);
        self.temp_tables_changed();
        forgotten
    }

    /// Forget this session's temporary table `name`, just dropped as
    /// `stored`; if a transaction is open, its storage is dropped again when
    /// the session ends, as a rollback brings it back.
    pub fn forget_dropped_temp_table(&self, name: &str, stored: &str) {
        self.forget_temp_table(name);
        if self.in_txn() {
            self.temp_dropped_in_txn
                .lock()
                .unwrap()
                .push(stored.to_string());
        }
    }

    /// The transaction ended: committed (`kept`) or not. Not kept, the
    /// temporary tables created in it are gone with it.
    fn end_txn_temp_tables(&self, kept: bool) {
        let created = std::mem::take(&mut *self.temp_created_in_txn.lock().unwrap());
        if kept {
            return;
        }
        let mut tables = self.temp_tables.lock().unwrap();
        for (name, stored) in created {
            if tables.get(&name) == Some(&stored) {
                tables.remove(&name);
            }
        }
        drop(tables);
        self.temp_tables_changed();
    }

    /// This session's temporary tables, as (name, stored name).
    pub fn temp_tables(&self) -> Vec<(String, String)> {
        let mut out: Vec<_> = self
            .temp_tables
            .lock()
            .unwrap()
            .iter()
            .map(|(name, stored)| (name.clone(), stored.clone()))
            .collect();
        out.sort();
        out
    }

    /// Take this session's temporary tables, leaving it with none.
    pub fn take_temp_tables(&self) -> Vec<String> {
        let mut stored: Vec<String> = std::mem::take(&mut *self.temp_tables.lock().unwrap())
            .into_values()
            .collect();
        self.temp_tables_changed();
        stored.append(&mut self.temp_dropped_in_txn.lock().unwrap());
        stored
    }

    /// The working relation called `name` (any case), if a statement on this
    /// session has one.
    pub fn local_relation(&self, name: &str) -> Option<LocalRelation> {
        self.local_relations
            .lock()
            .unwrap()
            .get(&name.to_ascii_lowercase())
            .cloned()
    }

    /// Set the rows of working relation `name`, creating it.
    pub fn set_local_relation(&self, name: &str, relation: LocalRelation) {
        self.local_relations
            .lock()
            .unwrap()
            .insert(name.to_ascii_lowercase(), relation);
    }

    pub fn drop_local_relation(&self, name: &str) {
        self.local_relations
            .lock()
            .unwrap()
            .remove(&name.to_ascii_lowercase());
    }

    /// Bytes still available to a DDL rewrite inside the active transaction.
    ///
    /// Must account for the same two pools the write path enforces against
    /// (`mem + undo_mem`), or a rewrite sized against this budget can push the
    /// transaction past `ELYRASQL_TXN_MAX_BYTES` by the size of the undo log.
    pub(crate) fn transaction_write_budget_remaining(&self) -> usize {
        let used = self
            .txn
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |transaction| transaction.mem + transaction.undo_mem);
        txn_max_bytes().saturating_sub(used)
    }

    pub fn database(&self) -> String {
        self.database.lock().unwrap().clone()
    }

    /// Whether the current database is `database`, without copying it.
    pub fn database_is(&self, database: &str) -> bool {
        *self.database.lock().unwrap() == database
    }

    pub fn set_database(&self, database: &str) {
        *self.database.lock().unwrap() = database.to_string();
    }

    /// `Err` when the running statement is to stop: killed, or out of time.
    pub fn check_stopped(&self) -> Result<()> {
        self.cancel.check()
    }

    /// The running statement has read `rows` rows at once (see [`have_read`]).
    pub(crate) async fn have_read(&self, rows: usize) {
        have_read(&self.cancel, rows).await;
    }

    /// Take the cancellation token of the connection this session serves, which
    /// outlives it: `COM_RESET_CONNECTION` makes a new session, and a `KILL`
    /// finds the connection all the same. For a session just made.
    pub fn with_cancel_token(mut self, cancel: Arc<elyra_core::cancel::QueryCancel>) -> Self {
        self.diagnostics.set_cancel(cancel.clone());
        self.state_mut().cancel = cancel;
        self
    }

    /// Cancellation token for the statement running on this session. Cloned into
    /// the row loops (including work handed to blocking threads, which a
    /// `tokio::time::timeout` cannot reach).
    pub fn cancel_token(&self) -> Arc<elyra_core::cancel::QueryCancel> {
        self.cancel.clone()
    }

    /// A checker for a hot row loop, sampling the token every N rows.
    pub fn cancel_check(&self) -> elyra_core::cancel::CancelCheck {
        elyra_core::cancel::CancelCheck::new(self.cancel.clone())
    }

    /// Apply the configured query timeout to a statement that is about to run,
    /// unless a deadline is already in force.
    ///
    /// Returns whether this call armed the token, so the caller knows whether it
    /// owns the disarm. A nested statement (a trigger body, a procedure) must
    /// **inherit** the outer deadline rather than start a fresh budget — otherwise
    /// a long chain of nested statements could run indefinitely, and finishing a
    /// nested statement would clear the outer statement's deadline.
    pub fn arm_cancel_if_idle(&self) -> bool {
        let timeout = elyra_core::cancel::query_timeout();
        if timeout.is_none() || self.cancel.is_armed() {
            return false;
        }
        self.cancel.arm(timeout);
        true
    }

    /// Clear the deadline once the statement is done. A kill lasts until the
    /// server ends the statement: its rows may be still to send.
    pub fn disarm_cancel(&self) {
        self.cancel.disarm();
    }

    /// Whether invalid values fail instead of using MySQL's warning-producing
    /// fallback conversions.
    pub fn strict_sql_mode(&self) -> bool {
        self.strict_sql_mode
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_strict_sql_mode(&self, strict: bool) {
        self.strict_sql_mode
            .store(strict, std::sync::atomic::Ordering::Relaxed);
    }

    /// The current session SQL mode list, in the spelling supplied by the
    /// client. The mode list controls the settings whose behavior ElyraSQL
    /// implements, rather than being a read-only compatibility string.
    pub fn sql_mode(&self) -> String {
        self.sql_mode.lock().unwrap().clone()
    }

    /// `SET sql_mode`: with MySQL's warning 3135 for a strict mode without
    /// the three date / division modes, or one of them without it.
    pub fn set_sql_mode(&self, sql_mode: String) {
        self.apply_sql_mode(sql_mode, true);
    }

    fn apply_sql_mode(&self, sql_mode: String, warn: bool) {
        // A mode list is a set. `CONCAT(@@sql_mode, ',NO_ENGINE_SUBSTITUTION')`
        // -- which sqlx runs on every connection -- would otherwise store the
        // flag twice, and `SELECT @@sql_mode` would return a string MySQL never
        // produces. Deduplicate case-insensitively, first spelling wins, empty
        // items (a leading comma on an empty mode) dropped. The client's order is
        // kept; MySQL canonicalises to its own internal order, which is a
        // cosmetic difference this does not try to close.
        //
        // `TRADITIONAL` and `ANSI` are MySQL's names for sets of modes, which it
        // lists when read (`SELECT @@sql_mode`), and which it sets.
        let mut seen: Vec<String> = Vec::new();
        let mut kept: Vec<&str> = Vec::new();
        for item in sql_mode.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let items: &[&str] = if item.eq_ignore_ascii_case("TRADITIONAL") {
                &[
                    "STRICT_TRANS_TABLES",
                    "STRICT_ALL_TABLES",
                    "NO_ZERO_IN_DATE",
                    "NO_ZERO_DATE",
                    "ERROR_FOR_DIVISION_BY_ZERO",
                    "TRADITIONAL",
                    "NO_ENGINE_SUBSTITUTION",
                ]
            } else if item.eq_ignore_ascii_case("ANSI") {
                &[
                    "REAL_AS_FLOAT",
                    "PIPES_AS_CONCAT",
                    "ANSI_QUOTES",
                    "IGNORE_SPACE",
                    "ONLY_FULL_GROUP_BY",
                    "ANSI",
                ]
            } else {
                std::slice::from_ref(&item)
            };
            for &item in items {
                let key = item.to_ascii_uppercase();
                if !seen.contains(&key) {
                    seen.push(key);
                    kept.push(item);
                }
            }
        }
        let has_mode = |mode: &str| seen.iter().any(|item| item == mode);
        let strict = has_mode("STRICT_TRANS_TABLES") || has_mode("STRICT_ALL_TABLES");
        self.set_strict_sql_mode(strict);
        self.no_auto_value_on_zero.store(
            has_mode("NO_AUTO_VALUE_ON_ZERO"),
            std::sync::atomic::Ordering::Relaxed,
        );
        let modes = crate::diag::ModeFlags {
            error_for_division_by_zero: has_mode("ERROR_FOR_DIVISION_BY_ZERO"),
            no_zero_date: has_mode("NO_ZERO_DATE"),
            no_zero_in_date: has_mode("NO_ZERO_IN_DATE"),
            strict: has_mode("STRICT_TRANS_TABLES") || has_mode("STRICT_ALL_TABLES"),
        };
        self.diagnostics.set_modes(modes);
        self.only_full_group_by.store(
            has_mode("ONLY_FULL_GROUP_BY"),
            std::sync::atomic::Ordering::Relaxed,
        );
        // MySQL 8.4 warns when strict mode and these three are not set
        // together: a strict mode without all of them, or one of them
        // without a strict mode.
        let all = modes.error_for_division_by_zero && modes.no_zero_date && modes.no_zero_in_date;
        let any = modes.error_for_division_by_zero || modes.no_zero_date || modes.no_zero_in_date;
        if warn && ((strict && !all) || (!strict && any)) {
            crate::diag::warning(3135, || {
                "'NO_ZERO_DATE', 'NO_ZERO_IN_DATE' and 'ERROR_FOR_DIVISION_BY_ZERO' sql modes \
                 should be used with strict mode. They will be merged with strict mode in a \
                 future release."
                    .into()
            });
        }
        *self.sql_mode.lock().unwrap() = kept.join(",");
    }

    /// Run under `sql_mode` until the guard is dropped, which puts back the
    /// mode it replaced: a stored routine or trigger runs under the mode it
    /// was created with, and the caller's comes back afterwards -- after an
    /// error too, and after a `SET sql_mode` in the body, as in MySQL.
    pub fn switch_sql_mode(&self, sql_mode: &str) -> SqlModeGuard<'_> {
        // Without 3135: MySQL gives none for a routine's own mode (measured:
        // a procedure created under `STRICT_TRANS_TABLES` alone).
        let saved = self.sql_mode();
        if saved != sql_mode {
            self.apply_sql_mode(sql_mode.to_string(), false);
        }
        SqlModeGuard {
            session: self,
            saved,
        }
    }

    pub fn ansi_quotes(&self) -> bool {
        self.sql_mode
            .lock()
            .unwrap()
            .split(',')
            .any(|item| item.trim().eq_ignore_ascii_case("ANSI_QUOTES"))
    }

    /// Whether `PIPES_AS_CONCAT` is set: `||` means string concatenation rather
    /// than logical OR. sqlx sets it on every connection.
    pub fn pipes_as_concat(&self) -> bool {
        self.sql_mode
            .lock()
            .unwrap()
            .split(',')
            .any(|item| item.trim().eq_ignore_ascii_case("PIPES_AS_CONCAT"))
    }

    /// The session time zone as the client set it (`SYSTEM` until changed).
    pub fn time_zone(&self) -> String {
        self.time_zone.lock().unwrap().clone()
    }

    /// The session offset from UTC in minutes: `0` for `SYSTEM`, `UTC`, `GMT`,
    /// `Z` and any zero offset, else the stored numeric offset. Named zones
    /// never reach here -- [`Session::set_time_zone`] refuses them -- so an
    /// unparseable value can only be a stale zero and maps to `0`.
    pub fn time_zone_offset_minutes(&self) -> i32 {
        let zone = self.time_zone.lock().unwrap();
        let upper = zone.to_ascii_uppercase();
        if matches!(upper.as_str(), "SYSTEM" | "UTC" | "GMT" | "Z") {
            0
        } else {
            parse_utc_offset_minutes(&zone).unwrap_or(0)
        }
    }

    /// Set the session time zone.
    ///
    /// Drivers set this on connect -- sqlx sends `time_zone='+00:00'` on every
    /// new connection, before the application's first query -- so refusing it
    /// outright made a whole ecosystem unable to connect. ElyraSQL accepts every
    /// spelling of UTC (`SYSTEM`, `UTC`, `GMT`, `Z`, a zero offset) and any
    /// numeric offset in MySQL's `[+-]HH:MM` form within `±14:00`; the
    /// now-family and `UNIX_TIMESTAMP`/`FROM_UNIXTIME` honour it.
    ///
    /// Named zones (`Europe/Oslo`) are still refused: they need a zone table to
    /// resolve, including the DST rules a fixed offset cannot express.
    pub fn set_time_zone(&self, zone: &str) -> Result<()> {
        let trimmed = zone.trim();
        check_time_zone(trimmed)?;
        // Keep the client's spelling: a driver that sets '+00:00' expects to
        // read '+00:00' back, not a canonicalised synonym.
        *self.time_zone.lock().unwrap() = trimmed.to_string();
        Ok(())
    }

    /// Whether `ONLY_FULL_GROUP_BY` is in the sql_mode: a grouped query may
    /// only read grouped columns, aggregates and what the grouped columns
    /// determine (MySQL 1055, 1140, 3065).
    pub fn only_full_group_by(&self) -> bool {
        self.only_full_group_by
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Run a prepared statement whose `ONLY_FULL_GROUP_BY` check was made
    /// when it was prepared, as MySQL makes it, until the guard is dropped:
    /// the first statement to reach the check (the prepared one) skips it,
    /// and the statements it runs in turn (a trigger's, a function's) are
    /// checked as ever.
    ///
    /// `names`: what the statement's columns that hold a parameter are named,
    /// which the values put in for the parameters do not tell.
    pub(crate) fn prepared_group_check(
        &self,
        names: Option<crate::sqlprepare::ParameterNames>,
    ) -> PreparedGroupCheck<'_> {
        self.group_checked_at_prepare
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if names.is_some() {
            *self.parameter_names.lock().unwrap() = names;
        }
        PreparedGroupCheck { session: self }
    }

    /// Whether the statement reaching the `ONLY_FULL_GROUP_BY` check was
    /// checked when it was prepared; the next one is not.
    pub(crate) fn take_group_checked_at_prepare(&self) -> bool {
        self.group_checked_at_prepare
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    /// [`Self::take_group_checked_at_prepare`], which stays as it is.
    pub(crate) fn group_checked_at_prepare(&self) -> bool {
        self.group_checked_at_prepare
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The names for the statement about to run, once.
    pub(crate) fn take_parameter_names(&self) -> Option<crate::sqlprepare::ParameterNames> {
        self.parameter_names.lock().unwrap().take()
    }

    pub fn no_auto_value_on_zero(&self) -> bool {
        self.no_auto_value_on_zero
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn autocommit(&self) -> bool {
        self.autocommit.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Change autocommit mode. Switching from off to on commits the current
    /// transaction, matching MySQL's implicit-commit boundary.
    pub async fn set_autocommit(&self, enabled: bool) -> Result<()> {
        if enabled && !self.autocommit() {
            self.commit().await?;
        }
        self.autocommit
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Start the transaction that MySQL opens lazily for the first DML after
    /// `SET autocommit = 0` (and after each COMMIT/ROLLBACK in that mode).
    pub fn begin_implicit_transaction(&self) -> Result<()> {
        if !self.autocommit() && !self.in_txn() {
            self.begin()?;
        }
        Ok(())
    }

    pub fn foreign_key_checks(&self) -> bool {
        self.foreign_key_checks
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set_create_extras(&self, extras: crate::ddlclause::CreateExtras) {
        *self.create_extras.lock().unwrap() = extras;
    }

    pub(crate) fn take_create_extras(&self) -> crate::ddlclause::CreateExtras {
        std::mem::take(&mut *self.create_extras.lock().unwrap())
    }

    pub fn set_foreign_key_checks(&self, enabled: bool) {
        self.foreign_key_checks
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn max_sp_recursion_depth(&self) -> usize {
        self.max_sp_recursion_depth
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_max_sp_recursion_depth(&self, depth: usize) {
        self.max_sp_recursion_depth
            .store(depth, std::sync::atomic::Ordering::Relaxed);
    }

    /// This session, of a server whose global variables are `globals`: a
    /// session's own start from them, as in MySQL.
    pub(crate) fn with_globals(mut self, globals: Arc<GlobalVars>) -> Self {
        let values = globals.values();
        for (name, value) in values.iter() {
            let setting = crate::setvar::Setting::kept(name, value);
            if setting.name == "autocommit" {
                self.autocommit
                    .store(setting.number() == 1, std::sync::atomic::Ordering::Relaxed);
            } else if setting.sets() {
                // It was checked when it was set.
                let _ = self.take_setting(&setting);
            }
        }
        let state = self.state_mut();
        state.kept_vars = std::sync::Mutex::new(values);
        state.globals = globals;
        self
    }

    /// Set a variable of this session that decides something, but for
    /// `autocommit`, which may have a transaction to commit.
    pub(crate) fn take_setting(&self, setting: &crate::setvar::Setting) -> Result<()> {
        let on = || setting.number() == 1;
        match setting.name {
            "sql_mode" => self.set_sql_mode(setting.text()),
            "foreign_key_checks" => self.set_foreign_key_checks(on()),
            "group_concat_max_len" => self.set_group_concat_max_len(setting.number()),
            "max_sp_recursion_depth" => self.set_max_sp_recursion_depth(setting.number()),
            "cte_max_recursion_depth" => self.set_cte_max_recursion_depth(setting.number()),
            "transaction_isolation" => self.set_transaction_isolation(&setting.text())?,
            "transaction_read_only" => self.set_session_read_only(on()),
            "time_zone" => self.set_time_zone(&setting.text())?,
            "max_error_count" => self.diagnostics.set_max_error_count(setting.number()),
            "sql_notes" => self.diagnostics.set_sql_notes(on()),
            "block_encryption_mode" => {
                let mode = setting.text();
                let place = crate::aes::MODES.iter().position(|m| *m == mode);
                self.diagnostics
                    .set_encryption_mode(place.unwrap_or(0) as u8);
            }
            name => {
                return Err(Error::Unsupported(format!(
                    "session variable is not supported: {name}"
                )))
            }
        }
        Ok(())
    }

    /// Keep the value of a variable that decides nothing, to show it.
    pub(crate) fn keep_setting(&self, setting: &crate::setvar::Setting) {
        let mut kept = self.kept_vars.lock().unwrap();
        Arc::make_mut(&mut kept).insert(setting.name, setting.value.clone());
    }

    /// This session, of the engine whose startup accounts these are.
    pub(crate) fn with_startup_accounts(mut self, accounts: crate::SharedStartupAccounts) -> Self {
        self.state_mut().startup_accounts = accounts;
        self
    }

    pub(crate) fn startup_accounts(&self) -> crate::StartupAccounts {
        self.startup_accounts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn cte_max_recursion_depth(&self) -> usize {
        self.cte_max_recursion_depth
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_cte_max_recursion_depth(&self, depth: usize) {
        self.cte_max_recursion_depth
            .store(depth, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn group_concat_max_len(&self) -> usize {
        self.group_concat_max_len
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_group_concat_max_len(&self, max_len: usize) {
        self.group_concat_max_len
            .store(max_len.max(4), std::sync::atomic::Ordering::Relaxed);
    }

    /// Value returned by `LAST_INSERT_ID()`.
    pub fn last_insert_id(&self) -> i64 {
        self.last_insert_id
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Record the first auto-generated id of an INSERT (0 = none this statement,
    /// which leaves the previous value visible, matching MySQL).
    /// Set `LAST_INSERT_ID()` to `id`, zero included: what
    /// `LAST_INSERT_ID(expr)` does.
    pub fn assign_last_insert_id(&self, id: i64) {
        self.last_insert_id
            .store(id, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn set_last_insert_id(&self, id: i64) {
        if id != 0 {
            self.last_insert_id
                .store(id, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Value returned by `ROW_COUNT()`.
    pub fn row_count(&self) -> i64 {
        self.row_count.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_row_count(&self, n: i64) {
        self.row_count
            .store(n, std::sync::atomic::Ordering::Relaxed);
    }

    /// Value returned by `FOUND_ROWS()`.
    pub fn found_rows(&self) -> u64 {
        self.found_rows.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_found_rows(&self, n: u64) {
        self.found_rows
            .store(n, std::sync::atomic::Ordering::Relaxed);
    }

    /// Let `FOUND_ROWS()` count the rows of `stream`, whose query left out the
    /// first `skipped`.
    pub(crate) fn count_found_rows(&self, stream: &mut crate::RowStream, skipped: usize) {
        stream.count_in(self.found_rows.clone(), skipped);
    }

    /// Whether the client asked for found rows (`CLIENT_FOUND_ROWS`) when it
    /// connected. Django, Rails' mysql2 and Connector/J do by default, and
    /// read an UPDATE's count as "the row exists": MySQL then counts a row
    /// the UPDATE matched but left as it was, and so must this.
    pub fn client_found_rows(&self) -> bool {
        self.client_found_rows
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_client_found_rows(&self, on: bool) {
        self.client_found_rows
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The shared lock manager (engine-wide).
    pub fn lock_manager(&self) -> &Arc<LockManager> {
        &self.locks
    }

    /// The explicit lock this session holds on `table`, if any.
    pub fn held_lock(&self, table: &str) -> Option<LockMode> {
        let held = self.held_locks.lock().unwrap();
        let mut modes = held
            .iter()
            .filter(|g| g.table().eq_ignore_ascii_case(table))
            .map(|g| g.mode());
        let first = modes.next()?;
        Some(if modes.any(|m| m == LockMode::Exclusive) {
            LockMode::Exclusive
        } else {
            first
        })
    }

    /// Whether this session is under `LOCK TABLES`, and so may use only the
    /// tables it locked.
    pub fn holds_table_locks(&self) -> bool {
        !self.held_locks.lock().unwrap().is_empty() && !self.holds_global_read_lock()
    }

    /// Whether this session holds `FLUSH TABLES WITH READ LOCK`, and no
    /// table locks of `LOCK TABLES` besides.
    pub fn holds_global_read_lock(&self) -> bool {
        self.global_read_lock
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether this session holds `FLUSH TABLES WITH READ LOCK`, with or
    /// without table locks of `LOCK TABLES`.
    pub fn under_global_read_lock(&self) -> bool {
        self.holds_global_read_lock() || !self.kept_global_locks.lock().unwrap().is_empty()
    }

    /// `LOCK TABLES` under `FLUSH TABLES WITH READ LOCK`: the global lock is
    /// kept until `UNLOCK TABLES`, and `locks` (READ ones) are the session's
    /// table locks meanwhile, which its statements are checked against.
    pub async fn lock_tables_under_global(&self, locks: &[(String, LockMode)]) -> Result<()> {
        if self.holds_global_read_lock() {
            let global = std::mem::take(&mut *self.held_locks.lock().unwrap());
            *self.kept_global_locks.lock().unwrap() = global;
            self.global_read_lock
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
        self.held_locks.lock().unwrap().clear();
        let mut guards = Vec::with_capacity(locks.len());
        for (table, mode) in locks {
            guards.push(
                self.locks
                    .acquire(
                        table,
                        *mode,
                        true,
                        std::time::Duration::from_secs(10),
                        &self.cancel,
                    )
                    .await?,
            );
        }
        *self.held_locks.lock().unwrap() = guards;
        Ok(())
    }

    /// Have other sessions' writes to `tables` wait until the guards are
    /// dropped, for a statement that rewrites them. Nothing to take where this
    /// session has locked tables itself.
    pub(crate) async fn lock_out_writers(&self, tables: &[String]) -> Result<Vec<LockGuard>> {
        let mut guards = Vec::with_capacity(tables.len());
        if self.holds_table_locks() {
            return Ok(guards);
        }
        for table in tables {
            let wait = std::time::Duration::from_secs(10);
            guards.push(
                self.locks
                    .acquire(table, LockMode::Shared, true, wait, &self.cancel)
                    .await?,
            );
        }
        Ok(guards)
    }

    /// The table `old`, which this session has locked, is called `new` now.
    pub(crate) async fn rename_held_lock(&self, old: &str, new: &str) -> Result<()> {
        let Some(mode) = self.held_lock(old).filter(|_| self.holds_table_locks()) else {
            return Ok(());
        };
        let wait = std::time::Duration::from_secs(10);
        let renamed = self
            .locks
            .acquire(new, mode, true, wait, &self.cancel)
            .await?;
        let mut held = self.held_locks.lock().unwrap();
        held.retain(|guard| !guard.table().eq_ignore_ascii_case(old));
        held.push(renamed);
        Ok(())
    }

    /// Release the table locks of `LOCK TABLES`, not a global read lock, as
    /// a transaction's start does in MySQL.
    pub fn release_table_locks(&self) {
        let global = std::mem::take(&mut *self.kept_global_locks.lock().unwrap());
        if global.is_empty() {
            if !self.holds_global_read_lock() {
                self.held_locks.lock().unwrap().clear();
            }
        } else {
            *self.held_locks.lock().unwrap() = global;
            self.global_read_lock
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// `LOCK TABLES` (or, `global`, `FLUSH TABLES WITH READ LOCK`): release
    /// whatever this session holds, then take every lock, held until `UNLOCK
    /// TABLES` or the session ends. All or nothing: if one cannot be taken, none
    /// is held, as in MySQL.
    pub async fn lock_tables(&self, locks: &[(String, LockMode)], global: bool) -> Result<()> {
        self.unlock_tables();
        let mut guards = Vec::with_capacity(locks.len());
        for (table, mode) in locks {
            guards.push(
                self.locks
                    .acquire(
                        table,
                        *mode,
                        true,
                        std::time::Duration::from_secs(10),
                        &self.cancel,
                    )
                    .await?,
            );
        }
        *self.held_locks.lock().unwrap() = guards;
        self.global_read_lock
            .store(global, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Release all explicit locks held by this session (`UNLOCK TABLES`).
    pub fn unlock_tables(&self) {
        self.held_locks.lock().unwrap().clear();
        self.kept_global_locks.lock().unwrap().clear();
        self.global_read_lock
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Set a session user variable (`@name`).
    /// Record who is connected; the server calls this once the client has
    /// authenticated.
    pub fn set_identity(&self, identity: crate::sessfn::Identity) {
        *self.identity.lock().unwrap_or_else(|e| e.into_inner()) = identity;
        self.logged_in
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.account_gone
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // A new login: its roles are activated by `activate_login_roles`.
        *self
            .role_selection
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self.role_memo.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The tier the login has by itself, before a read-only node caps what the
    /// connection may write: who it is, not what it may do there.
    pub fn login_privilege(&self) -> elyra_core::Privilege {
        *self
            .login_privilege
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_login_privilege(&self, privilege: elyra_core::Privilege) {
        *self
            .login_privilege
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = privilege;
    }

    /// Activate, for the account this session logged in as, every role
    /// granted to it now, as MySQL does at login with
    /// `activate_all_roles_on_login=ON`. A role granted later is not active
    /// here until `SET ROLE` activates it. The server calls this once the
    /// client has authenticated (`set_identity`), and on `COM_CHANGE_USER`.
    ///
    /// If the roles cannot be read, none is active: a session never holds
    /// more than it was granted.
    pub async fn activate_login_roles(&self) {
        let user = self.identity().user;
        let roles = match crate::users::granted_role_ids(self, &user).await {
            Ok(roles) => roles,
            Err(error) => {
                let user = elyra_core::users::id_name(&user);
                tracing::warn!(user, %error, "could not read the roles to activate at login");
                Vec::new()
            }
        };
        self.set_role_selection(&user, RoleSelection::Only(roles));
    }

    /// Take over `old`'s active roles: `COM_RESET_CONNECTION` keeps them in
    /// MySQL, as the account and its login do not change.
    pub fn inherit_roles(&self, old: &Session) {
        let selection = old
            .role_selection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        *self
            .role_selection
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = selection;
        *self.role_memo.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Record `SET ROLE` for `user`: in a stored program that runs as that
    /// account, for the program alone.
    pub fn set_role_selection(&self, user: &str, selection: RoleSelection) {
        if self.in_program(|program| program.id.as_deref() == Some(user)) == Some(true) {
            self.in_program(|program| {
                program.roles = selection;
                program.role_memo = None;
            });
            return;
        }
        *self
            .role_selection
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((user.to_string(), selection));
        *self.role_memo.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Whether `CURRENT_ROLE()` was resolved for `user` at schema generation
    /// `generation` (which a grant, a revoke or a role change anywhere moves
    /// on), and so still holds.
    pub(crate) fn role_memo_holds(&self, user: &str, generation: u64) -> bool {
        let holds = |memo: &RoleMemo| memo.generation == generation && memo.user == user;
        if let Some(held) = self.in_program(|program| program.role_memo.as_ref().is_some_and(holds))
        {
            return held;
        }
        self.role_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|memo| memo.generation == generation && memo.user == user)
    }

    /// Keep what `CURRENT_ROLE()` answers for `user`, read at `generation`.
    pub(crate) fn set_role_memo(&self, user: &str, generation: u64, roles: String) {
        let memo = RoleMemo {
            generation,
            user: user.to_string(),
            roles: roles.into(),
        };
        let mut programs = self.programs.lock().unwrap_or_else(|e| e.into_inner());
        match programs.last_mut() {
            Some(program) => program.role_memo = Some(memo),
            None => {
                *self.role_memo.lock().unwrap_or_else(|e| e.into_inner()) = Some(memo);
            }
        }
    }

    /// What `CURRENT_ROLE()` answers here: the roles active on the session,
    /// as resolved before the statement (`Engine::resolve_current_role`), or
    /// -- in a stored program that runs as its definer -- the definer's.
    pub fn current_role(&self) -> std::sync::Arc<str> {
        if let Some(roles) = self.in_program(|program| {
            let memo = program.role_memo.as_ref();
            memo.map_or_else(|| "NONE".into(), |memo| memo.roles.clone())
        }) {
            return roles;
        }
        self.role_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or_else(|| "NONE".into(), |memo| memo.roles.clone())
    }

    /// Which of `user`'s granted roles count on this session: what `SET ROLE`
    /// chose for that account, or all of them.
    pub fn role_selection(&self, user: &str) -> RoleSelection {
        // Whichever program running is that account's, the innermost first.
        if self
            .definer_depth
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
        {
            let programs = self.programs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(program) = programs
                .iter()
                .rev()
                .find(|p| p.id.as_deref() == Some(user))
            {
                return program.roles.clone();
            }
        }
        match &*self
            .role_selection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
        {
            Some((who, selection)) if who == user => selection.clone(),
            _ => RoleSelection::All,
        }
    }

    /// The instance the session's login is bound to, when it logged in as
    /// `id` and is bound to one ([`crate::Identity::instance`]).
    pub fn login_instance(&self, id: &str) -> Option<u64> {
        let identity = self.identity.lock().unwrap_or_else(|e| e.into_inner());
        if identity.user == id {
            identity.instance
        } else {
            None
        }
    }

    /// Record that the stored account the session logged in as is gone: it
    /// holds nothing of an account stored under its id from now on, even
    /// one created again (another instance).
    pub fn set_account_gone(&self) {
        self.account_gone
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether `id` is the account this session logged in as, found gone
    /// ([`Session::set_account_gone`]).
    pub fn account_gone(&self, id: &str) -> bool {
        self.account_gone.load(std::sync::atomic::Ordering::SeqCst)
            && self.identity.lock().unwrap_or_else(|e| e.into_inner()).user == id
    }

    /// Whether a server logged a client in on this session (see
    /// [`Session::set_identity`]).
    pub fn logged_in(&self) -> bool {
        self.logged_in.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn identity(&self) -> crate::sessfn::Identity {
        self.identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The account `CURRENT_USER()` answers with inside a stored program that
    /// runs as its definer, or `None` outside one.
    pub fn definer(&self) -> Option<std::sync::Arc<str>> {
        self.in_program(|program| program.account.clone())
    }

    /// What `of` says of the innermost stored program that runs as its
    /// definer; `None` outside one.
    fn in_program<T>(&self, of: impl FnOnce(&mut Program) -> T) -> Option<T> {
        if self
            .definer_depth
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
        {
            return None;
        }
        let mut programs = self.programs.lock().unwrap_or_else(|e| e.into_inner());
        programs.last_mut().map(of)
    }

    /// The account statements run as here has roles of its own: always,
    /// but in a program that runs as the server's administrator.
    pub(crate) fn has_roles(&self) -> bool {
        self.in_program(|program| program.id.is_some())
            .unwrap_or(true)
    }

    /// The most a statement may do here, whatever its account holds.
    pub(crate) fn privilege_cap(&self) -> elyra_core::Privilege {
        self.in_program(|program| program.cap)
            .unwrap_or(elyra_core::Privilege::Admin)
    }

    /// Whether what runs is the server's own upkeep ([`Program::upkeep`]).
    pub(crate) fn in_upkeep(&self) -> bool {
        self.in_program(|program| program.upkeep).unwrap_or(false)
    }

    /// The account the statement running runs as, by id: `None` for the
    /// server's own administrator, and an embedded session without one.
    pub(crate) fn acting_account(&self) -> Option<String> {
        if self
            .definer_depth
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
        {
            let programs = self.programs.lock().unwrap_or_else(|e| e.into_inner());
            // One that runs with its caller's rights is that caller.
            for program in programs.iter().rev() {
                if let Some(id) = &program.id {
                    return Some(id.to_string());
                }
                if !program.callers {
                    return None;
                }
            }
        }
        let memo = self.role_memo.lock().unwrap_or_else(|e| e.into_inner());
        memo.as_ref().map(|memo| memo.user.clone())
    }

    /// Whether what runs is a stored program of the server's own
    /// administrator, or of an account configured at startup, which
    /// [`Session::acting_account`] has no id for.
    pub(crate) fn acts_as_server(&self) -> bool {
        let programs = self.programs.lock().unwrap_or_else(|e| e.into_inner());
        programs
            .iter()
            .rev()
            .find(|program| program.id.is_some() || !program.callers)
            .is_some_and(|program| program.id.is_none())
    }

    /// A statement of no account is about to run: what was resolved for the
    /// one before it is not its.
    pub(crate) fn forget_role_memo(&self) {
        if self
            .definer_depth
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
        {
            *self.role_memo.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// `CURRENT_USER()`, the account that creates what is created now.
    pub(crate) fn current_account(&self) -> String {
        self.definer()
            .map_or_else(|| self.identity().account(), |account| account.to_string())
    }

    /// Hold the definer clauses of the statement about to run; `None` clears
    /// them.
    pub fn set_view_clauses(&self, clauses: Option<crate::definer::Clauses>) {
        *self.view_clauses.lock().unwrap_or_else(|e| e.into_inner()) = clauses;
    }

    /// The definer clauses of the statement being run, once.
    pub fn take_view_clauses(&self) -> Option<crate::definer::Clauses> {
        self.view_clauses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Run as `program` until the guard is dropped.
    pub(crate) fn enter_program(&self, program: Program) -> DefinerGuard<'_> {
        let mut programs = self.programs.lock().unwrap_or_else(|e| e.into_inner());
        programs.push(program);
        self.definer_depth
            .store(programs.len(), std::sync::atomic::Ordering::Relaxed);
        DefinerGuard(self)
    }

    pub fn set_user_var(&self, name: &str, value: elyra_core::Value) {
        self.set_user_var_as(name, value, None);
    }

    /// Set a session user variable to a string of `collation`.
    pub(crate) fn set_user_var_as(
        &self,
        name: &str,
        value: elyra_core::Value,
        collation: Option<String>,
    ) {
        self.diagnostics.user_vars().set(name, value, collation);
    }

    /// Forget a session user variable.
    pub fn remove_user_var(&self, name: &str) {
        self.diagnostics.user_vars().remove(name);
    }

    /// Get a session user variable (NULL if unset).
    pub fn user_var(&self, name: &str) -> elyra_core::Value {
        self.diagnostics.user_vars().value(name)
    }

    pub(crate) fn sql_prepared(
        &self,
        name: &str,
    ) -> Option<std::sync::Arc<crate::sqlprepare::SqlPrepared>> {
        self.sql_prepared.lock().unwrap().get(name).cloned()
    }

    pub(crate) fn set_sql_prepared(
        &self,
        name: String,
        stmt: std::sync::Arc<crate::sqlprepare::SqlPrepared>,
    ) {
        self.sql_prepared.lock().unwrap().insert(name, stmt);
    }

    /// Whether there was one to drop.
    pub(crate) fn drop_sql_prepared(&self, name: &str) -> bool {
        self.sql_prepared.lock().unwrap().remove(name).is_some()
    }

    /// Snapshot of all user variables (for substitution).
    pub(crate) fn user_vars_snapshot(&self) -> crate::uservar::UserVars {
        self.diagnostics.user_vars().clone()
    }

    /// Queue an AFTER trigger, for one row, to run after the current DML
    /// statement.
    pub(crate) fn queue_trigger(&self, trigger: crate::trigger::Queued) {
        self.pending_triggers.lock().unwrap().push(trigger);
    }

    /// Take and clear the queued triggers.
    pub(crate) fn take_triggers(&self) -> Vec<crate::trigger::Queued> {
        std::mem::take(&mut *self.pending_triggers.lock().unwrap())
    }

    /// Keep the result sets a `CALL` returned before it failed.
    pub(crate) fn put_partial_results(&self, results: Vec<PartialResult>) {
        if !results.is_empty() {
            *self
                .partial_results
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = results;
        }
    }

    pub(crate) fn take_partial_results(&self) -> Vec<PartialResult> {
        std::mem::take(
            &mut *self
                .partial_results
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// The result sets the last statement, a `CALL`, returned before it
    /// failed, once: MySQL sends them to the client, and then the error.
    pub fn take_results_before_error(&self) -> Vec<crate::QueryResult> {
        self.take_partial_results()
            .into_iter()
            .map(|(schema, rows)| crate::QueryResult::Rows(crate::RowStream::literal(schema, rows)))
            .collect()
    }

    /// Enter a `CALL`; errors if procedure recursion is too deep.
    pub fn enter_call(&self) -> Result<()> {
        use std::sync::atomic::Ordering;
        const MAX_CALL_DEPTH: usize = 32;
        let d = self.call_depth.fetch_add(1, Ordering::SeqCst);
        if d >= MAX_CALL_DEPTH {
            self.call_depth.fetch_sub(1, Ordering::SeqCst);
            return Err(Error::Query("trigger/procedure recursion too deep".into()));
        }
        Ok(())
    }

    /// Enter a call of the stored function `name`. As in MySQL, one that is
    /// being called already, by itself or through another, is error 1424.
    pub(crate) fn enter_function(&self, name: &str) -> Result<FunctionCall<'_>> {
        let functions = || self.functions.lock().unwrap_or_else(|e| e.into_inner());
        if functions()
            .iter()
            .any(|(f, _)| f.eq_ignore_ascii_case(name))
        {
            return Err(Error::Raised(
                1424,
                "Recursive stored functions and triggers are not allowed.".into(),
            ));
        }
        self.enter_call()?;
        let depth = self.call_depth.load(std::sync::atomic::Ordering::SeqCst);
        functions().push((name.to_string(), depth));
        Ok(FunctionCall(self))
    }

    /// Whether what is running was called by a stored function, and not by
    /// a trigger inside it.
    pub(crate) fn in_function(&self) -> bool {
        let functions = self.functions.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, entered)) = functions.last() else {
            return false;
        };
        let depth = self.call_depth.load(std::sync::atomic::Ordering::SeqCst);
        depth - entered <= self.procedures.lock().unwrap().len()
    }

    /// Enter a `CALL` of procedure `name`. As in MySQL, a procedure may run
    /// inside itself `@@max_sp_recursion_depth` times (by default not at
    /// all), and one more is error 1456. Recursion used to go on until the
    /// thread's stack ran out, which aborted the server.
    pub fn enter_procedure(&self, name: &str) -> Result<()> {
        let max = self.max_sp_recursion_depth();
        let running = self
            .procedures
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.eq_ignore_ascii_case(name))
            .count();
        if running > max {
            return Err(Error::Raised(
                1456,
                format!(
                    "Recursive limit {max} (as set by the max_sp_recursion_depth variable) was exceeded for routine {name}"
                ),
            ));
        }
        self.enter_call()?;
        self.procedures.lock().unwrap().push(name.to_string());
        Ok(())
    }

    /// Leave the `CALL` [`Session::enter_procedure`] entered.
    pub fn leave_procedure(&self) {
        self.procedures.lock().unwrap().pop();
        self.leave_call();
    }

    /// Whether a trigger body is running (a procedure it calls included):
    /// more routines are running than procedures.
    pub fn in_trigger(&self) -> bool {
        let depth = self.call_depth.load(std::sync::atomic::Ordering::SeqCst);
        depth > self.procedures.lock().unwrap().len()
    }

    /// Whether a trigger body or a procedure is running.
    pub fn in_routine(&self) -> bool {
        self.call_depth.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Leave a `CALL`.
    pub fn leave_call(&self) {
        self.call_depth
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn set_isolation(&self, level: Isolation) {
        *self.isolation.lock().unwrap() = level;
        *self.transaction_isolation.lock().unwrap() = match level {
            Isolation::Snapshot => "REPEATABLE-READ",
            Isolation::Serializable => "SERIALIZABLE",
        }
        .into();
    }

    pub fn set_transaction_isolation(&self, level: &str) -> Result<()> {
        let canonical = level.trim().replace(' ', "-").to_ascii_uppercase();
        let engine_level = match canonical.as_str() {
            "READ-UNCOMMITTED" | "READ-COMMITTED" | "REPEATABLE-READ" => Isolation::Snapshot,
            "SERIALIZABLE" => Isolation::Serializable,
            _ => {
                return Err(Error::Unsupported(format!(
                    "unsupported transaction isolation level: {level}"
                )))
            }
        };
        *self.isolation.lock().unwrap() = engine_level;
        *self.transaction_isolation.lock().unwrap() = canonical;
        Ok(())
    }

    pub fn transaction_isolation(&self) -> String {
        self.transaction_isolation.lock().unwrap().clone()
    }

    /// Resolve a system variable in this connection's session scope. Variables
    /// not managed by the session retain the server's compatibility defaults.
    pub fn system_var(&self, raw: &str) -> Value {
        let scoped = raw.trim_start_matches("@@").to_ascii_lowercase();
        let (scope, name) = match scoped.split_once('.') {
            Some((scope @ ("session" | "local" | "global"), name)) => (Some(scope), name),
            _ => (None, scoped.as_str()),
        };
        if scope == Some("global") {
            let name = crate::setvar::canonical(name);
            return self
                .globals
                .get(name)
                .unwrap_or_else(|| crate::predicate::system_var(name));
        }
        match name {
            "autocommit" => Value::Int(i64::from(self.autocommit())),
            "sql_mode" => Value::Text(self.sql_mode()),
            "foreign_key_checks" => Value::Int(i64::from(self.foreign_key_checks())),
            "group_concat_max_len" => {
                Value::Int(i64::try_from(self.group_concat_max_len()).unwrap_or(i64::MAX))
            }
            "cte_max_recursion_depth" => {
                Value::Int(i64::try_from(self.cte_max_recursion_depth()).unwrap_or(i64::MAX))
            }
            "max_sp_recursion_depth" => Value::Int(self.max_sp_recursion_depth() as i64),
            "tx_isolation" | "transaction_isolation" => Value::Text(self.transaction_isolation()),
            // The session's mode -- neither a pending SET TRANSACTION one nor the
            // open transaction's, which MySQL does not report here either.
            "tx_read_only" | "transaction_read_only" => {
                Value::Int(i64::from(self.session_read_only()))
            }
            "time_zone" => Value::Text(self.time_zone()),
            // The last statement's: this one cleared them as it started.
            "warning_count" => {
                Value::Int(i64::try_from(self.diagnostics.previous_counts().0).unwrap_or(i64::MAX))
            }
            "error_count" => {
                Value::Int(i64::try_from(self.diagnostics.previous_counts().1).unwrap_or(i64::MAX))
            }
            "max_error_count" => {
                Value::Int(i64::try_from(self.diagnostics.max_error_count()).unwrap_or(i64::MAX))
            }
            "sql_notes" => Value::Int(i64::from(self.diagnostics.sql_notes())),
            "block_encryption_mode" => {
                let mode = usize::from(self.diagnostics.encryption_mode());
                Value::Text(crate::aes::MODES[mode].into())
            }
            _ => {
                let kept = self.kept_vars.lock().unwrap().get(name).cloned();
                kept.unwrap_or_else(|| crate::predicate::system_var(raw))
            }
        }
    }

    /// Whether this session's open transaction has written or deleted a key
    /// under `prefix` (false outside a transaction).
    pub fn txn_touches_prefix(&self, prefix: &[u8]) -> bool {
        let guard = self.txn.lock().unwrap();
        let Some(tx) = guard.as_ref() else {
            return false;
        };
        let under = |k: &Vec<u8>| k.starts_with(prefix);
        tx.puts
            .range(prefix.to_vec()..)
            .next()
            .is_some_and(|(k, _)| under(k))
            || tx
                .deletes
                .range(prefix.to_vec()..)
                .next()
                .is_some_and(under)
    }

    pub fn in_txn(&self) -> bool {
        self.txn.lock().unwrap().is_some()
    }

    /// Whether the open transaction is read-only (`START TRANSACTION READ
    /// ONLY`, or `SET TRANSACTION READ ONLY` before it).
    pub fn in_read_only_txn(&self) -> bool {
        self.txn
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| tx.read_only)
    }

    /// Whether the process-wide schema caches (table definitions, triggers,
    /// the foreign keys that reference a table, other schema keys) answer for
    /// this session as its own reads would.
    ///
    /// Outside a transaction they always do. Inside one they do as long as no
    /// schema change was committed since it began -- its snapshot then holds
    /// the schema they hold -- and it wrote none itself. The caches used to be
    /// skipped in every transaction, and since an autocommit UPDATE or DELETE
    /// runs as one, each of them read the definition of every table in the
    /// database to find the foreign keys referencing its own: with 200 tables
    /// an UPDATE by primary key took 4.6 ms instead of 0.6.
    ///
    /// A SERIALIZABLE transaction reads past them, as it records what it reads.
    pub fn schema_cache_ok(&self) -> bool {
        match self.txn.lock().unwrap().as_ref() {
            None => true,
            Some(tx) => {
                !tx.serializable
                    && !tx.schema_writes
                    && !tx.past_caches
                    && tx.schema_tag == crate::catalog::cache_tag()
            }
        }
    }

    /// Whether what this session read of the schema since `generation` was
    /// loaded may be put in the process-wide caches under it: see
    /// [`elyra_storage::schema_unchanged_since`].
    pub fn may_cache_schema(&self, generation: u64) -> bool {
        self.schema_cache_ok() && elyra_storage::schema_unchanged_since(generation)
    }

    /// Mark statements run from here until the guard drops as the engine's own,
    /// exempt from the implicit commit a user's DDL causes.
    pub(crate) fn internal_statements(&self) -> InternalStatements<'_> {
        self.internal_statements
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        InternalStatements(self)
    }

    /// Whether a statement run now may commit the open transaction implicitly:
    /// a user's statement, not one the engine runs inside its own operation.
    pub(crate) fn implicit_commit_allowed(&self) -> bool {
        self.internal_statements
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
    }

    /// The session's access mode (`@@transaction_read_only`).
    pub fn session_read_only(&self) -> bool {
        self.session_read_only
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_session_read_only(&self, read_only: bool) {
        self.session_read_only
            .store(read_only, std::sync::atomic::Ordering::Relaxed);
    }

    /// `SET TRANSACTION READ ONLY | READ WRITE` without a scope: the next
    /// transaction's access mode. Refused while one is open, as in MySQL.
    pub fn set_next_read_only(&self, read_only: bool) -> Result<()> {
        if self.in_txn() {
            return Err(Error::TransactionInProgress);
        }
        *self.next_read_only.lock().unwrap() = Some(read_only);
        Ok(())
    }

    /// Whether a statement run now is read-only: the open transaction's mode,
    /// or -- for an autocommit statement, which is its own transaction -- the
    /// next-transaction mode if set, else the session's.
    pub fn read_only_now(&self) -> bool {
        if let Some(tx) = self.txn.lock().unwrap().as_ref() {
            return tx.read_only;
        }
        self.next_read_only
            .lock()
            .unwrap()
            .unwrap_or_else(|| self.session_read_only())
    }

    /// An autocommit statement ran as its own transaction: a next-transaction
    /// access mode has now been used. (A statement refused for writing in a
    /// read-only one never started, and leaves it set, as in MySQL.)
    pub fn consume_next_access_unless_implicit(&self) {
        // With autocommit off, the statement opens a real transaction, and
        // `begin` takes the pending mode for it.
        if !self.in_txn() && self.autocommit() {
            self.next_read_only.lock().unwrap().take();
        }
    }

    /// The underlying committed-state handle (used for streaming scans in
    /// autocommit mode only).
    /// The stable, process-unique id of the underlying database (for keying
    /// process-global caches by database).
    pub fn db_id(&self) -> u64 {
        self.db.id()
    }

    pub fn raw_db(&self) -> Db {
        self.db.clone()
    }

    /// The data file path, if known (used to locate the vector-index cache).
    pub fn data_path(&self) -> Option<std::path::PathBuf> {
        self.db.data_path()
    }

    // --- transaction control ---

    pub fn begin(&self) -> Result<()> {
        self.begin_with_access(None)
    }

    /// Start a transaction with an explicit access mode (`START TRANSACTION
    /// READ ONLY | READ WRITE`), or, with `None`, the next-transaction mode if
    /// one is set (it is consumed) and otherwise the session's.
    pub fn begin_with_access(&self, read_only: Option<bool>) -> Result<()> {
        let pending = self.next_read_only.lock().unwrap().take();
        let read_only = read_only
            .or(pending)
            .unwrap_or_else(|| self.session_read_only());
        // Read before the snapshot: a schema change committed in between moves
        // the tag on, and the caches are not used (see `schema_cache_ok`).
        let schema_tag = crate::catalog::cache_tag();
        let snapshot = self.db.snapshot()?;
        let past_caches = self.db.definition_generation().is_none();
        let serializable = *self.isolation.lock().unwrap() == Isolation::Serializable;
        *self.txn.lock().unwrap() = Some(TxnState {
            snapshot,
            read_only,
            puts: BTreeMap::new(),
            deletes: BTreeSet::new(),
            serializable,
            reads: BTreeSet::new(),
            ranges: Vec::new(),
            locked: BTreeSet::new(),
            savepoints: Vec::new(),
            checkpoints: 0,
            undo: Vec::new(),
            undo_mem: 0,
            mem: 0,
            schema_tag,
            schema_writes: false,
            past_caches,
            statement: false,
        });
        Ok(())
    }

    /// Whether the open transaction is read-only; `None` with none open.
    pub(crate) fn transaction_access(&self) -> Option<bool> {
        self.txn.lock().unwrap().as_ref().map(|tx| tx.read_only)
    }

    /// Start the transaction an autocommit statement runs in by itself, to
    /// notice a concurrent write to what it read.
    pub fn begin_statement(&self) -> Result<()> {
        self.begin()?;
        if let Some(tx) = self.txn.lock().unwrap().as_mut() {
            tx.statement = true;
        }
        Ok(())
    }

    /// Whether the open transaction is a statement's own and has nothing
    /// to commit yet: a write committed by itself, atomically, is then the
    /// same as one committed with the transaction.
    pub fn in_empty_statement_txn(&self) -> bool {
        self.txn.lock().unwrap().as_ref().is_some_and(|tx| {
            tx.statement
                && !tx.serializable
                && tx.puts.is_empty()
                && tx.deletes.is_empty()
                && tx.locked.is_empty()
        })
    }

    /// Record rows locked by SELECT ... FOR UPDATE (validated at commit). A
    /// no-op outside a transaction.
    pub fn lock_keys(&self, keys: &[Vec<u8>]) {
        if let Some(tx) = self.txn.lock().unwrap().as_mut() {
            tx.locked.extend(keys.iter().cloned());
        }
    }

    /// Establish (or redefine) a savepoint within the current transaction.
    /// Without one it does nothing, as in MySQL: each statement commits.
    pub fn savepoint(&self, name: &str) -> Result<()> {
        self.begin_implicit_transaction()?;
        let mut g = self.txn.lock().unwrap();
        let Some(tx) = g.as_mut() else {
            return Ok(());
        };
        tx.savepoints
            .retain(|s| !crate::predicate::identifier_eq(&s.name, name));
        tx.savepoints.push(Savepoint {
            name: name.to_string(),
            undo_mark: tx.undo.len(),
            ranges_len: tx.ranges.len(),
        });
        Ok(())
    }

    /// Roll the transaction's buffered state back to a savepoint (which
    /// remains); savepoints established after it are discarded.
    pub fn rollback_to(&self, name: &str) -> Result<()> {
        let mut g = self.txn.lock().unwrap();
        let tx = g.as_mut().ok_or_else(|| no_savepoint(name))?;
        let pos = tx
            .savepoints
            .iter()
            .position(|s| crate::predicate::identifier_eq(&s.name, name))
            .ok_or_else(|| no_savepoint(name))?;
        let mark = tx.savepoints[pos].undo_mark;
        let ranges_len = tx.savepoints[pos].ranges_len;
        rollback_tx_to(tx, mark, ranges_len);
        tx.savepoints.truncate(pos + 1);
        Ok(())
    }

    /// Release (forget) a savepoint and any established after it, without
    /// rolling back.
    pub fn release_savepoint(&self, name: &str) -> Result<()> {
        let mut g = self.txn.lock().unwrap();
        let tx = g.as_mut().ok_or_else(|| no_savepoint(name))?;
        let pos = tx
            .savepoints
            .iter()
            .position(|s| crate::predicate::identifier_eq(&s.name, name))
            .ok_or_else(|| no_savepoint(name))?;
        tx.savepoints.truncate(pos);
        // With no savepoints left, the undo log is no longer needed.
        if tx.savepoints.is_empty() && tx.checkpoints == 0 {
            tx.undo = Vec::new();
            tx.undo_mem = 0;
        }
        Ok(())
    }

    pub(crate) fn transaction_checkpoint(&self) -> Result<TransactionCheckpoint> {
        let mut guard = self.txn.lock().unwrap();
        let tx = guard
            .as_mut()
            .ok_or_else(|| Error::Query("transaction checkpoint outside a transaction".into()))?;
        let checkpoint = TransactionCheckpoint {
            undo_mark: tx.undo.len(),
            ranges_len: tx.ranges.len(),
            savepoints_len: tx.savepoints.len(),
        };
        tx.checkpoints += 1;
        Ok(checkpoint)
    }

    /// Upgrade the active transaction so every subsequently scanned range is
    /// validated at commit. DDL table rewrites need this even under the default
    /// snapshot isolation: otherwise a concurrent insert can land in the old
    /// keyspace after the rewrite's scan and survive the catalog change.
    pub(crate) fn require_serializable_validation(&self) -> Result<()> {
        let mut guard = self.txn.lock().unwrap();
        let transaction = guard
            .as_mut()
            .ok_or_else(|| Error::Query("serializable validation outside a transaction".into()))?;
        transaction.serializable = true;
        Ok(())
    }

    pub(crate) fn release_transaction_checkpoint(
        &self,
        _checkpoint: TransactionCheckpoint,
    ) -> Result<()> {
        let mut guard = self.txn.lock().unwrap();
        let tx = guard
            .as_mut()
            .ok_or_else(|| Error::Query("transaction checkpoint outside a transaction".into()))?;
        tx.checkpoints = tx
            .checkpoints
            .checked_sub(1)
            .ok_or_else(|| Error::Query("no active transaction checkpoint".into()))?;
        if tx.checkpoints == 0 && tx.savepoints.is_empty() {
            tx.undo.clear();
            tx.undo_mem = 0;
        }
        Ok(())
    }

    pub(crate) fn rollback_transaction_checkpoint(
        &self,
        checkpoint: TransactionCheckpoint,
    ) -> Result<()> {
        let mut guard = self.txn.lock().unwrap();
        let tx = guard
            .as_mut()
            .ok_or_else(|| Error::Query("transaction checkpoint outside a transaction".into()))?;
        tx.checkpoints = tx
            .checkpoints
            .checked_sub(1)
            .ok_or_else(|| Error::Query("no active transaction checkpoint".into()))?;
        rollback_tx_to(tx, checkpoint.undo_mark, checkpoint.ranges_len);
        tx.savepoints.truncate(checkpoint.savepoints_len);
        if tx.checkpoints == 0 && tx.savepoints.is_empty() {
            tx.undo.clear();
            tx.undo_mem = 0;
        }
        Ok(())
    }

    /// Keep `def`, loaded when [`elyra_storage::schema_generation`] was `seen`
    /// or later, from being changed while rows laid out by it are committed
    /// outside a transaction. An error when it already has been.
    pub(crate) async fn hold_definition(
        &self,
        def: &crate::catalog::TableDef,
        seen: u64,
    ) -> Result<tokio::sync::RwLockReadGuard<'static, ()>> {
        let held = DEFINITIONS.read().await;
        if elyra_storage::schema_generation() != seen {
            let stored = self.db.multi_get(definition_keys(&def.name)).await?;
            let generation = (def.storage_generation != 0)
                .then(|| def.storage_generation.to_le_bytes().to_vec());
            if stored != [Some(def.encode()?), generation] {
                return Err(definition_changed(&def.name));
            }
        }
        Ok(held)
    }

    /// Refuse to commit rows of a table whose definition is not the one of
    /// the transaction's snapshot any more.
    async fn check_definitions(
        &self,
        snapshot: &elyra_storage::Snapshot,
        keys: impl Iterator<Item = &Vec<u8>>,
    ) -> Result<()> {
        let mut tables: Vec<&[u8]> = Vec::new();
        for table in keys.filter_map(|key| row_table(key)) {
            if !tables.contains(&table) {
                tables.push(table);
            }
        }
        for table in tables {
            let table = String::from_utf8_lossy(table);
            let keys = definition_keys(&table);
            if snapshot.multi_get(&keys)? != self.db.multi_get(keys).await? {
                return Err(definition_changed(&table));
            }
        }
        Ok(())
    }

    pub async fn commit(&self) -> Result<()> {
        let result = self.commit_staged().await;
        self.end_txn_temp_tables(result.is_ok());
        result
    }

    async fn commit_staged(&self) -> Result<()> {
        // COMMIT ends the "next transaction" a SET TRANSACTION was aimed at,
        // even with none open (as MySQL does).
        self.next_read_only.lock().unwrap().take();
        let staged = self.txn.lock().unwrap().take();
        let Some(tx) = staged else { return Ok(()) };
        let TxnState {
            snapshot,
            read_only: _,
            puts,
            deletes,
            serializable,
            reads,
            ranges,
            locked,
            savepoints: _,
            checkpoints: _,
            undo: _,
            mem: _,
            undo_mem: _,
            schema_tag,
            schema_writes: _,
            past_caches: _,
            statement: _,
        } = tx;
        // Nothing written, nothing locked, no reads to validate: there is
        // nothing to commit. Such a COMMIT used to go through the write path
        // all the same -- in a cluster, a Raft entry (and its sync) for every
        // read-only transaction, and on a follower, which may not propose, an
        // error ("not the leader") for a transaction that only read.
        if puts.is_empty() && deletes.is_empty() && locked.is_empty() && !serializable {
            return Ok(());
        }
        let catalog_changed = puts.keys().any(|key| changes_schema(key))
            || deletes.iter().any(|key| changes_schema(key));

        let (_shared, _exclusive);
        if catalog_changed {
            _exclusive = DEFINITIONS.write().await;
        } else {
            _shared = DEFINITIONS.read().await;
        }
        if elyra_storage::schema_generation() != schema_tag.1 {
            self.check_definitions(&snapshot, puts.keys().chain(&deletes))
                .await?;
        }

        let ranges = if serializable {
            coalesce_ranges(ranges)
        } else {
            ranges
        };

        // Keys to validate = written keys, plus (serializable) read keys.
        // Per-table monotonic counters (`meta::…`) are excluded: they are bumped
        // by every write and would cause false conflicts between transactions on
        // the same table; real row collisions are still caught via data keys.
        let range_covers = |key: &[u8]| {
            serializable
                && ranges.iter().any(|(start, end)| {
                    start.as_slice() <= key && end.as_ref().is_none_or(|end| key < end.as_slice())
                })
        };
        let mut keyset: BTreeSet<Vec<u8>> = BTreeSet::new();
        keyset.extend(
            puts.keys()
                .filter(|key| !is_meta(key) && !range_covers(key))
                .cloned(),
        );
        keyset.extend(
            deletes
                .iter()
                .filter(|key| !is_meta(key) && !range_covers(key))
                .cloned(),
        );
        // Explicitly locked keys include table write-sequence metadata used by
        // shadow rewrites to detect any concurrent table mutation.
        keyset.extend(locked.iter().cloned());
        if serializable {
            keyset.extend(reads.iter().filter(|k| !is_meta(k)).cloned());
        }
        let keys: Vec<Vec<u8>> = keyset.into_iter().collect();
        let snap = snapshot.clone();
        let kq = keys.clone();
        let snap_vals = spawn(move || snap.multi_get(&kq)).await?;
        let expected: Vec<(Vec<u8>, Option<Vec<u8>>)> = keys.into_iter().zip(snap_vals).collect();

        // Serializable: snapshot content of each scanned range, validated at
        // commit to detect phantoms / concurrent range changes.
        let mut range_snaps: Vec<RangeSnapshot> = Vec::new();
        if serializable {
            // SERIALIZABLE validates every scanned range by re-reading it at
            // commit, so the read set is materialized. Bound that memory: refuse
            // (fail-safe, never silently miss a phantom) a range larger than
            // `ELYRASQL_SERIALIZABLE_MAX_RANGE` rather than risk OOM.
            let cap = serializable_max_range();
            for (start, end) in ranges {
                let snap = snapshot.clone();
                let (s, e) = (start.clone(), end.clone());
                let limit = cap.saturating_add(1);
                let content = spawn(move || snap.scan_range(&s, e.as_deref(), limit)).await?;
                if content.len() > cap {
                    // Transaction was already cleared above -> this aborts it.
                    return Err(Error::Query(format!(
                        "SERIALIZABLE commit read a range of over {cap} rows; narrow the \
                         predicate, raise ELYRASQL_SERIALIZABLE_MAX_RANGE, or use a lower \
                         isolation level"
                    )));
                }
                range_snaps.push(RangeSnapshot {
                    start,
                    end,
                    content,
                });
            }
        }

        let put_vec: Vec<(Vec<u8>, Vec<u8>)> = puts.into_iter().collect();
        let del_vec: Vec<Vec<u8>> = deletes.into_iter().collect();
        let forget: Vec<Vec<u8>> = del_vec
            .iter()
            .filter(|k| k.starts_with(b"meta::autoinc::") || k.starts_with(b"meta::rowid::"))
            .cloned()
            .collect();
        // On conflict the transaction is already cleared above -> aborted.
        let result = self
            .db
            .commit_validated(
                Validation {
                    keys: expected,
                    ranges: range_snaps,
                },
                put_vec,
                del_vec,
            )
            .await;
        if result.is_ok() {
            crate::idalloc::forget_deleted(self.db_id(), &forget);
        }
        if result.is_ok() && catalog_changed {
            crate::catalog::bump_epoch();
        }
        result
    }

    pub fn rollback(&self) {
        self.next_read_only.lock().unwrap().take();
        *self.txn.lock().unwrap() = None;
        self.end_txn_temp_tables(false);
    }

    // --- reads (snapshot + overlay when in a transaction) ---

    pub async fn get(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>> {
        let snapshot = {
            let mut guard = self.txn.lock().unwrap();
            match guard.as_mut() {
                None => None,
                Some(tx) => {
                    if tx.serializable && !is_meta(&key) {
                        tx.reads.insert(key.clone());
                    }
                    if tx.deletes.contains(&key) {
                        return Ok(None);
                    }
                    if let Some(v) = tx.puts.get(&key) {
                        return Ok(Some(v.clone()));
                    }
                    Some(tx.snapshot.clone())
                }
            }
        };
        // In place, as `Db::get` reads: one key is a few microseconds.
        match snapshot {
            Some(snap) => elyra_storage::read_in_place(|| snap.get(&key)),
            None => self.db.get(key).await,
        }
    }

    pub async fn multi_get(&self, keys: Vec<Vec<u8>>) -> Result<Vec<Option<Vec<u8>>>> {
        self.have_read(keys.len()).await;
        let snapshot = {
            let mut guard = self.txn.lock().unwrap();
            match guard.as_mut() {
                None => None,
                Some(tx) => {
                    if tx.serializable {
                        for k in &keys {
                            if !is_meta(k) {
                                tx.reads.insert(k.clone());
                            }
                        }
                    }
                    // Resolve overlay hits; collect misses for the snapshot.
                    let mut result: Vec<Option<Vec<u8>>> = Vec::with_capacity(keys.len());
                    let mut misses: Vec<(usize, Vec<u8>)> = Vec::new();
                    for (i, k) in keys.iter().enumerate() {
                        if tx.deletes.contains(k) {
                            result.push(None);
                        } else if let Some(v) = tx.puts.get(k) {
                            result.push(Some(v.clone()));
                        } else {
                            result.push(None);
                            misses.push((i, k.clone()));
                        }
                    }
                    Some((tx.snapshot.clone(), result, misses))
                }
            }
        };
        match snapshot {
            None => self.db.multi_get(keys).await,
            Some((snap, mut result, misses)) => {
                if misses.is_empty() {
                    return Ok(result);
                }
                let miss_keys: Vec<Vec<u8>> = misses.iter().map(|(_, k)| k.clone()).collect();
                // As `Db::multi_get` reads: a few keys in place, more on the
                // blocking pool. Every read here went to the pool, even when
                // the transaction's own writes answered all of it.
                let fetched = if miss_keys.len() <= 64 {
                    elyra_storage::read_batch_in_place(|| snap.multi_get(&miss_keys))?
                } else {
                    spawn(move || snap.multi_get(&miss_keys)).await?
                };
                for ((i, _), v) in misses.into_iter().zip(fetched) {
                    result[i] = v;
                }
                Ok(result)
            }
        }
    }

    pub async fn scan_range(
        &self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let rows = if self.in_txn() {
            // Boxed: every read's future holds this one.
            Box::pin(self.scan_range_in_txn(start, end, limit)).await?
        } else {
            self.db.scan_range(start, end, limit).await?
        };
        self.have_read(rows.len()).await;
        Ok(rows)
    }

    async fn scan_range_in_txn(
        &self,
        mut start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let first = start.clone();
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        loop {
            // The snapshot, and the first of the transaction's own writes in
            // [start, end): up to `bound`, if there are more. Taking all of
            // them for every batch made a scan over many rows the
            // transaction wrote quadratic.
            let wanted = limit - out.len();
            let mut bound: Option<Vec<u8>> = None;
            let plan = match self.txn.lock().unwrap().as_mut() {
                None => None,
                Some(tx) => {
                    let most = wanted.max(1024);
                    let in_range = |k: &Vec<u8>| end.as_ref().is_none_or(|e| k < e);
                    let puts = tx.puts.range(start.clone()..).take_while(|p| in_range(p.0));
                    let deletes = tx
                        .deletes
                        .range(start.clone()..)
                        .take_while(|k| in_range(k));
                    let mut overlay: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();
                    let mut taken = 0;
                    for (k, v) in puts.take(most) {
                        overlay.insert(k.clone(), Some(v.clone()));
                        taken += 1;
                    }
                    if taken == most {
                        bound = overlay.last_key_value().map(|(k, _)| k.clone());
                    }
                    let mut last = None;
                    taken = 0;
                    for k in deletes.take(most) {
                        overlay.insert(k.clone(), None);
                        last = Some(k);
                        taken += 1;
                    }
                    if taken == most && bound.as_ref().is_none_or(|b| last.is_some_and(|k| k < b)) {
                        bound = last.cloned();
                    }
                    Some((tx.snapshot.clone(), overlay))
                }
            };
            let Some((snap, mut overlay)) = plan else {
                return self.db.scan_range(start, end, limit).await;
            };
            // The first key after `bound`.
            let next = bound.map(|mut key| {
                key.push(0);
                key
            });
            if let Some(next) = &next {
                overlay.split_off(next);
            }
            let until = next.clone().or_else(|| end.clone());
            let rows = spawn(move || {
                merge_overlay(
                    |from, n| snap.scan_range(from, until.as_deref(), n),
                    start,
                    &overlay,
                    wanted,
                )
            })
            .await?;
            out.extend(rows);
            match next {
                Some(next) if out.len() < limit => start = next,
                _ => break,
            }
        }
        // What was read, for phantom validation: to the last row, if there
        // were as many as asked for.
        let read_to = match out.last() {
            Some((last, _)) if out.len() >= limit => {
                let mut next = last.clone();
                next.push(0);
                Some(next)
            }
            _ => end,
        };
        self.record_range(first, read_to);
        Ok(out)
    }

    /// Record a range a serializable transaction has read, to validate when it
    /// commits.
    fn record_range(&self, start: Vec<u8>, end: Option<Vec<u8>>) {
        let mut txn = self.txn.lock().unwrap();
        let Some(tx) = txn.as_mut().filter(|tx| tx.serializable) else {
            return;
        };
        if is_meta(&start) {
            return;
        }
        // The batches of one scan are one range, whose size is limited.
        match tx.ranges.last_mut() {
            Some((_, last)) if last.as_ref() == Some(&start) => *last = end,
            Some((first, _)) if end.as_ref() == Some(first) => *first = start,
            _ => tx.ranges.push((start, end)),
        }
    }

    /// The last `limit` pairs of `[start, end)`, from its end.
    pub async fn scan_range_rev(
        &self,
        start: Vec<u8>,
        end: Vec<u8>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        if !self.in_txn() {
            let rows = self.db.scan_range_rev(start, end, limit).await?;
            self.have_read(rows.len()).await;
            return Ok(rows);
        }
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        // What is left to read: below it.
        let mut below = end.clone();
        while out.len() < limit && start < below {
            // As in `scan_range_in_txn`: the snapshot, and the last of the
            // transaction's own writes, down to `from`.
            let wanted = limit - out.len();
            let mut from = start.clone();
            let mut overlay: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();
            let snapshot = self.txn.lock().unwrap().as_ref().map(|tx| {
                let most = wanted.max(1024);
                let range = start.clone()..below.clone();
                for (at, (k, v)) in tx.puts.range(range.clone()).rev().enumerate() {
                    overlay.insert(k.clone(), Some(v.clone()));
                    if at + 1 == most {
                        from = k.clone();
                        break;
                    }
                }
                for (at, k) in tx.deletes.range(range).rev().enumerate() {
                    overlay.insert(k.clone(), None);
                    if at + 1 == most {
                        from = from.clone().max(k.clone());
                        break;
                    }
                }
                tx.snapshot.clone()
            });
            let Some(snapshot) = snapshot else {
                return self.db.scan_range_rev(start, end, limit).await;
            };
            let (lowest, above) = (from.clone(), below.clone());
            let committed = spawn(move || snapshot.scan_range_rev(&lowest, &above, wanted)).await?;
            if committed.len() == wanted {
                from = committed[wanted - 1].0.clone();
            }
            let mut window: BTreeMap<Vec<u8>, Vec<u8>> = committed.into_iter().collect();
            for (k, v) in overlay.split_off(&from) {
                match v {
                    Some(v) => window.insert(k, v),
                    None => window.remove(&k),
                };
            }
            out.extend(window.into_iter().rev().take(wanted));
            below = from;
        }
        let read_from = match out.last() {
            Some((last, _)) if out.len() >= limit => last.clone(),
            _ => start,
        };
        self.record_range(read_from, Some(end));
        self.have_read(out.len()).await;
        Ok(out)
    }

    /// [`Session::scan_batch`], for a loop that reads through the rows of a
    /// statement: it ends here when the statement is to stop. Not for what
    /// cleans up after one, nor for reads after its write is committed.
    pub async fn statement_batch(
        &self,
        prefix: Vec<u8>,
        after: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.check_stopped()?;
        self.scan_batch(prefix, after, limit).await
    }

    pub async fn scan_batch(
        &self,
        prefix: Vec<u8>,
        after: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        if !self.in_txn() {
            let rows = self.db.scan_batch(prefix, after, limit).await?;
            self.have_read(rows.len()).await;
            return Ok(rows);
        }
        let start = match after {
            Some(a) => {
                let mut k = a;
                k.push(0);
                k
            }
            None => prefix.clone(),
        };
        let end = prefix_upper_bound(&prefix);
        self.scan_range(start, Some(end), limit).await
    }

    // --- writes (buffered when in a transaction) ---

    pub async fn commit_write(
        &self,
        puts: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    ) -> Result<()> {
        // Any write to a `catalog::` key changes a table definition; bump the
        // catalog epoch so cached TableDefs are refreshed. Bump eagerly for
        // transactional visibility and again after a successful storage commit,
        // closing the window where another session could cache the old schema.
        let catalog_changed = puts.iter().any(|(k, _)| changes_schema(k))
            || deletes.iter().any(|k| changes_schema(k));
        if catalog_changed {
            crate::catalog::bump_epoch();
        }
        {
            let mut guard = self.txn.lock().unwrap();
            if let Some(tx) = guard.as_mut() {
                if !tx.schema_writes {
                    let schema = |k: &[u8]| {
                        elyra_storage::SCHEMA_PREFIXES
                            .iter()
                            .any(|p| k.starts_with(p))
                    };
                    tx.schema_writes =
                        deletes.iter().any(|k| schema(k)) || puts.iter().any(|(k, _)| schema(k));
                }
                let budget = txn_max_bytes();
                let logging = !tx.savepoints.is_empty() || tx.checkpoints > 0;
                // Match the storage-layer write order: deletes first, then
                // puts. An unchanged index entry can occur in both collections
                // during UPDATE, and the replacement must remain visible.
                for k in deletes {
                    let klen = k.len();
                    if logging {
                        let entry = UndoEntry {
                            prev_put: tx.puts.get(&k).cloned(),
                            prev_deleted: tx.deletes.contains(&k),
                            key: k.clone(),
                        };
                        let bytes = undo_entry_size(&entry);
                        if tx.mem + tx.undo_mem + bytes > budget {
                            return Err(txn_overflow(budget));
                        }
                        tx.undo_mem += bytes;
                        tx.undo.push(entry);
                    }
                    if let Some(old) = tx.puts.remove(&k) {
                        tx.mem -= klen + old.len();
                    }
                    if tx.deletes.insert(k) {
                        tx.mem += klen;
                    }
                    if tx.mem + tx.undo_mem > budget {
                        return Err(txn_overflow(budget));
                    }
                }
                for (k, v) in puts {
                    if logging {
                        let entry = UndoEntry {
                            prev_put: tx.puts.get(&k).cloned(),
                            prev_deleted: tx.deletes.contains(&k),
                            key: k.clone(),
                        };
                        let bytes = undo_entry_size(&entry);
                        if tx.mem + tx.undo_mem + bytes > budget {
                            return Err(txn_overflow(budget));
                        }
                        tx.undo_mem += bytes;
                        tx.undo.push(entry);
                    }
                    if let Some(old) = tx.puts.get(&k) {
                        tx.mem -= k.len() + old.len();
                    }
                    if tx.deletes.remove(&k) {
                        tx.mem -= k.len();
                    }
                    tx.mem += k.len() + v.len();
                    tx.puts.insert(k, v);
                    if tx.mem + tx.undo_mem > budget {
                        return Err(txn_overflow(budget));
                    }
                }
                return Ok(());
            }
        }
        let forget: Vec<Vec<u8>> = deletes
            .iter()
            .filter(|k| k.starts_with(b"meta::autoinc::") || k.starts_with(b"meta::rowid::"))
            .cloned()
            .collect();
        let _exclusive = match catalog_changed {
            true => Some(DEFINITIONS.write().await),
            false => None,
        };
        let result = self.db.commit(puts, deletes).await;
        if result.is_ok() {
            crate::idalloc::forget_deleted(self.db_id(), &forget);
        }
        if result.is_ok() && catalog_changed {
            crate::catalog::bump_epoch();
        }
        result
    }
}

/// The first `limit` rows from `start` of the snapshot as a transaction sees it:
/// committed rows with its overlay applied (puts override, deletes remove).
///
/// `fetch(from, n)` reads up to `n` committed rows from `from`, in key order.
/// Callers treat a short result as the end of the range, so this must return
/// `limit` rows whenever that many exist: when the overlay deletes rows from a
/// committed window, it reads the next window rather than returning short.
/// Only overlay entries inside the window read so far are merged: an overlay
/// put past it would otherwise land in the result ahead of the committed rows
/// that precede it, and the next batch, starting after that put, would skip them.
fn merge_overlay<F>(
    mut fetch: F,
    start: Vec<u8>,
    overlay: &BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    limit: usize,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>>
where
    F: FnMut(&[u8], usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>>,
{
    use std::ops::Bound;
    let mut out = Vec::new();
    if limit == 0 {
        return Ok(out);
    }
    let mut from = start;
    loop {
        let committed = fetch(&from, limit)?;
        let exhausted = committed.len() < limit;
        // The window is [from, last committed key] -- or everything from
        // `from` once the snapshot has no more rows.
        let last = (!exhausted).then(|| committed[committed.len() - 1].0.clone());
        let upper = match &last {
            Some(last) => Bound::Included(last.as_slice()),
            None => Bound::Unbounded,
        };
        let mut window: BTreeMap<Vec<u8>, Vec<u8>> = committed.into_iter().collect();
        for (k, v) in overlay.range::<[u8], _>((Bound::Included(from.as_slice()), upper)) {
            match v {
                Some(val) => window.insert(k.clone(), val.clone()),
                None => window.remove(k),
            };
        }
        out.extend(window);
        match last {
            Some(mut last) if out.len() < limit => {
                last.push(0);
                from = last;
            }
            _ => {
                out.truncate(limit);
                return Ok(out);
            }
        }
    }
}

fn prefix_upper_bound(prefix: &[u8]) -> Vec<u8> {
    let mut end = prefix.to_vec();
    while let Some(last) = end.last().copied() {
        if last < 0xFF {
            *end.last_mut().unwrap() = last + 1;
            return end;
        }
        end.pop();
    }
    end
}

/// The statement of `cancel` has read `rows` rows at once: many make it a long
/// one, which leaves its worker to the others from its next poll on (see
/// `exec::statement_bound`): that is now, before it goes over these rows.
pub(crate) async fn have_read(cancel: &elyra_core::cancel::QueryCancel, rows: usize) {
    if rows >= elyra_core::cancel::CHECK_INTERVAL as usize && cancel.long() {
        tokio::task::yield_now().await;
    }
}

async fn spawn<F, T>(f: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    // The statement's diagnostics area goes along: a filter a read
    // evaluates there raises its warnings in it.
    crate::diag::spawn_blocking(f)
        .await
        .map_err(|e| Error::Storage(format!("snapshot read failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::{coalesce_ranges, merge_overlay};
    use std::collections::BTreeMap;

    fn bytes(value: &str) -> Vec<u8> {
        value.as_bytes().to_vec()
    }

    #[test]
    fn coalesces_overlapping_and_adjacent_ranges() {
        let ranges = vec![
            (bytes("m"), Some(bytes("p"))),
            (bytes("a"), Some(bytes("d"))),
            (bytes("c"), Some(bytes("f"))),
            (bytes("f"), Some(bytes("h"))),
            (bytes("n"), Some(bytes("o"))),
        ];

        assert_eq!(
            coalesce_ranges(ranges),
            vec![
                (bytes("a"), Some(bytes("h"))),
                (bytes("m"), Some(bytes("p"))),
            ]
        );
    }

    #[test]
    fn coalescing_preserves_nested_disjoint_and_unbounded_ranges() {
        let ranges = vec![
            (bytes("z"), Some(bytes("zz"))),
            (bytes("b"), Some(bytes("c"))),
            (bytes("a"), Some(bytes("e"))),
            (bytes("x"), None),
            (bytes("y"), Some(bytes("yz"))),
        ];

        assert_eq!(
            coalesce_ranges(ranges),
            vec![(bytes("a"), Some(bytes("e"))), (bytes("x"), None)]
        );
    }

    /// Committed keys `k00`..`k{n-1}`, each valued by its own key.
    fn committed(n: usize) -> BTreeMap<Vec<u8>, Vec<u8>> {
        (0..n)
            .map(|i| (bytes(&format!("k{i:02}")), bytes(&format!("k{i:02}"))))
            .collect()
    }

    /// Scan the whole range in batches of `limit`, the way the executor does:
    /// continue after the last key, stop at the first short batch.
    fn scan_all(
        rows: &BTreeMap<Vec<u8>, Vec<u8>>,
        overlay: &BTreeMap<Vec<u8>, Option<Vec<u8>>>,
        limit: usize,
    ) -> Vec<String> {
        let fetch = |from: &[u8], n: usize| {
            Ok(rows
                .range::<[u8], _>((std::ops::Bound::Included(from), std::ops::Bound::Unbounded))
                .take(n)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect())
        };
        let mut out = Vec::new();
        let mut from = bytes("k");
        loop {
            let batch = merge_overlay(fetch, from.clone(), overlay, limit).unwrap();
            let last = batch.len() < limit;
            out.extend(
                batch
                    .iter()
                    .map(|(k, _)| String::from_utf8(k.clone()).unwrap()),
            );
            match batch.last() {
                Some((k, _)) if !last => {
                    from = k.clone();
                    from.push(0);
                }
                _ => return out,
            }
        }
    }

    fn keys(range: std::ops::Range<usize>) -> Vec<String> {
        range.map(|i| format!("k{i:02}")).collect()
    }

    #[test]
    fn deleted_rows_do_not_end_the_scan() {
        let rows = committed(20);
        let overlay = BTreeMap::from([(bytes("k00"), None), (bytes("k01"), None)]);
        let mut want = keys(2..20);
        assert_eq!(scan_all(&rows, &overlay, 4), want);
        // A window emptied entirely by deletes is skipped too.
        let overlay: BTreeMap<_, _> = (0..8).map(|i| (bytes(&format!("k{i:02}")), None)).collect();
        want = keys(8..20);
        assert_eq!(scan_all(&rows, &overlay, 4), want);
    }

    #[test]
    fn a_put_past_the_window_waits_for_its_turn() {
        let rows = committed(20);
        let overlay = BTreeMap::from([(bytes("k00"), None), (bytes("k50"), Some(bytes("new")))]);
        let mut want = keys(1..20);
        want.push("k50".into());
        assert_eq!(scan_all(&rows, &overlay, 4), want);
    }

    #[test]
    fn puts_and_deletes_merge_in_key_order() {
        let rows = committed(6);
        let overlay = BTreeMap::from([
            (bytes("k01"), None),
            (bytes("k02"), Some(bytes("changed"))),
            (bytes("k03x"), Some(bytes("inserted"))),
        ]);
        assert_eq!(
            scan_all(&rows, &overlay, 2),
            ["k00", "k02", "k03", "k03x", "k04", "k05"]
        );
        assert_eq!(scan_all(&rows, &overlay, 100), scan_all(&rows, &overlay, 2));
    }
}

/// Parse MySQL's `[+-]HH:MM` time-zone offset to signed minutes.
///
/// MySQL accepts hours with one or two digits and bounds the range to
/// ±14:00. Anything else is not an offset (it may still be a named zone).
fn parse_utc_offset_minutes(zone: &str) -> Option<i32> {
    let (sign, rest) = match zone.as_bytes().first()? {
        b'+' => (1, &zone[1..]),
        b'-' => (-1, &zone[1..]),
        _ => return None,
    };
    let (hours, minutes) = rest.split_once(':')?;
    if hours.is_empty() || hours.len() > 2 || minutes.len() != 2 {
        return None;
    }
    let hours: i32 = hours.parse().ok()?;
    let minutes: i32 = minutes.parse().ok()?;
    if hours > 14 || minutes > 59 || (hours == 14 && minutes > 0) {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

#[cfg(test)]
mod sql_mode_tests {
    use super::Session;

    fn session() -> Session {
        let db = elyra_storage::Db::in_memory().unwrap();
        Session::new(db, std::sync::Arc::new(crate::lockmgr::LockManager::new()))
    }

    /// A mode list is a set: appending a flag that is already present must not
    /// store it twice. This is exactly what sqlx's connect statement does.
    #[test]
    fn appending_an_existing_mode_does_not_duplicate_it() {
        let s = session();
        s.set_sql_mode(
            "STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION,PIPES_AS_CONCAT,NO_ENGINE_SUBSTITUTION"
                .into(),
        );
        assert_eq!(
            s.sql_mode(),
            "STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION,PIPES_AS_CONCAT"
        );
    }

    #[test]
    fn dedup_is_case_insensitive_and_keeps_the_first_spelling() {
        let s = session();
        s.set_sql_mode("ansi_quotes, ANSI_QUOTES ,Ansi_Quotes".into());
        assert_eq!(s.sql_mode(), "ansi_quotes");
        assert!(s.ansi_quotes(), "the flag must still be recognised");
    }

    #[test]
    fn empty_items_are_dropped() {
        // `CONCAT('', ',STRICT_TRANS_TABLES')` on an empty starting mode.
        let s = session();
        s.set_sql_mode(",STRICT_TRANS_TABLES,,".into());
        assert_eq!(s.sql_mode(), "STRICT_TRANS_TABLES");
        assert!(s.strict_sql_mode());
        s.set_sql_mode(String::new());
        assert_eq!(s.sql_mode(), "");
        assert!(!s.strict_sql_mode());
    }
}

#[cfg(test)]
mod time_zone_tests {
    use super::parse_utc_offset_minutes;

    #[test]
    fn offsets_parse_the_way_mysql_spells_them() {
        assert_eq!(parse_utc_offset_minutes("+00:00"), Some(0));
        assert_eq!(parse_utc_offset_minutes("-00:00"), Some(0));
        assert_eq!(parse_utc_offset_minutes("+0:00"), Some(0));
        assert_eq!(parse_utc_offset_minutes("+02:00"), Some(120));
        assert_eq!(parse_utc_offset_minutes("-05:30"), Some(-330));
        assert_eq!(
            parse_utc_offset_minutes("+14:00"),
            Some(840),
            "MySQL's upper bound"
        );
    }

    #[test]
    fn non_offsets_are_not_offsets() {
        for bad in [
            "+14:01", "+15:00", "+2", "02:00", "UTC", "SYSTEM", "+ab:cd", "+00:60", "",
        ] {
            assert_eq!(parse_utc_offset_minutes(bad), None, "{bad:?}");
        }
    }
}

#[cfg(test)]
mod own_writes_tests {
    use super::Session;

    /// A transaction's scan over more of its own writes than one part of the
    /// scan takes in gives every row once, in order.
    #[tokio::test]
    async fn a_scan_reads_a_transactions_own_writes_in_parts() {
        let db = elyra_storage::Db::in_memory().unwrap();
        let session = Session::new(
            db.clone(),
            std::sync::Arc::new(crate::lockmgr::LockManager::new()),
        );
        let key = |i: u32| format!("data::t::{i:06}").into_bytes();
        // Runs of rows that are committed, added, replaced and deleted, some
        // of them longer than a part.
        let state = |i: u32| match i % 9000 {
            0..=2999 => (true, false, i.is_multiple_of(7)),
            3000..=5999 => (i.is_multiple_of(2), !i.is_multiple_of(3), false),
            _ => (true, i % 1500 < 20, i % 1500 >= 20),
        };
        let (mut committed, mut puts, mut deletes) = (Vec::new(), Vec::new(), Vec::new());
        let mut want = Vec::new();
        for i in 0..18_000 {
            let (is_committed, is_put, is_deleted) = state(i);
            if is_committed {
                committed.push((key(i), b"old".to_vec()));
            }
            if is_put {
                puts.push((key(i), b"new".to_vec()));
            }
            if is_deleted {
                deletes.push(key(i));
            }
            if is_put {
                want.push((key(i), b"new".to_vec()));
            } else if is_committed && !is_deleted {
                want.push((key(i), b"old".to_vec()));
            }
        }
        db.commit(committed, vec![]).await.unwrap();
        session.begin().unwrap();
        session.commit_write(puts, deletes).await.unwrap();
        for limit in [7, 1000, 1024, 4096, 100_000] {
            let mut got = Vec::new();
            let mut after = None;
            loop {
                let batch = session
                    .scan_batch(b"data::t::".to_vec(), after, limit)
                    .await
                    .unwrap();
                after = batch.last().map(|(key, _)| key.clone());
                let short = batch.len() < limit;
                got.extend(batch);
                if short {
                    break;
                }
            }
            assert!(got == want, "in batches of {limit}");
        }
    }
}

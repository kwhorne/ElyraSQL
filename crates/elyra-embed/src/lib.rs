//! Embedded ElyraSQL — the engine as an in-process library.
//!
//! [`Database`] opens an `.edb` file directly: no server process, no socket and
//! no MySQL wire protocol. The SQL semantics are identical to the server's
//! because it is the same engine — `elyra-engine` depends on `elyra-core`,
//! `elyra-storage`, `elyra-vector` and `elyra-olap`, and on nothing above them.
//! A file written here opens in `elyrasql serve`, and the other way round.
//!
//! ```no_run
//! use elyra_embed::{Database, Value};
//!
//! let db = Database::temporary()?;
//! let conn = db.connect();
//! conn.execute("CREATE TABLE t (id INT PRIMARY KEY, name TEXT)")?;
//! conn.execute("INSERT INTO t VALUES (1, 'Ada')")?;
//!
//! let rows = conn.query("SELECT name FROM t")?;
//! assert_eq!(rows.rows[0][0], Value::Text("Ada".into()));
//! # Ok::<(), elyra_embed::Error>(())
//! ```
//!
//! # Everything here blocks
//!
//! The engine is async, and its reads go through `spawn_blocking`, so it needs a
//! Tokio runtime with a blocking pool. This crate owns one so a caller does not
//! have to: every method drives it with `block_on` and returns a plain value.
//!
//! The consequence is that these methods must **not** be called from inside an
//! async context — `block_on` panics when a runtime is already entered on the
//! thread. Rather than panic, every entry point checks for an ambient runtime
//! and returns [`Error::Unsupported`]. Async callers should use `elyra-engine`
//! directly; it is a normal async API and this crate adds nothing they need.
//!
//! # Rendering values
//!
//! [`Value`] carries the engine's own representation — `Decimal` is an unscaled
//! integer and a scale, `Date` is a day count. To print a value the way a
//! `mysql` client would, use `Value::to_wire_string`, which is the exact
//! rendering the server sends over the text protocol (`None` for SQL NULL).
//!
//! # One writer per file
//!
//! The database file is locked exclusively, so one process holds it at a time —
//! the same rule SQLite's single-writer model follows. Opening a file another
//! live handle holds fails with [`Error::StorageLocked`].
//!
//! Closing is deterministic: the file is closed when the [`Database`] and every
//! [`Connection`] from it are dropped, and the last of them to go waits for the
//! storage writer to release it, so reopening the same path immediately
//! afterwards is safe rather than a race. A `Connection` may outlive its
//! `Database`; the file (and a [`Database::temporary`] one's deletion) waits
//! for it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use elyra_engine::{Engine, RowStream, Session};
use elyra_storage::Db;
use tokio::runtime::Runtime;

pub use elyra_core::{Collation, ColumnDef, ColumnType, Error, Privilege, Result, Schema, Value};

/// How long [`Database::open`] retries while the file is held by *another
/// process* that may be shutting down.
///
/// Within one process no wait is needed: dropping a [`Database`] blocks until the
/// storage writer has released the file (see [`CLOSE_WAIT`]), so an immediate
/// reopen of the same path is deterministic rather than a race.
///
/// Retrying does not paper over a genuine conflict: a file really held for the
/// duration still fails, just after this long.
pub const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(2);

/// How long closing a database waits for the file to be released.
///
/// The close runs when the last [`Database`] or [`Connection`] handle on the file
/// is dropped, so nothing of this crate's still holds it; exceeding the wait
/// means a handle obtained some other way (an [`Engine`] clone) did. That is a
/// caller bug rather than a slow disk, so it is logged and the drop returns
/// instead of hanging.
pub const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// Rows pulled from a stream per step while materialising a result set. Matches
/// the engine's own scan chunk, so a batch boundary never splits a storage read.
const BATCH: usize = 1024;

/// Outcome of one statement. A `;`-separated script produces one per statement.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// A result set, fully materialised.
    Rows(Rows),
    /// A statement that changed state, and how many rows it changed.
    Affected(u64),
    /// An `INSERT`, with the id it generated (0 when the table has no
    /// auto-increment column).
    Insert {
        affected_rows: u64,
        last_insert_id: u64,
    },
}

impl Outcome {
    /// The result set, if this statement produced one.
    pub fn rows(&self) -> Option<&Rows> {
        match self {
            Outcome::Rows(r) => Some(r),
            _ => None,
        }
    }

    /// Rows changed by a DML statement; 0 for a `SELECT`.
    pub fn affected_rows(&self) -> u64 {
        match self {
            Outcome::Rows(_) => 0,
            Outcome::Affected(n) => *n,
            Outcome::Insert { affected_rows, .. } => *affected_rows,
        }
    }
}

/// A materialised result set: the column metadata the server would send, and
/// every row.
///
/// Streaming is deliberately not exposed. The engine streams internally and
/// spills to disk when a result outgrows memory, so a large `SELECT` is bounded
/// there; what this type gives up is the ability to stop reading early. Callers
/// who need that should use `elyra-engine`'s `RowStream` directly.
#[derive(Debug, Clone, PartialEq)]
pub struct Rows {
    pub schema: Schema,
    pub rows: Vec<Vec<Value>>,
}

impl Rows {
    /// Column names, in result order.
    pub fn columns(&self) -> Vec<&str> {
        self.schema
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect()
    }

    /// Index of a column by name, case-insensitively, as SQL resolves it.
    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.schema
            .columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// One value by row index and column name. `None` when either is unknown.
    pub fn get(&self, row: usize, column: &str) -> Option<&Value> {
        let col = self.column_index(column)?;
        self.rows.get(row)?.get(col)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Vec<Value>> {
        self.rows.iter()
    }
}

/// How to open an embedded database.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Worker threads for the owned runtime. `None` uses Tokio's default (one
    /// per core). Set it low for a test process running many databases at once.
    pub worker_threads: Option<usize>,
    /// Directory for an append-only binlog, enabling point-in-time recovery
    /// exactly as `elyrasql serve --binlog` does. Off by default.
    pub binlog: Option<PathBuf>,
    /// How long [`Database::open`] waits for a file lock still held by a handle
    /// that is closing. `None` uses [`DEFAULT_LOCK_WAIT`]; `Some(ZERO)` fails
    /// immediately, which is what a caller wanting to *detect* a concurrent
    /// open should ask for.
    pub lock_wait: Option<Duration>,
}

/// An embedded ElyraSQL database: one file, one owned runtime.
///
/// Cheap to keep for the life of a process and safe to share across threads;
/// call [`Database::connect`] per unit of work that needs its own session state
/// (current database, transaction, user variables).
pub struct Database {
    shared: Arc<Shared>,
}

/// What a [`Database`] and its [`Connection`]s share: the file is closed (and a
/// temporary one deleted) when the last of them is dropped. A connection used
/// to hold only the engine, so a `Database` dropped before it waited
/// [`CLOSE_WAIT`] for a writer that could not exit, then deleted a temporary
/// database's file under the live connection.
struct Shared {
    /// `Option` only so [`Drop`] can release the engine before waiting for the
    /// file: the writer cannot exit while a handle on it survives.
    engine: Option<Engine>,
    rt: Runtime,
    closed: elyra_storage::CloseWaiter,
    path: PathBuf,
    /// Paths to delete on drop, for [`Database::temporary`].
    cleanup: Option<Vec<PathBuf>>,
}

impl Database {
    /// Open (or create) a database file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, Config::default())
    }

    /// Open (or create) a database file with explicit configuration.
    pub fn open_with(path: impl AsRef<Path>, config: Config) -> Result<Self> {
        Self::open_inner(path, config, None)
    }

    /// Open `path`; `cleanup` is what to delete when the file is closed.
    fn open_inner(
        path: impl AsRef<Path>,
        config: Config,
        cleanup: Option<Vec<PathBuf>>,
    ) -> Result<Self> {
        reject_ambient_runtime("Database::open")?;
        let path = path.as_ref().to_path_buf();
        let rt = build_runtime(&config)?;

        let db = open_locked(&path, config.binlog.clone(), config.lock_wait)?;
        let engine = Engine::new(db);

        // The collation migration re-keys text primary keys and index entries
        // when the folding version changed. The server runs it before it accepts
        // a connection so no query can observe a half-migrated keyspace; doing it
        // inside `open` is how an embedded caller gets the same guarantee without
        // having to know the rule exists. A database whose indexed text is pure
        // ASCII is untouched.
        rt.block_on(engine.migrate_collation())?;
        // Temporary tables a crash left behind (see `Session`'s drop).
        rt.block_on(engine.drop_orphan_temp_tables())?;

        let closed = engine.db().close_waiter();
        Ok(Self {
            shared: Arc::new(Shared {
                engine: Some(engine),
                rt,
                closed,
                path,
                cleanup,
            }),
        })
    }

    /// Open a throwaway database in the system temp directory, deleted when the
    /// returned handle drops.
    ///
    /// This is the shape a test suite wants: real MySQL semantics, real
    /// persistence within the test, and no server or fixture to tear down.
    pub fn temporary() -> Result<Self> {
        Self::temporary_with(Config::default())
    }

    /// [`Database::temporary`] with explicit configuration.
    pub fn temporary_with(config: Config) -> Result<Self> {
        let path = temp_path();
        // The vector index cache is written to a sibling directory rather than
        // into the database file, so removing the file alone would leak it.
        let cleanup = vec![
            path.clone(),
            PathBuf::from(format!("{}.vidx", path.display())),
        ];
        Self::open_inner(&path, config, Some(cleanup))
    }

    /// A new session over the shared database, with full privileges.
    ///
    /// `Admin` is the honest default in-process: the caller already holds the
    /// database file, so a lower level would restrict nothing an attacker could
    /// not simply bypass. Use [`Database::connect_as`] to exercise grants.
    pub fn connect(&self) -> Connection {
        self.connect_as(Privilege::Admin, "")
    }

    /// A session at a given privilege level, acting as `user` so per-table
    /// grants resolve. Useful for testing an application's own grant model.
    pub fn connect_as(&self, privilege: Privilege, user: &str) -> Connection {
        Connection {
            session: self.engine().session(),
            engine: self.engine().clone(),
            privilege,
            user: user.to_string(),
            shared: self.shared.clone(),
        }
    }

    /// The engine, which is always present until [`Drop`] takes it.
    fn engine(&self) -> &Engine {
        self.shared.engine()
    }

    /// Path of the database file.
    pub fn path(&self) -> &Path {
        &self.shared.path
    }

    /// Copy a consistent snapshot to a new file, without blocking writers.
    /// Refuses to overwrite an existing target, like `BACKUP TO`.
    pub fn backup_to(&self, dest: impl AsRef<Path>) -> Result<u64> {
        reject_ambient_runtime("Database::backup_to")?;
        let dest = dest.as_ref().to_path_buf();
        self.shared.rt.block_on(self.engine().db().backup_to(dest))
    }
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.shared.path)
            .field("temporary", &self.shared.cleanup.is_some())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The engine, which is always present until [`Drop`] takes it.
    fn engine(&self) -> &Engine {
        self.engine.as_ref().expect("engine is taken only in Drop")
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // Release the engine first, then wait for the storage writer to finish
        // and let go of the file. Without the wait, the lock outlives this
        // handle and an immediate reopen of the same path races the writer's
        // exit -- which is exactly what a test suite does. It also has to happen
        // before the temp file below is removed, so the delete cannot land while
        // the writer still holds it open.
        self.engine.take();
        if !self.closed.wait(CLOSE_WAIT) {
            tracing::warn!(
                path = %self.path.display(),
                "database file still held after close; an Engine handle outlived the Database"
            );
        }

        let Some(paths) = self.cleanup.take() else {
            return;
        };
        for p in paths {
            // Best effort: a failure here leaks a temp file, which is not worth
            // panicking in a destructor over.
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// One session over an embedded database: its own current database, transaction
/// and user variables, exactly like one server connection.
pub struct Connection {
    // Dropped in this order: the session and the engine handle before the
    // shared state, whose drop waits for every handle on the file to go.
    session: Session,
    engine: Engine,
    privilege: Privilege,
    user: String,
    shared: Arc<Shared>,
}

/// A connection's temporary tables go with it, as a server connection's do.
/// The session's own drop runs that on the runtime it is dropped in; an
/// embedded connection is dropped outside one, so it runs it here.
impl Drop for Connection {
    fn drop(&mut self) {
        if tokio::runtime::Handle::try_current().is_ok() || !self.session.has_temp_tables() {
            return;
        }
        if let Err(e) = self
            .shared
            .rt
            .block_on(self.engine.drop_temp_tables(&self.session))
        {
            tracing::warn!(error = %e, "temporary tables not dropped; the next open drops them");
        }
    }
}

impl Connection {
    /// Run one or more `;`-separated statements, returning one [`Outcome`] each.
    pub fn execute(&self, sql: &str) -> Result<Vec<Outcome>> {
        reject_ambient_runtime("Connection::execute")?;
        // The client's text: checked as a server checks a query's.
        self.engine.check_client_text(sql)?;
        self.shared.rt.block_on(async {
            let results = self
                .engine
                .execute_as(sql, self.privilege, &self.user, &self.session)
                .await?;
            let mut out = Vec::with_capacity(results.len());
            for r in results {
                out.push(materialise(r).await?);
            }
            Ok(out)
        })
    }

    /// Run one statement that returns a result set.
    ///
    /// Errors when the SQL produced no result set (a DML statement) or more than
    /// one (a multi-statement script) — use [`Connection::execute`] for those,
    /// so the ambiguity is never silently resolved.
    pub fn query(&self, sql: &str) -> Result<Rows> {
        let mut outcomes = self.execute(sql)?;
        if outcomes.len() != 1 {
            return Err(Error::Unsupported(format!(
                "query() expects exactly one statement returning rows, got {}",
                outcomes.len()
            )));
        }
        match outcomes.remove(0) {
            Outcome::Rows(rows) => Ok(rows),
            _ => Err(Error::Unsupported(
                "query() expects a statement that returns rows; use execute()".into(),
            )),
        }
    }

    /// Run one DML statement and return the number of rows it changed.
    pub fn affected(&self, sql: &str) -> Result<u64> {
        let mut outcomes = self.execute(sql)?;
        if outcomes.len() != 1 {
            return Err(Error::Unsupported(format!(
                "affected() expects exactly one statement, got {}",
                outcomes.len()
            )));
        }
        match outcomes.remove(0) {
            Outcome::Rows(_) => Err(Error::Unsupported(
                "affected() expects a statement that changes rows; use query()".into(),
            )),
            other => Ok(other.affected_rows()),
        }
    }

    /// Column metadata a statement would return, without running it.
    pub fn describe(&self, sql: &str) -> Result<Option<Schema>> {
        reject_ambient_runtime("Connection::describe")?;
        Ok(self
            .shared
            .rt
            .block_on(self.engine.describe_query(sql, &self.session)))
    }

    /// Current default database (`elyra` unless changed). Equivalent to `USE`.
    pub fn database(&self) -> String {
        self.session.database()
    }

    /// Set the default database for unqualified table names.
    pub fn use_database(&self, name: &str) {
        self.session.set_database(name);
    }

    /// Id generated by the last `INSERT` on this session.
    pub fn last_insert_id(&self) -> i64 {
        self.session.last_insert_id()
    }

    /// The underlying engine session, for the parts of the API this facade does
    /// not wrap (isolation level, explicit locks, SQL mode).
    pub fn session(&self) -> &Session {
        &self.session
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("database", &self.session.database())
            .field("privilege", &self.privilege)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// Pull a whole stream into memory. Kept out of `Connection` so both `execute`
/// and any future helper share one definition of "materialised".
async fn materialise(result: elyra_engine::QueryResult) -> Result<Outcome> {
    match result {
        elyra_engine::QueryResult::Affected(n)
        | elyra_engine::QueryResult::AffectedInfo {
            affected_rows: n, ..
        } => Ok(Outcome::Affected(n)),
        elyra_engine::QueryResult::Insert {
            affected_rows,
            last_insert_id,
            ..
        } => Ok(Outcome::Insert {
            affected_rows,
            last_insert_id,
        }),
        elyra_engine::QueryResult::Rows(stream) => Ok(Outcome::Rows(drain(stream).await?)),
    }
}

async fn drain(mut stream: RowStream) -> Result<Rows> {
    let schema = stream.schema.clone();
    let mut rows = Vec::new();
    loop {
        let batch = stream.next_batch(BATCH).await?;
        if batch.is_empty() {
            break;
        }
        rows.extend(batch);
    }
    Ok(Rows { schema, rows })
}

/// Open the storage, waiting out a lock still held by a closing handle.
fn open_locked(path: &Path, binlog: Option<PathBuf>, lock_wait: Option<Duration>) -> Result<Db> {
    let deadline = std::time::Instant::now() + lock_wait.unwrap_or(DEFAULT_LOCK_WAIT);
    let mut backoff = Duration::from_millis(1);
    loop {
        match Db::open_with_binlog(path, binlog.clone()) {
            Ok(db) => return Ok(db),
            Err(e) if is_lock_conflict(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_millis(50));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether an open failed because the file was held by another handle.
fn is_lock_conflict(e: &Error) -> bool {
    matches!(e, Error::StorageLocked(_))
}

fn build_runtime(config: &Config) -> Result<Runtime> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    if let Some(n) = config.worker_threads {
        // Zero would be rejected by Tokio with a panic; turn it into an error.
        if n == 0 {
            return Err(Error::Unsupported(
                "worker_threads must be at least 1".into(),
            ));
        }
        builder.worker_threads(n);
    }
    builder
        .build()
        .map_err(|e| Error::Storage(format!("could not start the embedded runtime: {e}")))
}

/// `block_on` panics inside an async context. Callers get an error instead, with
/// the name of the method they reached it through.
fn reject_ambient_runtime(method: &str) -> Result<()> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(Error::Unsupported(format!(
            "{method} blocks and cannot be called from an async context; \
             use elyra-engine's async API directly"
        )));
    }
    Ok(())
}

fn temp_path() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "elyra_embed_{}_{}_{}.edb",
        std::process::id(),
        nanos,
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    path
}

#[cfg(test)]
mod temp_table_tests {
    use super::Database;

    /// An embedded connection is dropped outside the runtime, where the
    /// session's own drop cannot drop its temporary tables; the connection
    /// drops them itself.
    #[test]
    fn a_connections_temporary_tables_go_with_it() {
        let db = Database::temporary().unwrap();
        let conn = db.connect();
        conn.execute("CREATE TEMPORARY TABLE t (id INT PRIMARY KEY)")
            .unwrap();
        conn.execute("INSERT INTO t VALUES (1), (2)").unwrap();
        drop(conn);
        let watcher = db.engine().session();
        let left = db
            .shared
            .rt
            .block_on(watcher.scan_batch(b"catalog::elyra$tmp$".to_vec(), None, 16))
            .unwrap();
        assert!(left.is_empty(), "{} temporary tables left", left.len());
    }
}

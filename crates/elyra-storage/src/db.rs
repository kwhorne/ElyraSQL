//! High-concurrency database handle.
//!
//! Built for **large data + high traffic** on top of the single-file
//! [`Storage`](crate::Storage) engine:
//!
//! * **Reads scale freely.** Each read opens its own MVCC snapshot and runs
//!   on the blocking pool, so thousands of concurrent `SELECT`s never block
//!   the async reactor and never contend with each other.
//! * **Writes are group-committed.** All mutations funnel through one
//!   dedicated writer thread that folds every pending write into a single
//!   transaction. This turns a write lock-convoy under high concurrency into
//!   a throughput win.
//!
//! `Db` is cheap to clone (it is just handles) and safe to share across all
//! connection tasks.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use elyra_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};

use crate::{RangeSnapshot, Snapshot, Storage};

/// A committed write-set, tagged with a monotonic log sequence number, streamed
/// to replicas. Applying events in LSN order is idempotent (puts overwrite,
/// deletes are absolute), so a replica converges to the primary's state.
#[derive(Debug)]
pub struct WriteEvent {
    pub lsn: u64,
    pub puts: Vec<(Vec<u8>, Vec<u8>)>,
    pub deletes: Vec<Vec<u8>>,
}

/// One job's write-set as the binlog and replicas see it: `(puts, deletes)`.
type WriteSet = (Vec<(Vec<u8>, Vec<u8>)>, Vec<Vec<u8>>);

/// Commit-log sink owned by the writer thread: assigns LSNs, appends to the
/// binlog (for point-in-time recovery) and broadcasts to replicas.
struct Repl {
    lsn: Arc<AtomicU64>,
    tx: broadcast::Sender<Arc<WriteEvent>>,
    binlog: Option<crate::binlog::BinlogWriter>,
    /// Under relaxed durability, held across logging and committing a group so
    /// the periodic flush cannot make the database durable ahead of the binlog.
    relaxed_gate: Option<crate::binlog::BinlogSync>,
}

impl Repl {
    /// Whether any replica is currently attached.
    fn has_replicas(&self) -> bool {
        self.tx.receiver_count() > 0
    }

    /// True when a committed write-set must be recorded (binlog or replicas).
    fn active(&self) -> bool {
        self.binlog.is_some() || self.has_replicas()
    }

    /// Assign the next LSN and broadcast a committed write-set (no binlog: with
    /// one, groups go through [`Repl::log_group`] before their commit instead).
    fn publish(&mut self, puts: Vec<(Vec<u8>, Vec<u8>)>, deletes: Vec<Vec<u8>>) {
        if puts.is_empty() && deletes.is_empty() {
            return;
        }
        let lsn = self.lsn.fetch_add(1, Ordering::SeqCst) + 1;
        self.broadcast(lsn, puts, deletes);
    }

    fn broadcast(&self, lsn: u64, puts: Vec<(Vec<u8>, Vec<u8>)>, deletes: Vec<Vec<u8>>) {
        // Ignore send errors: no subscribers is fine.
        let _ = self.tx.send(Arc::new(WriteEvent { lsn, puts, deletes }));
    }

    /// The binlog half of a group commit, run inside the group's transaction
    /// just before it commits: give each applied, non-empty write-set the next
    /// LSN and append them to the binlog durably. Returns the group's last LSN,
    /// which the transaction records with the data (see
    /// [`crate::BINLOG_LSN_KEY`]), and fills `lsns` per job.
    ///
    /// Writing the binlog first is what keeps it a superset of the database:
    /// it used to be appended after the commit and only flushed, so a crash
    /// could keep a write in the database that the binlog -- and so every
    /// replica catching up from it and every point-in-time restore -- never
    /// saw, and a failed append was only logged while the client was told the
    /// commit succeeded.
    fn log_group(
        &mut self,
        writes: &[WriteSet],
        applied: &[bool],
        lsns: &mut Vec<Option<u64>>,
        mark: &mut Option<crate::binlog::GroupMark>,
    ) -> Result<Option<u64>> {
        let binlog = self.binlog.as_mut().expect("log_group needs a binlog");
        let mut next = self.lsn.load(Ordering::SeqCst);
        lsns.clear();
        let mut records = Vec::new();
        for ((puts, deletes), &ok) in writes.iter().zip(applied) {
            if ok && !(puts.is_empty() && deletes.is_empty()) {
                next += 1;
                lsns.push(Some(next));
                records.push((next, puts.as_slice(), deletes.as_slice()));
            } else {
                lsns.push(None);
            }
        }
        if records.is_empty() {
            return Ok(None);
        }
        *mark = Some(binlog.append_group(&records)?);
        Ok(Some(next))
    }

    /// After the group's commit: on success advance the LSN and broadcast the
    /// logged write-sets; on failure take the group back out of the binlog.
    fn finish_group(
        &mut self,
        committed: bool,
        writes: Vec<WriteSet>,
        lsns: &[Option<u64>],
        mark: Option<crate::binlog::GroupMark>,
    ) {
        if !committed {
            if let (Some(mark), Some(binlog)) = (mark, self.binlog.as_mut()) {
                if let Err(e) = binlog.undo(mark) {
                    tracing::error!(error = %e, "could not remove a failed commit from the binlog");
                }
            }
            return;
        }
        for ((puts, deletes), lsn) in writes.into_iter().zip(lsns) {
            if let Some(lsn) = *lsn {
                self.lsn.store(lsn, Ordering::SeqCst);
                self.broadcast(lsn, puts, deletes);
            }
        }
    }
}

/// Broadcast backlog kept for lagging replicas before they must re-snapshot.
const REPL_CAPACITY: usize = 16_384;

/// Optimistic validation performed atomically at commit: read/written keys must
/// still equal their snapshot values, and scanned ranges must be unchanged.
#[derive(Default, Serialize, Deserialize)]
pub struct Validation {
    pub keys: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    pub ranges: Vec<RangeSnapshot>,
}

/// A replicable, deterministic mutation — the payload of a Raft log entry. Every
/// node applies these in log order and gets the same result.
#[derive(Serialize, Deserialize, Clone)]
pub enum WriteOp {
    /// Plain put/delete (no validation).
    Plain {
        puts: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    },
    /// Validated (transactional) commit: `keys`/`ranges` must still match.
    Validated {
        keys: Vec<(Vec<u8>, Option<Vec<u8>>)>,
        ranges: Vec<RangeSnapshot>,
        puts: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    },
    /// Plain INSERT: `new` keys must not already exist.
    Insert {
        new: Vec<(Vec<u8>, Vec<u8>)>,
        aux: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    },
}

/// A consensus layer that replicates a mutation to a quorum before it is applied
/// (Raft). When installed on a [`Db`], the leader routes every mutation through
/// `propose`, which returns only once the entry is committed and applied.
#[async_trait::async_trait]
pub trait Consensus: Send + Sync {
    /// Propose a mutation; returns the deterministic apply result once committed.
    async fn propose(&self, op: WriteOp) -> Result<()>;
}

/// Max writes folded into a single group commit.
const GROUP_COMMIT_MAX: usize = 1024;
/// Make every commit so far durable, the binlog before the database (see
/// [`crate::binlog::BinlogSync`]).
fn flush_durably(storage: &Storage, binlog: Option<&crate::binlog::BinlogSync>) -> Result<()> {
    match binlog {
        Some(binlog) => binlog.durable_then(|| storage.flush()),
        None => storage.flush(),
    }
}

/// Bring the database up to its binlog and return the LSN to continue from.
///
/// The binlog is written durably before the commit that holds the same
/// write-sets, so after a crash between the two it has records the database
/// lacks: those past the LSN the database recorded (see
/// [`crate::BINLOG_LSN_KEY`]) are applied now, before any connection. A
/// database from before that key existed has nothing to compare against and
/// is taken as is.
///
/// Records the database lacks are applied only when they follow on from it
/// with none missing, and only when it did not stop short of them on purpose:
///
/// * A point-in-time recovery (`binlog-replay` stopping before the binlog's
///   end, see [`crate::BINLOG_STOP_KEY`]) left the rest out deliberately. A
///   server started on it with the same binlog used to apply the rest, the
///   statement the recovery stopped short of included. It refuses to start
///   now; with an empty binlog directory it starts and logs from there.
/// * A binlog that no longer holds the records right after the database's
///   (an older backup started on a binlog purged past it) used to have its
///   later records applied over the gap, building on writes the database
///   never had. That is refused too.
fn recover_from_binlog(storage: &Storage, dir: &std::path::Path) -> Result<u64> {
    let logged = crate::binlog::max_lsn(dir)?;
    let stored_lsn = |key: &[u8]| -> Result<Option<u64>> {
        Ok(storage
            .get(key)?
            .filter(|v| v.len() == 8)
            .map(|v| u64::from_le_bytes(v[..8].try_into().unwrap())))
    };
    let stored = stored_lsn(crate::BINLOG_LSN_KEY)?;
    if let Some(stop) = stored_lsn(crate::BINLOG_STOP_KEY)? {
        let held = stored.unwrap_or(stop);
        if logged > held {
            return Err(Error::Storage(format!(
                "this database was recovered to binlog LSN {held} with binlog-replay, and the \
                 binlog in {} goes on to LSN {logged}: starting on it would apply what the \
                 recovery left out. Start the server with an empty binlog directory (move this \
                 one aside to keep it)",
                dir.display()
            )));
        }
        // A binlog that holds nothing past the recovery (a new one): it
        // continues from the database, which, as any other, records how far
        // it holds the binlog from its next commit on.
        storage.apply(&[], &[crate::BINLOG_STOP_KEY.to_vec()])?;
        record_binlog_lsn_durably(storage, held)?;
        tracing::info!(
            binlog_lsn = held,
            "starting a database recovered to a point in time; the binlog continues from it"
        );
        return Ok(held);
    }
    let held = match stored {
        Some(held) => Some(held),
        // A database that never recorded how far it holds the binlog: a new
        // file, or one from before 1.12.18. The data file is synced only by
        // the periodic flush, so the first commits used to be lost for good
        // when the machine went down before that flush: the file came back
        // without the key and nothing was replayed. The key is now written,
        // durably, before any commit -- and an empty file whose binlog holds
        // the whole history from LSN 1 (left so by that loss) gets it back.
        None if logged > 0 && storage.write_epoch()? == 0 && history_complete(dir, logged)? => {
            Some(0)
        }
        None => {
            record_binlog_lsn_durably(storage, logged)?;
            None
        }
    };
    match held {
        Some(held) if logged > held => {
            let missing = crate::binlog::read_since(dir, held, logged)?;
            if let Some((rec, expected)) = missing
                .iter()
                .zip(held + 1..)
                .find(|(rec, expected)| rec.lsn != *expected)
            {
                return Err(Error::Storage(format!(
                    "the binlog in {} has no record at LSN {expected} (it goes on at LSN {}), \
                     which this database, at LSN {held}, needs next: it cannot be brought up \
                     to date from this binlog (were its segments purged past this database?). \
                     Start the server with an empty binlog directory to keep the database as \
                     it is",
                    dir.display(),
                    rec.lsn
                )));
            }
            let jobs: Vec<crate::PlainJob<'_>> = missing
                .iter()
                .map(|rec| crate::PlainJob {
                    new: None,
                    puts: &rec.puts,
                    deletes: &rec.deletes,
                })
                .collect();
            let results = storage.apply_jobs_with(&jobs, &mut |_| Ok(Some(logged)))?;
            if let Some(Err(e)) = results.into_iter().find(Result::is_err) {
                return Err(e);
            }
            tracing::warn!(
                records = missing.len(),
                from_lsn = held + 1,
                to_lsn = logged,
                "applied binlog records the database did not hold (the last start \
                 ended between a binlog write and its commit)"
            );
            Ok(logged)
        }
        Some(held) if held > logged => {
            tracing::error!(
                database_lsn = held,
                binlog_lsn = logged,
                "the binlog is missing records the database holds (was it truncated or \
                 replaced?); replicas and point-in-time restores cannot see them"
            );
            Ok(held)
        }
        _ => Ok(logged),
    }
}

/// Whether the binlog in `dir` holds every record from LSN 1 to `logged`.
fn history_complete(dir: &std::path::Path, logged: u64) -> Result<bool> {
    let records = crate::binlog::read_since(dir, 0, logged)?;
    Ok(records
        .iter()
        .zip(1..)
        .all(|(rec, expected)| rec.lsn == expected)
        && records.len() as u64 == logged)
}

/// Record that the database holds the binlog up to `lsn`, and make it durable
/// at once rather than at the next periodic flush.
fn record_binlog_lsn_durably(storage: &Storage, lsn: u64) -> Result<()> {
    storage.apply_jobs_with(&[], &mut |_| Ok(Some(lsn)))?;
    storage.flush()
}

/// Bound on the writer queue → backpressure under write storms.
const WRITE_QUEUE_DEPTH: usize = 4096;

/// Background flush cadence for relaxed (`Eventual`) durability, from
/// `ELYRASQL_SYNC_INTERVAL_MS` (default 200 ms, clamped to 10..=10000). This is
/// roughly the worst-case crash-loss window in that mode.
fn flush_interval() -> std::time::Duration {
    let ms = std::env::var("ELYRASQL_SYNC_INTERVAL_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(200)
        .clamp(10, 10_000);
    std::time::Duration::from_millis(ms)
}

/// A single mutation submitted to the group-commit writer.
struct WriteJob {
    puts: Vec<(Vec<u8>, Vec<u8>)>,
    deletes: Vec<Vec<u8>>,
    /// When set, validate these `(key, snapshot-value)` pairs before applying
    /// (transactional commit); such jobs are applied alone, not merged.
    validation: Option<Validation>,
    /// When set, these keys must not already exist (plain `INSERT`); the write
    /// transaction detects duplicates itself. Applied alone, not merged.
    insert_new: Option<Vec<(Vec<u8>, Vec<u8>)>>,
    ack: oneshot::Sender<Result<()>>,
}

/// Writes applied in order in one transaction of their own, with `meta` (see
/// [`Db::apply_ordered`]).
struct OrderedBatch {
    ops: Vec<WriteOp>,
    meta: Vec<(Vec<u8>, Vec<u8>)>,
    ack: oneshot::Sender<Result<Vec<Result<()>>>>,
}

/// What the writer thread is sent.
enum Job {
    /// Grouped with its neighbours of the same kind (group commit).
    Write(WriteJob),
    /// Applied alone.
    Ordered(OrderedBatch),
}

/// Set by the writer thread as it exits, after its `Arc<Storage>` is gone.
#[derive(Default)]
struct WriterExit {
    done: std::sync::Mutex<bool>,
    woken: std::sync::Condvar,
}

impl WriterExit {
    fn signal(&self) {
        *self.done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.woken.notify_all();
    }
}

/// Waits for a database file to be fully released.
///
/// The writer runs on a detached thread that holds the storage -- and therefore
/// the file lock -- until it observes its job queue close. Dropping every [`Db`]
/// clone starts that, but nothing about the drop tells you when it finished, so
/// an immediate reopen of the same path could race the thread's exit. A server
/// opens its file once per process and never notices; anything that opens and
/// closes the same file repeatedly notices constantly.
///
/// Take one *before* dropping the last `Db`, then wait on it after:
///
/// ```no_run
/// # fn f(db: elyra_storage::Db) {
/// let closed = db.close_waiter();
/// drop(db);
/// closed.wait(std::time::Duration::from_secs(5));
/// # }
/// ```
pub struct CloseWaiter {
    exit: Arc<WriterExit>,
}

impl CloseWaiter {
    /// Block until the file is released, or `timeout` elapses.
    ///
    /// Returns whether it was released. `false` means some `Db` clone is still
    /// alive -- the writer cannot exit while a sender exists -- which is a
    /// caller bug rather than a slow disk, and worth reporting as one.
    pub fn wait(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut done = self.exit.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            let (guard, result) = self
                .exit
                .woken
                .wait_timeout(done, left)
                .unwrap_or_else(|e| e.into_inner());
            done = guard;
            if result.timed_out() && !*done {
                return false;
            }
        }
        true
    }
}

/// Shareable, high-concurrency database handle.
#[derive(Clone)]
pub struct Db {
    /// Stable, process-unique id assigned at open (never reused), shared by all
    /// clones of the same database. Lets process-global caches (e.g. the catalog
    /// cache) key by database so multiple `Db`s in one process never collide.
    id: u64,
    storage: Arc<Storage>,
    writer: mpsc::Sender<Job>,
    /// Signalled once the writer thread has exited and released its handle on
    /// the storage. See [`Db::close_waiter`].
    writer_exit: Arc<WriterExit>,
    lsn: Arc<AtomicU64>,
    repl_tx: broadcast::Sender<Arc<WriteEvent>>,
    /// Per-replica highest acknowledged LSN (keyed by a registration id), for
    /// quorum/synchronous replication.
    replicas: Arc<Mutex<HashMap<u64, ReplicaProgress>>>,
    /// Woken whenever a replica advances its ack, so commit barriers re-check.
    ack_notify: Arc<Notify>,
    /// Allocator for replica registration ids.
    next_replica: Arc<AtomicU64>,
    /// Number of replica acks a commit must collect (0 = asynchronous).
    sync_replicas: Arc<AtomicU64>,
    /// Commit-barrier wait in ms (0 = wait indefinitely in strict mode).
    sync_timeout_ms: Arc<AtomicU64>,
    /// Strict mode: on timeout, fail the commit-confirmation instead of
    /// silently degrading to asynchronous.
    sync_strict: Arc<AtomicBool>,
    /// Binlog directory, if point-in-time recovery is enabled.
    binlog_dir: Option<std::path::PathBuf>,
    /// The binlog's durability point under relaxed durability.
    binlog_sync: Option<crate::binlog::BinlogSync>,
    /// Optional consensus layer: when installed (cluster mode), the leader
    /// routes mutations through it (Raft) instead of committing locally.
    consensus: Arc<Mutex<Option<Arc<dyn Consensus>>>>,
    /// Why this database cannot be queried right now, if it cannot: a Raft
    /// node installing a snapshot holds part old, part new data meanwhile.
    fence: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Copy, Default)]
struct ReplicaProgress {
    sent: u64,
    acknowledged: u64,
}

impl Db {
    /// Open the single ElyraSQL file and start the writer thread.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_storage(Storage::open(path)?, None)
    }

    /// Open with an append-only binlog for point-in-time recovery.
    pub fn open_with_binlog(
        path: impl AsRef<Path>,
        binlog: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        Self::from_storage(Storage::open(path)?, binlog)
    }

    /// In-memory database (tests / ephemeral).
    pub fn in_memory() -> Result<Self> {
        Self::from_storage(Storage::in_memory()?, None)
    }

    fn from_storage(storage: Storage, binlog: Option<std::path::PathBuf>) -> Result<Self> {
        static NEXT_DB_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_DB_ID.fetch_add(1, Ordering::Relaxed);
        // Whether commits are acknowledged before they are durable
        // (`ELYRASQL_SYNC=normal`), as the user chose it.
        let acknowledge_early = storage.is_relaxed_durability();
        let mut storage = storage;
        if binlog.is_some() {
            // The binlog is the durable log: each group is fsynced there
            // before its commit, so the data file needs no fsync per commit
            // as well -- the periodic flush makes it durable, and what it
            // lacks after a crash is replayed from the binlog at open. That is
            // one fsync per group instead of two.
            storage.defer_data_sync();
        }
        let storage = Arc::new(storage);
        let (tx, rx) = mpsc::channel::<Job>(WRITE_QUEUE_DEPTH);
        // Opening the binlog cuts off a partial record left by a crash.
        let binlog_dir = binlog.clone();
        let binlog = match binlog {
            Some(p) => Some(crate::binlog::BinlogWriter::open(p, !acknowledge_early)?),
            None => None,
        };
        let binlog_sync = binlog.as_ref().map(|b| b.sync_handle());
        // Resume the LSN counter so it stays monotonic across restarts (correct
        // binlog ordering + incremental replica catch-up), after bringing the
        // database up to the binlog.
        let initial_lsn = match &binlog_dir {
            Some(dir) => recover_from_binlog(&storage, dir)?,
            None => 0,
        };
        let lsn = Arc::new(AtomicU64::new(initial_lsn));
        let (repl_tx, _) = broadcast::channel::<Arc<WriteEvent>>(REPL_CAPACITY);
        let replicas = Arc::new(Mutex::new(HashMap::new()));
        let ack_notify = Arc::new(Notify::new());
        let next_replica = Arc::new(AtomicU64::new(0));
        let sync_replicas = Arc::new(AtomicU64::new(0));
        let sync_timeout_ms = Arc::new(AtomicU64::new(0));
        let sync_strict = Arc::new(AtomicBool::new(false));
        // Without a per-group fsync of the binlog, the flush must not make the
        // data durable ahead of it.
        let relaxed_gate = binlog_sync.clone().filter(|_| acknowledge_early);
        let repl = Repl {
            lsn: lsn.clone(),
            tx: repl_tx.clone(),
            binlog,
            relaxed_gate,
        };

        // Relaxed (Eventual) durability: commits return before the fsync for
        // throughput, so a background thread periodically forces queued commits
        // to disk, bounding the crash-loss window (like MySQL's
        // innodb_flush_log_at_trx_commit=2 or PostgreSQL's synchronous_commit
        // = off). It never risks corruption -- redb stays consistent and rolls
        // back to the last durable commit on crash. With a binlog the same
        // thread bounds how far the data file lags the binlog, which is what
        // recovery at open replays. The writer stops it as it exits (see
        // below).
        let relaxed = storage.is_relaxed_durability();
        let flusher = if relaxed {
            let weak = Arc::downgrade(&storage);
            let interval = flush_interval();
            let binlog_sync = binlog_sync.clone();
            let (stop, stopped) = std::sync::mpsc::channel::<()>();
            let thread = thread::Builder::new()
                .name("elyra-flush".into())
                .spawn(move || {
                    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        stopped.recv_timeout(interval)
                    {
                        match weak.upgrade() {
                            Some(s) => {
                                let _ = flush_durably(&s, binlog_sync.as_ref());
                            }
                            None => break,
                        }
                    }
                })
                .map_err(Error::Io)?;
            Some((stop, thread))
        } else {
            None
        };

        // Dedicated OS thread owns all writes. redb is single-writer, so
        // serialising here (and group-committing) is the fast path, not a
        // bottleneck.
        let writer_storage = storage.clone();
        let writer_exit = Arc::new(WriterExit::default());
        let exit_signal = writer_exit.clone();
        let final_sync = binlog_sync.clone();
        thread::Builder::new()
            .name("elyra-writer".into())
            .spawn(move || {
                writer_loop(writer_storage.clone(), rx, repl);
                // The flush thread holds the storage while it flushes. It used
                // to be left running, so a waiter could be told the file was
                // released while a flush still had it open, and a reopen
                // failed. It is stopped, and waited for, first.
                if let Some((stop, thread)) = flusher {
                    drop(stop);
                    let _ = thread.join();
                }
                // With relaxed durability the last commits were acknowledged
                // before they were on disk, and the periodic flush may not
                // have run since. A database that is closed has them on disk.
                if relaxed {
                    if let Err(e) = flush_durably(&writer_storage, final_sync.as_ref()) {
                        tracing::error!(error = %e, "the flush at close failed");
                    }
                }
                // Dropped before the signal: a waiter that sees the signal
                // sees a released file, not one about to be released.
                drop(writer_storage);
                exit_signal.signal();
            })
            .map_err(Error::Io)?;

        Ok(Self {
            id,
            storage,
            writer: tx,
            writer_exit,
            lsn,
            repl_tx,
            replicas,
            ack_notify,
            next_replica,
            sync_replicas,
            sync_timeout_ms,
            sync_strict,
            binlog_dir,
            binlog_sync: binlog_sync.clone(),
            consensus: Arc::new(Mutex::new(None)),
            fence: Arc::new(Mutex::new(None)),
        })
    }

    /// The stable, process-unique id of this database (shared by all clones).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The binlog directory, if point-in-time recovery is enabled.
    pub fn binlog_dir(&self) -> Option<&std::path::Path> {
        self.binlog_dir.as_deref()
    }

    /// Force everything committed so far to disk (see [`Storage::flush`]).
    /// For shutdown: with relaxed durability (`ELYRASQL_SYNC=normal`) a commit
    /// is acknowledged before it is durable, and the periodic flush may not
    /// have run since.
    pub fn flush(&self) -> Result<()> {
        flush_durably(&self.storage, self.binlog_sync.as_ref())
    }

    /// The data file path this database was opened from, if known (used to derive
    /// sibling artifacts such as the vector-index cache).
    pub fn data_path(&self) -> Option<std::path::PathBuf> {
        self.storage.path().map(|p| p.to_path_buf())
    }

    /// Install a consensus layer (Raft). After this, mutations are proposed
    /// through it (on the leader) rather than committed directly.
    pub fn set_consensus(&self, c: Arc<dyn Consensus>) {
        *self.consensus.lock().unwrap() = Some(c);
    }

    /// See [`crate::Storage::counter_resets`].
    pub fn counter_resets(&self, key: &[u8]) -> u64 {
        self.storage.counter_resets(key)
    }

    /// See [`crate::Storage::definition_generation`].
    pub fn definition_generation(&self) -> Option<u64> {
        self.storage.definition_generation()
    }

    /// Refuse queries with `why` until called again with `None` (see
    /// [`Db::fence`]).
    ///
    /// A change is logged: when a node is seen answering while it should not,
    /// its log says whether it was refusing queries then.
    pub fn set_fence(&self, why: Option<String>) {
        let mut fence = self.fence.lock().unwrap();
        if *fence != why {
            match &why {
                Some(why) => tracing::info!(reason = %why, "refusing queries"),
                None => tracing::info!("answering queries again"),
            }
        }
        *fence = why;
    }

    /// Why queries are refused right now, if they are: the engine checks this
    /// before every statement.
    pub fn fence(&self) -> Option<String> {
        self.fence.lock().unwrap().clone()
    }

    fn consensus(&self) -> Option<Arc<dyn Consensus>> {
        self.consensus.lock().unwrap().clone()
    }

    /// Apply `ops` in order, in one write transaction of their own, together
    /// with the `meta` puts, bypassing consensus: a result per op (a refused
    /// validation or a duplicate `INSERT` key), or an error with nothing
    /// applied at all (see [`crate::Storage::apply_ordered_with`]).
    ///
    /// A Raft node applies committed entries this way, storing the index of the
    /// last one in `meta`, so the database never holds an entry without the
    /// ones before it, nor an index past an entry it lacks.
    pub async fn apply_ordered(
        &self,
        ops: Vec<WriteOp>,
        meta: Vec<(Vec<u8>, Vec<u8>)>,
    ) -> Result<Vec<Result<()>>> {
        let (ack, wait) = oneshot::channel();
        self.writer
            .send(Job::Ordered(OrderedBatch { ops, meta, ack }))
            .await
            .map_err(|_| Error::Storage("writer thread stopped".into()))?;
        wait.await
            .map_err(|_| Error::Storage("write acknowledgement lost".into()))?
    }

    /// Apply a [`WriteOp`] to the local store via the group-commit writer,
    /// bypassing consensus. This is what the Raft apply loop calls on every node
    /// once an entry is committed.
    pub async fn apply_op_local(&self, op: WriteOp) -> Result<()> {
        match op {
            WriteOp::Plain { puts, deletes } => self.submit(puts, deletes, None).await,
            WriteOp::Validated {
                keys,
                ranges,
                puts,
                deletes,
            } => {
                self.submit(puts, deletes, Some(Validation { keys, ranges }))
                    .await
            }
            WriteOp::Insert { new, aux, deletes } => self.submit_insert(new, aux, deletes).await,
        }
    }

    /// Enable semi-synchronous replication: a commit waits up to `ms` for one
    /// replica to acknowledge before returning (0 disables). Kept for
    /// compatibility; equivalent to `set_sync_policy(1, ms, false)`.
    pub fn set_sync_timeout_ms(&self, ms: u64) {
        self.set_sync_policy(if ms == 0 { 0 } else { 1 }, ms, false);
    }

    /// Configure the commit replication barrier:
    /// * `required` — replica acks a commit must collect (0 = asynchronous),
    /// * `timeout_ms` — how long to wait (0 = indefinitely, only meaningful with
    ///   `strict`),
    /// * `strict` — on timeout, fail the commit-confirmation with an error
    ///   instead of degrading to asynchronous (no silent data-loss window).
    pub fn set_sync_policy(&self, required: u64, timeout_ms: u64, strict: bool) {
        self.sync_replicas.store(required, Ordering::SeqCst);
        self.sync_timeout_ms.store(timeout_ms, Ordering::SeqCst);
        self.sync_strict.store(strict, Ordering::SeqCst);
    }

    /// Register a replica for quorum accounting; returns its id.
    pub fn register_replica(&self) -> u64 {
        let id = self.next_replica.fetch_add(1, Ordering::SeqCst);
        self.replicas
            .lock()
            .unwrap()
            .insert(id, ReplicaProgress::default());
        self.ack_notify.notify_waiters();
        id
    }

    /// Deregister a replica (on disconnect).
    pub fn unregister_replica(&self, id: u64) {
        self.replicas.lock().unwrap().remove(&id);
        self.ack_notify.notify_waiters();
    }

    /// Record the highest LSN actually sent to replica `id`.
    pub fn report_sent(&self, id: u64, lsn: u64) {
        if let Some(progress) = self.replicas.lock().unwrap().get_mut(&id) {
            progress.sent = progress.sent.max(lsn);
        }
    }

    /// Record that replica `id` has applied up to `lsn`. Impossible future
    /// acknowledgements are ignored until that LSN has actually been sent.
    pub fn report_ack(&self, id: u64, lsn: u64) {
        {
            let mut m = self.replicas.lock().unwrap();
            let Some(progress) = m.get_mut(&id) else {
                return;
            };
            if lsn <= progress.sent && lsn > progress.acknowledged {
                progress.acknowledged = lsn;
            }
        }
        self.ack_notify.notify_waiters();
    }

    fn has_replicas(&self) -> bool {
        self.repl_tx.receiver_count() > 0
    }

    /// Number of replicas that have acknowledged through `target`.
    fn acked_count(&self, target: u64) -> usize {
        self.replicas
            .lock()
            .unwrap()
            .values()
            .filter(|progress| progress.acknowledged >= target)
            .count()
    }

    /// Commit replication barrier: wait until `sync_replicas` replicas have
    /// acknowledged the current LSN. In non-strict mode, degrade to success on
    /// timeout; in strict mode, return an error so the caller knows the commit
    /// was not confirmed by the quorum (the local write is already durable).
    async fn await_sync(&self) -> Result<()> {
        let required = self.sync_replicas.load(Ordering::SeqCst) as usize;
        if required == 0 {
            return Ok(());
        }
        let strict = self.sync_strict.load(Ordering::SeqCst);
        // Non-strict with no replicas attached: nothing to wait for.
        if !strict && !self.has_replicas() {
            return Ok(());
        }
        let target = self.current_lsn();
        let ms = self.sync_timeout_ms.load(Ordering::SeqCst);
        let deadline = if ms == 0 {
            None
        } else {
            Some(tokio::time::Instant::now() + std::time::Duration::from_millis(ms))
        };
        loop {
            let notified = self.ack_notify.notified();
            if self.acked_count(target) >= required {
                return Ok(());
            }
            tokio::pin!(notified);
            match deadline {
                None => notified.await,
                Some(dl) => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = tokio::time::sleep_until(dl) => {
                            if self.acked_count(target) >= required {
                                return Ok(());
                            }
                            if strict {
                                return Err(Error::Storage(
                                    "sync replication timeout: commit not confirmed by quorum"
                                        .into(),
                                ));
                            }
                            return Ok(()); // degrade to asynchronous
                        }
                    }
                }
            }
        }
    }

    /// The current log sequence number (number of committed write-sets).
    pub fn current_lsn(&self) -> u64 {
        self.lsn.load(Ordering::SeqCst)
    }

    /// Subscribe to the stream of committed write-sets (for replication).
    pub fn repl_subscribe(&self) -> broadcast::Receiver<Arc<WriteEvent>> {
        self.repl_tx.subscribe()
    }

    /// A handle that waits for this database's file to be released.
    ///
    /// Take it before dropping the last [`Db`] clone; see [`CloseWaiter`].
    pub fn close_waiter(&self) -> CloseWaiter {
        CloseWaiter {
            exit: self.writer_exit.clone(),
        }
    }

    /// Take an MVCC read snapshot of the current committed state.
    pub fn snapshot(&self) -> Result<Snapshot> {
        self.storage.snapshot()
    }

    /// Hot-copy the whole database to a fresh file at `dest` from a consistent
    /// point-in-time snapshot, without blocking writers. Returns rows copied.
    pub async fn backup_to(&self, dest: std::path::PathBuf) -> Result<u64> {
        let snap = self.storage.snapshot()?;
        spawn_read(move || snap.backup_to(&dest)).await
    }

    /// Fetch a value by key (concurrent snapshot read).
    ///
    /// Read on this worker (see [`read_in_place`]), not on the blocking pool:
    /// a point read is microseconds from the page cache, and handing it to
    /// another thread and back cost more than the read itself.
    pub async fn get(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>> {
        read_in_place(|| self.storage.get(&key))
    }

    /// The current committed write sequence (see [`Storage::write_epoch`]).
    /// Changes on every committed write; used for race-free cache invalidation.
    pub fn write_epoch(&self) -> Result<u64> {
        self.storage.write_epoch()
    }

    /// Fetch many values in a single read transaction (see
    /// [`Storage::multi_get`]).
    ///
    /// A few keys are read in place (see [`read_batch_in_place`]); more go to
    /// the blocking pool.
    pub async fn multi_get(&self, keys: Vec<Vec<u8>>) -> Result<Vec<Option<Vec<u8>>>> {
        const IN_PLACE: usize = 64;
        if keys.len() <= IN_PLACE {
            return read_batch_in_place(|| self.storage.multi_get(&keys));
        }
        let storage = self.storage.clone();
        spawn_read(move || storage.multi_get(&keys)).await
    }

    /// Cursor-based streaming scan: up to `limit` pairs under `prefix`,
    /// strictly after `after`. Backs bounded-memory table scans.
    pub async fn scan_batch(
        &self,
        prefix: Vec<u8>,
        after: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let storage = self.storage.clone();
        spawn_read(move || storage.scan_batch(&prefix, after.as_deref(), limit)).await
    }

    /// Fold over every row whose key starts with `prefix`, decoding directly
    /// from borrowed storage bytes inside a single read transaction (see
    /// [`Storage::scan_prefix_each`]). The whole scan runs on one blocking
    /// thread, so `f` never allocates an intermediate row buffer.
    pub async fn scan_fold<T, F>(&self, prefix: Vec<u8>, init: T, mut f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, &[u8], &[u8]) -> Result<()> + Send + 'static,
    {
        let storage = self.storage.clone();
        spawn_read(move || {
            let mut acc = init;
            storage.scan_prefix_each(&prefix, |k, v| f(&mut acc, k, v))?;
            Ok(acc)
        })
        .await
    }

    /// Fold over rows whose key starts with `prefix`, stopping early when `f`
    /// returns `false` (see [`Storage::scan_prefix_until`]).
    pub async fn scan_fold_until<T, F>(&self, prefix: Vec<u8>, init: T, mut f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, &[u8], &[u8]) -> Result<bool> + Send + 'static,
    {
        let storage = self.storage.clone();
        spawn_read(move || {
            let mut acc = init;
            storage.scan_prefix_until(&prefix, |k, v| f(&mut acc, k, v))?;
            Ok(acc)
        })
        .await
    }

    /// Fold over rows whose key starts with `prefix` in **descending** key order,
    /// stopping early when `f` returns `false` (see
    /// [`Storage::scan_prefix_rev_until`]). Backs `ORDER BY <pk> DESC LIMIT`.
    pub async fn scan_fold_rev_until<T, F>(
        &self,
        prefix: Vec<u8>,
        skip: usize,
        init: T,
        mut f: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, &[u8], &[u8]) -> Result<bool> + Send + 'static,
    {
        let storage = self.storage.clone();
        spawn_read(move || {
            let mut acc = init;
            storage.scan_prefix_rev_until(&prefix, skip, |k, v| f(&mut acc, k, v))?;
            Ok(acc)
        })
        .await
    }

    /// Walk a secondary index in order (ascending, or descending when `rev`) and
    /// fold the referenced rows, stopping early when `f` returns `false` (see
    /// [`Storage::scan_index_ordered`]). Backs indexed `ORDER BY ... LIMIT`.
    pub async fn scan_index_ordered_fold<T, F>(
        &self,
        index_prefix: Vec<u8>,
        rev: bool,
        skip: usize,
        init: T,
        mut f: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, &[u8], &[u8]) -> Result<bool> + Send + 'static,
    {
        let storage = self.storage.clone();
        spawn_read(move || {
            let mut acc = init;
            storage.scan_index_ordered(&index_prefix, rev, skip, |k, v| f(&mut acc, k, v))?;
            Ok(acc)
        })
        .await
    }

    /// Walk two index prefixes in sequence within one read transaction, folding
    /// the referenced rows and stopping early when `f` returns `false` (see
    /// [`Storage::scan_two_ordered`]). Backs an ordered walk over a NULL-indexing
    /// secondary index (value prefix + NULL prefix).
    pub async fn scan_two_ordered_fold<T, F>(
        &self,
        first: Vec<u8>,
        second: Vec<u8>,
        rev: bool,
        skip: usize,
        init: T,
        mut f: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, &[u8], &[u8]) -> Result<bool> + Send + 'static,
    {
        let storage = self.storage.clone();
        spawn_read(move || {
            let mut acc = init;
            storage.scan_two_ordered(&first, &second, rev, skip, |k, v| f(&mut acc, k, v))?;
            Ok(acc)
        })
        .await
    }

    /// Fold over `[start, end)`, decoding from borrowed bytes in one read
    /// transaction (see [`Storage::scan_range_each`]).
    pub async fn scan_range_fold<T, F>(
        &self,
        start: Vec<u8>,
        end: Vec<u8>,
        init: T,
        mut f: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, &[u8], &[u8]) -> Result<()> + Send + 'static,
    {
        let storage = self.storage.clone();
        spawn_read(move || {
            let mut acc = init;
            storage.scan_range_each(&start, &end, |k, v| f(&mut acc, k, v))?;
            Ok(acc)
        })
        .await
    }

    /// First/last stored key under `prefix` (see [`Storage::prefix_bounds`]).
    pub async fn prefix_bounds(&self, prefix: Vec<u8>) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let storage = self.storage.clone();
        spawn_read(move || storage.prefix_bounds(&prefix)).await
    }

    /// Count keys under `prefix` without reading values (see
    /// [`Storage::count_prefix`]).
    pub async fn count_prefix(&self, prefix: Vec<u8>) -> Result<u64> {
        let storage = self.storage.clone();
        spawn_read(move || storage.count_prefix(&prefix)).await
    }

    /// Ordered range scan over `[start, end)` (see [`Storage::scan_range`]).
    pub async fn scan_range(
        &self,
        start: Vec<u8>,
        end: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let storage = self.storage.clone();
        spawn_read(move || storage.scan_range(&start, end.as_deref(), limit)).await
    }

    /// See [`Storage::scan_range_rev`].
    pub async fn scan_range_rev(
        &self,
        start: Vec<u8>,
        end: Vec<u8>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let storage = self.storage.clone();
        spawn_read(move || storage.scan_range_rev(&start, &end, limit)).await
    }

    /// Submit a mutation to the group-commit writer and await durability.
    pub async fn commit(&self, puts: Vec<(Vec<u8>, Vec<u8>)>, deletes: Vec<Vec<u8>>) -> Result<()> {
        if let Some(c) = self.consensus() {
            return c.propose(WriteOp::Plain { puts, deletes }).await;
        }
        self.submit(puts, deletes, None).await?;
        self.await_sync().await
    }

    /// Submit a validated (transactional) commit: the validation must still
    /// hold before applying, else fail with [`elyra_core::Error::Conflict`].
    pub async fn commit_validated(
        &self,
        validation: Validation,
        puts: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    ) -> Result<()> {
        if let Some(c) = self.consensus() {
            // A transaction that wrote nothing -- SERIALIZABLE, or with rows
            // it locked -- has only its reads to check, and changes nothing on
            // any node. It went through the Raft log all the same: an entry
            // and a quorum round to commit nothing, and on a follower, which
            // may not propose, an error for a transaction that only read. It
            // is checked here, against what this node has applied.
            if puts.is_empty() && deletes.is_empty() {
                let storage = self.storage.clone();
                let holds = spawn_read(move || {
                    storage.validation_holds(&validation.keys, &validation.ranges)
                })
                .await?;
                return if holds {
                    Ok(())
                } else {
                    Err(Error::Conflict(
                        "row modified by another transaction since snapshot".into(),
                    ))
                };
            }
            let Validation { keys, ranges } = validation;
            return c
                .propose(WriteOp::Validated {
                    keys,
                    ranges,
                    puts,
                    deletes,
                })
                .await;
        }
        self.submit(puts, deletes, Some(validation)).await?;
        self.await_sync().await
    }

    /// Submit a plain `INSERT`: `new` keys must not already exist (duplicate
    /// detection happens in the write transaction), `aux` puts (index entries,
    /// counters) may overwrite. No separate existence read.
    pub async fn commit_insert(
        &self,
        new: Vec<(Vec<u8>, Vec<u8>)>,
        aux: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    ) -> Result<()> {
        if let Some(c) = self.consensus() {
            return c.propose(WriteOp::Insert { new, aux, deletes }).await;
        }
        self.submit_insert(new, aux, deletes).await?;
        self.await_sync().await
    }

    /// The local INSERT writer path (no consensus, no sync barrier).
    async fn submit_insert(
        &self,
        new: Vec<(Vec<u8>, Vec<u8>)>,
        aux: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    ) -> Result<()> {
        let (ack, wait) = oneshot::channel();
        self.writer
            .send(Job::Write(WriteJob {
                puts: aux,
                deletes,
                validation: None,
                insert_new: Some(new),
                ack,
            }))
            .await
            .map_err(|_| Error::Storage("writer thread stopped".into()))?;
        wait.await
            .map_err(|_| Error::Storage("write acknowledgement lost".into()))?
    }

    async fn submit(
        &self,
        puts: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
        validation: Option<Validation>,
    ) -> Result<()> {
        let (ack, wait) = oneshot::channel();
        self.writer
            .send(Job::Write(WriteJob {
                puts,
                deletes,
                validation,
                insert_new: None,
                ack,
            }))
            .await
            .map_err(|_| Error::Storage("writer thread stopped".into()))?;
        wait.await
            .map_err(|_| Error::Storage("write acknowledgement lost".into()))?
    }
}

/// Point reads in progress through [`read_in_place`], across the process.
static READS_IN_PLACE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Run a short read on this thread, never on the blocking pool: a handoff to
/// a pool thread and back cost more than the read (point lookups are 1.25x
/// faster on one connection without it).
///
/// While other reads are in progress, it reads straight on the worker. On the
/// multi-threaded runtime, `block_in_place` gives the worker's core to another
/// thread and wakes one for it, on every read; under concurrency that handoff
/// was the cost. Point lookups at 32 connections were 1.5x as fast without it
/// on Linux arm64 (2.2x at 128), 1.1x on macOS.
///
/// A read with no other in progress still goes through `block_in_place`. One
/// connection on Linux in a VM (OrbStack) answered 2.6x slower read straight
/// on the worker, in five of six rounds, and 32 connections through its port
/// forwarding 10% slower -- where the extra wakeup appears to keep the VM's
/// CPUs from going idle between queries. Kept for a lone read, one connection
/// answers as before on every setup measured.
///
/// For a read of one key. A read of several goes through
/// [`read_batch_in_place`].
pub fn read_in_place<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    in_place(true, f)
}

/// Run a read of a few keys on this thread, as [`read_in_place`] runs one, but
/// always through `block_in_place`.
///
/// A batch used to be read straight on the worker too while other reads were
/// in progress. From a cold disk that is a file read per key, up to 64 in a
/// row, and the worker's other tasks -- a Raft heartbeat among them -- waited
/// for all of them: no other worker can take a task from one that does not
/// yield. `block_in_place` hands the worker's core to another thread first,
/// at the cost of one handoff for the whole batch.
pub fn read_batch_in_place<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    in_place(false, f)
}

fn in_place<T>(straight_when_busy: bool, f: impl FnOnce() -> Result<T>) -> Result<T> {
    use std::sync::atomic::Ordering;
    struct InProgress;
    impl Drop for InProgress {
        fn drop(&mut self) {
            READS_IN_PLACE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            let alone = READS_IN_PLACE.fetch_add(1, Ordering::Relaxed) == 0;
            let _in_progress = InProgress;
            if alone || !straight_when_busy {
                tokio::task::block_in_place(f)
            } else {
                f()
            }
        }
        _ => f(),
    }
}

/// Run a blocking storage closure on the blocking pool so the async reactor
/// stays free for other connections.
/// What the embedding engine carries from the task that starts a read to
/// the blocking thread that runs it: the engine's per-statement state that a
/// closure it passes (a filter, an aggregate) reads there.
pub trait ReadContext: Send {
    /// Make it the running thread's; dropping the result restores the
    /// thread's own.
    fn enter(self: Box<Self>) -> Box<dyn std::any::Any>;
}

/// How a read captures its [`ReadContext`].
type CaptureReadContext = fn() -> Option<Box<dyn ReadContext>>;

static READ_CONTEXT: std::sync::OnceLock<CaptureReadContext> = std::sync::OnceLock::new();

/// Install how a read captures its [`ReadContext`] (once a process).
pub fn set_read_context(capture: CaptureReadContext) {
    let _ = READ_CONTEXT.set(capture);
}

async fn spawn_read<F, T>(f: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    let context = READ_CONTEXT.get().and_then(|capture| capture());
    tokio::task::spawn_blocking(move || {
        let _entered = context.map(ReadContext::enter);
        f()
    })
    .await
    .map_err(|e| Error::Storage(format!("read task failed: {e}")))?
}

/// The writer thread: block for one job, then greedily drain the queue and
/// commit everything in a single transaction (group commit).
fn writer_loop(storage: Arc<Storage>, mut rx: mpsc::Receiver<Job>, mut repl: Repl) {
    // A job pulled from the queue that belongs to the *other* batch kind is
    // carried to the next iteration instead of being pushed back.
    let mut carry: Option<Job> = None;
    loop {
        let first = match carry.take() {
            Some(j) => j,
            None => match rx.blocking_recv() {
                Some(j) => j,
                None => break,
            },
        };
        let first = match first {
            Job::Write(j) => j,
            Job::Ordered(batch) => {
                apply_ordered_batch(&storage, batch, &mut repl);
                continue;
            }
        };

        if first.validation.is_some() {
            // Group consecutive validated (transactional) commits into one
            // transaction (one fsync). Each is validated in turn against the
            // running state, so first-committer-wins ordering is preserved and a
            // conflict fails only that transaction.
            let mut jobs = vec![first];
            while jobs.len() < GROUP_COMMIT_MAX {
                match rx.try_recv() {
                    Ok(Job::Write(job)) if job.validation.is_some() => jobs.push(job),
                    Ok(job) => {
                        carry = Some(job); // another kind: next iteration
                        break;
                    }
                    Err(_) => break,
                }
            }
            apply_validated_group(&storage, jobs, &mut repl);
            continue;
        }

        // Group consecutive plain / INSERT writes into one transaction (one
        // fsync). INSERT jobs carry keys that must be new; duplicates are
        // detected inside the shared transaction.
        let mut jobs = vec![first];
        while jobs.len() < GROUP_COMMIT_MAX {
            match rx.try_recv() {
                Ok(Job::Write(job)) if job.validation.is_none() => jobs.push(job),
                Ok(job) => {
                    carry = Some(job); // another kind: next iteration
                    break;
                }
                Err(_) => break,
            }
        }
        apply_job_group(&storage, jobs, &mut repl);
    }
}

/// Apply a group of validated (transactional) commits in one write transaction,
/// acking each with its individual result and replicating those that committed.
fn apply_validated_group(storage: &Arc<Storage>, jobs: Vec<WriteJob>, repl: &mut Repl) {
    // Fast path: a single transaction avoids building the borrow vector.
    if jobs.len() == 1 && repl.binlog.is_none() {
        let job = jobs.into_iter().next().unwrap();
        let v = job.validation.as_ref().unwrap();
        let r = storage.apply_validated(&v.keys, &v.ranges, &job.puts, &job.deletes);
        if r.is_ok() && repl.active() {
            repl.publish(job.puts.clone(), job.deletes.clone());
        }
        let _ = job.ack.send(r);
        return;
    }

    let commits: Vec<crate::ValidatedCommit> = jobs
        .iter()
        .map(|j| {
            let v = j.validation.as_ref().unwrap();
            crate::ValidatedCommit {
                keys: &v.keys,
                ranges: &v.ranges,
                puts: &j.puts,
                deletes: &j.deletes,
            }
        })
        .collect();

    if repl.binlog.is_some() {
        let writes: Vec<_> = jobs
            .iter()
            .map(|j| (j.puts.clone(), j.deletes.clone()))
            .collect();
        let (mut lsns, mut mark) = (Vec::new(), None);
        let gate = repl.relaxed_gate.clone();
        let held = gate.as_ref().map(|g| g.hold());
        let outcome = storage.apply_validated_batch_with(&commits, &mut |applied| {
            repl.log_group(&writes, applied, &mut lsns, &mut mark)
        });
        drop(held);
        drop(commits);
        repl.finish_group(outcome.is_ok(), writes, &lsns, mark);
        ack_all(jobs, outcome);
        return;
    }

    match storage.apply_validated_batch(&commits) {
        Ok(results) => {
            for (job, r) in jobs.into_iter().zip(results) {
                if r.is_ok() && repl.active() {
                    repl.publish(job.puts.clone(), job.deletes.clone());
                }
                let _ = job.ack.send(r);
            }
        }
        Err(e) => {
            for job in jobs {
                let _ = job.ack.send(Err(Error::Storage(e.to_string())));
            }
        }
    }
}

/// Apply an [`OrderedBatch`] in one transaction, logging or publishing each op
/// that was applied, in order.
fn apply_ordered_batch(storage: &Arc<Storage>, batch: OrderedBatch, repl: &mut Repl) {
    let OrderedBatch { ops, meta, ack } = batch;
    let jobs: Vec<crate::OrderedJob<'_>> = ops
        .iter()
        .map(|op| match op {
            WriteOp::Plain { puts, deletes } => crate::OrderedJob {
                keys: &[],
                ranges: &[],
                new: None,
                puts,
                deletes,
            },
            WriteOp::Validated {
                keys,
                ranges,
                puts,
                deletes,
            } => crate::OrderedJob {
                keys,
                ranges,
                new: None,
                puts,
                deletes,
            },
            WriteOp::Insert { new, aux, deletes } => crate::OrderedJob {
                keys: &[],
                ranges: &[],
                new: Some(new),
                puts: aux,
                deletes,
            },
        })
        .collect();
    let writes: Vec<WriteSet> = if repl.active() {
        ops.iter()
            .map(|op| match op {
                WriteOp::Plain { puts, deletes } | WriteOp::Validated { puts, deletes, .. } => {
                    (puts.clone(), deletes.clone())
                }
                WriteOp::Insert { new, aux, deletes } => {
                    let mut p = new.clone();
                    p.extend_from_slice(aux);
                    (p, deletes.clone())
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    let outcome = if repl.binlog.is_some() {
        let (mut lsns, mut mark) = (Vec::new(), None);
        let gate = repl.relaxed_gate.clone();
        let held = gate.as_ref().map(|g| g.hold());
        let outcome = storage.apply_ordered_with(&jobs, &meta, &mut |applied| {
            repl.log_group(&writes, applied, &mut lsns, &mut mark)
        });
        drop(held);
        drop(jobs);
        repl.finish_group(outcome.is_ok(), writes, &lsns, mark);
        outcome
    } else {
        let outcome = storage.apply_ordered_with(&jobs, &meta, &mut |_| Ok(None));
        drop(jobs);
        if let Ok(results) = &outcome {
            for ((puts, deletes), r) in writes.into_iter().zip(results) {
                if r.is_ok() {
                    repl.publish(puts, deletes);
                }
            }
        }
        outcome
    };
    let _ = ack.send(outcome);
}

/// Acknowledge each job of a group with its own result, or all of them with the
/// group's error.
fn ack_all(jobs: Vec<WriteJob>, outcome: Result<Vec<Result<()>>>) {
    match outcome {
        Ok(results) => {
            for (job, r) in jobs.into_iter().zip(results) {
                let _ = job.ack.send(r);
            }
        }
        Err(e) => {
            for job in jobs {
                let _ = job.ack.send(Err(Error::Storage(e.to_string())));
            }
        }
    }
}

/// The put set a job applies (INSERT `new` keys become plain puts on a replica).
fn job_puts(j: &WriteJob) -> Vec<(Vec<u8>, Vec<u8>)> {
    match &j.insert_new {
        Some(new) => {
            let mut p = new.clone();
            p.extend_from_slice(&j.puts);
            p
        }
        None => j.puts.clone(),
    }
}

/// Apply a group of plain / INSERT jobs in a single transaction (group commit).
/// The common case is one commit for the whole group. If the group contains an
/// INSERT whose key already exists, the combined transaction aborts and the
/// jobs are retried individually so only the offending statement fails.
fn apply_job_group(storage: &Arc<Storage>, jobs: Vec<WriteJob>, repl: &mut Repl) {
    let apply_one = |j: &WriteJob| match &j.insert_new {
        Some(new) => storage.apply_insert(new, &j.puts, &j.deletes),
        None => storage.apply(&j.puts, &j.deletes),
    };

    if jobs.len() == 1 && repl.binlog.is_none() {
        let r = apply_one(&jobs[0]);
        if r.is_ok() && repl.active() {
            repl.publish(job_puts(&jobs[0]), jobs[0].deletes.clone());
        }
        let _ = jobs.into_iter().next().unwrap().ack.send(r);
        return;
    }

    // One transaction for the group, each job applied in turn (see
    // `Storage::apply_jobs`); published to replicas and the binlog one job at a
    // time, in the same order.
    let plain: Vec<crate::PlainJob<'_>> = jobs
        .iter()
        .map(|j| crate::PlainJob {
            new: j.insert_new.as_deref(),
            puts: &j.puts,
            deletes: &j.deletes,
        })
        .collect();
    if repl.binlog.is_some() {
        let writes: Vec<_> = jobs
            .iter()
            .map(|j| (job_puts(j), j.deletes.clone()))
            .collect();
        let (mut lsns, mut mark) = (Vec::new(), None);
        let gate = repl.relaxed_gate.clone();
        let held = gate.as_ref().map(|g| g.hold());
        let outcome = storage.apply_jobs_with(&plain, &mut |applied| {
            repl.log_group(&writes, applied, &mut lsns, &mut mark)
        });
        drop(held);
        drop(plain);
        repl.finish_group(outcome.is_ok(), writes, &lsns, mark);
        ack_all(jobs, outcome);
        return;
    }

    match storage.apply_jobs(&plain) {
        Ok(results) => {
            drop(plain);
            for (job, r) in jobs.into_iter().zip(results) {
                if r.is_ok() && repl.active() {
                    repl.publish(job_puts(&job), job.deletes.clone());
                }
                let _ = job.ack.send(r);
            }
        }
        Err(e) => {
            drop(plain);
            for job in jobs {
                let _ = job.ack.send(Err(Error::Storage(e.to_string())));
            }
        }
    }
}

#[cfg(test)]
mod group_commit_tests {
    use super::*;

    fn job(
        new: Option<Vec<(Vec<u8>, Vec<u8>)>>,
        puts: Vec<(Vec<u8>, Vec<u8>)>,
        deletes: Vec<Vec<u8>>,
    ) -> (WriteJob, oneshot::Receiver<Result<()>>) {
        let (ack, rx) = oneshot::channel();
        (
            WriteJob {
                puts,
                deletes,
                validation: None,
                insert_new: new,
                ack,
            },
            rx,
        )
    }

    /// The writer's group commit applies jobs in order and acks each. A Raft
    /// follower catching up submits committed entries together, so an INSERT
    /// and a later DELETE of the same row land in one group; the row used to
    /// survive there while the leader had deleted it.
    #[test]
    fn a_group_applies_its_jobs_in_order() {
        let storage = Arc::new(Storage::in_memory().unwrap());
        let (tx, _rx) = broadcast::channel(16);
        let mut repl = Repl {
            lsn: Arc::new(AtomicU64::new(0)),
            tx,
            binlog: None,
            relaxed_gate: None,
        };
        let k = b"data::t::k".to_vec();
        let (insert, a1) = job(Some(vec![(k.clone(), b"row".to_vec())]), vec![], vec![]);
        let (delete, a2) = job(None, vec![], vec![k.clone()]);
        apply_job_group(&storage, vec![insert, delete], &mut repl);
        assert!(a1.blocking_recv().unwrap().is_ok());
        assert!(a2.blocking_recv().unwrap().is_ok());
        assert_eq!(
            storage.get(&k).unwrap(),
            None,
            "the deleted row survived the group"
        );

        // A duplicate in a group fails only its own job.
        let (fine, a3) = job(
            Some(vec![(b"data::t::i".to_vec(), b"x".to_vec())]),
            vec![],
            vec![],
        );
        let (dup, a4) = job(
            Some(vec![
                (b"data::t::j".to_vec(), b"x".to_vec()),
                (b"data::t::j".to_vec(), b"y".to_vec()),
            ]),
            vec![],
            vec![],
        );
        apply_job_group(&storage, vec![fine, dup], &mut repl);
        assert!(a3.blocking_recv().unwrap().is_ok());
        assert!(matches!(
            a4.blocking_recv().unwrap(),
            Err(Error::Duplicate(..))
        ));
        assert!(storage.get(b"data::t::i").unwrap().is_some());
        assert_eq!(storage.get(b"data::t::j").unwrap(), None);
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use std::time::Duration;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "elyra_close_{tag}_{}_{}.edb",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        p
    }

    /// The defect this closes: dropping a `Db` starts the writer's exit but says
    /// nothing about when it finished, so an immediate reopen raced the thread
    /// and failed. Opening and closing the same file in a loop -- what an
    /// embedded test suite does -- hit it every time.
    #[tokio::test]
    async fn a_file_reopens_immediately_after_a_waited_close() {
        let path = temp_path("reopen");

        for round in 0..5u8 {
            let db = Db::open(&path).expect("open");
            db.commit(vec![(b"data::t::1".to_vec(), vec![round])], vec![])
                .await
                .unwrap();
            let closed = db.close_waiter();
            drop(db);
            assert!(
                closed.wait(Duration::from_secs(5)),
                "round {round}: the writer should have released the file"
            );
        }

        let db = Db::open(&path).expect("final open");
        assert_eq!(db.get(b"data::t::1".to_vec()).await.unwrap(), Some(vec![4]));
        let closed = db.close_waiter();
        drop(db);
        closed.wait(Duration::from_secs(5));
        std::fs::remove_file(&path).ok();
    }

    /// The waiter reports rather than hangs when a clone is still alive: the
    /// writer cannot exit while any sender exists, and that is a caller bug.
    #[tokio::test]
    async fn waiting_while_a_clone_lives_times_out() {
        let path = temp_path("clone");
        let db = Db::open(&path).expect("open");
        let survivor = db.clone();

        let closed = db.close_waiter();
        drop(db);
        assert!(
            !closed.wait(Duration::from_millis(200)),
            "a live clone keeps the file, so the wait must report failure"
        );

        drop(survivor);
        assert!(
            closed.wait(Duration::from_secs(5)),
            "and succeed once the last clone is gone"
        );
        std::fs::remove_file(&path).ok();
    }

    /// A second handle to a live file is a distinct, structured error, so a
    /// caller can act on it without reading the storage engine's message text.
    #[tokio::test]
    async fn a_second_handle_reports_storage_locked() {
        let path = temp_path("locked");
        let held = Db::open(&path).expect("open");

        match Db::open(&path) {
            Err(elyra_core::Error::StorageLocked(reported)) => {
                assert!(reported.contains("elyra_close_locked"), "got {reported}");
            }
            Err(other) => panic!("expected StorageLocked, got {other}"),
            Ok(_) => panic!("a second handle to a live file must not open"),
        }

        let closed = held.close_waiter();
        drop(held);
        closed.wait(Duration::from_secs(5));
        std::fs::remove_file(&path).ok();
    }

    /// A periodic flush under way holds the file open. The writer used to
    /// report the file released while one still had it, and a reopen failed.
    #[test]
    fn a_flush_under_way_holds_the_close_back() {
        let path = temp_path("flushing");
        let binlog = temp_path("flushing_binlog");
        // With a binlog the data file is flushed periodically, the binlog
        // first: holding the binlog stops a flush halfway, storage in hand.
        let db = Db::open_with_binlog(&path, Some(binlog.clone())).expect("open");
        let sync = db.binlog_sync.clone().expect("a binlog");
        let flushing = sync.hold();
        std::thread::sleep(flush_interval() * 3);

        let closed = db.close_waiter();
        drop(db);
        assert!(
            !closed.wait(Duration::from_millis(300)),
            "reported closed while a flush still held the file"
        );
        drop(flushing);
        assert!(closed.wait(Duration::from_secs(5)));
        let db = Db::open_with_binlog(&path, Some(binlog.clone())).expect("reopen");
        let closed = db.close_waiter();
        drop(db);
        closed.wait(Duration::from_secs(5));
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir_all(&binlog).ok();
    }

    /// Closing a database whose commits are not synced each (relaxed
    /// durability, or a binlog) flushes it: the last commits used to be on
    /// disk only if the periodic flush happened to run after them.
    #[tokio::test]
    async fn a_close_flushes_what_was_committed() {
        let path = temp_path("final_flush");
        let binlog = temp_path("final_flush_binlog");
        let flushes = |db: &Db| {
            db.storage
                .get(b"meta::flush_seq")
                .unwrap()
                .map_or(0, |v| u64::from_le_bytes(v[..8].try_into().unwrap()))
        };
        let db = Db::open_with_binlog(&path, Some(binlog.clone())).expect("open");
        let at_open = flushes(&db);
        db.commit(vec![(b"data::t::1".to_vec(), b"x".to_vec())], vec![])
            .await
            .unwrap();
        let closed = db.close_waiter();
        drop(db);
        assert!(closed.wait(Duration::from_secs(5)));

        let db = Db::open_with_binlog(&path, Some(binlog.clone())).expect("reopen");
        assert!(
            flushes(&db) > at_open,
            "nothing flushed the database as it closed"
        );
        let closed = db.close_waiter();
        drop(db);
        closed.wait(Duration::from_secs(5));
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir_all(&binlog).ok();
    }
}

#[cfg(test)]
mod read_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    /// A read of several keys in place hands its worker's core on, even while
    /// other reads are in progress. It used to read straight on the worker
    /// then, and a task queued behind it -- a Raft heartbeat -- waited for
    /// every key of a cold read.
    #[test]
    fn a_batch_read_lets_the_workers_other_tasks_run() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        // Another read in progress, on a thread of its own.
        let (started_tx, started) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let handle = rt.handle().clone();
        let other = std::thread::spawn(move || {
            let _rt = handle.enter();
            read_in_place(|| {
                started_tx.send(()).unwrap();
                let _ = held.recv();
                Ok(())
            })
        });
        started.recv().unwrap();
        let ran = rt
            .block_on(async {
                tokio::spawn(async {
                    let queued_ran = Arc::new(AtomicBool::new(false));
                    let flag = queued_ran.clone();
                    // Queued on this worker, the only one, behind the read.
                    tokio::spawn(async move { flag.store(true, Ordering::SeqCst) });
                    read_batch_in_place(|| {
                        let deadline = Instant::now() + Duration::from_secs(2);
                        while !queued_ran.load(Ordering::SeqCst) && Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Ok(queued_ran.load(Ordering::SeqCst))
                    })
                })
                .await
                .unwrap()
            })
            .unwrap();
        release.send(()).unwrap();
        other.join().unwrap().unwrap();
        assert!(ran, "the task queued behind the read waited for all of it");
    }
}

#[cfg(test)]
mod consensus_tests {
    use super::*;

    /// A Raft follower's consensus layer: it may not propose.
    struct Follower;

    #[async_trait::async_trait]
    impl Consensus for Follower {
        async fn propose(&self, _op: WriteOp) -> Result<()> {
            Err(Error::Storage(
                "not the leader: writes must go to the current leader".into(),
            ))
        }
    }

    /// A transaction that wrote nothing has only its reads to check, and is
    /// checked on the node it ran on. It was proposed to the Raft log, and on
    /// a follower a SERIALIZABLE or `FOR SHARE` transaction that only read
    /// failed at COMMIT.
    #[tokio::test]
    async fn a_commit_that_writes_nothing_needs_no_consensus() {
        let db = Db::in_memory().unwrap();
        let k = b"data::t::1".to_vec();
        db.commit(vec![(k.clone(), b"a".to_vec())], vec![])
            .await
            .unwrap();
        db.set_consensus(Arc::new(Follower));
        let read = |v: &[u8]| Validation {
            keys: vec![(k.clone(), Some(v.to_vec()))],
            ranges: vec![RangeSnapshot {
                start: b"data::t::".to_vec(),
                end: Some(b"data::t:;".to_vec()),
                content: vec![(k.clone(), v.to_vec())],
            }],
        };
        db.commit_validated(read(b"a"), vec![], vec![])
            .await
            .expect("what it read still holds");
        assert!(matches!(
            db.commit_validated(read(b"old"), vec![], vec![]).await,
            Err(Error::Conflict(_))
        ));
        // A transaction that writes still goes through consensus.
        assert!(matches!(
            db.commit_validated(read(b"a"), vec![(k.clone(), b"b".to_vec())], vec![])
                .await,
            Err(Error::Storage(_))
        ));
        assert_eq!(db.get(k).await.unwrap(), Some(b"a".to_vec()));
    }
}

//! MySQL's diagnostics area: the notes, warnings and error of the last
//! statement, for `SHOW WARNINGS`, `SHOW ERRORS`, `@@warning_count` and the
//! warning count of the OK and EOF packets.
//!
//! Each session has one [`Diagnostics`]. A statement from the client clears
//! it as it starts, unless it is itself a diagnostic statement (`SHOW
//! WARNINGS`, `SHOW ERRORS`, `SHOW COUNT(*) WARNINGS|ERRORS`), and its error,
//! if it fails, is the last condition in it -- as MySQL 8.4 keeps it. Up to
//! `@@max_error_count` conditions are kept; `@@warning_count` counts them
//! all.
//!
//! Code that raises a condition does not see the session: expression
//! evaluation is the same code for every caller. The statement runs inside
//! [`scope`] instead, which makes the session's area the current one for its
//! task, and [`warning`] finds it there. Nothing is looked up until a
//! condition is raised, so a statement that raises none pays only for the
//! scope it runs in. Work moved to a blocking thread takes the area along
//! with [`blocking`].

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use elyra_core::{ConditionItems, Error, Result, SignalCondition};

/// MySQL's `@@max_error_count` default.
pub const DEFAULT_MAX_ERROR_COUNT: usize = 1024;

/// `GET STACKED DIAGNOSTICS` where no handler is active.
pub const GET_STACKED_WITHOUT_HANDLER: u16 = 3004;

/// A condition's level, as `SHOW WARNINGS` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Note,
    Warning,
    Error,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Note => "Note",
            Level::Warning => "Warning",
            Level::Error => "Error",
        }
    }
}

/// One row of `SHOW WARNINGS`, and one condition of `GET DIAGNOSTICS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub level: Level,
    pub code: u16,
    pub message: String,
    pub sqlstate: [u8; 5],
    /// What `SIGNAL` or `RESIGNAL` set beside the text; `None` for a
    /// condition the server raised itself.
    pub items: Option<Box<ConditionItems>>,
    /// Raised before the handler now running was activated (see
    /// [`Diagnostics::mark_old`]).
    old: bool,
}

impl Condition {
    /// The condition of `error`, as an error leaves it in the area.
    pub fn of_error(error: &Error) -> Condition {
        let items = match error {
            Error::Signal(signal) => Some(Box::new(signal.items.clone())),
            _ => None,
        };
        Condition {
            level: Level::Error,
            code: error.mysql_code(),
            message: crate::client_table_names(&error.to_string()).into_owned(),
            sqlstate: *error.sqlstate(),
            items,
            old: false,
        }
    }

    /// A condition for `SIGNAL` to fill in.
    pub fn signalled() -> Condition {
        Condition {
            level: Level::Error,
            code: 1644,
            message: String::new(),
            sqlstate: *b"45000",
            items: Some(Box::default()),
            old: false,
        }
    }

    /// This condition as the error `SIGNAL` or `RESIGNAL` fails with.
    pub fn as_error(&self) -> Error {
        Error::Signal(Box::new(SignalCondition {
            code: self.code,
            sqlstate: self.sqlstate,
            message: self.message.clone(),
            items: self.items_set(),
        }))
    }

    /// Whether it was raised before the running handler was activated.
    pub fn is_old(&self) -> bool {
        self.old
    }

    /// The items beside the text. The server names the origin of its own
    /// conditions' SQLSTATE as MySQL does: the class and subclass values the
    /// standard reserves (starting with `0`-`4` or `A`-`H`) are `ISO 9075`'s.
    pub fn items_set(&self) -> ConditionItems {
        if let Some(items) = &self.items {
            return (**items).clone();
        }
        let origin = if matches!(self.sqlstate[0], b'0'..=b'4' | b'A'..=b'H') {
            "ISO 9075"
        } else {
            "MySQL"
        };
        ConditionItems {
            class_origin: Some(origin.into()),
            subclass_origin: Some(origin.into()),
            ..ConditionItems::default()
        }
    }
}

/// A copy of what a diagnostics area holds: what a handler's `GET STACKED
/// DIAGNOSTICS` and `RESIGNAL` read, and what a trigger puts back.
#[derive(Debug, Clone, Default)]
pub struct Area {
    pub conditions: Vec<Condition>,
    warnings: u64,
    errors: u64,
}

/// A session's diagnostics area.
///
/// The counts are atomics, and the conditions kept are behind a lock taken
/// only while there is room for one more: a statement that raises a
/// warning for each of a million rows, on several scan threads, counts them
/// without contending for the lock or formatting a message past
/// `@@max_error_count`.
#[derive(Debug)]
pub struct Diagnostics {
    conditions: Mutex<Vec<Condition>>,
    /// Every condition raised, kept or not: `@@warning_count`.
    warnings: AtomicU64,
    /// Every error raised: `@@error_count`.
    errors: AtomicU64,
    /// `conditions` holds `@@max_error_count` already.
    full: AtomicBool,
    /// The counts of the statement before the one running, which is what
    /// `SELECT @@warning_count` reports: the SELECT clears the area as it
    /// starts, as any statement but a diagnostic one does.
    previous_warnings: AtomicU64,
    previous_errors: AtomicU64,
    max_error_count: AtomicUsize,
    sql_notes: AtomicBool,
    /// `block_encryption_mode`, a place in [`crate::aes::MODES`].
    encryption_mode: AtomicU8,
    /// The statement running is an INSERT or UPDATE in strict mode without
    /// `IGNORE`, where MySQL makes some warnings errors (see [`warn_or_fail`]).
    strict_write: AtomicBool,
    /// `ERROR_FOR_DIVISION_BY_ZERO` is in the session's `sql_mode`.
    division_by_zero: AtomicBool,
    /// `NO_ZERO_DATE` is in the session's `sql_mode`.
    no_zero_date: AtomicBool,
    /// `NO_ZERO_IN_DATE` is in the session's `sql_mode`.
    no_zero_in_date: AtomicBool,
    /// The last statement read the area (`SHOW WARNINGS`): its own OK or EOF
    /// packet counts no warnings, as MySQL's does not.
    read: AtomicBool,
    /// The constants the statement has read once already (see [`once`]).
    once: Mutex<std::collections::HashSet<u64>>,
    /// Where each `RAND(n)` of the statement is in its sequence (see
    /// [`sequence`]).
    sequences: Mutex<std::collections::HashMap<u64, u64>>,
    /// The start of the running statement's date in the session time zone,
    /// in microseconds, or `i64::MIN` before one is set: the date MySQL
    /// puts a TIME on (see [`today`]).
    today: AtomicI64,
    /// The instant the statement started, in microseconds since the epoch,
    /// and the session's offset from UTC then: what every `NOW()` of it reads
    /// (see [`statement_clock`]).
    started: AtomicI64,
    offset: AtomicI64,
    /// The stored functions the statement may call (see `crate::storedfn`).
    functions: Mutex<crate::storedfn::Held>,
    /// The statement assigns user variables in its expressions.
    assigns: AtomicBool,
    /// The session's user variables, which an expression can assign.
    user_vars: Mutex<crate::uservar::UserVars>,
    /// What stops the statement (see [`crate::sleep`]).
    cancel: Mutex<Arc<elyra_core::cancel::QueryCancel>>,
    /// A strict `sql_mode` is set.
    strict: AtomicBool,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Diagnostics {
            conditions: Mutex::default(),
            warnings: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            full: AtomicBool::new(false),
            previous_warnings: AtomicU64::new(0),
            previous_errors: AtomicU64::new(0),
            max_error_count: AtomicUsize::new(DEFAULT_MAX_ERROR_COUNT),
            sql_notes: AtomicBool::new(true),
            encryption_mode: AtomicU8::new(0),
            strict_write: AtomicBool::new(false),
            // MySQL's default `sql_mode` has all three.
            division_by_zero: AtomicBool::new(true),
            no_zero_date: AtomicBool::new(true),
            no_zero_in_date: AtomicBool::new(true),
            read: AtomicBool::new(false),
            once: Mutex::default(),
            sequences: Mutex::default(),
            today: AtomicI64::new(i64::MIN),
            started: AtomicI64::new(i64::MIN),
            offset: AtomicI64::new(0),
            functions: Mutex::default(),
            assigns: AtomicBool::new(false),
            user_vars: Mutex::default(),
            cancel: Mutex::default(),
            strict: AtomicBool::new(true),
        }
    }
}

impl Diagnostics {
    fn kept(&self) -> std::sync::MutexGuard<'_, Vec<Condition>> {
        self.conditions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The stored functions the statement may call, and what it calls them
    /// from.
    pub(crate) fn functions_mut(&self) -> std::sync::MutexGuard<'_, crate::storedfn::Held> {
        self.functions.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn user_vars(&self) -> std::sync::MutexGuard<'_, crate::uservar::UserVars> {
        self.user_vars.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn cancel(&self) -> Arc<elyra_core::cancel::QueryCancel> {
        Arc::clone(&self.cancel.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub(crate) fn set_cancel(&self, cancel: Arc<elyra_core::cancel::QueryCancel>) {
        *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = cancel;
    }

    /// A statement from the client starts: the area is cleared unless the
    /// statement is a diagnostic one, which reads it.
    pub fn begin(&self, diagnostic: bool) {
        self.strict_write.store(false, Ordering::Relaxed);
        self.assigns.store(false, Ordering::Relaxed);
        self.today.store(i64::MIN, Ordering::Relaxed);
        self.started.store(i64::MIN, Ordering::Relaxed);
        self.read.store(diagnostic, Ordering::Relaxed);
        if diagnostic {
            return;
        }
        self.previous_warnings
            .store(self.warnings.load(Ordering::Relaxed), Ordering::Relaxed);
        self.previous_errors
            .store(self.errors.load(Ordering::Relaxed), Ordering::Relaxed);
        self.clear();
    }

    /// Clear the area, as each statement of a stored procedure does.
    pub fn clear(&self) {
        let mut kept = self.kept();
        kept.clear();
        self.once.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.sequences
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.warnings.store(0, Ordering::Relaxed);
        self.errors.store(0, Ordering::Relaxed);
        self.full.store(
            self.max_error_count.load(Ordering::Relaxed) == 0,
            Ordering::Relaxed,
        );
    }

    /// Raise a condition. A note is dropped with `sql_notes` off, as MySQL
    /// drops it; past `@@max_error_count` it is counted but not kept.
    pub fn push(&self, level: Level, code: u16, message: String) {
        self.push_with(level, code, || message);
    }

    /// [`push`](Self::push), making the message only if it is kept.
    pub fn push_with(&self, level: Level, code: u16, message: impl FnOnce() -> String) {
        if level == Level::Note && !self.sql_notes.load(Ordering::Relaxed) {
            return;
        }
        self.count_and_keep(level, || Condition {
            level,
            code,
            message: message(),
            sqlstate: *elyra_core::sqlstate_of(code),
            items: None,
            old: false,
        });
    }

    /// Raise `condition` as it is: `SIGNAL`'s, whose SQLSTATE is its own.
    pub fn push_condition(&self, condition: Condition) {
        self.count_and_keep(condition.level, || condition);
    }

    fn count_and_keep(&self, level: Level, condition: impl FnOnce() -> Condition) {
        self.warnings.fetch_add(1, Ordering::Relaxed);
        if level == Level::Error {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
        if self.full.load(Ordering::Relaxed) {
            return;
        }
        let max = self.max_error_count.load(Ordering::Relaxed);
        let mut kept = self.kept();
        if kept.len() < max {
            kept.push(condition());
        }
        if kept.len() >= max {
            self.full.store(true, Ordering::Relaxed);
        }
    }

    /// The statement failed with `error`: it ends the area, as in MySQL.
    /// Once: a procedure's statement, the `CALL` it runs in and the `CALL`
    /// around that one all fail with the one error, and `SIGNAL` has put its
    /// own there. `GET STACKED DIAGNOSTICS` outside a handler (3004) leaves
    /// the area as it was, as in MySQL.
    pub fn push_error(&self, error: &Error) {
        if error.mysql_code() == GET_STACKED_WITHOUT_HANDLER {
            return;
        }
        let condition = Condition::of_error(error);
        let recorded = self.kept().last().is_some_and(|last| {
            last.level == Level::Error
                && last.code == condition.code
                && last.message == condition.message
        });
        if !recorded {
            self.push_condition(condition);
        }
    }

    /// What the area holds.
    pub fn snapshot(&self) -> Area {
        Area {
            conditions: self.conditions(),
            warnings: self.warning_count(),
            errors: self.error_count(),
        }
    }

    /// Put `area` back as what the area holds.
    pub fn restore(&self, area: Area) {
        let mut kept = self.kept();
        self.warnings.store(area.warnings, Ordering::Relaxed);
        self.errors.store(area.errors, Ordering::Relaxed);
        let max = self.max_error_count.load(Ordering::Relaxed);
        self.full
            .store(area.conditions.len() >= max, Ordering::Relaxed);
        *kept = area.conditions;
    }

    /// A handler starts: what the area holds is what activated it.
    pub fn mark_old(&self) {
        for condition in self.kept().iter_mut() {
            condition.old = true;
        }
    }

    /// The conditions here are the handler's own from now on: `RESIGNAL`
    /// raised them again.
    pub fn mark_new(&self) {
        for condition in self.kept().iter_mut() {
            condition.old = false;
        }
    }

    /// The handler [`mark_old`](Self::mark_old) announced is done: as in
    /// MySQL the area keeps only what the handler's own statements raised.
    pub fn drop_old(&self) {
        let mut kept = self.kept();
        if !kept.iter().any(|condition| condition.old) {
            return;
        }
        let errors = |kept: &[Condition]| kept.iter().filter(|c| c.level == Level::Error).count();
        kept.retain(|condition| !condition.old);
        self.warnings.store(kept.len() as u64, Ordering::Relaxed);
        self.errors.store(errors(&kept) as u64, Ordering::Relaxed);
        let max = self.max_error_count.load(Ordering::Relaxed);
        self.full.store(kept.len() >= max, Ordering::Relaxed);
    }

    /// Whether anything was raised since the area was cleared.
    pub fn is_empty(&self) -> bool {
        self.warning_count() == 0
    }

    /// Every condition raised by the last statement: the warning count of
    /// its OK or EOF packet and of `SHOW COUNT(*) WARNINGS`.
    pub fn warning_count(&self) -> u64 {
        self.warnings.load(Ordering::Relaxed)
    }

    /// The warning count of the packet that ends the last statement: its
    /// conditions, or none for a statement that read them.
    pub fn packet_warning_count(&self) -> u16 {
        if self.read.load(Ordering::Relaxed) {
            return 0;
        }
        u16::try_from(self.warning_count()).unwrap_or(u16::MAX)
    }

    /// The errors raised by the last statement: `SHOW COUNT(*) ERRORS`.
    pub fn error_count(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    /// `@@warning_count` and `@@error_count` in the statement running.
    pub fn previous_counts(&self) -> (u64, u64) {
        (
            self.previous_warnings.load(Ordering::Relaxed),
            self.previous_errors.load(Ordering::Relaxed),
        )
    }

    /// The conditions kept, in the order they were raised.
    pub fn conditions(&self) -> Vec<Condition> {
        self.kept().clone()
    }

    pub fn max_error_count(&self) -> usize {
        self.max_error_count.load(Ordering::Relaxed)
    }

    pub fn set_max_error_count(&self, max: usize) {
        self.max_error_count.store(max, Ordering::Relaxed);
        let kept = self.kept();
        self.full.store(kept.len() >= max, Ordering::Relaxed);
    }

    pub fn sql_notes(&self) -> bool {
        self.sql_notes.load(Ordering::Relaxed)
    }

    pub(crate) fn encryption_mode(&self) -> u8 {
        self.encryption_mode.load(Ordering::Relaxed)
    }

    pub(crate) fn set_encryption_mode(&self, mode: u8) {
        self.encryption_mode.store(mode, Ordering::Relaxed);
    }

    pub fn set_sql_notes(&self, on: bool) {
        self.sql_notes.store(on, Ordering::Relaxed);
    }

    /// The statement's instant in the session time zone (`local_micros`,
    /// the instant NOW() is frozen to): its date is the one a TIME is on.
    pub fn set_today(&self, local_micros: i64) {
        const DAY: i64 = 86_400_000_000;
        self.today
            .store(local_micros.div_euclid(DAY) * DAY, Ordering::Relaxed);
    }

    /// The instant the statement started and the session's offset from UTC,
    /// both in microseconds.
    pub fn set_clock(&self, utc_micros: i64, offset_micros: i64) {
        self.started.store(utc_micros, Ordering::Relaxed);
        self.offset.store(offset_micros, Ordering::Relaxed);
        self.set_today(utc_micros.saturating_add(offset_micros));
    }

    /// The `sql_mode` flags conditions depend on.
    pub fn set_modes(&self, modes: ModeFlags) {
        self.division_by_zero
            .store(modes.error_for_division_by_zero, Ordering::Relaxed);
        self.no_zero_date
            .store(modes.no_zero_date, Ordering::Relaxed);
        self.no_zero_in_date
            .store(modes.no_zero_in_date, Ordering::Relaxed);
        self.strict.store(modes.strict, Ordering::Relaxed);
    }

    pub fn modes(&self) -> ModeFlags {
        ModeFlags {
            error_for_division_by_zero: self.division_by_zero.load(Ordering::Relaxed),
            no_zero_date: self.no_zero_date.load(Ordering::Relaxed),
            no_zero_in_date: self.no_zero_in_date.load(Ordering::Relaxed),
            strict: self.strict.load(Ordering::Relaxed),
        }
    }
}

/// The `sql_mode` flags that decide which conditions a value raises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeFlags {
    pub error_for_division_by_zero: bool,
    pub no_zero_date: bool,
    pub no_zero_in_date: bool,
    /// `STRICT_TRANS_TABLES` or `STRICT_ALL_TABLES`.
    pub strict: bool,
}

impl Default for ModeFlags {
    /// MySQL's default `sql_mode` has them all.
    fn default() -> Self {
        ModeFlags {
            error_for_division_by_zero: true,
            no_zero_date: true,
            no_zero_in_date: true,
            strict: true,
        }
    }
}

/// The current statement's `sql_mode` flags; MySQL's default outside one.
pub fn modes() -> ModeFlags {
    with_current(Diagnostics::modes).unwrap_or_default()
}

/// The session's `block_encryption_mode`, a place in [`crate::aes::MODES`].
pub(crate) fn encryption_mode() -> u8 {
    with_current(Diagnostics::encryption_mode).unwrap_or_default()
}

tokio::task_local! {
    static CURRENT: Arc<Diagnostics>;
}

std::thread_local! {
    static BLOCKING: RefCell<Option<Arc<Diagnostics>>> = const { RefCell::new(None) };
}

/// Run `future` with `diagnostics` as the area conditions are raised in.
pub async fn scope<F: std::future::Future>(diagnostics: Arc<Diagnostics>, future: F) -> F::Output {
    CURRENT.scope(diagnostics, future).await
}

/// The area conditions raised here go to, if any.
pub fn current() -> Option<Arc<Diagnostics>> {
    CURRENT
        .try_with(Arc::clone)
        .ok()
        .or_else(|| BLOCKING.with(|blocking| blocking.borrow().clone()))
}

/// Whether a statement is running here already: a statement run from inside
/// another (a trigger's, a procedure's) neither clears the area nor ends it.
pub fn in_scope() -> bool {
    CURRENT.try_with(|_| ()).is_ok()
}

/// Run `work` (on a blocking thread) with `diagnostics` as the current area.
pub fn blocking<R>(diagnostics: Option<Arc<Diagnostics>>, work: impl FnOnce() -> R) -> R {
    let Some(diagnostics) = diagnostics else {
        return work();
    };
    let previous = BLOCKING.with(|blocking| blocking.replace(Some(diagnostics)));
    struct Restore(Option<Arc<Diagnostics>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            BLOCKING.with(|blocking| *blocking.borrow_mut() = previous);
        }
    }
    let _restore = Restore(previous);
    work()
}

/// `tokio::task::spawn_blocking`, with the current area the worker's: a
/// parallel scan's conditions are the statement's.
pub fn spawn_blocking<F, R>(work: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let diagnostics = current();
    tokio::task::spawn_blocking(move || blocking(diagnostics, work))
}

/// The current area, carried by storage to the blocking thread a read runs
/// on (see [`elyra_storage::ReadContext`]): a filter or aggregate a
/// `scan_fold` evaluates there raises its conditions in the statement's
/// area, and reads the session's `sql_mode` from it.
struct ReadArea(Arc<Diagnostics>);

struct RestoreArea(Option<Arc<Diagnostics>>);

impl Drop for RestoreArea {
    fn drop(&mut self) {
        let previous = self.0.take();
        BLOCKING.with(|blocking| *blocking.borrow_mut() = previous);
    }
}

impl elyra_storage::ReadContext for ReadArea {
    fn enter(self: Box<Self>) -> Box<dyn std::any::Any> {
        let previous = BLOCKING.with(|blocking| blocking.replace(Some(self.0)));
        Box::new(RestoreArea(previous))
    }
}

/// Have storage reads carry the current area to their threads.
pub fn carry_into_reads() {
    elyra_storage::set_read_context(|| {
        current().map(|d| Box::new(ReadArea(d)) as Box<dyn elyra_storage::ReadContext>)
    });
}

/// Whether the statement running reads the constant `key` (its node in the
/// statement's tree and its value, hashed) for the first time. MySQL
/// converts a constant compared with a column once, when it plans the
/// statement, so its warning is raised once, not once a row; the engine
/// reads it a row at a time and raises it the first time. Each statement
/// has its own -- a procedure's, a trigger's too (see [`once_scope`]).
/// `true` without an area.
pub fn once(key: u64) -> bool {
    if is_quiet() {
        return true;
    }
    with_current(|diagnostics| {
        diagnostics
            .once
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key)
    })
    .unwrap_or(true)
}

/// The next state of the sequence `key` of the statement running, which
/// starts at `seed`; `None` without an area.
pub fn sequence(key: u64, seed: u64, next: impl Fn(u64) -> u64) -> Option<u64> {
    with_current(|diagnostics| {
        let mut sequences = diagnostics
            .sequences
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A tree copied for each row would leave one behind for each.
        if sequences.len() > 4096 {
            sequences.clear();
        }
        let state = sequences.entry(key).or_insert(seed);
        *state = next(*state);
        *state
    })
}

/// Note that the statement running assigns user variables (`:=`).
pub(crate) fn set_assigns() {
    with_current(|diagnostics| diagnostics.assigns.store(true, Ordering::Relaxed));
}

/// Whether the statement running, or one it runs, assigns user variables.
pub(crate) fn assigns() -> bool {
    with_current(|diagnostics| diagnostics.assigns.load(Ordering::Relaxed)).unwrap_or(false)
}

/// The user variables, to put back when a statement that assigns some is run
/// again; `None` for any other.
pub(crate) fn assigned_vars() -> Option<crate::uservar::UserVars> {
    assigns().then(|| with_user_vars(|vars| vars.clone()).ok())?
}

/// The user variables of the session whose statement is running.
pub(crate) fn with_user_vars<R>(
    work: impl FnOnce(&mut crate::uservar::UserVars) -> R,
) -> elyra_core::Result<R> {
    with_current(|diagnostics| work(&mut diagnostics.user_vars())).ok_or_else(|| {
        elyra_core::Error::Unsupported("a user variable assigned outside a session".into())
    })
}

/// The constants a statement has read once (see [`once`]) are its own, and so
/// is where its `RAND(n)` are (see [`sequence`]): a statement run inside another -- a procedure's, a trigger's, each time it
/// runs -- starts with none. When it ends the outer one's are back, with
/// its own added: a query's rows may be read after it returns.
pub struct OnceScope {
    diagnostics: Option<Arc<Diagnostics>>,
    outer: std::collections::HashSet<u64>,
    sequences: std::collections::HashMap<u64, u64>,
}

pub fn once_scope() -> OnceScope {
    let diagnostics = current();
    let outer = diagnostics
        .as_ref()
        .map(|d| std::mem::take(&mut *d.once.lock().unwrap_or_else(|e| e.into_inner())))
        .unwrap_or_default();
    let sequences = diagnostics
        .as_ref()
        .map(|d| std::mem::take(&mut *d.sequences.lock().unwrap_or_else(|e| e.into_inner())))
        .unwrap_or_default();
    OnceScope {
        diagnostics,
        outer,
        sequences,
    }
}

impl Drop for OnceScope {
    fn drop(&mut self) {
        if let Some(d) = &self.diagnostics {
            let mut once = d.once.lock().unwrap_or_else(|e| e.into_inner());
            once.extend(self.outer.drain());
            let mut sequences = d.sequences.lock().unwrap_or_else(|e| e.into_inner());
            sequences.extend(self.sequences.drain());
        }
    }
}

/// The start of the running statement's date in the session time zone, if
/// a statement has set it.
pub fn today() -> Option<i64> {
    with_current(|diagnostics| diagnostics.today.load(Ordering::Relaxed))
        .filter(|&today| today != i64::MIN)
}

/// The instant the running statement started, in microseconds since the epoch,
/// and the session's offset from UTC; `None` outside a statement. MySQL's
/// `NOW()` is this for the whole statement, wherever it is evaluated: a
/// column default included.
pub fn statement_clock() -> Option<(i64, i64)> {
    with_current(|diagnostics| {
        (
            diagnostics.started.load(Ordering::Relaxed),
            diagnostics.offset.load(Ordering::Relaxed),
        )
    })
    .filter(|&(started, _)| started != i64::MIN)
}

/// Raise a condition in the current area; without one (an internal
/// evaluation outside any statement) it is dropped.
pub fn raise(level: Level, code: u16, message: impl FnOnce() -> String) {
    if is_quiet() {
        return;
    }
    with_current(|diagnostics| diagnostics.push_with(level, code, message));
}

std::thread_local! {
    static QUIET: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn is_quiet() -> bool {
    QUIET.with(std::cell::Cell::get) > 0
}

/// Run `work` raising nothing: no condition, and no warning a strict write
/// makes an error. For what the engine evaluates on its own account and
/// MySQL does not -- a constant read ahead of the rows to plan an index
/// lookup -- whose conditions the rows raise when they are read.
pub fn quiet<R>(work: impl FnOnce() -> R) -> R {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            QUIET.with(|q| q.set(q.get() - 1));
        }
    }
    QUIET.with(|q| q.set(q.get() + 1));
    let _restore = Restore;
    work()
}

/// Run `f` on the current area, if there is one, without taking a reference
/// to it: scan threads raising a warning for each row do not contend for
/// its reference count.
fn with_current<R>(f: impl FnOnce(&Diagnostics) -> R) -> Option<R> {
    let mut f = Some(f);
    if let Ok(result) = CURRENT.try_with(|diagnostics| (f.take().expect("unused"))(diagnostics)) {
        return Some(result);
    }
    let f = f.take()?;
    BLOCKING.with(|blocking| blocking.borrow().as_deref().map(f))
}

pub fn warning(code: u16, message: impl FnOnce() -> String) {
    raise(Level::Warning, code, message);
}

pub fn note(code: u16, message: impl FnOnce() -> String) {
    raise(Level::Note, code, message);
}

/// Mark the statement running as a strict INSERT or UPDATE (strict mode, no
/// `IGNORE`), until the guard is dropped.
pub fn strict_write(on: bool) -> StrictWrite {
    let diagnostics = current();
    let previous = diagnostics
        .as_ref()
        .map(|d| d.strict_write.swap(on, Ordering::Relaxed))
        .unwrap_or(false);
    StrictWrite {
        diagnostics,
        previous,
    }
}

/// Whether the statement running is a strict write, where a conversion's
/// warning is an error (see [`strict_write`]).
pub fn in_strict_write() -> bool {
    with_current(|diagnostics| diagnostics.strict_write.load(Ordering::Relaxed)).unwrap_or(false)
}

pub struct StrictWrite {
    diagnostics: Option<Arc<Diagnostics>>,
    previous: bool,
}

impl Drop for StrictWrite {
    fn drop(&mut self) {
        if let Some(d) = &self.diagnostics {
            d.strict_write.store(self.previous, Ordering::Relaxed);
        }
    }
}

/// Raise warning `code`, or fail with it as an error where MySQL does: in a
/// strict INSERT or UPDATE (`DATE_ADD` overflowing is 1441 there, NULL with
/// a warning in a SELECT).
pub fn warn_or_fail(code: u16, message: impl FnOnce() -> String) -> Result<()> {
    if is_quiet() {
        return Ok(());
    }
    with_current(|diagnostics| {
        if diagnostics.strict_write.load(Ordering::Relaxed) {
            return Err(Error::Raised(code, message()));
        }
        diagnostics.push_with(Level::Warning, code, message);
        Ok(())
    })
    .unwrap_or(Ok(()))
}

/// Division by zero: NULL, with warning 1365 when `sql_mode` has
/// `ERROR_FOR_DIVISION_BY_ZERO`, and error 1365 in a strict INSERT or
/// UPDATE then -- as MySQL answers it.
pub fn division_by_zero() -> Result<()> {
    if is_quiet() {
        return Ok(());
    }
    with_current(|diagnostics| {
        if !diagnostics.division_by_zero.load(Ordering::Relaxed) {
            return Ok(());
        }
        if diagnostics.strict_write.load(Ordering::Relaxed) {
            return Err(Error::Raised(1365, "Division by 0".into()));
        }
        diagnostics.push_with(Level::Warning, 1365, || "Division by 0".into());
        Ok(())
    })
    .unwrap_or(Ok(()))
}

/// Whether `sql` reads the diagnostics area rather than clearing it: `SHOW
/// WARNINGS`, `SHOW ERRORS` (with a `LIMIT`) and `SHOW COUNT(*) WARNINGS|ERRORS`.
pub fn is_diagnostic_statement(sql: &str) -> bool {
    parse_diagnostic_statement(sql).is_some()
}

/// A diagnostic statement: `SHOW [COUNT(*)] WARNINGS|ERRORS [LIMIT [offset,] n]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticStatement {
    /// `SHOW COUNT(*) ...`: the count, not the conditions.
    pub count: bool,
    /// `... ERRORS`: errors only.
    pub errors: bool,
    pub offset: usize,
    pub limit: Option<usize>,
}

/// Read a diagnostic statement, or `None` for any other. Comments and
/// whitespace are skipped as the lexer skips them, wherever they are:
/// `/* app */ SHOW WARNINGS` (sqlcommenter) and `SHOW WARNINGS LIMIT 1
/// OFFSET 2` are read, so the area is not cleared before a statement that
/// lists it.
pub fn parse_diagnostic_statement(sql: &str) -> Option<DiagnosticStatement> {
    // Every statement is asked: answer without allocating for one that does
    // not start with SHOW.
    let mut tokens = Tokens { rest: sql };
    if !tokens.next()?.eq_ignore_ascii_case("show") {
        return None;
    }
    let mut words: Vec<&str> = Vec::new();
    for token in tokens {
        if words.len() > 16 {
            return None;
        }
        words.push(token);
    }
    while words.last() == Some(&";") {
        words.pop();
    }
    let word = |at: usize, expected: &str| {
        words
            .get(at)
            .is_some_and(|word| word.eq_ignore_ascii_case(expected))
    };
    let mut at = 0;
    let count = word(0, "count");
    if count {
        if !(word(1, "(") && word(2, "*") && word(3, ")")) {
            return None;
        }
        at = 4;
    }
    let errors = if word(at, "warnings") {
        false
    } else if word(at, "errors") {
        true
    } else {
        return None;
    };
    at += 1;
    let mut statement = DiagnosticStatement {
        count,
        errors,
        offset: 0,
        limit: None,
    };
    if at == words.len() {
        return Some(statement);
    }
    if count || !word(at, "limit") {
        return None;
    }
    let number = |at: usize| words.get(at).and_then(|word| word.parse::<usize>().ok());
    let first = number(at + 1)?;
    match words.len() - at {
        2 => statement.limit = Some(first),
        4 if word(at + 2, ",") => {
            statement.offset = first;
            statement.limit = Some(number(at + 3)?);
        }
        4 if word(at + 2, "offset") => {
            statement.limit = Some(first);
            statement.offset = number(at + 3)?;
        }
        _ => return None,
    }
    Some(statement)
}

/// Whether `sql`'s first word, comments skipped, is SHOW.
pub fn starts_with_show(sql: &str) -> bool {
    (Tokens { rest: sql })
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("show"))
}

/// The tokens of a statement as far as a diagnostic statement needs them:
/// words and numbers, and each other character on its own, with
/// whitespace and comments (`/* */`, `-- `, `#`) skipped. An executable
/// comment's text (`/*!40101 ... */`) is not a statement's, and ends the
/// tokens with something no diagnostic statement has.
struct Tokens<'a> {
    rest: &'a str,
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        loop {
            self.rest = self.rest.trim_start();
            if let Some(after) = self.rest.strip_prefix("/*") {
                if after.starts_with('!') {
                    let token = &self.rest[..3];
                    self.rest = "";
                    return Some(token);
                }
                self.rest = after.find("*/").map_or("", |end| &after[end + 2..]);
            } else if self.rest.starts_with('#')
                || (self.rest.starts_with("--")
                    && self.rest[2..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace))
            {
                self.rest = self.rest.find('\n').map_or("", |end| &self.rest[end..]);
            } else {
                break;
            }
        }
        let first = self.rest.chars().next()?;
        let len = if first.is_ascii_alphanumeric() || first == '_' {
            self.rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(self.rest.len())
        } else {
            first.len_utf8()
        };
        let (token, rest) = self.rest.split_at(len);
        self.rest = rest;
        Some(token)
    }
}

#[cfg(test)]
mod parse_tests {
    use super::{is_diagnostic_statement, parse_diagnostic_statement, DiagnosticStatement};

    #[test]
    fn diagnostic_statements_are_recognised() {
        let plain = DiagnosticStatement {
            count: false,
            errors: false,
            offset: 0,
            limit: None,
        };
        assert_eq!(parse_diagnostic_statement("SHOW WARNINGS"), Some(plain));
        assert_eq!(
            parse_diagnostic_statement("show errors limit 1, 2;"),
            Some(DiagnosticStatement {
                errors: true,
                offset: 1,
                limit: Some(2),
                ..plain
            })
        );
        assert_eq!(
            parse_diagnostic_statement("SHOW WARNINGS LIMIT 5 OFFSET 3"),
            Some(DiagnosticStatement {
                offset: 3,
                limit: Some(5),
                ..plain
            })
        );
        assert_eq!(
            parse_diagnostic_statement("SHOW COUNT ( * ) ERRORS"),
            Some(DiagnosticStatement {
                count: true,
                errors: true,
                ..plain
            })
        );
        // Comments and whitespace anywhere, as the lexer skips them.
        for sql in [
            "/* app='x',route='/a' */ SHOW WARNINGS",
            "SHOW WARNINGS /* tail */",
            "SHOW /* mid */ WARNINGS;",
            "-- note\nSHOW WARNINGS",
            "# note\nSHOW\n\tWARNINGS\n",
            &format!("{}SHOW WARNINGS", " ".repeat(200)),
        ] {
            assert_eq!(parse_diagnostic_statement(sql), Some(plain), "{sql:?}");
        }
        assert_eq!(
            parse_diagnostic_statement("SHOW WARNINGS LIMIT 5   OFFSET\n 3 /* x */ ;"),
            Some(DiagnosticStatement {
                offset: 3,
                limit: Some(5),
                ..plain
            })
        );
        assert_eq!(
            parse_diagnostic_statement("/* a */ SHOW COUNT(*) /* b */ WARNINGS"),
            Some(DiagnosticStatement {
                count: true,
                ..plain
            })
        );
        assert_eq!(parse_diagnostic_statement("SHOW WARNINGS LIMIT"), None);
        assert_eq!(parse_diagnostic_statement("SHOW WARNINGS x"), None);
        assert_eq!(
            parse_diagnostic_statement("SHOW COUNT(*) WARNINGS LIMIT 1"),
            None
        );
        assert_eq!(
            parse_diagnostic_statement("SHOW /*!80000 WARNINGS */"),
            None
        );
        assert_eq!(parse_diagnostic_statement("SHOW VARIABLES"), None);
        assert_eq!(parse_diagnostic_statement("SHOWWARNINGS"), None);
        assert!(is_diagnostic_statement("  show  warnings"));
        assert!(is_diagnostic_statement("SHOW COUNT(*) WARNINGS"));
        assert!(!is_diagnostic_statement("SELECT @@warning_count"));
        assert!(!is_diagnostic_statement(
            "SHOW VARIABLES LIKE 'max_error_count'"
        ));
    }
}

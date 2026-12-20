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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use elyra_core::{Error, Result};

/// MySQL's `@@max_error_count` default.
pub const DEFAULT_MAX_ERROR_COUNT: usize = 1024;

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

/// One row of `SHOW WARNINGS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub level: Level,
    pub code: u16,
    pub message: String,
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
    /// The statement running is an INSERT or UPDATE in strict mode without
    /// `IGNORE`, where MySQL makes some warnings errors (see [`warn_or_fail`]).
    strict_write: AtomicBool,
    /// `ERROR_FOR_DIVISION_BY_ZERO` is in the session's `sql_mode`.
    division_by_zero: AtomicBool,
    /// The last statement read the area (`SHOW WARNINGS`): its own OK or EOF
    /// packet counts no warnings, as MySQL's does not.
    read: AtomicBool,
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
            strict_write: AtomicBool::new(false),
            division_by_zero: AtomicBool::new(false),
            read: AtomicBool::new(false),
        }
    }
}

impl Diagnostics {
    fn kept(&self) -> std::sync::MutexGuard<'_, Vec<Condition>> {
        self.conditions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A statement from the client starts: the area is cleared unless the
    /// statement is a diagnostic one, which reads it.
    pub fn begin(&self, diagnostic: bool) {
        self.strict_write.store(false, Ordering::Relaxed);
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
            kept.push(Condition {
                level,
                code,
                message: message(),
            });
        }
        if kept.len() >= max {
            self.full.store(true, Ordering::Relaxed);
        }
    }

    /// The statement failed with `error`: it ends the area, as in MySQL.
    pub fn push_error(&self, error: &Error) {
        self.push(
            Level::Error,
            error.mysql_code(),
            crate::client_table_names(&error.to_string()).into_owned(),
        );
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

    pub fn set_sql_notes(&self, on: bool) {
        self.sql_notes.store(on, Ordering::Relaxed);
    }

    pub fn set_division_by_zero(&self, on: bool) {
        self.division_by_zero.store(on, Ordering::Relaxed);
    }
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

/// Raise a condition in the current area; without one (an internal
/// evaluation outside any statement) it is dropped.
pub fn raise(level: Level, code: u16, message: impl FnOnce() -> String) {
    with_current(|diagnostics| diagnostics.push_with(level, code, message));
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

/// Read a diagnostic statement, or `None` for any other (and for one this
/// does not understand, which the parser then refuses).
pub fn parse_diagnostic_statement(sql: &str) -> Option<DiagnosticStatement> {
    let sql = sql.trim_start();
    // Every statement is asked: answer without copying one that is not.
    if sql.len() > 128 || !sql.get(..4)?.eq_ignore_ascii_case("show") {
        return None;
    }
    let sql = sql.trim_end().trim_end_matches(';').trim_end();
    let lower = sql.to_ascii_lowercase();
    let rest = lower.strip_prefix("show")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let (count, rest) = match rest.strip_prefix("count") {
        Some(after) => {
            let compact: String = after.chars().filter(|c| !c.is_whitespace()).collect();
            let tail = compact.strip_prefix("(*)")?;
            // What follows `(*)` once spaces are gone; re-find it in `after`.
            let word = if tail.starts_with("warnings") {
                "warnings"
            } else if tail.starts_with("errors") {
                "errors"
            } else {
                return None;
            };
            let at = after.find(word)?;
            (true, &after[at..])
        }
        None => (false, rest),
    };
    let (errors, rest) = match rest.strip_prefix("warnings") {
        Some(rest) => (false, rest),
        None => (true, rest.strip_prefix("errors")?),
    };
    let rest = rest.trim();
    let mut statement = DiagnosticStatement {
        count,
        errors,
        offset: 0,
        limit: None,
    };
    if rest.is_empty() {
        return Some(statement);
    }
    if count {
        return None;
    }
    let limit = rest.strip_prefix("limit")?;
    if !limit.starts_with(char::is_whitespace) {
        return None;
    }
    let number = |text: &str| text.trim().parse::<usize>().ok();
    let limit = limit.trim();
    if let Some((offset, n)) = limit.split_once(',') {
        statement.offset = number(offset)?;
        statement.limit = Some(number(n)?);
    } else if let Some((n, offset)) = limit.split_once(" offset ") {
        statement.limit = Some(number(n)?);
        statement.offset = number(offset)?;
    } else {
        statement.limit = Some(number(limit)?);
    }
    Some(statement)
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

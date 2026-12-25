//! `SLEEP(seconds)` and `BENCHMARK(count, expr)`: the functions that take
//! time, which `KILL` and `ELYRASQL_QUERY_TIMEOUT_MS` cut short.
//!
//! A `SELECT SLEEP(n)` without a FROM waits as a task and holds no thread
//! ([`select_item`]). Anywhere else the call is made in the middle of a row,
//! which is no place to await: the thread waits, and its worker is handed on
//! to the other sessions.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use elyra_core::cancel::QueryCancel;
use elyra_core::{Error, Result, Schema, Value};
use sqlparser::ast::Expr;

use crate::{diag, predicate};

/// How often a sleeping statement looks whether it is to stop.
const LOOK: Duration = Duration::from_millis(20);

/// How many calls may hold a thread at once: the runtime has 512 for this and
/// for every read of the storage.
const MOST_THREADS: usize = 256;

std::thread_local! {
    static ANSWERS: Cell<bool> = const { Cell::new(false) };
}

/// Run `work`, in which a sleep that is killed answers 1, and the statement
/// goes on with that: what MySQL does where no row is read (`SELECT SLEEP(9)`,
/// `SET @a = SLEEP(9)`). Elsewhere the statement ends with 1317.
pub(crate) fn answering<R>(work: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ANSWERS.with(|answers| answers.set(self.0));
        }
    }
    let _restore = Restore(ANSWERS.with(|answers| answers.replace(true)));
    work()
}

/// Whether the statement was killed; an error when that ends it, or when it
/// is out of time.
fn killed(cancel: &QueryCancel, answers: bool) -> Result<bool> {
    match cancel.check_budget() {
        Err(Error::Interrupted) if answers => Ok(true),
        checked => checked.map(|()| false),
    }
}

/// How long `SLEEP(value)` takes.
fn duration(value: &Value) -> Result<Duration> {
    let seconds = predicate::dnum(std::slice::from_ref(value), 0);
    match seconds {
        // More than a `Duration` holds is for ever.
        Some(s) if s >= 0.0 => Ok(Duration::try_from_secs_f64(s).unwrap_or(Duration::MAX)),
        _ => {
            const MESSAGE: &str = "Incorrect arguments to sleep.";
            if diag::modes().strict {
                return Err(Error::Raised(1210, MESSAGE.into()));
            }
            diag::warning(1210, || MESSAGE.into());
            Ok(Duration::ZERO)
        }
    }
}

/// The time from `start` to the next look, if `length` is not over.
fn step(start: Instant, length: Duration) -> Option<Duration> {
    let left = length.checked_sub(start.elapsed())?;
    (!left.is_zero()).then(|| left.min(LOOK))
}

fn cancel() -> Arc<QueryCancel> {
    diag::current().map_or_else(Arc::default, |d| d.cancel())
}

/// `SLEEP(value)` in the middle of a row.
pub(crate) fn eval(value: &Value) -> Result<Value> {
    let length = duration(value)?;
    let (cancel, answers) = (cancel(), ANSWERS.with(Cell::get));
    let start = Instant::now();
    if killed(&cancel, answers)? {
        return Ok(Value::Int(1));
    }
    if length.is_zero() {
        return Ok(Value::Int(0));
    }
    static THREADS: AtomicUsize = AtomicUsize::new(0);
    struct Held;
    impl Drop for Held {
        fn drop(&mut self) {
            THREADS.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let others = THREADS.fetch_add(1, Ordering::Relaxed);
    let _held = Held;
    if others >= MOST_THREADS {
        return Err(Error::Query(format!(
            "too many statements are in SLEEP() at once (limit {MOST_THREADS})"
        )));
    }
    crate::exec::cpu_bound(|| {
        while let Some(step) = step(start, length) {
            std::thread::sleep(step);
            if killed(&cancel, answers)? {
                return Ok(Value::Int(1));
            }
        }
        Ok(Value::Int(0))
    })
}

/// The value of the item `expr` of a SELECT without a FROM when it is a
/// sleep, which is waited for without a thread.
pub(crate) async fn select_item(expr: &Expr) -> Option<Result<Value>> {
    let Expr::Function(f) = expr else {
        return match expr {
            Expr::Nested(e) => Box::pin(select_item(e)).await,
            _ => None,
        };
    };
    let [name] = f.name.0.as_slice() else {
        return None;
    };
    if !name.value.eq_ignore_ascii_case("sleep") || f.over.is_some() {
        return None;
    }
    let args = predicate::function_arg_exprs(f).ok()?;
    let [seconds] = args.as_slice() else {
        return None;
    };
    let length = answering(|| predicate::eval_row(seconds, &Schema::new(Vec::new()), &[]))
        .and_then(|value| duration(&value));
    let length = match length {
        Ok(length) => length,
        Err(error) => return Some(Err(error)),
    };
    let (cancel, start) = (cancel(), Instant::now());
    loop {
        match killed(&cancel, true) {
            Ok(false) => {}
            Ok(true) => return Some(Ok(Value::Int(1))),
            Err(error) => return Some(Err(error)),
        }
        match step(start, length) {
            Some(step) => tokio::time::sleep(step).await,
            None => return Some(Ok(Value::Int(0))),
        }
    }
}

/// `BENCHMARK(count, expr)`: `expr` computed `count` times, and 0.
pub(crate) fn benchmark(count: &Value, mut work: impl FnMut() -> Result<Value>) -> Result<Value> {
    let Some(count) = crate::strfn::integer(count) else {
        return Ok(Value::Null);
    };
    if count < 0 {
        diag::warning(1411, || {
            format!("Incorrect count value: '{count}' for function benchmark")
        });
        return Ok(Value::Null);
    }
    let (cancel, answers) = (cancel(), ANSWERS.with(Cell::get));
    crate::exec::cpu_bound(|| {
        for n in 0..count {
            // The clock is read once in a while: `expr` may be a constant.
            if n % 256 == 0 && killed(&cancel, answers)? {
                break;
            }
            work()?;
        }
        Ok(Value::Int(0))
    })
}

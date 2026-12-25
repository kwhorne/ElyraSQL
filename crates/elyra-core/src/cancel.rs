//! Cooperative cancellation for statement execution.
//!
//! A `tokio::time::timeout` around a query can only take effect at an `.await`
//! point, so it cannot stop a long stretch of synchronous CPU work: the future is
//! never polled again until that stretch finishes, and work already handed to a
//! blocking thread keeps running even after the caller has given up. The practical
//! consequence is that a wall-clock timeout alone does not free the CPU.
//!
//! The engine therefore checks a shared token at cheap intervals inside its hot
//! row loops. When the deadline has passed (or the statement was killed) the
//! loop stops and the query returns an error, releasing the thread it was using.
//!
//! `KILL` sets the same token. A connection has one for its whole life, and says
//! when a statement of it begins and ends ([`QueryCancel::begin`],
//! [`QueryCancel::end`]): `KILL QUERY` marks the token only between the two, in
//! one atomic step with looking, so it stops the statement that was running when
//! it was sent and never the one after it. `KILL CONNECTION` marks it for good.
//!
//! A client that goes away while its query runs has no use for the answer:
//! the server marks the token of one that only reads
//! ([`QueryCancel::abandon`]). A write runs to its end, as in MySQL. When the
//! server stops, every statement does ([`stop_all`]).
//!
//! The token only asks. A write already handed to the storage or to the Raft
//! log is waited for like any other and answered with its own outcome, so a
//! committed statement is never reported as interrupted.
//!
//! Checks must be nearly free, since they sit in per-row loops: callers hold a
//! [`CancelCheck`], which only consults the clock once every
//! [`CHECK_INTERVAL`] rows.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use crate::Error;

/// Rows processed between two clock reads. Large enough that the check is
/// negligible per row, small enough that a query stops promptly.
pub const CHECK_INTERVAL: u32 = 1024;

/// Process-wide monotonic origin, so a deadline can live in an atomic as a plain
/// nanosecond offset (an `Instant` is not atomically storable).
fn origin() -> Instant {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    *ORIGIN.get_or_init(Instant::now)
}

fn now_ns() -> u64 {
    origin().elapsed().as_nanos() as u64
}

/// A statement of the connection is running.
const RUNNING: u8 = 1;
/// The running statement was killed (`KILL QUERY`).
const QUERY_KILLED: u8 = 2;
/// The connection was killed (`KILL CONNECTION`).
const CONNECTION_KILLED: u8 = 4;
/// It was killed by another connection, and is sent nothing more. One that
/// kills itself is still sent the error of its `KILL`.
const CUT_OFF: u8 = 8;
/// The running statement only reads, as far as it has come.
const READS: u8 = 16;
/// The connection's client went away, which is why it was killed.
const ABANDONED: u8 = 32;
/// The running statement goes over many rows ([`QueryCancel::is_long`]).
const LONG: u8 = 64;

/// The server is stopping.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// The server stops: every statement a client is running ends at its next
/// check. The process waits for the thread each of them holds.
pub fn stop_all() {
    STOPPING.store(true, Ordering::Release);
}

/// Whether the server is stopping.
pub fn stopping() -> bool {
    STOPPING.load(Ordering::Acquire)
}

/// The two directions a connection can be waiting on its client in.
#[derive(Debug, Clone, Copy)]
pub enum Io {
    Read,
    Write,
}

/// Shared cancellation state of a session: of the statement running on it, and
/// of the connection it serves.
#[derive(Debug, Default)]
pub struct QueryCancel {
    /// Deadline in nanoseconds since [`origin`]; `0` means "no deadline".
    deadline_ns: AtomicU64,
    /// The deadline of the statement armed last, which stays when its rows are
    /// read after it ([`QueryCancel::check_budget`]).
    budget_ns: AtomicU64,
    /// [`RUNNING`], [`QUERY_KILLED`], [`CONNECTION_KILLED`] and [`CUT_OFF`].
    state: AtomicU8,
    /// The configured timeout, kept only so the error message can quote it.
    timeout_ms: AtomicU64,
    /// What waits for the client, by [`Io`]: woken when the connection is
    /// killed.
    waiting: Mutex<[Option<Waker>; 2]>,
}

impl QueryCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a statement's time budget: `timeout` from now, if any. Called once
    /// per statement, never in a hot loop.
    pub fn arm(&self, timeout: Option<Duration>) {
        match timeout {
            Some(d) => {
                self.timeout_ms
                    .store(d.as_millis() as u64, Ordering::Relaxed);
                // Saturate rather than wrap: an absurd timeout simply never fires.
                let at = now_ns().saturating_add(d.as_nanos().min(u64::MAX as u128) as u64);
                self.deadline_ns.store(at.max(1), Ordering::Relaxed);
                self.budget_ns.store(at.max(1), Ordering::Relaxed);
            }
            None => {
                self.timeout_ms.store(0, Ordering::Relaxed);
                self.deadline_ns.store(0, Ordering::Relaxed);
                self.budget_ns.store(0, Ordering::Relaxed);
            }
        }
    }

    /// Whether a deadline is currently set. Used to let a nested statement (a
    /// trigger body, a procedure) inherit the outer statement's deadline instead
    /// of granting itself a fresh budget.
    pub fn is_armed(&self) -> bool {
        self.deadline_ns.load(Ordering::Relaxed) != 0
    }

    /// End a statement's time budget: no deadline applies between statements.
    pub fn disarm(&self) {
        self.deadline_ns.store(0, Ordering::Relaxed);
    }

    /// A statement of the connection begins: from here to [`QueryCancel::end`],
    /// `KILL QUERY` stops it. `false` when the connection was killed: it runs
    /// nothing more.
    pub fn begin(&self) -> bool {
        self.state.fetch_or(RUNNING, Ordering::AcqRel) & CONNECTION_KILLED == 0
    }

    /// The statement has ended, its result sent. A kill that came too late to
    /// stop it goes with it.
    pub fn end(&self) {
        self.state
            .fetch_and(!(RUNNING | QUERY_KILLED | READS | LONG), Ordering::AcqRel);
    }

    /// `KILL QUERY`: ask the statement running now to stop at its next check.
    /// With none running it does nothing.
    pub fn kill_query(&self) {
        let mut state = self.state.load(Ordering::Acquire);
        while state & RUNNING != 0 {
            match self.state.compare_exchange_weak(
                state,
                state | QUERY_KILLED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(now) => state = now,
            }
        }
    }

    /// The running statement is a query: nothing is lost when it stops because
    /// its client is gone.
    pub fn reads(&self) {
        self.state.fetch_or(READS, Ordering::AcqRel);
    }

    /// The running statement writes, or may, from here on: it runs to its end
    /// whether or not its client is there.
    pub fn writes(&self) {
        self.state.fetch_and(!READS, Ordering::AcqRel);
    }

    /// Whether the running statement is a query, to stop without its client.
    pub fn only_reads(&self) -> bool {
        let running = RUNNING | READS;
        self.state.load(Ordering::Acquire) & running == running
    }

    /// The running statement has gone over [`CHECK_INTERVAL`] rows in one loop.
    /// Whether that is news.
    pub fn long(&self) -> bool {
        // Looked at first: the threads of one scan would write it in turns.
        self.state.load(Ordering::Relaxed) & (RUNNING | LONG) == RUNNING
            && self.state.fetch_or(LONG, Ordering::Relaxed) & LONG == 0
    }

    /// Whether the running statement goes over many rows, and so may compute
    /// at length. It is told by its rows and not by the clock: on a busy server
    /// a short statement takes long as well, waiting for its turn.
    pub fn is_long(&self) -> bool {
        self.state.load(Ordering::Relaxed) & LONG != 0
    }

    /// The client is gone: stop its query, if it is running one, and end the
    /// connection. In one step with looking, so a statement that has begun to
    /// write is left alone. Whether it did.
    pub fn abandon(&self) -> bool {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.load(Ordering::Acquire);
        loop {
            if state & (RUNNING | READS) != RUNNING | READS || state & CONNECTION_KILLED != 0 {
                return false;
            }
            let gone = state | CONNECTION_KILLED | CUT_OFF | ABANDONED;
            match self
                .state
                .compare_exchange_weak(state, gone, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(now) => state = now,
            }
        }
        let wakers = std::mem::take(&mut *waiting);
        drop(waiting);
        wakers.into_iter().flatten().for_each(Waker::wake);
        true
    }

    /// Whether the connection ended because its client was gone.
    pub fn abandoned(&self) -> bool {
        self.state.load(Ordering::Acquire) & ABANDONED != 0
    }

    /// `KILL CONNECTION`: ask the running statement to stop, and wake what waits
    /// for the client, for the connection to end. `cut_off`: the client is sent
    /// nothing more.
    pub fn kill_connection(&self, cut_off: bool) {
        let kill = CONNECTION_KILLED | if cut_off { CUT_OFF } else { 0 };
        let waiting = {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            self.state.fetch_or(kill, Ordering::AcqRel);
            std::mem::take(&mut *waiting)
        };
        waiting.into_iter().flatten().for_each(Waker::wake);
    }

    /// Whether the connection was killed: nothing more is read from it.
    pub fn connection_killed(&self) -> bool {
        self.state.load(Ordering::Acquire) & CONNECTION_KILLED != 0
    }

    /// Whether nothing more is to be sent to the client.
    pub fn cut_off(&self) -> bool {
        self.state.load(Ordering::Acquire) & CUT_OFF != 0
    }

    /// Have a kill of the connection wake the task of `context`, which waits for
    /// the client. `false` when it is killed already: nothing more is read, or
    /// ([`QueryCancel::cut_off`]) written.
    pub fn wake_on_kill(&self, io: Io, context: &Context<'_>) -> bool {
        // Under the lock the kill is made under: it finds the waker, or this
        // finds the kill.
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let killed = match io {
            Io::Read => self.connection_killed(),
            Io::Write => self.cut_off(),
        };
        if killed {
            return false;
        }
        match &mut waiting[io as usize] {
            Some(waker) => waker.clone_from(context.waker()),
            none => *none = Some(context.waker().clone()),
        }
        true
    }

    fn killed(&self) -> bool {
        let state = self.state.load(Ordering::Relaxed);
        state & (QUERY_KILLED | CONNECTION_KILLED) != 0
            || state & RUNNING != 0 && STOPPING.load(Ordering::Relaxed)
    }

    /// Whether execution should stop. Reads the clock when a deadline is set, so
    /// callers in row loops should go through [`CancelCheck`] instead of calling
    /// this per row.
    pub fn should_stop(&self) -> bool {
        if self.killed() {
            return true;
        }
        let deadline = self.deadline_ns.load(Ordering::Relaxed);
        deadline != 0 && now_ns() >= deadline
    }

    /// `Err` when execution should stop, with a message explaining what ended
    /// the statement.
    pub fn check(&self) -> Result<(), Error> {
        if !self.should_stop() {
            return Ok(());
        }
        if self.killed() {
            return Err(Error::Interrupted);
        }
        Err(self.timed_out())
    }

    fn timed_out(&self) -> Error {
        Error::Query(format!(
            "query exceeded ELYRASQL_QUERY_TIMEOUT_MS ({} ms)",
            self.timeout_ms.load(Ordering::Relaxed)
        ))
    }

    /// [`QueryCancel::check`] for a function that does nothing but take time.
    /// The rows a client reads as it likes have no deadline, but such a
    /// function in them has the statement's.
    pub fn check_budget(&self) -> Result<(), Error> {
        self.check()?;
        match self.budget_ns.load(Ordering::Relaxed) {
            0 => Ok(()),
            at if now_ns() < at => Ok(()),
            _ => Err(self.timed_out()),
        }
    }
}

/// A per-loop cancellation checker: counts rows locally and only consults the
/// shared token (and the clock) every [`CHECK_INTERVAL`] rows.
///
/// Holding the counter locally rather than in the token keeps the common case to
/// an increment and a branch, with no atomic contention between concurrent
/// queries.
pub struct CancelCheck {
    token: Arc<QueryCancel>,
    tick: u32,
}

impl CancelCheck {
    pub fn new(token: Arc<QueryCancel>) -> Self {
        Self { token, tick: 0 }
    }

    /// Count one row and, at the sampling interval, stop the query if its
    /// deadline has passed.
    #[inline]
    pub fn tick(&mut self) -> Result<(), Error> {
        self.tick = self.tick.wrapping_add(1);
        if self.tick.is_multiple_of(CHECK_INTERVAL) {
            self.token.long();
            return self.token.check();
        }
        Ok(())
    }

    /// Check immediately, ignoring the sampling interval. For loops whose
    /// iterations are individually expensive (a merge pass, a partition).
    #[inline]
    pub fn tick_now(&mut self) -> Result<(), Error> {
        self.token.check()
    }
}

/// Per-statement timeout from `ELYRASQL_QUERY_TIMEOUT_MS`, shared by the server
/// (which also unblocks the client) and the engine (which stops the work).
pub fn query_timeout() -> Option<Duration> {
    static CACHE: OnceLock<Option<Duration>> = OnceLock::new();
    *CACHE.get_or_init(|| {
        std::env::var("ELYRASQL_QUERY_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unarmed_token_never_stops() {
        let t = QueryCancel::new();
        assert!(!t.should_stop());
        assert!(t.check().is_ok());
        t.arm(None);
        assert!(!t.should_stop());
    }

    #[test]
    fn expired_deadline_stops_with_a_timeout_message() {
        let t = QueryCancel::new();
        t.arm(Some(Duration::from_millis(1)));
        std::thread::sleep(Duration::from_millis(15));
        assert!(t.should_stop());
        let err = t.check().unwrap_err().to_string();
        assert!(err.contains("ELYRASQL_QUERY_TIMEOUT_MS"), "got: {err}");
        // Disarming ends the statement, so the token is reusable.
        t.disarm();
        assert!(!t.should_stop());
    }

    /// A kill reaches the statement running when it is sent, and no other.
    #[test]
    fn kill_query_stops_only_the_running_statement() {
        let t = QueryCancel::new();
        // Idle: nothing to stop, now or later.
        t.kill_query();
        assert!(!t.should_stop());
        assert!(t.begin());
        assert!(!t.should_stop());
        t.kill_query();
        assert!(t.should_stop());
        assert_eq!(t.check().unwrap_err().mysql_code(), 1317);
        // A nested statement's budget changes nothing about it.
        t.arm(Some(Duration::from_secs(60)));
        t.disarm();
        assert!(t.should_stop());
        t.end();
        assert!(!t.should_stop());
        assert!(t.begin());
        assert!(!t.should_stop());
    }

    #[test]
    fn kill_connection_lasts_and_wakes_what_waits() {
        struct Woken(std::sync::atomic::AtomicBool);
        impl std::task::Wake for Woken {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let woken = Arc::new(Woken(Default::default()));
        let waker = Waker::from(woken.clone());
        let context = Context::from_waker(&waker);
        let t = QueryCancel::new();
        assert!(t.wake_on_kill(Io::Read, &context));
        t.kill_connection(false);
        assert!(woken.0.load(Ordering::SeqCst));
        assert!(t.connection_killed() && !t.cut_off());
        t.kill_connection(true);
        assert!(t.cut_off());
        assert!(!t.wake_on_kill(Io::Read, &context));
        assert!(!t.begin());
        t.end();
        assert!(t.should_stop());
    }

    /// A client that is gone stops a query, and nothing that writes.
    #[test]
    fn only_a_query_is_abandoned() {
        let t = QueryCancel::new();
        assert!(!t.abandon());
        assert!(t.begin());
        assert!(!t.abandon() && !t.should_stop());
        t.reads();
        t.writes();
        assert!(!t.only_reads() && !t.abandon() && !t.should_stop());
        t.end();
        // What one statement is says nothing of the next.
        assert!(t.begin());
        t.reads();
        t.end();
        assert!(t.begin());
        assert!(!t.only_reads());
        t.reads();
        assert!(t.abandon());
        assert!(t.abandoned() && t.cut_off() && t.connection_killed());
        assert_eq!(t.check().unwrap_err().mysql_code(), 1317);
        assert!(!t.abandon());
    }

    #[test]
    fn the_budget_outlasts_the_statement_until_the_next() {
        let t = QueryCancel::new();
        t.arm(Some(Duration::from_millis(1)));
        t.disarm();
        std::thread::sleep(Duration::from_millis(15));
        assert!(t.check().is_ok());
        assert!(t.check_budget().is_err());
        t.arm(None);
        assert!(t.check_budget().is_ok());
    }

    /// Rows make a statement long, and only that one.
    #[test]
    fn a_statement_over_many_rows_is_long() {
        let t = Arc::new(QueryCancel::new());
        let rows = |n: u32| {
            let mut check = CancelCheck::new(t.clone());
            (0..n).for_each(|_| check.tick().unwrap());
        };
        assert!(t.begin());
        rows(CHECK_INTERVAL - 1);
        assert!(!t.is_long());
        rows(CHECK_INTERVAL);
        assert!(t.is_long());
        t.end();
        assert!(!t.is_long());
        // Between two statements there is none to be long.
        rows(CHECK_INTERVAL);
        assert!(t.begin());
        assert!(!t.is_long());
    }

    #[test]
    fn check_samples_at_the_interval() {
        let t = Arc::new(QueryCancel::new());
        t.arm(Some(Duration::from_millis(1)));
        std::thread::sleep(Duration::from_millis(15));
        let mut c = CancelCheck::new(t);
        // The first CHECK_INTERVAL-1 ticks are free (no clock read, no error).
        for i in 1..CHECK_INTERVAL {
            assert!(c.tick().is_ok(), "tick {i} should not consult the token");
        }
        // The interval boundary observes the expired deadline.
        assert!(
            c.tick().is_err(),
            "tick at the interval must stop the query"
        );
    }
}

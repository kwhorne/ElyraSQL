//! Observability: server metrics, a process list, and slow-query logging.
//!
//! Metrics and the process list are server-side concerns (they track wire
//! connections and query timing), so they live here rather than in the SQL
//! engine. `SHOW STATUS` / `SHOW PROCESSLIST` read this state.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use elyra_core::cancel::QueryCancel;
use elyra_engine::kill::Kill;
use tokio::net::TcpStream;
use tracing::warn;

use crate::commands::{self, Commands};

/// Coarse classification of a statement for the Prometheus counters.
fn classify(sql: &str) -> &'static str {
    let s = sql.trim_start();
    let kw: String = s
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_lowercase();
    match kw.as_str() {
        "with" => match elyra_engine::write_after_with(s) {
            Some(write) => classify(write),
            None => "select",
        },
        "select" | "show" | "describe" | "desc" | "explain" => "select",
        "insert" | "replace" => "insert",
        "update" => "update",
        "delete" | "truncate" => "delete",
        _ => "other",
    }
}

/// Process-wide counters, MySQL `SHOW STATUS`-style.
pub struct Metrics {
    start: Instant,
    questions: AtomicU64,
    com_select: AtomicU64,
    com_insert: AtomicU64,
    com_update: AtomicU64,
    com_delete: AtomicU64,
    com_other: AtomicU64,
    /// `SHOW STATUS`'s `Com_*`; the five above are the Prometheus endpoint's.
    commands: Commands,
    errors: AtomicU64,
    slow: AtomicU64,
    conns_current: AtomicU64,
    conns_total: AtomicU64,
    conns_refused: AtomicU64,
    slow_ms: u128,
}

impl Metrics {
    pub fn new(slow_ms: u128) -> Self {
        Metrics {
            start: Instant::now(),
            questions: AtomicU64::new(0),
            com_select: AtomicU64::new(0),
            com_insert: AtomicU64::new(0),
            com_update: AtomicU64::new(0),
            com_delete: AtomicU64::new(0),
            com_other: AtomicU64::new(0),
            commands: Commands::default(),
            errors: AtomicU64::new(0),
            slow: AtomicU64::new(0),
            conns_current: AtomicU64::new(0),
            conns_total: AtomicU64::new(0),
            conns_refused: AtomicU64::new(0),
            slow_ms,
        }
    }

    pub fn connect(&self) {
        self.conns_current.fetch_add(1, Ordering::Relaxed);
        self.conns_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn disconnect(&self) {
        self.conns_current.fetch_sub(1, Ordering::Relaxed);
    }

    /// A connection refused because the server was at `max_connections`. Exposed
    /// so operators can alert on hitting the limit rather than guessing.
    pub fn refused(&self) {
        self.conns_refused.fetch_add(1, Ordering::Relaxed);
    }

    /// Count a statement in its `Com_*`, the server's and its `connection`'s.
    pub fn count(&self, connection: &Commands, sql: &str) {
        let kind = commands::kind(sql);
        self.commands.count(kind);
        connection.count(kind);
    }

    /// Record a completed query: bump counters, and slow-log if over threshold.
    pub fn record(&self, sql: &str, ok: bool, elapsed: Duration) {
        self.questions.fetch_add(1, Ordering::Relaxed);
        let counter = match classify(sql) {
            "select" => &self.com_select,
            "insert" => &self.com_insert,
            "update" => &self.com_update,
            "delete" => &self.com_delete,
            _ => &self.com_other,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        if !ok {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
        if self.slow_ms > 0 && elapsed.as_millis() >= self.slow_ms {
            self.slow.fetch_add(1, Ordering::Relaxed);
            warn!(
                duration_ms = elapsed.as_millis() as u64,
                sql = %truncate(&redact_sql(sql), 500),
                "slow query"
            );
        }
    }

    /// Render all counters in the Prometheus text exposition format.
    pub fn render_prometheus(&self) -> String {
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let mut s = String::with_capacity(1024);
        let gauge = |s: &mut String, name: &str, help: &str, v: u64| {
            s.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {v}\n"
            ));
        };
        let counter = |s: &mut String, name: &str, help: &str, v: u64| {
            s.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} counter\n{name} {v}\n"
            ));
        };
        gauge(
            &mut s,
            "elyrasql_uptime_seconds",
            "Seconds since the server started",
            self.start.elapsed().as_secs(),
        );
        gauge(
            &mut s,
            "elyrasql_connections_current",
            "Currently open connections",
            g(&self.conns_current),
        );
        counter(
            &mut s,
            "elyrasql_connections_total",
            "Total connections since start",
            g(&self.conns_total),
        );
        counter(
            &mut s,
            "elyrasql_connections_refused_total",
            "Connections refused because max_connections was reached",
            g(&self.conns_refused),
        );
        counter(
            &mut s,
            "elyrasql_questions_total",
            "Total statements executed",
            g(&self.questions),
        );
        // Per-command counters as a labelled family.
        s.push_str(
            "# HELP elyrasql_commands_total Statements executed by type\n\
             # TYPE elyrasql_commands_total counter\n",
        );
        for (label, a) in [
            ("select", &self.com_select),
            ("insert", &self.com_insert),
            ("update", &self.com_update),
            ("delete", &self.com_delete),
            ("other", &self.com_other),
        ] {
            s.push_str(&format!(
                "elyrasql_commands_total{{command=\"{label}\"}} {}\n",
                g(a)
            ));
        }
        counter(
            &mut s,
            "elyrasql_errors_total",
            "Statements that returned an error",
            g(&self.errors),
        );
        counter(
            &mut s,
            "elyrasql_slow_queries_total",
            "Statements at or above the slow threshold",
            g(&self.slow),
        );
        s
    }

    /// The one line `COM_STATISTICS` answers, in MySQL's form. There is no
    /// table cache, so its opens and open tables are 0.
    pub fn statistics_line(&self) -> String {
        let uptime = self.start.elapsed().as_secs();
        let questions = self.questions.load(Ordering::Relaxed);
        let per_second = if uptime == 0 {
            0.0
        } else {
            questions as f64 / uptime as f64
        };
        format!(
            "Uptime: {uptime}  Threads: {}  Questions: {questions}  Slow queries: {}  \
             Opens: 0  Flush tables: 0  Open tables: 0  Queries per second avg: {per_second:.3}",
            self.conns_current.load(Ordering::Relaxed),
            self.slow.load(Ordering::Relaxed),
        )
    }

    /// `(Variable_name, Value)` rows for `SHOW STATUS`: the `Com_*` are those
    /// of `connection`, or the server's.
    pub fn status_rows(&self, connection: Option<&Commands>) -> Vec<(String, String)> {
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed).to_string();
        let mut rows = vec![
            ("Uptime".into(), self.start.elapsed().as_secs().to_string()),
            ("Threads_connected".into(), g(&self.conns_current)),
            ("Connections".into(), g(&self.conns_total)),
            ("Questions".into(), g(&self.questions)),
            ("Queries".into(), g(&self.questions)),
        ];
        rows.extend(connection.unwrap_or(&self.commands).status_rows());
        rows.push(("Errors".into(), g(&self.errors)));
        rows.push(("Slow_queries".into(), g(&self.slow)));
        rows
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &s[..end])
    }
}

/// One connection's live state, shown by `SHOW PROCESSLIST`.
struct ProcEntry {
    /// The account's id (`elyra_core::users::account_id`): `'u'@'localhost'`
    /// and `'u'@'%'` are two accounts, and see each other's sessions no more
    /// than any other two do. The list shows its name.
    user: String,
    host: String,
    connected_at: Instant,
    /// The currently executing statement and when it started, if any.
    current: Option<(String, Instant)>,
    /// What stops it, or the whole connection: `KILL`.
    cancel: Arc<QueryCancel>,
    /// Its client's socket, to see whether the client is still there.
    socket: Weak<TcpStream>,
}

/// A statement of a connection, listed and open to `KILL QUERY` until this is
/// dropped: when its result is sent.
pub struct RunningStatement {
    procs: Arc<ProcRegistry>,
    id: u32,
    cancel: Arc<QueryCancel>,
}

impl Drop for RunningStatement {
    fn drop(&mut self) {
        self.cancel.end();
        self.procs.end_query(self.id);
    }
}

/// Registry of live connections.
pub struct ProcRegistry {
    inner: Mutex<HashMap<u32, ProcEntry>>,
}

impl Default for ProcRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcRegistry {
    pub fn new() -> Self {
        ProcRegistry {
            inner: Mutex::new(HashMap::new()),
        }
    }

    pub fn register(
        &self,
        id: u32,
        host: String,
        cancel: Arc<QueryCancel>,
        socket: Weak<TcpStream>,
    ) {
        self.inner.lock().unwrap().insert(
            id,
            ProcEntry {
                user: String::new(),
                host,
                connected_at: Instant::now(),
                current: None,
                cancel,
                socket,
            },
        );
    }

    pub fn set_user(&self, id: u32, user: String) {
        if let Some(e) = self.inner.lock().unwrap().get_mut(&id) {
            e.user = user;
        }
    }

    /// The client address connection `id` came from.
    pub fn host(&self, id: u32) -> Option<String> {
        self.inner.lock().unwrap().get(&id).map(|e| e.host.clone())
    }

    /// Connection `id`, whose token is `cancel`, starts to run `sql`. `None`
    /// when it was killed: it runs nothing more.
    pub fn start(
        self: &Arc<Self>,
        id: u32,
        sql: &str,
        cancel: Arc<QueryCancel>,
    ) -> Option<RunningStatement> {
        let started = cancel.begin();
        let running = RunningStatement {
            procs: self.clone(),
            id,
            cancel,
        };
        if !started {
            return None;
        }
        if commands::is_query(sql) {
            running.cancel.reads();
        }
        if let Some(e) = self.inner.lock().unwrap().get_mut(&id) {
            e.current = Some((truncate(sql, 1000), Instant::now()));
        }
        Some(running)
    }

    /// Carry out a `KILL`, as MySQL answers it: 1094 for an id no connection
    /// has, whoever asks, and 1095 for another account's connection unless an
    /// administrator asks. An account is its name and host, as in the process
    /// list. A connection may always kill itself.
    pub fn kill(&self, kill: &Kill) -> elyra_core::Result<()> {
        let connections = self.inner.lock().unwrap();
        let target = u32::try_from(kill.id)
            .ok()
            .and_then(|id| connections.get(&id))
            .ok_or(elyra_core::Error::NoSuchThread(kill.id))?;
        let itself = kill.id == kill.by;
        let owner = match &kill.user {
            Some(user) => !user.is_empty() && *user == target.user,
            None => itself,
        };
        if !kill.admin && !owner {
            return Err(elyra_core::Error::KillDenied(kill.id));
        }
        match kill.connection {
            true => target.cancel.kill_connection(!itself),
            false => target.cancel.kill_query(),
        }
        Ok(())
    }

    /// Stop the queries whose clients are gone. Only those that have run for
    /// `after`: by then a statement that writes has said so
    /// ([`QueryCancel::writes`]).
    fn stop_abandoned(&self, after: Duration) {
        for entry in self.inner.lock().unwrap().values() {
            let long = matches!(&entry.current, Some((_, since)) if since.elapsed() >= after);
            if long
                && entry.cancel.only_reads()
                && entry
                    .socket
                    .upgrade()
                    .is_some_and(|s| crate::killable::client_gone(&s))
            {
                entry.cancel.abandon();
            }
        }
    }

    /// Look for them every second, for as long as the server runs.
    pub async fn watch_clients(self: Arc<Self>) {
        const EVERY: Duration = Duration::from_secs(1);
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            self.stop_abandoned(EVERY);
        }
    }

    fn end_query(&self, id: u32) {
        if let Some(e) = self.inner.lock().unwrap().get_mut(&id) {
            e.current = None;
        }
    }

    pub fn deregister(&self, id: u32) {
        self.inner.lock().unwrap().remove(&id);
    }

    /// Rows for `SHOW PROCESSLIST`: Id, User, Host, db, Command, Time, State, Info.
    pub fn rows_for(&self, viewer_id: u32, viewer: &str, admin: bool) -> Vec<Vec<String>> {
        let g = self.inner.lock().unwrap();
        let mut ids: Vec<&u32> = g.keys().collect();
        ids.sort();
        ids.into_iter()
            .filter(|id| admin || **id == viewer_id || g[*id].user == viewer)
            .map(|id| {
                let e = &g[id];
                let (command, secs, info) = match &e.current {
                    Some((sql, since)) => ("Query", since.elapsed().as_secs(), sql.clone()),
                    None => ("Sleep", e.connected_at.elapsed().as_secs(), String::new()),
                };
                let command = match e.cancel.connection_killed() {
                    true => "Killed",
                    false => command,
                };
                vec![
                    id.to_string(),
                    if e.user.is_empty() {
                        "unauthenticated".into()
                    } else {
                        elyra_core::users::id_name(&e.user).to_string()
                    },
                    e.host.clone(),
                    String::new(), // db (single catalog)
                    command.into(),
                    secs.to_string(),
                    String::new(), // state
                    info,
                ]
            })
            .collect()
    }
}

/// Milliseconds since the Unix epoch (used only for coarse diagnostics).
#[allow(dead_code)]
pub fn epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Append-only audit log: one tab-separated line per executed statement
/// (`ts_ms  conn_id  user  OK|ERR  sql`). Opt-in via `--audit-log`.
pub struct AuditLog {
    file: Mutex<std::fs::File>,
}

impl AuditLog {
    /// Open (create/append) the audit log at `path`.
    pub fn open(path: &std::path::Path) -> std::io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        Ok(AuditLog {
            file: Mutex::new(file),
        })
    }

    /// Record one executed statement. Newlines in `sql` are flattened and the
    /// text is truncated so each entry stays a single line.
    pub fn record(&self, conn_id: u32, user: &str, sql: &str, ok: bool) {
        use std::io::Write;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        // Truncate first (at most 2000 chars) so a huge bulk statement is not
        // fully copied just to be trimmed.
        let flat: String = redact_sql(sql)
            .chars()
            .take(2000)
            .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
            .collect();
        let status = if ok { "OK" } else { "ERR" };
        // An account at `%` by its name, as always; one at another host as
        // `name@host`.
        let user = if user.is_empty() {
            "-".to_string()
        } else if elyra_core::users::id_name(user) == user {
            user.to_string()
        } else {
            format!(
                "{}@{}",
                elyra_core::users::id_name(user),
                elyra_core::users::id_host(user)
            )
        };
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "{ts}\t{conn_id}\t{user}\t{status}\t{flat}");
        }
    }
}

/// Remove literal values before SQL text crosses an observability boundary.
fn redact_sql(sql: &str) -> String {
    // By the first words, as the engine recognises the statement: a comment
    // or a newline before or between them still makes it one that carries a
    // password, and the engine runs it.
    let words = elyra_engine::sqllex::leading_words(sql, 2);
    if matches!(
        words
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        ["create" | "alter", "user"] | ["set", "password"]
    ) {
        return "[REDACTED CREDENTIAL STATEMENT]".into();
    }

    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\'' {
            out.push(ch);
            continue;
        }
        out.push('?');
        while let Some(inner) = chars.next() {
            if inner == '\\' {
                let _ = chars.next();
            } else if inner == '\'' {
                if chars.peek() == Some(&'\'') {
                    let _ = chars.next();
                } else {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod truncate_tests {
    use super::{redact_sql, truncate};

    #[test]
    fn preserves_text_that_fits() {
        assert_eq!(truncate("plain", 5), "plain");
    }

    #[test]
    fn redacts_credentials_and_string_literals() {
        assert_eq!(
            redact_sql("CREATE USER alice IDENTIFIED BY 'secret'"),
            "[REDACTED CREDENTIAL STATEMENT]"
        );
        assert_eq!(
            redact_sql("SELECT * FROM t WHERE token = 'secret'"),
            "SELECT * FROM t WHERE token = ?"
        );
        // The engine runs these too; their passwords are no less secret.
        for sql in [
            "/* c */ CREATE USER alice IDENTIFIED BY \"secret\"",
            "ALTER\nUSER alice IDENTIFIED BY \"secret\"",
            "-- c\nSET PASSWORD = \"secret\"",
        ] {
            assert_eq!(redact_sql(sql), "[REDACTED CREDENTIAL STATEMENT]", "{sql}");
        }
    }

    #[test]
    fn truncates_at_a_utf8_boundary() {
        assert_eq!(truncate("abc🚀def", 5), "abc…");
        assert_eq!(truncate("abc🚀def", 7), "abc🚀…");
    }

    #[test]
    fn supports_a_zero_byte_limit() {
        assert_eq!(truncate("text", 0), "…");
    }
}

//! ElyraSQL server: speaks the MySQL wire protocol so every MySQL client,
//! driver and GUI works against ElyraSQL unchanged.
//!
//! One TCP connection = one [`ElyraShim`] over the shared [`Engine`].

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

use elyra_core::cancel::QueryCancel;
use elyra_engine::diag::Diagnostics;
use elyra_engine::sqlprepare::{max_prepared_stmts, StmtPermit};
use elyra_engine::{Engine, QueryResult, Session};
use elyra_wire::{
    AsyncMysqlIntermediary, AsyncMysqlShim, Column, ColumnFlags, ColumnType, ErrorKind, InitWriter,
    OkResponse, ParamParser, QueryResultWriter, StatementMetaWriter, StatusFlags, ToMysqlValue,
};
use tokio::io::AsyncWrite;
use tokio::net::TcpListener;
/// The TLS configuration `ServerConfig::tls` takes and `load_tls` builds.
pub use tokio_rustls::rustls::ServerConfig as TlsServerConfig;
use tracing::{debug, error, info, warn};

pub mod auth;
pub mod cluster;
mod commands;
mod killable;
mod observ;
mod prepared;
pub mod raftlog;
pub mod repl;
#[cfg(test)]
mod test_env;

pub use auth::Auth;
pub use observ::{AuditLog, Metrics, ProcRegistry};
pub use repl::{run_replica, serve_replication};

/// Runtime configuration for the ElyraSQL server.
pub struct ServerConfig {
    pub listen: String,
    pub auth: Arc<Auth>,
    pub tls: Option<Arc<TlsServerConfig>>,
    /// Queries at or above this many milliseconds are logged as slow. 0 = off.
    pub slow_query_ms: u128,
    /// Optional address for the Prometheus metrics HTTP endpoint.
    pub metrics_listen: Option<String>,
    /// Optional path for the append-only audit log.
    pub audit_log: Option<std::path::PathBuf>,
    /// Optional address for the replication endpoint (makes this a primary).
    pub replication_listen: Option<String>,
    /// When set, reject all writes (used by replicas / non-leaders). Dynamic so
    /// a cluster node can flip it on role change.
    pub read_only: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Build a rustls server config from PEM certificate and key files.
pub fn load_tls(
    cert_path: impl AsRef<Path>,
    key_path: impl AsRef<Path>,
) -> std::io::Result<TlsServerConfig> {
    use rustls_pki_types::CertificateDer;
    use std::fs::File;
    use std::io::{BufReader, Error, ErrorKind};

    let certs = rustls_pemfile::certs(&mut BufReader::new(File::open(cert_path)?))
        .collect::<Result<Vec<CertificateDer>, _>>()?;
    let key = rustls_pemfile::private_key(&mut BufReader::new(File::open(key_path)?))?
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "no private key in key file"))?;
    // rustls 0.23 requires an explicit crypto provider; use ring (pure-Rust
    // friendly, matches the ai_embed HTTPS client and keeps musl builds working
    // -- no aws-lc-rs). Passing it explicitly avoids relying on a process-wide
    // default provider.
    let provider = std::sync::Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    TlsServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::new(ErrorKind::InvalidInput, e))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| Error::new(ErrorKind::InvalidInput, e))
}

// Prepared statements (COM_STMT_PREPARE/EXECUTE) bind parameters as SQL literals
// at execute time; describe_query reports an exact result-column count at PREPARE
// so native (binary) prepared statements read the result set correctly. Emulated
// (client-side) prepares are the recommended setting for maximum compatibility.
// The MySQL wire layer is our first-party elyra-wire crate (forked from
// opensrv-mysql), which also implements caching_sha2_password auth.

/// Maximum client connections served at once, mirroring MySQL's `max_connections`
/// (same default, 151). Surplus connections are refused with error 1040 before the
/// handshake. Configurable via `ELYRASQL_MAX_CONNECTIONS`; `0` disables the limit.
fn max_connections() -> usize {
    use std::sync::OnceLock;
    static CACHE: OnceLock<usize> = OnceLock::new();
    *CACHE.get_or_init(|| {
        std::env::var("ELYRASQL_MAX_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(151)
    })
}

/// Connections currently being served against the main budget.
static CONNS_LIVE: AtomicUsize = AtomicUsize::new(0);

/// Whether the single administrator-reserved slot (the one *above* the limit) is
/// in use. MySQL keeps the same reserve so an operator is never locked out of a
/// saturated server.
static RESERVE_TAKEN: AtomicBool = AtomicBool::new(false);

/// An RAII slot in the connection budget, released on `Drop`.
///
/// As with [`StmtPermit`], dropping is what keeps the accounting honest: a
/// connection that ends normally, one that dies mid-query, and one whose task
/// unwinds all return their slot. A leaked slot would permanently shrink the
/// server's capacity.
struct ConnPermit {
    /// True when this connection took the administrator-reserved slot, in which
    /// case it is only allowed to proceed for an `Admin` account (checked once
    /// authentication reveals who is connecting).
    reserved: bool,
}

impl ConnPermit {
    /// Reserve a connection slot. Falls back to the administrator-reserved slot
    /// when the main budget is full; `None` means refuse the connection outright.
    fn acquire() -> Option<Self> {
        let limit = max_connections();
        if limit == 0 {
            // Limit disabled: still count, so metrics/tests can observe it.
            CONNS_LIVE.fetch_add(1, Ordering::AcqRel);
            return Some(ConnPermit { reserved: false });
        }
        let mut cur = CONNS_LIVE.load(Ordering::Relaxed);
        loop {
            if cur >= limit {
                // Main budget exhausted: offer the reserved slot. Whoever takes it
                // must still prove they are an administrator after authenticating,
                // otherwise the session is refused with 1040.
                //
                // Written as an explicit match on purpose: `ConnPermit` has a `Drop`
                // that releases the slot, so it must only be *constructed* when the
                // exchange actually succeeded. Combinators that take the value
                // eagerly (`bool::then_some`) would build a permit even on failure
                // and immediately drop it, releasing the slot held by another
                // connection.
                return match RESERVE_TAKEN.compare_exchange(
                    false,
                    true,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => Some(ConnPermit { reserved: true }),
                    Err(_) => None,
                };
            }
            match CONNS_LIVE.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(ConnPermit { reserved: false }),
                Err(observed) => cur = observed,
            }
        }
    }

    /// Live connection count against the main budget (asserted in tests).
    #[cfg(test)]
    fn live() -> usize {
        CONNS_LIVE.load(Ordering::Relaxed)
    }
}

impl Drop for ConnPermit {
    fn drop(&mut self) {
        if self.reserved {
            RESERVE_TAKEN.store(false, Ordering::Release);
        } else {
            CONNS_LIVE.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// A prepared statement: its text, its placeholder count and its plan.
struct Prepared {
    sql: String,
    params: usize,
    /// The parameters (0-based) that are `LIMIT` operands.
    limits: Vec<usize>,
    /// The statement parsed once at prepare time, when the engine can take it
    /// (see `Engine::prepare_plan`); `None` runs every execution as text.
    plan: Option<elyra_engine::PreparedPlan>,
    /// Its `ONLY_FULL_GROUP_BY` check, made when it was prepared (see
    /// `Engine::prepare_group_check`).
    group_by: Option<elyra_engine::sqlprepare::PreparedGroupBy>,
    /// Holds this statement's slot in the global budget; released on drop.
    _permit: StmtPermit,
}

/// Per-connection protocol handler.
pub struct ElyraShim {
    engine: Engine,
    auth: Arc<Auth>,
    salt: [u8; 20],
    /// Privilege of the authenticated user (set during `authenticate`).
    privilege: std::sync::Mutex<elyra_core::Privilege>,
    /// Per-connection transaction state (BEGIN/COMMIT/ROLLBACK).
    session: Session,
    stmts: HashMap<u32, Prepared>,
    /// Multi-statements as `COM_SET_OPTION` last set them, `None` until it
    /// does: a text of several statements then runs for a client that reads
    /// several results.
    multi_statements: Option<bool>,
    next_id: u32,
    metrics: Arc<Metrics>,
    /// This connection's `Com_*` counters.
    commands: commands::Commands,
    procs: Arc<ProcRegistry>,
    conn_id: u32,
    /// Authenticated user name (for per-table grant checks).
    user: std::sync::Mutex<String>,
    /// Whether an authentication set the account (`on_auth_success`). A
    /// session without one would run as no account -- as the server itself,
    /// which reads everything -- so `post_auth_check` refuses it.
    logged_in: std::sync::atomic::AtomicBool,
    /// Why the last authentication was refused, when not MySQL's 1045.
    refusal: std::sync::Mutex<Option<(ErrorKind, String)>>,
    /// True when this connection took the administrator-reserved slot above
    /// `max_connections`; only an `Admin` account may use it.
    on_reserved_slot: bool,
    /// Replica/non-leader mode: cap every connection at read-only (dynamic).
    read_only: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Optional audit log.
    audit: Option<Arc<AuditLog>>,
}

/// The wire auth plugin advertised in the handshake, from `ELYRASQL_AUTH_PLUGIN`
/// (`mysql_native_password` by default, or `caching_sha2_password`). Cached.
fn configured_auth_plugin() -> &'static str {
    use std::sync::OnceLock;
    static P: OnceLock<&'static str> = OnceLock::new();
    P.get_or_init(
        || match std::env::var("ELYRASQL_AUTH_PLUGIN").ok().as_deref() {
            Some("caching_sha2_password") | Some("caching_sha2") => "caching_sha2_password",
            _ => "mysql_native_password",
        },
    )
}

impl ElyraShim {
    /// Record privilege + username on a successful authentication (shared by the
    /// native-password and caching_sha2 paths).
    ///
    /// `account` is the account the login matched (its id, as
    /// `elyra_core::users::account_id` builds it, and its own tier): the one
    /// statements run as, and `CURRENT_USER()`'s.
    /// What a verification found: the account the session runs as, or why
    /// the login is refused (MySQL's 3118 for a locked account, kept for
    /// `login_refusal`). Only a verified account is ever set.
    async fn on_verified(
        &self,
        username: &[u8],
        account: Result<auth::Verified, auth::Refusal>,
    ) -> bool {
        match account {
            Ok(account) => {
                self.on_auth_success(account);
                self.session.activate_login_roles().await;
                true
            }
            Err(refusal) => {
                *self.refusal.lock().unwrap() = (refusal == auth::Refusal::Locked).then(|| {
                    (
                        ErrorKind::ER_ACCOUNT_HAS_BEEN_LOCKED,
                        format!(
                            "Access denied for user '{}'@'{}'. Account is locked.",
                            String::from_utf8_lossy(username),
                            self.client_host().shown()
                        ),
                    )
                });
                false
            }
        }
    }

    fn on_auth_success(&self, account: auth::Verified) {
        let (id, privilege, instance) = account;
        *self.privilege.lock().unwrap() = privilege;
        self.session.set_login_privilege(privilege);
        *self.user.lock().unwrap() = id.clone();
        // An account stored nowhere: one configured at startup (every login
        // by its name uses it), or any login while the server has no
        // accounts. Asked after the verification: a server that gained its
        // first account in between makes this a stored login, which holds
        // nothing -- the safe side.
        let configured = self.auth.is_startup_account(&id) || self.auth.is_open();
        self.session.set_identity(elyra_engine::Identity {
            user: id.clone(),
            host: self.client_host().shown(),
            connection_id: u64::from(self.conn_id),
            configured,
            // The stored account instance the login verified: a session holds
            // nothing of an account created again under its id.
            instance: (!configured).then_some(instance),
        });
        self.procs.set_user(self.conn_id, id);
        self.logged_in
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The client as login matching sees it: its address, `localhost` for a
    /// loopback one (`elyra_core::users::ClientHost`).
    fn client_host(&self) -> elyra_core::users::ClientHost {
        elyra_core::users::ClientHost::parse(
            &self
                .procs
                .host(self.conn_id)
                .unwrap_or_else(|| "localhost".into()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        engine: Engine,
        auth: Arc<Auth>,
        metrics: Arc<Metrics>,
        procs: Arc<ProcRegistry>,
        conn_id: u32,
        read_only: std::sync::Arc<std::sync::atomic::AtomicBool>,
        audit: Option<Arc<AuditLog>>,
        on_reserved_slot: bool,
        cancel: Arc<QueryCancel>,
    ) -> Self {
        let session = engine.session().with_cancel_token(cancel);
        Self {
            engine,
            auth,
            salt: auth::generate_salt(),
            privilege: std::sync::Mutex::new(elyra_core::Privilege::Read),
            session,
            stmts: HashMap::new(),
            multi_statements: None,
            next_id: 1,
            metrics,
            commands: commands::Commands::default(),
            procs,
            conn_id,
            user: std::sync::Mutex::new(String::new()),
            logged_in: std::sync::atomic::AtomicBool::new(false),
            refusal: std::sync::Mutex::new(None),
            on_reserved_slot,
            read_only,
            audit,
        }
    }

    fn user(&self) -> String {
        self.user.lock().unwrap().clone()
    }

    /// Whether the authenticated account is an administrator: its own tier
    /// or one a role granted to it gives it (the tier stored at login is its
    /// own alone). Asked fresh, so a role granted or revoked since login
    /// counts. Not capped on a read-only node: this is who the account is,
    /// not what it may write -- an operator must still get in to a replica.
    async fn is_admin(&self) -> bool {
        let own = *self.privilege.lock().unwrap_or_else(|e| e.into_inner());
        let user = self.user();
        self.engine
            .account_privilege(own, &user, &self.session)
            .await
            .is_ok_and(|p| p == elyra_core::Privilege::Admin)
    }

    fn privilege(&self) -> elyra_core::Privilege {
        if self.read_only.load(std::sync::atomic::Ordering::Relaxed) {
            return elyra_core::Privilege::Read;
        }
        *self.privilege.lock().unwrap()
    }

    /// Begin a statement of this connection: it is in the process list, and
    /// open to `KILL QUERY`, until what this returns is dropped. Held until the
    /// result is sent: its rows are read from the storage meanwhile.
    fn start(&self, sql: &str) -> std::io::Result<observ::RunningStatement> {
        self.procs
            .start(self.conn_id, sql, self.session.cancel_token())
            .ok_or_else(killed)
    }

    /// Count a statement that ran.
    fn record<T>(&self, sql: &str, res: &elyra_core::Result<T>, elapsed: std::time::Duration) {
        self.metrics.record(sql, res.is_ok(), elapsed);
        if !matches!(res, Err(e) if e.mysql_code() == 1064) {
            self.metrics.count(&self.commands, sql);
        }
    }

    /// Run one text statement, with its timeout, metrics and audit record.
    async fn run_text(
        &mut self,
        query: &str,
        found_rows: bool,
    ) -> elyra_core::Result<Vec<elyra_engine::QueryResult>> {
        let privilege = self.privilege();
        let user = self.user();
        self.session.set_client_found_rows(found_rows);
        let start = std::time::Instant::now();
        let res = with_query_timeout(
            &self.session,
            self.engine
                .execute_text(query, privilege, &user, &self.session),
        )
        .await;
        self.record(query, &res, start.elapsed());
        if let Some(a) = &self.audit {
            a.record(self.conn_id, &user, query, res.is_ok());
        }
        res
    }

    /// The statements of one query, each run and its result sent in turn,
    /// every result but the last flagged `SERVER_MORE_RESULTS_EXISTS`. An
    /// error is the last result: the statements after it do not run.
    async fn on_statements<W: AsyncWrite + Send + Unpin>(
        &mut self,
        statements: &[String],
        results: QueryResultWriter<'_, W>,
    ) -> Result<(), std::io::Error> {
        let found_rows = results.client_found_rows();
        let mut writer = results;
        for (i, statement) in statements.iter().enumerate() {
            let _running = self.start(statement)?;
            if i + 1 < statements.len() {
                // The ones after it run with the client gone, as in MySQL.
                self.session.cancel_token().writes();
            }
            // `SHOW PROCESSLIST` and `SHOW STATUS` are answered here, as they
            // are alone. Among several statements they went to the engine,
            // which knows only its own session: one process, id 1.
            let observed = self.observ_result(statement).await.map(|(columns, rows)| {
                let schema = elyra_core::Schema::new(
                    columns
                        .iter()
                        .map(|c| elyra_core::ColumnDef::new(*c, elyra_core::ColumnType::Text, true))
                        .collect(),
                );
                let rows = rows
                    .into_iter()
                    .map(|row| row.into_iter().map(elyra_core::Value::Text).collect())
                    .collect();
                vec![QueryResult::Rows(elyra_engine::RowStream::literal(
                    schema, rows,
                ))]
            });
            let outcomes = match observed {
                Some(outcomes) => {
                    self.session.diagnostics().begin(false);
                    Ok(outcomes)
                }
                None => self.run_text(statement, found_rows).await,
            };
            let outcomes = match outcomes {
                Ok(outcomes) => outcomes,
                Err(e) => {
                    let text = client_error_text(&e);
                    return self.write_error(statement, &e, &text, false, writer).await;
                }
            };
            let status = session_status(&self.session);
            let diagnostics = self.session.diagnostics().clone();
            if i + 1 == statements.len() {
                return write_outcomes(outcomes, writer, status, &diagnostics, is_call(statement))
                    .await;
            }
            match write_more_outcomes(outcomes, writer, status, &diagnostics, is_call(statement))
                .await?
            {
                Some(next) => writer = next,
                None => return Ok(()),
            }
        }
        writer.no_more_results().await
    }

    /// A failed statement's error, after the result sets a `CALL` returned
    /// before it failed: MySQL has sent those by then.
    async fn write_error<W: AsyncWrite + Send + Unpin>(
        &self,
        sql: &str,
        error: &elyra_core::Error,
        text: &str,
        prepared: bool,
        results: QueryResultWriter<'_, W>,
    ) -> Result<(), std::io::Error> {
        let returned = self.session.take_results_before_error();
        if returned.is_empty() || !is_call(sql) {
            return results.error(elyra_kind(error), text.as_bytes()).await;
        }
        // The CALL of a client that cannot read them ends at the first.
        let readable = if prepared {
            results.client_multi_results_flag()
        } else {
            results.client_multi_results()
        };
        if !readable {
            let message = format!(
                "PROCEDURE {} can't return a result set in the given context",
                called_routine_name(sql, &self.session)
            );
            return results
                .error(ErrorKind::ER_SP_BADSELECT, message.as_bytes())
                .await;
        }
        let status = session_status(&self.session);
        let diagnostics = self.session.diagnostics();
        match write_more_outcomes(returned, results, status, diagnostics, true).await? {
            Some(writer) => writer.error(elyra_kind(error), text.as_bytes()).await,
            None => Ok(()),
        }
    }

    /// Intercept the observability queries (`SHOW STATUS` / `SHOW PROCESSLIST`)
    /// and return their column names and rows, if this is one.
    async fn observ_result(&self, query: &str) -> Option<(Vec<&'static str>, Vec<Vec<String>>)> {
        let t = query.trim().trim_end_matches(';').trim();
        if t.len() > 512 {
            return None;
        }
        let lower = t.to_ascii_lowercase();
        let l = lower.as_str();
        if l == "show processlist" || l == "show full processlist" {
            self.metrics.count(&self.commands, t);
            let admin = self.is_admin().await;
            return Some((
                vec![
                    "Id", "User", "Host", "db", "Command", "Time", "State", "Info",
                ],
                self.procs.rows_for(self.conn_id, &self.user(), admin),
            ));
        }
        let scope = l.strip_prefix("show ").map(str::trim_start)?;
        let global = scope.starts_with("global ");
        let rest = ["global ", "session ", "local "]
            .iter()
            .find_map(|word| scope.strip_prefix(word))
            .unwrap_or(scope)
            .trim_start();
        let filter = rest.strip_prefix("status")?;
        if filter.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        self.metrics.count(&self.commands, t);
        let rows = self
            .metrics
            .status_rows((!global).then_some(&self.commands));
        // One it cannot read is the engine's to refuse.
        let rows = elyra_engine::filter_status_rows(&t[t.len() - filter.len()..], rows)?;
        Some((vec!["Variable_name", "Value"], rows))
    }
}

/// Map an ElyraSQL error to the MySQL error code the wire should report
/// (e.g. 1064 parse, 1146 no-such-table, 1213 serialization failure).
/// An error's text as the client reads it: a temporary table is named as the
/// client named it, never by its stored name.
fn client_error_text(e: &elyra_core::Error) -> String {
    elyra_engine::client_table_names(&e.to_string()).into_owned()
}

fn elyra_kind(e: &elyra_core::Error) -> elyra_wire::ErrorCode {
    elyra_wire::ErrorCode {
        code: e.mysql_code(),
        sqlstate: *e.sqlstate(),
    }
}

/// Whether to describe prepared-statement result columns at PREPARE time
/// (`ELYRASQL_STMT_DESCRIBE=on|1|true`). Off by default: it lets lenient drivers
/// (sqlx) resolve result columns by name, but strict libmysqlclient-based
/// clients mishandle a prepare response that carries result columns.
fn stmt_describe_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("ELYRASQL_STMT_DESCRIBE")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "on" | "1" | "true" | "yes"
        )
    })
}

/// Column flags for a result column. Key attributes are reconstructed from the
/// table definition by the engine; expressions retain the empty default.
fn column_flags(column: &elyra_core::ColumnDef) -> ColumnFlags {
    let mut flags = ColumnFlags::empty();
    if !column.nullable {
        flags |= ColumnFlags::NOT_NULL_FLAG;
    }
    if column.result_metadata.primary_key {
        flags |= ColumnFlags::PRI_KEY_FLAG;
    }
    if column.result_metadata.unique_key {
        flags |= ColumnFlags::UNIQUE_KEY_FLAG;
    }
    if column.result_metadata.auto_increment {
        flags |= ColumnFlags::AUTO_INCREMENT_FLAG;
    }
    if matches!(column.ty, elyra_core::ColumnType::UInt) {
        flags |= ColumnFlags::UNSIGNED_FLAG;
    }
    if let Some(number) = column.result_metadata.number {
        flags.set(
            ColumnFlags::UNSIGNED_FLAG,
            number.unsigned || flags.contains(ColumnFlags::UNSIGNED_FLAG),
        );
        flags.set(ColumnFlags::ZEROFILL_FLAG, number.fill.is_some());
    }
    // A YEAR column is UNSIGNED ZEROFILL, as MySQL describes it; a YEAR
    // expression UNSIGNED BINARY.
    if column.result_metadata.zerofill {
        flags |= ColumnFlags::UNSIGNED_FLAG | ColumnFlags::ZEROFILL_FLAG;
    } else if column.result_metadata.year {
        flags |= ColumnFlags::UNSIGNED_FLAG | ColumnFlags::BINARY_FLAG;
    } else if is_temporal(column) && !column.result_metadata.hybrid {
        // MySQL describes a DATE, DATETIME or TIME as BINARY, a column and
        // an expression alike.
        flags |= ColumnFlags::BINARY_FLAG;
    }
    flags
}

/// A DATE, DATETIME or TIME (a TIMESTAMP is a DATETIME here).
fn is_temporal(column: &elyra_core::ColumnDef) -> bool {
    use elyra_core::ColumnType as T;
    matches!(column.ty, T::Date | T::DateTime | T::Time)
}

fn column_type(ty: &elyra_core::ColumnType) -> ColumnType {
    match ty {
        elyra_core::ColumnType::Bool => ColumnType::MYSQL_TYPE_TINY,
        elyra_core::ColumnType::Int => ColumnType::MYSQL_TYPE_LONGLONG,
        elyra_core::ColumnType::UInt => ColumnType::MYSQL_TYPE_LONGLONG,
        elyra_core::ColumnType::Float => ColumnType::MYSQL_TYPE_DOUBLE,
        elyra_core::ColumnType::Text => ColumnType::MYSQL_TYPE_VAR_STRING,
        elyra_core::ColumnType::Bytes => ColumnType::MYSQL_TYPE_BLOB,
        elyra_core::ColumnType::Vector(_) => ColumnType::MYSQL_TYPE_VAR_STRING,
        elyra_core::ColumnType::Date => ColumnType::MYSQL_TYPE_DATE,
        elyra_core::ColumnType::DateTime => ColumnType::MYSQL_TYPE_DATETIME,
        elyra_core::ColumnType::Decimal(_, _) => ColumnType::MYSQL_TYPE_NEWDECIMAL,
        elyra_core::ColumnType::Time => ColumnType::MYSQL_TYPE_TIME,
        elyra_core::ColumnType::Json => ColumnType::MYSQL_TYPE_JSON,
    }
}

/// Bytes per character advertised for text columns. MySQL reports character
/// columns in bytes under the column's charset, so a `VARCHAR(32)` in utf8mb4
/// is 128 -- clients divide by the charset's maximum length to recover 32.
const UTF8MB4_BYTES_PER_CHAR: u32 = 4;

/// Capacity of `TEXT`/`BLOB`, used when no declared width is available.
const UNBOUNDED_TEXT_BYTES: u32 = 65_535;

/// True for columns MySQL advertises with a character collation rather than
/// the binary one.
fn is_character_column(ty: &elyra_core::ColumnType) -> bool {
    matches!(ty, elyra_core::ColumnType::Text)
}

/// A TINYINT, SMALLINT, MEDIUMINT or INT column, or `MIN`/`MAX` of one: an
/// integer MySQL sends narrower than a BIGINT.
fn declared_int(column: &elyra_core::ColumnDef) -> Option<elyra_core::DeclaredInt> {
    column.result_metadata.declared_int.filter(|_| {
        matches!(
            column.ty,
            elyra_core::ColumnType::Int | elyra_core::ColumnType::UInt
        )
    })
}

/// The `(M,D)` a FLOAT or DOUBLE column is declared with.
fn float_digits(column: &elyra_core::ColumnDef) -> Option<(u8, u8)> {
    column.result_metadata.number.and_then(|n| n.digits)
}

fn declared_int_type(declared: elyra_core::DeclaredInt) -> ColumnType {
    match declared.kind {
        elyra_core::IntKind::Tiny => ColumnType::MYSQL_TYPE_TINY,
        elyra_core::IntKind::Short => ColumnType::MYSQL_TYPE_SHORT,
        elyra_core::IntKind::Medium => ColumnType::MYSQL_TYPE_INT24,
        elyra_core::IntKind::Long => ColumnType::MYSQL_TYPE_LONG,
    }
}

fn column_length(column: &elyra_core::ColumnDef) -> u32 {
    if column.result_metadata.year {
        return 4;
    }
    if let Some(width) = column.result_metadata.bit_width() {
        return u32::from(width);
    }
    if let Some(declared) = declared_int(column) {
        return u32::from(declared.width);
    }
    let declared = column.result_metadata.character_max_length;
    match &column.ty {
        elyra_core::ColumnType::Bool => 1,
        elyra_core::ColumnType::Int | elyra_core::ColumnType::UInt => 20,
        elyra_core::ColumnType::Float => {
            float_digits(column).map_or(22, |(digits, _)| u32::from(digits))
        }
        // `CHAR`/`VARCHAR`/`TEXT` all land on `Text`, and `BINARY`/`VARBINARY`/
        // `BLOB` on `Bytes`; the declared width tells them apart. Without one
        // -- an unbounded type, or a table written before declared types were
        // stored -- fall back to the unbounded capacity.
        elyra_core::ColumnType::Text => declared
            .unwrap_or(UNBOUNDED_TEXT_BYTES)
            .saturating_mul(UTF8MB4_BYTES_PER_CHAR),
        elyra_core::ColumnType::Bytes => declared.unwrap_or(UNBOUNDED_TEXT_BYTES),
        elyra_core::ColumnType::Vector(dimensions) => {
            dimensions.saturating_mul(16).saturating_add(2)
        }
        elyra_core::ColumnType::Date => 10,
        // `DATETIME(3)` is 23 wide: 19 and a point and three digits.
        elyra_core::ColumnType::DateTime => 19 + fraction_width(column),
        elyra_core::ColumnType::Decimal(precision, scale) => {
            let sign = column.result_metadata.number.is_none_or(|n| !n.unsigned);
            u32::from(*precision) + u32::from(sign) + u32::from(*scale > 0)
        }
        elyra_core::ColumnType::Time => 10 + fraction_width(column),
        elyra_core::ColumnType::Json => u32::MAX,
    }
}

/// The width a temporal column's fraction adds: a point and its digits.
fn fraction_width(column: &elyra_core::ColumnDef) -> u32 {
    match column.result_metadata.fractional_digits {
        Some(digits) if digits > 0 => 1 + u32::from(digits),
        _ => 0,
    }
}

/// An interval's result as text, still the interval (see
/// [`elyra_core::IntervalText::Item`]), which MySQL sends as a `STRING` with
/// 31 decimals (`NOT_FIXED_DEC`).
fn is_interval_text(column: &elyra_core::ColumnDef) -> bool {
    column.result_metadata.interval_text == Some(elyra_core::IntervalText::Item)
        && matches!(column.ty, elyra_core::ColumnType::Text)
}

fn column_decimals(column: &elyra_core::ColumnDef) -> u8 {
    if is_interval_text(column) {
        return 31;
    }
    match &column.ty {
        elyra_core::ColumnType::Float => match float_digits(column) {
            Some((_, decimals)) => decimals,
            None => 31,
        },
        elyra_core::ColumnType::Decimal(_, scale) => *scale,
        // A `DATETIME(3)` / `TIME(2)` reports its fractional digits, as MySQL
        // does; clients size and format the value by it.
        elyra_core::ColumnType::DateTime | elyra_core::ColumnType::Time => {
            column.result_metadata.fractional_digits.unwrap_or(0)
        }
        _ => 0,
    }
}

fn result_column(table: String, column: &elyra_core::ColumnDef) -> Column {
    Column {
        table,
        column: column.name.clone(),
        coltype: if column.result_metadata.year {
            ColumnType::MYSQL_TYPE_YEAR
        } else if column.result_metadata.bit_width().is_some() {
            ColumnType::MYSQL_TYPE_BIT
        } else if let Some(declared) = declared_int(column) {
            declared_int_type(declared)
        } else if is_interval_text(column) {
            ColumnType::MYSQL_TYPE_STRING
        } else {
            column_type(&column.ty)
        },
        colflags: column_flags(column),
        column_length: column_length(column),
        // `COALESCE(d, d)` is a DATE in utf8mb4 in MySQL.
        charset: if is_character_column(&column.ty)
            || is_temporal(column) && column.result_metadata.hybrid
        {
            elyra_wire::UTF8MB4_0900_AI_CI
        } else {
            elyra_wire::BINARY_COLLATION
        },
        decimals: column_decimals(column),
    }
}

#[async_trait::async_trait]
impl<W: AsyncWrite + Send + Unpin> AsyncMysqlShim<W> for ElyraShim {
    type Error = std::io::Error;

    /// Version string reported in the MySQL handshake. Branded ElyraSQL.
    fn version(&self) -> String {
        elyra_core::SERVER_VERSION.to_string()
    }

    fn default_auth_plugin(&self) -> &str {
        configured_auth_plugin()
    }

    async fn auth_plugin_for_username(&self, _user: &[u8]) -> &str {
        configured_auth_plugin()
    }

    /// Per-connection salt. Must be stable across calls (opensrv reads it for
    /// both the handshake and the verification step).
    fn salt(&self) -> [u8; 20] {
        self.salt
    }

    async fn authenticate(
        &self,
        _auth_plugin: &str,
        username: &[u8],
        salt: &[u8],
        auth_data: &[u8],
    ) -> bool {
        let account = self
            .auth
            .verify(username, &self.client_host(), salt, auth_data);
        self.on_verified(username, account).await
    }

    /// Enforce the administrator-reserved connection slot.
    ///
    /// The main budget was already full when this connection was accepted, so it is
    /// only allowed to continue for an `Admin` account — that is the whole point of
    /// the reserve: an operator must still be able to get in to diagnose and `KILL`
    /// sessions on a saturated server. Anyone else is told the truth (1040, too many
    /// connections) rather than an authentication error, which would be misleading
    /// since their credentials were fine.
    async fn post_auth_check(&self, username: &[u8]) -> Option<(ErrorKind, String)> {
        // Defence in depth: whatever the protocol layer concluded, a session
        // is only ever built for the account an authentication set -- never
        // for no account, which would read everything.
        if !self.logged_in.load(std::sync::atomic::Ordering::SeqCst) {
            warn!(
                user = %String::from_utf8_lossy(username),
                "login accepted without an account; refused"
            );
            return Some((
                ErrorKind::ER_ACCESS_DENIED_ERROR,
                format!(
                    "Access denied for user '{}'@'{}' (using password: YES)",
                    String::from_utf8_lossy(username),
                    self.client_host().shown()
                ),
            ));
        }
        if !self.on_reserved_slot {
            return None;
        }
        if self.is_admin().await {
            return None;
        }
        Some((
            ErrorKind::ER_CON_COUNT_ERROR,
            format!(
                "Too many connections (limit {}); the remaining slot is reserved for \
                 administrators",
                max_connections()
            ),
        ))
    }

    async fn caching_sha2_requires_password(&self, username: &[u8]) -> bool {
        self.auth.requires_password(username, &self.client_host())
    }

    fn login_host(&self) -> Option<String> {
        Some(self.client_host().shown())
    }

    fn caching_sha2_open(&self) -> bool {
        self.auth.is_open()
    }

    async fn caching_sha2_verify(&self, username: &[u8], password: &[u8]) -> bool {
        let account = self
            .auth
            .verify_cleartext(username, &self.client_host(), password);
        self.on_verified(username, account).await
    }

    async fn login_refusal(&self, _username: &[u8]) -> Option<(ErrorKind, String)> {
        self.refusal.lock().unwrap().clone()
    }

    fn caching_sha2_public_key(&self) -> Vec<u8> {
        self.auth.caching_sha2_public_key_pem().into_bytes()
    }

    fn caching_sha2_decrypt(&self, ciphertext: &[u8]) -> Option<Vec<u8>> {
        self.auth.caching_sha2_decrypt(ciphertext)
    }

    async fn on_prepare<'a>(
        &'a mut self,
        query: &'a str,
        info: StatementMetaWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        // A statement is prepared one at a time: MySQL refuses a text of
        // several with a syntax error at the second, whatever the client's
        // multi-statements setting.
        if elyra_engine::sqllex::split_statements(query).is_some() {
            let message = elyra_engine::sqllex::second_statement_error(query);
            return info
                .error(ErrorKind::ER_PARSE_ERROR, message.as_bytes())
                .await;
        }
        // A `LIMIT` takes an integer, a `?` or a routine's variable, as
        // MySQL's grammar reads it when it prepares (`LIMIT @v` is 1064).
        if let Err(error) = elyra_engine::sqllex::check_limit_operands(query, true) {
            let (kind, message) = match error {
                elyra_engine::sqllex::LimitOperandError::Syntax(message) => {
                    (ErrorKind::ER_PARSE_ERROR, message)
                }
                elyra_engine::sqllex::LimitOperandError::Undeclared(name) => (
                    ErrorKind::ER_SP_UNDECLARED_VAR,
                    format!("Undeclared variable: {name}"),
                ),
            };
            return info.error(kind, message.as_bytes()).await;
        }
        // So with the types of a cast: `CAST(a AS INT)` is 1064.
        if let Err(message) = elyra_engine::casttype::check(query) {
            return info
                .error(ErrorKind::ER_PARSE_ERROR, message.as_bytes())
                .await;
        }
        // SIGNAL, RESIGNAL and GET DIAGNOSTICS cannot be prepared (1295).
        if elyra_engine::is_signal_statement(query) {
            let e = elyra_core::Error::UnsupportedPs;
            return info
                .error(elyra_kind(&e), client_error_text(&e).as_bytes())
                .await;
        }
        let param_count = prepared::count_placeholders(query);
        // Reserve a slot in the server-wide budget first: without this an
        // authenticated client could prepare without ever closing and grow
        // memory unboundedly. MySQL answers the same case with 1461.
        let Some(permit) = StmtPermit::acquire() else {
            let limit = max_prepared_stmts();
            return info
                .error(
                    ErrorKind::ER_MAX_PREPARED_STMT_COUNT_REACHED,
                    format!(
                        "Can't create more than max_prepared_stmt_count statements \
                         (current value: {limit})"
                    )
                    .as_bytes(),
                )
                .await;
        };
        let numbered = prepared::number_placeholders(query);
        let plan = self
            .engine
            .prepare_plan(&numbered, param_count, &self.session);
        // `ONLY_FULL_GROUP_BY` refuses the statement here, as MySQL's prepare
        // does (1055, 1140, 3065), not at its first execution.
        let privilege = self.privilege();
        let user = self.user();
        let group_by = match self
            .engine
            .prepare_group_check(&numbered, plan.as_ref(), privilege, &user, &self.session)
            .await
        {
            Ok(group_by) => group_by,
            Err(e) => {
                return info
                    .error(elyra_kind(&e), client_error_text(&e).as_bytes())
                    .await
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        self.stmts.insert(
            id,
            Prepared {
                sql: query.to_string(),
                params: param_count,
                limits: elyra_engine::sqllex::limit_placeholders(query),
                plan,
                group_by,
                _permit: permit,
            },
        );

        // Generic string parameter descriptors; result columns are described
        // at execute time by the binary resultset.
        let params: Vec<Column> = (0..param_count)
            .map(|_| Column {
                table: String::new(),
                column: "?".into(),
                coltype: ColumnType::MYSQL_TYPE_VAR_STRING,
                colflags: ColumnFlags::empty(),
                column_length: 65_535,
                charset: elyra_wire::UTF8MB4_0900_AI_CI,
                decimals: 0,
            })
            .collect();
        // Optionally describe result columns statically (no execution) so drivers
        // can build a by-name column map from the prepare response. Off by
        // default: it enables by-name resolution for lenient drivers (e.g. sqlx),
        // but strict libmysqlclient-based clients (mysql-connector) mishandle a
        // prepare response that carries result columns. See ELYRASQL_STMT_DESCRIBE.
        let columns: Vec<Column> = if stmt_describe_enabled() {
            match self.engine.describe_query(query, &self.session).await {
                Some(schema) => schema
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        result_column(schema.table_of(i).unwrap_or_default().to_string(), c)
                    })
                    .collect(),
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        info.reply(id, &params, &columns).await
    }

    async fn on_execute<'a>(
        &'a mut self,
        id: u32,
        params: ParamParser<'a>,
        results: QueryResultWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        let Some(stmt) = self.stmts.get(&id) else {
            return results
                .error(ErrorKind::ER_UNKNOWN_ERROR, b"unknown prepared statement")
                .await;
        };

        // Render bound parameters as SQL literals and substitute them for the
        // `?` placeholders, producing a concrete statement to execute.
        let mut literals: Vec<String> = Vec::with_capacity(stmt.params);
        for (at, p) in params.into_iter().enumerate() {
            let p = match p {
                Ok(p) => p,
                // As MySQL answers them: no types ever sent is 1210, a packet
                // too short or with an unknown type 1835.
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    return results
                        .error(
                            ErrorKind::ER_WRONG_ARGUMENTS,
                            b"Incorrect arguments to mysqld_stmt_execute",
                        )
                        .await
                }
                Err(_) => {
                    return results
                        .error(
                            ErrorKind::ER_MALFORMED_PACKET,
                            b"Malformed communication packet.",
                        )
                        .await
                }
            };
            let value = p.value.into_inner();
            if stmt.limits.contains(&at) {
                // A `LIMIT ?` value, as MySQL 8.4 takes it on this protocol.
                match prepared::limit_value(&value) {
                    Ok(count) => literals.push(count.to_string()),
                    Err(prepared::LimitValueError::Negative) => {
                        return results
                            .error(
                                ErrorKind::ER_DATA_OUT_OF_RANGE,
                                b"signed integer value is out of range in 'mysqld_stmt_execute'",
                            )
                            .await
                    }
                    Err(prepared::LimitValueError::NotInteger) => {
                        return results
                            .error(
                                ErrorKind::ER_WRONG_ARGUMENTS,
                                b"Incorrect arguments to mysqld_stmt_execute",
                            )
                            .await
                    }
                    Err(prepared::LimitValueError::Other) => {
                        literals.push(prepared::value_to_literal(value))
                    }
                }
                continue;
            }
            literals.push(prepared::value_to_literal(value));
        }
        // The statement with its parameters, as it is shown: in the process
        // list, the slow-query and audit logs.
        let sql = match prepared::bind(&stmt.sql, &literals) {
            Ok(s) => s,
            Err(e) => {
                return results
                    .error(ErrorKind::ER_UNKNOWN_ERROR, e.as_bytes())
                    .await
            }
        };

        // A `CALL`'s OUT and INOUT parameters bound to `?`: each goes through
        // a variable of the connection's own, and their values come back as
        // a result set of their own, flagged SERVER_PS_OUT_PARAMS, as MySQL
        // sends them. The values used to be pasted in, and OUT was lost.
        let mut out_parameters: Vec<(String, String)> = Vec::new();
        let mut run_literals = literals.clone();
        if is_call(&stmt.sql) {
            let outs = self
                .engine
                .call_out_parameters(&stmt.sql, &self.session)
                .await;
            if outs.len() == literals.len() {
                for (at, out) in outs.into_iter().enumerate() {
                    let Some(parameter) = out else { continue };
                    let variable = format!("__elyra_ps_out_{at}");
                    if let Err(e) =
                        self.engine
                            .set_user_var_literal(&self.session, &variable, &literals[at])
                    {
                        return results
                            .error(elyra_kind(&e), client_error_text(&e).as_bytes())
                            .await;
                    }
                    run_literals[at] = format!("@{variable}");
                    out_parameters.push((parameter, variable));
                }
            }
        }

        let privilege = self.privilege();
        let user = self.user();
        self.session
            .set_client_found_rows(results.client_found_rows());
        let _running = self.start(&sql)?;
        let start = std::time::Instant::now();
        // The statement as parsed at prepare time, with the parameters put in
        // its tree -- or, when it has no plan or this execution can't use it,
        // the text with them substituted, as every execution used to run.
        let res = with_query_timeout(&self.session, async {
            // Prepared again when what it reads changed, as in MySQL: then
            // checked under the sql_mode of now; else not checked again.
            let _checked = match &stmt.group_by {
                Some(group_by) => {
                    self.engine
                        .prepared_group_check(group_by, privilege, &user, &self.session)
                        .await?
                }
                None => None,
            };
            if !out_parameters.is_empty() {
                // The variables stand as they are written: a mark would hide
                // them from the CALL.
                let bound =
                    prepared::bind(&stmt.sql, &run_literals).map_err(elyra_core::Error::Query)?;
                return self
                    .engine
                    .execute_as(&bound, privilege, &user, &self.session)
                    .await;
            }
            if let Some(plan) = &stmt.plan {
                if let Some(res) = self
                    .engine
                    .execute_plan(plan, &literals, privilege, &user, &self.session)
                    .await
                {
                    return res;
                }
            }
            // Run with the values marked, so that a parameter is never a
            // position (`GROUP BY ?`); the mark stays in the parse.
            let marked =
                prepared::bind_values(&stmt.sql, &literals).map_err(elyra_core::Error::Query)?;
            self.engine
                .execute_as(&marked, privilege, &user, &self.session)
                .await
        })
        .await;
        let out_values: Vec<(String, elyra_core::Value)> = out_parameters
            .into_iter()
            .map(|(parameter, variable)| {
                let value = self.session.user_var(&variable);
                self.session.remove_user_var(&variable);
                (parameter, value)
            })
            .collect();
        self.record(&sql, &res, start.elapsed());
        if let Some(a) = &self.audit {
            a.record(self.conn_id, &user, &sql, res.is_ok());
        }
        match res {
            Ok(mut outcomes) => {
                // Over the binary protocol MySQL sends a procedure's result
                // sets only to a client that set CLIENT_MULTI_RESULTS (1312
                // otherwise), and the OUT parameters only to one that set
                // CLIENT_PS_MULTI_RESULTS: a client without it -- Connector/
                // Python's pure driver -- reads the rows and the final OK,
                // and an extra result set broke its connection.
                let call = is_call(&sql);
                let returns_rows = outcomes[..outcomes.len().saturating_sub(1)]
                    .iter()
                    .any(|outcome| matches!(outcome, QueryResult::Rows(_)));
                if call && returns_rows && !results.client_multi_results_flag() {
                    return results
                        .error(
                            ErrorKind::ER_SP_BADSELECT,
                            format!(
                                "PROCEDURE {} can't return a result set in the given context",
                                called_routine_name(&sql, &self.session)
                            )
                            .as_bytes(),
                        )
                        .await;
                }
                let out_params_at = (!out_values.is_empty() && results.client_ps_multi_results())
                    .then(|| {
                        let at = outcomes.len().saturating_sub(1);
                        outcomes.insert(at, Engine::out_parameters_result(out_values));
                        at
                    });
                write_outcomes_with_out_params(
                    outcomes,
                    results,
                    session_status(&self.session),
                    self.session.diagnostics(),
                    call,
                    out_params_at,
                )
                .await
            }
            Err(e) => {
                let mut text = client_error_text(&e);
                if !stmt.sql.contains(elyra_engine::params::PASTED) {
                    text = elyra_engine::params::unmark_text(&text).into_owned();
                }
                self.write_error(&sql, &e, &text, true, results).await
            }
        }
    }

    async fn on_close(&mut self, stmt: u32) {
        self.stmts.remove(&stmt);
    }

    /// A new session in place of the old, as a new connection gets: the old
    /// one's transaction is rolled back (its writes were only buffered), and
    /// its locks, variables, `sql_mode`, `LAST_INSERT_ID` and prepared
    /// statements go with it, as they do when a connection ends. A reset
    /// keeps the user and the database, as in MySQL; a change of user
    /// starts with neither, and the authentication that follows sets it.
    async fn on_reset(&mut self, change_user: bool) {
        self.stmts.clear();
        // The connection stays the one `KILL` knows.
        let session = self
            .engine
            .session()
            .with_cancel_token(self.session.cancel_token());
        let old = std::mem::replace(&mut self.session, session);
        if change_user {
            self.logged_in
                .store(false, std::sync::atomic::Ordering::SeqCst);
            *self.privilege.lock().unwrap() = elyra_core::Privilege::Read;
            self.user.lock().unwrap().clear();
        } else {
            self.session.set_identity(old.identity());
            self.session.set_login_privilege(old.login_privilege());
            // The active roles stay as they were, as in MySQL: a reset is
            // no new login.
            self.session.inherit_roles(&old);
            self.session.set_database(&old.database());
        }
        drop(old);
    }

    /// `COM_PING`, `COM_INIT_DB` and `COM_RESET_CONNECTION` answer with the
    /// session's real flags: a client pings to learn whether its transaction
    /// is still open.
    fn status_flags(&self) -> StatusFlags {
        session_status(&self.session)
    }

    /// The id the handshake gives the client (`mysql_thread_id()`): this
    /// connection's, the one `CONNECTION_ID()` and `KILL` use. It was 8 for
    /// every connection.
    fn connect_id(&self) -> u32 {
        self.conn_id
    }

    async fn on_set_option(&mut self, multi_statements: bool) {
        self.multi_statements = Some(multi_statements);
    }

    fn statistics(&self) -> String {
        self.metrics.statistics_line()
    }

    /// `COM_DEBUG` needs MySQL's `SUPER`: an administrator here.
    async fn may_debug(&self) -> bool {
        self.is_admin().await
    }

    async fn on_init<'a>(
        &'a mut self,
        schema: &'a str,
        writer: InitWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        self.session.set_database(schema);
        writer.ok().await
    }

    async fn on_query_bytes<'a>(
        &'a mut self,
        query: &'a [u8],
        results: QueryResultWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        // Bytes that are not UTF-8 are data in a string literal -- every BLOB
        // in a mysqldump file -- and the literal is read as the hex literal of
        // its bytes. Anywhere else they are refused, as MySQL refuses them.
        match elyra_engine::sqllex::binary_literals_as_hex(query) {
            Some(query) => self.on_query(&query, results).await,
            None => {
                results
                    .error(
                        ErrorKind::ER_INVALID_CHARACTER_STRING,
                        b"Invalid utf8mb4 character string in the query",
                    )
                    .await
            }
        }
    }

    async fn on_query<'a>(
        &'a mut self,
        query: &'a str,
        results: QueryResultWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        // Several statements: each runs alone and sends its own result, as in
        // MySQL, and the first error ends them. They used to go to the engine
        // as one text, whose first statement's result was all that was sent,
        // and whose text passes read only the first statement's head.
        // Only a client that asked for them may send several: one that set
        // `CLIENT_MULTI_STATEMENTS` when it connected, or turned them on with
        // `COM_SET_OPTION`. For any other, MySQL refuses the text with a
        // syntax error at the second statement, and runs none of it.
        // `CLIENT_MULTI_RESULTS` alone is not enough: it only lets a `CALL`
        // answer with several results.
        let multi = self
            .multi_statements
            .unwrap_or_else(|| results.client_multi_statements());
        if let Some(statements) = elyra_engine::sqllex::split_statements(query) {
            if !multi {
                let message = elyra_engine::sqllex::second_statement_error(query);
                return results
                    .error(ErrorKind::ER_PARSE_ERROR, message.as_bytes())
                    .await;
            }
            return self.on_statements(&statements, results).await;
        }
        let _running = self.start(query)?;
        if let Some((cols, rows)) = self.observ_result(query).await {
            self.session.diagnostics().begin(false);
            return write_string_rows(results, &cols, rows, session_status(&self.session)).await;
        }
        let res = self.run_text(query, results.client_found_rows()).await;
        match res {
            Ok(outcomes) => {
                write_outcomes(
                    outcomes,
                    results,
                    session_status(&self.session),
                    self.session.diagnostics(),
                    is_call(query),
                )
                .await
            }
            Err(e) => {
                let text = client_error_text(&e);
                self.write_error(query, &e, &text, false, results).await
            }
        }
    }
}

/// Write a simple string-typed result set (used for `SHOW STATUS`/`PROCESSLIST`).
async fn write_string_rows<W: AsyncWrite + Send + Unpin>(
    results: QueryResultWriter<'_, W>,
    col_names: &[&str],
    rows: Vec<Vec<String>>,
    status: StatusFlags,
) -> Result<(), std::io::Error> {
    let cols: Vec<Column> = col_names
        .iter()
        .map(|n| Column {
            table: String::new(),
            column: (*n).to_string(),
            coltype: ColumnType::MYSQL_TYPE_VAR_STRING,
            colflags: ColumnFlags::empty(),
            column_length: 65_535,
            charset: elyra_wire::UTF8MB4_0900_AI_CI,
            decimals: 0,
        })
        .collect();
    let mut rw = results.start(&cols).await?;
    for row in rows {
        for cell in &row {
            rw.write_col(cell)?;
        }
        rw.end_row().await?;
    }
    rw.finish_with_status(status).await
}

/// Rows pulled from storage per batch while streaming a result set. Bounds
/// per-connection memory regardless of table size.
const STREAM_BATCH: usize = 1024;

/// The status flags MySQL puts in every OK and EOF packet:
/// `SERVER_STATUS_IN_TRANS` while a transaction is open (and
/// `SERVER_STATUS_IN_TRANS_READONLY` when it is read-only), and
/// `SERVER_STATUS_AUTOCOMMIT` when autocommit is on.
fn session_status(session: &elyra_engine::Session) -> StatusFlags {
    let mut flags = StatusFlags::empty();
    if session.autocommit() {
        flags |= StatusFlags::SERVER_STATUS_AUTOCOMMIT;
    }
    if session.in_txn() {
        flags |= StatusFlags::SERVER_STATUS_IN_TRANS;
        if session.in_read_only_txn() {
            flags |= StatusFlags::SERVER_STATUS_IN_TRANS_READONLY;
        }
    }
    flags
}

/// The wire columns of a result set.
fn columns_of(stream: &elyra_engine::RowStream) -> Vec<Column> {
    stream
        .schema
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| result_column(stream.schema.table_of(i).unwrap_or_default().to_string(), c))
        .collect()
}

/// Drain `stream` onto `rw`, batch by batch. `Ok(Some(e))` is an engine error
/// mid-stream, for the caller to end the result set with.
async fn stream_rows<W: AsyncWrite + Send + Unpin>(
    rw: &mut elyra_wire::RowWriter<'_, W>,
    stream: &mut elyra_engine::RowStream,
) -> Result<Option<elyra_core::Error>, std::io::Error> {
    loop {
        let batch = match stream.next_batch(STREAM_BATCH).await {
            Ok(b) => b,
            Err(e) => return Ok(Some(e)),
        };
        if batch.is_empty() {
            return Ok(None);
        }
        for row in batch {
            if row.len() != stream.schema.columns.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "result row does not match its schema",
                ));
            }
            // Encode each cell as the type advertised in the result metadata.
            // This matters for binary prepared statements.
            for (v, column) in row.iter().zip(&stream.schema.columns) {
                if let Err(e) = write_cell(rw, v, column) {
                    // A value its column cannot be sent as: an error for the
                    // statement, in place of the row, not a dropped
                    // connection.
                    if e.kind() == std::io::ErrorKind::InvalidData && rw.discard_row() {
                        return Ok(Some(elyra_core::Error::Query(e.to_string())));
                    }
                    return Err(e);
                }
            }
            rw.end_row().await?;
        }
    }
}

/// Whether `sql` is a `CALL`, whose results go out as a multi-result response.
fn is_call(sql: &str) -> bool {
    let sql = sql.trim_start();
    sql.get(..4).is_some_and(|w| w.eq_ignore_ascii_case("call"))
        && sql[4..].starts_with(|c: char| c.is_whitespace() || c == '`')
}

/// The routine a `CALL` names, `db.name` as MySQL's messages name it.
fn called_routine_name(sql: &str, session: &Session) -> String {
    let rest = sql.trim_start().get(4..).unwrap_or("").trim_start();
    let name: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '(' | ';'))
        .filter(|&c| c != '`')
        .collect();
    if name.contains('.') {
        name
    } else {
        format!("{}.{name}", session.database())
    }
}

/// The warning count of the packet that ends a statement's result: every
/// condition it raised (see `elyra_engine::diag`), as MySQL counts them.
fn warning_count(diagnostics: &Diagnostics) -> u16 {
    diagnostics.packet_warning_count()
}

/// Drain `stream` onto `rw`; an engine error mid-stream is the statement's
/// error, in its diagnostics area as on the wire.
async fn stream_rows_noting<W: AsyncWrite + Send + Unpin>(
    rw: &mut elyra_wire::RowWriter<'_, W>,
    stream: &mut elyra_engine::RowStream,
    diagnostics: &Diagnostics,
) -> Result<Option<elyra_core::Error>, std::io::Error> {
    let error = stream_rows(rw, stream).await?;
    if let Some(e) = &error {
        diagnostics.push_error(e);
    }
    Ok(error)
}

async fn write_outcomes<W: AsyncWrite + Send + Unpin>(
    outcomes: Vec<QueryResult>,
    results: QueryResultWriter<'_, W>,
    status: StatusFlags,
    diagnostics: &Diagnostics,
    call: bool,
) -> Result<(), std::io::Error> {
    write_outcomes_with_out_params(outcomes, results, status, diagnostics, call, None).await
}

/// [`write_outcomes`], with the result set at `out_params_at` (of a `CALL`)
/// the OUT parameters of a prepared statement's, flagged
/// `SERVER_PS_OUT_PARAMS`.
async fn write_outcomes_with_out_params<W: AsyncWrite + Send + Unpin>(
    mut outcomes: Vec<QueryResult>,
    results: QueryResultWriter<'_, W>,
    status: StatusFlags,
    diagnostics: &Diagnostics,
    call: bool,
    out_params_at: Option<usize>,
) -> Result<(), std::io::Error> {
    // Report an open transaction in the OK status flags so clients can track
    // transaction state correctly.
    let status_flags = status;
    if call && outcomes.len() > 1 {
        return write_call_outcomes(outcomes, results, status_flags, diagnostics, out_params_at)
            .await;
    }
    // Any other statement returns a single result.
    match outcomes.drain(..).next() {
        Some(QueryResult::Rows(mut stream)) => {
            let cols = columns_of(&stream);
            let mut rw = results.start(&cols).await?;
            if let Some(e) = stream_rows_noting(&mut rw, &mut stream, diagnostics).await? {
                // Mid-stream engine error: surface it and stop.
                let msg = client_error_text(&e).into_bytes();
                return rw.finish_error(elyra_kind(&e), &msg).await;
            }
            rw.finish_with_status_warnings(status_flags, warning_count(diagnostics))
                .await
        }
        Some(QueryResult::Affected(n)) => {
            results
                .completed(OkResponse {
                    affected_rows: n,
                    status_flags,
                    warnings: warning_count(diagnostics),
                    ..Default::default()
                })
                .await
        }
        Some(QueryResult::Insert {
            affected_rows,
            last_insert_id,
            info,
        }) => {
            results
                .completed(OkResponse {
                    affected_rows,
                    last_insert_id,
                    status_flags,
                    warnings: warning_count(diagnostics),
                    info,
                    ..Default::default()
                })
                .await
        }
        Some(QueryResult::AffectedInfo {
            affected_rows,
            info,
        }) => {
            results
                .completed(OkResponse {
                    affected_rows,
                    status_flags,
                    warnings: warning_count(diagnostics),
                    info,
                    ..Default::default()
                })
                .await
        }
        None => {
            results
                .completed(OkResponse {
                    status_flags,
                    warnings: warning_count(diagnostics),
                    ..Default::default()
                })
                .await
        }
    }
}

/// One statement's results with more statements' to follow, each flagged
/// `SERVER_MORE_RESULTS_EXISTS`: a `CALL`'s every result, any other
/// statement's one. `None` when a result set ended in an error, which ends
/// the query.
async fn write_more_outcomes<'a, W: AsyncWrite + Send + Unpin>(
    outcomes: Vec<QueryResult>,
    results: QueryResultWriter<'a, W>,
    status: StatusFlags,
    diagnostics: &Diagnostics,
    call: bool,
) -> Result<Option<QueryResultWriter<'a, W>>, std::io::Error> {
    let status_flags = status;
    let mut outcomes = outcomes.into_iter();
    let outcomes: Vec<QueryResult> = if call {
        outcomes.collect()
    } else {
        outcomes.next().into_iter().collect()
    };
    let mut writer = results;
    if outcomes.is_empty() {
        return Ok(Some(
            writer
                .complete_one(ok_response(None, status_flags, diagnostics))
                .await?,
        ));
    }
    for outcome in outcomes {
        writer = match outcome {
            QueryResult::Rows(mut stream) => {
                let mut rw = writer.start_owned(columns_of(&stream)).await?;
                if let Some(e) = stream_rows_noting(&mut rw, &mut stream, diagnostics).await? {
                    let msg = client_error_text(&e).into_bytes();
                    rw.finish_error(elyra_kind(&e), &msg).await?;
                    return Ok(None);
                }
                rw.finish_one_with_status_warnings(status_flags, warning_count(diagnostics))
                    .await?
            }
            other => {
                writer
                    .complete_one(ok_response(Some(other), status_flags, diagnostics))
                    .await?
            }
        };
    }
    Ok(Some(writer))
}

/// The OK packet for a statement's outcome that is not a result set.
fn ok_response(
    outcome: Option<QueryResult>,
    status_flags: StatusFlags,
    diagnostics: &Diagnostics,
) -> OkResponse {
    let (affected_rows, last_insert_id, info) = match outcome {
        Some(QueryResult::Insert {
            affected_rows,
            last_insert_id,
            info,
        }) => (affected_rows, last_insert_id, info),
        Some(QueryResult::AffectedInfo {
            affected_rows,
            info,
        }) => (affected_rows, 0, info),
        Some(other) => (other.affected_rows().unwrap_or(0), 0, String::new()),
        None => (0, 0, String::new()),
    };
    OkResponse {
        affected_rows,
        last_insert_id,
        status_flags,
        warnings: warning_count(diagnostics),
        info,
        ..Default::default()
    }
}

/// A `CALL`'s results as MySQL sends them: each `SELECT`'s result set flagged
/// `SERVER_MORE_RESULTS_EXISTS`, then the `CALL`'s own OK with the rows the
/// last statement affected. A client that did not announce
/// `CLIENT_MULTI_RESULTS` cannot read that, and gets MySQL's 1312 instead.
async fn write_call_outcomes<W: AsyncWrite + Send + Unpin>(
    mut outcomes: Vec<QueryResult>,
    results: QueryResultWriter<'_, W>,
    status_flags: StatusFlags,
    diagnostics: &Diagnostics,
    out_params_at: Option<usize>,
) -> Result<(), std::io::Error> {
    if !results.client_multi_results() {
        return results
            .error(
                ErrorKind::ER_SP_BADSELECT,
                b"PROCEDURE can't return a result set in the given context",
            )
            .await;
    }
    let affected_rows = outcomes
        .pop()
        .and_then(|last| last.affected_rows())
        .unwrap_or(0);
    let columns: Vec<Vec<Column>> = outcomes
        .iter()
        .map(|outcome| match outcome {
            QueryResult::Rows(stream) => columns_of(stream),
            _ => Vec::new(),
        })
        .collect();
    let mut writer = results;
    for (at, (outcome, cols)) in outcomes.into_iter().zip(&columns).enumerate() {
        writer = match outcome {
            QueryResult::Rows(mut stream) => {
                let out_params = out_params_at == Some(at);
                let mut rw = if out_params {
                    // MySQL flags them in the EOF after the column
                    // definitions too, where libmysqlclient looks.
                    writer
                        .start_with_metadata_status(
                            cols,
                            status_flags
                                | StatusFlags::SERVER_MORE_RESULTS_EXISTS
                                | StatusFlags::SERVER_PS_OUT_PARAMS,
                        )
                        .await?
                } else {
                    writer.start(cols).await?
                };
                if let Some(e) = stream_rows_noting(&mut rw, &mut stream, diagnostics).await? {
                    let msg = client_error_text(&e).into_bytes();
                    return rw.finish_error(elyra_kind(&e), &msg).await;
                }
                let mut flags = status_flags;
                if out_params {
                    flags |= StatusFlags::SERVER_PS_OUT_PARAMS;
                }
                rw.finish_one_with_status(flags).await?
            }
            other => {
                writer
                    .complete_one(OkResponse {
                        affected_rows: other.affected_rows().unwrap_or(0),
                        status_flags,
                        ..Default::default()
                    })
                    .await?
            }
        };
    }
    writer
        .completed(OkResponse {
            affected_rows,
            status_flags,
            warnings: warning_count(diagnostics),
            ..Default::default()
        })
        .await
}

/// A YEAR result value, and whether it is a column's (`ZEROFILL`): as text
/// a column's is four digits (`0000` for 0) and an expression's as it is;
/// over the binary protocol both are two bytes, as MySQL sends them.
#[derive(Debug, Clone, Copy)]
struct WireYear(i64, bool);

impl ToMysqlValue for WireYear {
    fn to_mysql_text<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        if self.1 {
            format!("{:04}", self.0).to_mysql_text(writer)
        } else {
            self.0.to_string().to_mysql_text(writer)
        }
    }

    fn to_mysql_bin<W: Write>(&self, writer: &mut W, column: &Column) -> io::Result<()> {
        if column.coltype != ColumnType::MYSQL_TYPE_YEAR {
            return self.0.to_mysql_bin(writer, column);
        }
        let year =
            u16::try_from(self.0).map_err(|_| invalid_temporal_value("year out of range"))?;
        writer.write_all(&year.to_le_bytes())
    }
}

/// An integer or DOUBLE of a column with ZEROFILL or a number of decimals: its
/// text as MySQL sends it, `00010.50`, and the value the binary protocol has.
struct WireNumber<T> {
    text: String,
    value: T,
}

impl<T: ToMysqlValue> ToMysqlValue for WireNumber<T> {
    fn to_mysql_text<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        self.text.to_mysql_text(writer)
    }

    fn to_mysql_bin<W: Write>(&self, writer: &mut W, column: &Column) -> io::Result<()> {
        self.value.to_mysql_bin(writer, column)
    }
}

/// The text of `v` in a column that has a fixed one (see [`WireNumber`]).
fn fixed_number_text(v: &elyra_core::Value, column: &elyra_core::ColumnDef) -> Option<String> {
    let number = column.result_metadata.number?;
    if number.fill.is_none() && number.digits.is_none() {
        return None;
    }
    let text = match (v, number.digits) {
        (elyra_core::Value::Float(f), Some((_, decimals))) => {
            format!("{f:.0$}", usize::from(decimals))
        }
        _ => v.to_wire_string()?,
    };
    let width = usize::from(number.fill.unwrap_or(0));
    // A negative number has no zeros in front of it: a column with ZEROFILL
    // holds none.
    Some(match text.len() < width && !text.starts_with('-') {
        true => format!("{text:0>width$}"),
        false => text,
    })
}

/// A temporal result value encoded according to its MySQL binary wire type.
/// Text result sets retain the engine's existing canonical string rendering.
#[derive(Debug, Clone, Copy)]
enum WireTemporal {
    Date(i32),
    /// The value and the column's fractional-second digits, when known.
    DateTime(i64, Option<u8>),
    Time(i64, Option<u8>),
    /// A non-strict invalid DATE is retained by the engine as MySQL's zero
    /// date sentinel rather than as a representable calendar date.
    ZeroDate,
    /// A non-strict invalid DATETIME is retained as its zero-date sentinel.
    ZeroDateTime,
}

impl WireTemporal {
    fn text(self) -> String {
        match self {
            WireTemporal::Date(days) => elyra_core::datetime::format_date(days),
            // Exactly the column's digits, as MySQL sends a `DATETIME(3)`:
            // `.120`, and `.000` for a whole second. Without them, six digits
            // when there is a fraction.
            WireTemporal::DateTime(micros, Some(digits)) => {
                elyra_core::datetime::format_datetime_digits(micros, digits)
            }
            WireTemporal::DateTime(micros, None) => elyra_core::datetime::format_datetime(micros),
            WireTemporal::Time(micros, Some(digits)) => {
                elyra_core::datetime::format_time_digits(micros, digits)
            }
            WireTemporal::Time(micros, None) => elyra_core::datetime::format_time(micros),
            WireTemporal::ZeroDate => "0000-00-00".to_string(),
            WireTemporal::ZeroDateTime => "0000-00-00 00:00:00".to_string(),
        }
    }
}

impl ToMysqlValue for WireTemporal {
    fn to_mysql_text<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        self.text().to_mysql_text(writer)
    }

    fn to_mysql_bin<W: Write>(&self, writer: &mut W, column: &Column) -> io::Result<()> {
        match *self {
            WireTemporal::Date(days) if column.coltype == ColumnType::MYSQL_TYPE_DATE => {
                let (year, month, day) = date_components(i64::from(days))?;
                writer.write_all(&[4])?;
                writer.write_all(&year.to_le_bytes())?;
                writer.write_all(&[month, day])
            }
            WireTemporal::ZeroDate if column.coltype == ColumnType::MYSQL_TYPE_DATE => {
                writer.write_all(&[4, 0, 0, 0, 0])
            }
            WireTemporal::DateTime(micros, _)
                if column.coltype == ColumnType::MYSQL_TYPE_DATETIME =>
            {
                let seconds = micros.div_euclid(1_000_000);
                let fraction = micros.rem_euclid(1_000_000) as u32;
                let days = seconds.div_euclid(86_400);
                let seconds_of_day = seconds.rem_euclid(86_400);
                let (year, month, day) = date_components(days)?;
                let hour = u8::try_from(seconds_of_day / 3_600)
                    .map_err(|_| invalid_temporal_value("hour out of range"))?;
                let minute = u8::try_from((seconds_of_day % 3_600) / 60)
                    .map_err(|_| invalid_temporal_value("minute out of range"))?;
                let second = u8::try_from(seconds_of_day % 60)
                    .map_err(|_| invalid_temporal_value("second out of range"))?;
                writer.write_all(&[if fraction == 0 { 7 } else { 11 }])?;
                writer.write_all(&year.to_le_bytes())?;
                writer.write_all(&[month, day, hour, minute, second])?;
                if fraction != 0 {
                    writer.write_all(&fraction.to_le_bytes())?;
                }
                Ok(())
            }
            WireTemporal::ZeroDateTime if column.coltype == ColumnType::MYSQL_TYPE_DATETIME => {
                writer.write_all(&[7, 0, 0, 0, 0, 0, 0, 0])
            }
            WireTemporal::Time(micros, _) if column.coltype == ColumnType::MYSQL_TYPE_TIME => {
                let negative = micros.is_negative();
                let magnitude = micros.unsigned_abs();
                let days = magnitude / 86_400_000_000;
                let seconds_of_day = (magnitude % 86_400_000_000) / 1_000_000;
                let fraction = (magnitude % 1_000_000) as u32;
                let days = u32::try_from(days)
                    .map_err(|_| invalid_temporal_value("time span out of range"))?;
                let hour = u8::try_from(seconds_of_day / 3_600)
                    .map_err(|_| invalid_temporal_value("hour out of range"))?;
                let minute = u8::try_from((seconds_of_day % 3_600) / 60)
                    .map_err(|_| invalid_temporal_value("minute out of range"))?;
                let second = u8::try_from(seconds_of_day % 60)
                    .map_err(|_| invalid_temporal_value("second out of range"))?;
                if magnitude == 0 {
                    return writer.write_all(&[0]);
                }
                writer.write_all(&[if fraction == 0 { 8 } else { 12 }])?;
                writer.write_all(&[u8::from(negative)])?;
                writer.write_all(&days.to_le_bytes())?;
                writer.write_all(&[hour, minute, second])?;
                if fraction != 0 {
                    writer.write_all(&fraction.to_le_bytes())?;
                }
                Ok(())
            }
            _ => Err(invalid_temporal_value("value does not match column type")),
        }
    }
}

fn date_components(days: i64) -> io::Result<(u16, u8, u8)> {
    let (year, month, day) = elyra_core::datetime::civil_from_days(days);
    let year = u16::try_from(year).map_err(|_| invalid_temporal_value("year out of range"))?;
    let month = u8::try_from(month).map_err(|_| invalid_temporal_value("month out of range"))?;
    let day = u8::try_from(day).map_err(|_| invalid_temporal_value("day out of range"))?;
    Ok((year, month, day))
}

fn invalid_temporal_value(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn write_cell<W: AsyncWrite + Send + Unpin>(
    rw: &mut elyra_wire::RowWriter<'_, W>,
    v: &elyra_core::Value,
    column: &elyra_core::ColumnDef,
) -> std::io::Result<()> {
    use elyra_core::{ColumnType, Value};
    let ty = &column.ty;
    let digits = column.result_metadata.fractional_digits;
    // A value is sent rounded to its column's digits. Written since 1.13.15
    // it already is; one stored before, with more digits, goes out as MySQL
    // would have stored it -- the value `UPDATE t SET c = c` now writes.
    let rounded;
    let v = match (v, digits) {
        (Value::DateTime(t), Some(n)) => {
            rounded = Value::DateTime(elyra_core::datetime::round_fraction(*t, n, false));
            &rounded
        }
        (Value::Time(t), Some(n)) => {
            rounded = Value::Time(elyra_core::datetime::round_fraction(*t, n, true));
            &rounded
        }
        _ => v,
    };

    if v.is_null() {
        return rw.write_col(None::<i64>);
    }
    // A YEAR goes out as two bytes over the binary protocol, and a YEAR
    // column's value four digits wide as text: `0000` for 0.
    if column.result_metadata.year {
        let year = match v {
            Value::Int(i) => *i,
            _ => numeric_wire_value(v, ty)? as i64,
        };
        return rw.write_col(WireYear(year, column.result_metadata.zerofill));
    }
    // A BIT(n) goes out as the bytes its n bits take, the highest first.
    if let Some(width) = column.result_metadata.bit_width() {
        let bits = match v {
            Value::UInt(u) => *u,
            Value::Int(i) => *i as u64,
            _ => numeric_wire_value(v, ty)? as u64,
        };
        if let Some(elyra_core::BitItem::Digits(_)) = column.result_metadata.bit_item {
            return rw.write_col(bits.to_string().as_bytes());
        }
        let from = 8 - usize::from(width.div_ceil(8).clamp(1, 8));
        return rw.write_col(&bits.to_be_bytes()[from..]);
    }
    // A TINYINT, SMALLINT, MEDIUMINT or INT goes out as wide as its type
    // says: the wire narrows an `isize`/`usize` to the column's type and
    // refuses a value it cannot hold, which no such column stores.
    if declared_int(column).is_some() {
        let value = match v {
            Value::Int(i) => i128::from(*i),
            Value::UInt(u) => i128::from(*u),
            _ => numeric_wire_value(v, ty)? as i128,
        };
        return match ty {
            elyra_core::ColumnType::UInt => usize::try_from(value)
                .map_err(|_| incompatible_wire_value(v, ty))
                .and_then(|value| match fixed_number_text(v, column) {
                    Some(text) => rw.write_col(WireNumber { text, value }),
                    None => rw.write_col(value),
                }),
            _ => isize::try_from(value)
                .map_err(|_| incompatible_wire_value(v, ty))
                .and_then(|n| rw.write_col(n)),
        };
    }

    if let Some(text) = fixed_number_text(v, column) {
        return match v {
            Value::UInt(value) => rw.write_col(WireNumber {
                text,
                value: *value,
            }),
            // Text over the binary protocol too, with its zeros.
            Value::Decimal(..) => rw.write_col(text),
            _ => rw.write_col(WireNumber {
                text,
                value: numeric_wire_value(v, ty)?,
            }),
        };
    }

    match ty {
        // Expression metadata is necessarily static, while CASE, COALESCE and
        // aggregate results can use different runtime numeric variants. Encode
        // the value according to the advertised type so binary-protocol rows
        // always agree with their column descriptors.
        ColumnType::Bool => rw.write_col(i8::from(numeric_wire_value(v, ty)? != 0.0)),
        ColumnType::Int => match v {
            Value::Int(i) => rw.write_col(*i),
            Value::UInt(u) => i64::try_from(*u)
                .map_err(|_| incompatible_wire_value(v, ty))
                .and_then(|value| rw.write_col(value)),
            _ => {
                let value = numeric_wire_value(v, ty)?;
                if !value.is_finite() || value < i64::MIN as f64 || value > i64::MAX as f64 {
                    Err(incompatible_wire_value(v, ty))
                } else {
                    rw.write_col(value as i64)
                }
            }
        },
        ColumnType::UInt => match v {
            Value::UInt(u) => rw.write_col(*u),
            Value::Int(i) => u64::try_from(*i)
                .map_err(|_| incompatible_wire_value(v, ty))
                .and_then(|value| rw.write_col(value)),
            _ => {
                let value = numeric_wire_value(v, ty)?;
                if !value.is_finite() || value.is_sign_negative() || value > u64::MAX as f64 {
                    Err(incompatible_wire_value(v, ty))
                } else {
                    rw.write_col(value as u64)
                }
            }
        },
        ColumnType::Float => rw.write_col(numeric_wire_value(v, ty)?),
        ColumnType::Bytes => match v {
            Value::Bytes(bytes) => rw.write_col(bytes),
            _ => rw.write_col(v.to_wire_string()),
        },
        ColumnType::Date => match v {
            Value::Date(days) => rw.write_col(WireTemporal::Date(*days)),
            Value::Text(value) if value == "0000-00-00" => rw.write_col(WireTemporal::ZeroDate),
            _ => Err(incompatible_wire_value(v, ty)),
        },
        ColumnType::DateTime => match v {
            Value::DateTime(micros) => rw.write_col(WireTemporal::DateTime(*micros, digits)),
            Value::Text(value) if value == "0000-00-00 00:00:00" => {
                rw.write_col(WireTemporal::ZeroDateTime)
            }
            _ => Err(incompatible_wire_value(v, ty)),
        },
        ColumnType::Time => match v {
            Value::Time(micros) => rw.write_col(WireTemporal::Time(*micros, digits)),
            Value::Text(value) if value == "00:00:00" => {
                rw.write_col(WireTemporal::Time(0, digits))
            }
            _ => Err(incompatible_wire_value(v, ty)),
        },
        // Decimal and JSON both use length-encoded binary values in the MySQL
        // binary protocol, just as text/vector result values do.
        ColumnType::Text | ColumnType::Vector(_) | ColumnType::Decimal(_, _) | ColumnType::Json => {
            match v {
                // Written from the value itself: `to_wire_string` copied every
                // text cell into a new `String` first. The bytes are the same
                // (`String` and `str` both encode as their bytes).
                Value::Text(s) | Value::Json(s) => rw.write_col(s.as_str()),
                _ => rw.write_col(v.to_wire_string()),
            }
        }
    }
}

fn numeric_wire_value(v: &elyra_core::Value, ty: &elyra_core::ColumnType) -> std::io::Result<f64> {
    v.as_f64()
        .or_else(|| v.to_wire_string()?.trim().parse().ok())
        .ok_or_else(|| incompatible_wire_value(v, ty))
}

fn incompatible_wire_value(
    value: &elyra_core::Value,
    ty: &elyra_core::ColumnType,
) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "value {value:?} is incompatible with result type {}",
            ty.display_name()
        ),
    )
}

/// Listen on `addr` for `what`. A failure names the address: "Address
/// already in use" alone did not say which of a node's ports was taken.
pub(crate) async fn listen(addr: &str, what: &str) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr).await.map_err(|e| {
        std::io::Error::new(e.kind(), format!("cannot listen on {addr} for {what}: {e}"))
    })
}

/// Whether a bind address accepts connections from outside the local host.
/// Loopback (`127.0.0.0/8`, `::1`, `localhost`) is considered local; the
/// wildcard (`0.0.0.0`, `::`), routable IPs, and unresolved hostnames are treated
/// as exposed (conservatively, so an unknown host does not silently open access).
pub(crate) fn listen_is_exposed(listen: &str) -> bool {
    let host = match listen.rsplit_once(':') {
        Some((h, _)) => h.trim_start_matches('[').trim_end_matches(']'),
        None => listen,
    };
    if host.eq_ignore_ascii_case("localhost") {
        return false;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => !ip.is_loopback(),
        Err(_) => true,
    }
}

/// Whether `var` is set to a truthy value (`1`/`true`/`yes`/`on`).
pub fn env_flag(var: &str) -> bool {
    matches!(
        std::env::var(var)
            .ok()
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// What ends a connection that was killed, for the task that serves it.
fn killed() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::ConnectionAborted,
        "the connection was killed",
    )
}

/// Optional per-query wall-clock timeout (`ELYRASQL_QUERY_TIMEOUT_MS`; `0`/unset
/// = no limit). Read once.
fn query_timeout() -> Option<std::time::Duration> {
    use std::sync::OnceLock;
    static T: OnceLock<Option<std::time::Duration>> = OnceLock::new();
    *T.get_or_init(|| {
        std::env::var("ELYRASQL_QUERY_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(std::time::Duration::from_millis)
    })
}

/// Run a query future under the configured timeout, if any. On expiry the client
/// receives a query error immediately; CPU-bound work already handed to a
/// blocking thread may finish in the background, but the connection is unblocked.
/// While it computes, the other connections are served (see
/// [`elyra_engine::statement_bound`]).
async fn with_query_timeout<T, F>(
    session: &elyra_engine::Session,
    fut: F,
) -> std::result::Result<T, elyra_core::Error>
where
    F: std::future::Future<Output = std::result::Result<T, elyra_core::Error>>,
{
    let fut = elyra_engine::statement_bound(session, fut);
    match query_timeout() {
        Some(d) => match tokio::time::timeout(d, fut).await {
            Ok(r) => r,
            Err(_) => Err(elyra_core::Error::Query(format!(
                "query exceeded ELYRASQL_QUERY_TIMEOUT_MS ({} ms)",
                d.as_millis()
            ))),
        },
        None => fut.await,
    }
}

/// Bind and serve ElyraSQL over the MySQL protocol until cancelled.
pub async fn serve(config: ServerConfig, engine: Engine) -> std::io::Result<()> {
    // Reclaim spill/aggregation temp files leaked by prior instances that were
    // killed (SIGKILL skips Drop cleanup); only removes files owned by dead PIDs.
    elyra_engine::cleanup_stale_tempfiles();

    // Safe-by-default: refuse to expose an open (no-credentials, everyone-Admin)
    // server to non-loopback clients unless explicitly allowed. Local development
    // (the default 127.0.0.1 bind) is unaffected.
    if config.auth.is_open() {
        if listen_is_exposed(&config.listen) && !env_flag("ELYRASQL_ALLOW_OPEN_AUTH") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to start: authentication is OPEN (every client gets Admin) \
                     but the listener {} accepts remote connections. Configure accounts \
                     (--user/--password or --auth USER:PASS:ROLE), bind to localhost, or \
                     set ELYRASQL_ALLOW_OPEN_AUTH=1 to override.",
                    config.listen
                ),
            ));
        }
        warn!(
            "authentication is OPEN (no credentials required, every client gets Admin) - \
             configure --user/--password/--auth for production"
        );
    }

    let listener = listen(&config.listen, "MySQL clients").await?;
    serve_on(listener, config, engine).await
}

/// [`serve`] on a listener the caller has bound already -- a test that binds
/// port 0 learns its port without the race of picking a free one first.
/// Accounts stored by an earlier version whose name has `::` in it or ends
/// in `:` (no longer created): their grants are stored under keys another
/// account's can read as its own. Logged, so an operator renames them.
async fn warn_ambiguous_account_names(engine: &Engine, auth: &auth::Auth) {
    for name in engine.ambiguous_account_names().await.unwrap_or_default() {
        warn!(
            account = %name,
            "account name has '::' in it or ends in ':': its grants can be read as another \
             account's; drop it and create it under another name"
        );
    }
    for name in shadowed_account_names(engine, auth).await {
        warn!(
            account = %name,
            "a stored user or role has the name of an account configured at startup, which \
             every login by that name uses: a user by that name is never logged in to, and a \
             role by it is granted to the startup account; drop it, or configure the startup \
             account under another name"
        );
    }
}

/// The names of stored accounts that an account configured at startup
/// shadows: every login by the name uses the startup one.
async fn shadowed_account_names(engine: &Engine, auth: &auth::Auth) -> Vec<String> {
    let mut names: Vec<String> = engine
        .stored_account_names()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|name| auth.is_startup_account(name))
        .collect();
    names.sort();
    names.dedup();
    names
}

pub async fn serve_on(
    listener: TcpListener,
    config: ServerConfig,
    engine: Engine,
) -> std::io::Result<()> {
    let tls_enabled = config.tls.is_some();
    let addr = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| config.listen.clone());
    info!(addr = %addr, tls = tls_enabled, "ElyraSQL accepting MySQL-protocol connections");

    // The engine learns when this node serves reads only, so that no grant
    // lifts a connection past the server's cap and no read refreshes a stale
    // materialized view there.
    let procs = Arc::new(ProcRegistry::new());
    let connections = procs.clone();
    let engine = Arc::new(
        engine
            .with_node_read_only(config.read_only.clone())
            .with_kill(Arc::new(move |kill| connections.kill(kill))),
    );
    let auth = config.auth;
    // The accounts configured at startup, which are stored nowhere: a view
    // they define reads everything, and only they (or, on a server without
    // accounts, anyone) are definers that need no stored account.
    {
        let auth = auth.clone();
        let open = auth.clone();
        let tiers = auth.clone();
        let listed = auth.clone();
        engine.set_startup_accounts(elyra_engine::StartupAccounts {
            root_is_admin: !auth.has_startup_accounts(),
            configured: Arc::new(move |name: &str| auth.is_startup_account(name)),
            open: Arc::new(move || open.is_open()),
            tier: Arc::new(move |name: &str| tiers.startup_tier(name)),
            list: Arc::new(move || {
                let accounts = listed.startup_accounts().into_iter();
                accounts
                    .map(|(name, password)| elyra_engine::StartupAccount { name, password })
                    .collect()
            }),
        });
    }
    warn_ambiguous_account_names(&engine, &auth).await;
    let tls = config.tls;
    let metrics = Arc::new(Metrics::new(config.slow_query_ms));
    let audit = match &config.audit_log {
        Some(p) => match AuditLog::open(p) {
            Ok(a) => {
                info!(path = %p.display(), "audit logging enabled");
                Some(Arc::new(a))
            }
            Err(e) => {
                error!(error = %e, "failed to open audit log; auditing disabled");
                None
            }
        },
        None => None,
    };
    if config.slow_query_ms > 0 {
        info!(
            threshold_ms = config.slow_query_ms as u64,
            "slow-query logging enabled"
        );
    }
    if let Some(maddr) = config.metrics_listen.clone() {
        let m = metrics.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_metrics(maddr, m).await {
                error!(error = %e, "metrics endpoint stopped");
            }
        });
    }
    if let Some(raddr) = config.replication_listen.clone() {
        let rdb = engine.db();
        tokio::spawn(async move {
            if let Err(e) = repl::serve_replication(raddr, rdb).await {
                error!(error = %e, "replication endpoint stopped");
            }
        });
    }
    tokio::spawn(procs.clone().watch_clients());
    let read_only = config.read_only;
    static CONN_SEQ: AtomicU32 = AtomicU32::new(0);
    loop {
        let (stream, peer) = listener.accept().await?;
        // No Nagle delay, as MySQL itself sets. Responses are buffered and
        // flushed once per command, so this matters only for one that spans
        // several writes (larger than the write buffer): its last segment
        // need not wait for the client to acknowledge the one before.
        let _ = stream.set_nodelay(true);
        // Admission control: refuse surplus connections the way MySQL does, with
        // error 1040 as the first packet instead of the handshake, so clients
        // report "Too many connections" rather than a bare reset. Held for the
        // whole connection and released on drop.
        let Some(permit) = ConnPermit::acquire() else {
            metrics.refused();
            tokio::spawn(async move {
                let (_r, w) = stream.into_split();
                let msg = format!("Too many connections (limit {})", max_connections());
                let _ = elyra_wire::write_initial_error(
                    w,
                    elyra_wire::ErrorKind::ER_CON_COUNT_ERROR,
                    msg.as_bytes(),
                )
                .await;
            });
            warn!(%peer, limit = max_connections(), "refused connection: too many connections");
            continue;
        };
        let on_reserved_slot = permit.reserved;
        let engine = (*engine).clone();
        let auth = auth.clone();
        let tls = tls.clone();
        let metrics = metrics.clone();
        let procs = procs.clone();
        let conn_id = CONN_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let read_only = read_only.clone();
        let audit = audit.clone();
        tokio::spawn(async move {
            metrics.connect();
            let cancel = Arc::new(QueryCancel::new());
            let stream = Arc::new(stream);
            let socket = Arc::downgrade(&stream);
            procs.register(conn_id, peer.ip().to_string(), cancel.clone(), socket);
            let res = handle_connection(
                stream,
                engine,
                auth,
                tls,
                metrics.clone(),
                procs.clone(),
                conn_id,
                read_only,
                audit,
                on_reserved_slot,
                cancel.clone(),
            )
            .await;
            procs.deregister(conn_id);
            metrics.disconnect();
            // Explicit so the permit's lifetime (and why it is held this long) is
            // obvious: the slot is only returned once the connection is finished.
            drop(permit);
            if cancel.abandoned() {
                info!(%peer, conn_id, "the client is gone: its query was stopped");
            } else if cancel.connection_killed() {
                info!(%peer, conn_id, "connection killed");
            } else if let Err(e) = res.map_err(|e| (e, elyra_core::cancel::stopping())) {
                match e {
                    (e, true) => debug!(%peer, error = %e, "connection ended by the shutdown"),
                    (e, false) => error!(%peer, error = %e, "connection ended with error"),
                }
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
/// Serve Prometheus metrics over a minimal HTTP/1.1 endpoint (`GET /metrics`).
async fn serve_metrics(addr: String, metrics: Arc<Metrics>) -> std::io::Result<()> {
    let listener = listen(&addr, "metrics").await?;
    info!(%addr, "ElyraSQL Prometheus metrics at /metrics");
    loop {
        let (mut stream, _) = listener.accept().await?;
        let metrics = metrics.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (status, ctype, body) = if path.starts_with("/metrics") {
                (
                    "200 OK",
                    "text/plain; version=0.0.4",
                    metrics.render_prometheus(),
                )
            } else if path == "/" || path.starts_with("/health") {
                (
                    "200 OK",
                    "text/plain",
                    "ElyraSQL metrics: GET /metrics\n".to_string(),
                )
            } else {
                ("404 Not Found", "text/plain", "not found\n".to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    stream: Arc<tokio::net::TcpStream>,
    engine: Engine,
    auth: Arc<Auth>,
    tls: Option<Arc<TlsServerConfig>>,
    metrics: Arc<Metrics>,
    procs: Arc<ProcRegistry>,
    conn_id: u32,
    read_only: std::sync::Arc<std::sync::atomic::AtomicBool>,
    audit: Option<Arc<AuditLog>>,
    on_reserved_slot: bool,
    cancel: Arc<QueryCancel>,
) -> std::io::Result<()> {
    use elyra_wire::{plain_run_with_options, secure_run_with_options, IntermediaryOptions};

    let (r, w) = killable::halves(&stream);
    drop(stream);
    let mut r = killable::Killable::new(r, cancel.clone());
    let mut w = killable::Killable::new(w, cancel.clone());
    let mut shim = ElyraShim::new(
        engine,
        auth,
        metrics,
        procs,
        conn_id,
        read_only,
        audit,
        on_reserved_slot,
        cancel,
    );
    // `USE` goes to the query handler like any statement, so it is checked
    // as one: read by the wire layer, `USE db; CREATE TABLE t (...)` set the
    // database to the whole text and dropped the CREATE without an error.
    let opts = IntermediaryOptions {
        process_use_statement_on_query: true,
        ..IntermediaryOptions::default()
    };

    // Read the handshake first; the client tells us whether it wants TLS.
    let (is_ssl, init) =
        AsyncMysqlIntermediary::init_before_ssl(&mut shim, &mut r, &mut w, &tls).await?;

    if is_ssl {
        // Defensive: a client should only reach here when the server advertised
        // TLS, but never panic on a malformed/hostile handshake -- drop the one
        // connection with a clean error instead.
        let Some(cfg) = tls else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "client requested TLS but the server has no TLS configuration",
            ));
        };
        secure_run_with_options(shim, w, opts, cfg, init).await
    } else {
        // Buffer the socket writes. opensrv issues one `write_vectored` syscall
        // per row packet and flushes after each command, so an unbuffered
        // TcpStream meant a syscall per result row -- the dominant cost for
        // large result sets. A BufWriter coalesces rows into ~64 KiB writes;
        // opensrv's per-command flush still drains it, so responses are prompt.
        // (Over TLS the handshake needs immediate flushes, so the wire crate
        // buffers the writer once it is done.)
        let w = tokio::io::BufWriter::with_capacity(64 * 1024, w);
        plain_run_with_options(shim, w, opts, init).await
    }
}

#[cfg(test)]
mod guard_tests {
    use super::{
        listen_is_exposed, max_connections, max_prepared_stmts, ConnPermit, Prepared, StmtPermit,
    };
    use std::collections::HashMap;

    /// The prepared-statement budget is deliberately *global*, so these tests
    /// must not run concurrently with each other (one exhausts the budget).
    static BUDGET_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn loopback_binds_are_local() {
        assert!(!listen_is_exposed("127.0.0.1:3307"));
        assert!(!listen_is_exposed("127.0.0.5:3307"));
        assert!(!listen_is_exposed("[::1]:3307"));
        assert!(!listen_is_exposed("localhost:3307"));
        assert!(!listen_is_exposed("LOCALHOST:3307"));
    }

    #[test]
    fn wildcard_and_routable_binds_are_exposed() {
        assert!(listen_is_exposed("0.0.0.0:3307"));
        assert!(listen_is_exposed("[::]:3307"));
        assert!(listen_is_exposed("192.168.1.10:3307"));
        assert!(listen_is_exposed("10.0.0.5:3307"));
        // An unresolved hostname is treated as exposed (conservative).
        assert!(listen_is_exposed("db.internal:3307"));
    }

    // The prepared-statement budget must be released on every path, since a
    // leaked global counter would eventually refuse every prepare server-wide.
    #[test]
    fn stmt_permits_are_released_on_drop() {
        let _guard = BUDGET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = StmtPermit::live();
        {
            let _a = StmtPermit::acquire().expect("slot available");
            let _b = StmtPermit::acquire().expect("slot available");
            assert_eq!(StmtPermit::live(), before + 2);
        }
        // Both permits dropped -> budget fully returned.
        assert_eq!(StmtPermit::live(), before);
    }

    // Dropping the owning `Prepared` (statement closed, or connection gone
    // without closing) must also return the slot.
    #[test]
    fn dropping_prepared_returns_its_slot() {
        let _guard = BUDGET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = StmtPermit::live();
        let mut stmts: HashMap<u32, Prepared> = HashMap::new();
        for id in 0..5u32 {
            stmts.insert(
                id,
                Prepared {
                    sql: "SELECT 1".into(),
                    params: 0,
                    limits: Vec::new(),
                    plan: None,
                    group_by: None,
                    _permit: StmtPermit::acquire().expect("slot available"),
                },
            );
        }
        assert_eq!(StmtPermit::live(), before + 5);
        // Explicit close of one statement.
        stmts.remove(&0);
        assert_eq!(StmtPermit::live(), before + 4);
        // Connection teardown drops the whole map at once.
        drop(stmts);
        assert_eq!(StmtPermit::live(), before);
    }

    // Past the limit, acquiring fails instead of growing without bound - and the
    // budget is still fully reclaimed afterwards.
    #[test]
    fn stmt_budget_is_enforced_and_reclaimed() {
        let _guard = BUDGET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let limit = max_prepared_stmts();
        let before = StmtPermit::live();
        let mut held = Vec::new();
        while let Some(p) = StmtPermit::acquire() {
            held.push(p);
            // Guard against a runaway loop if the limit were misread.
            assert!(held.len() <= limit, "acquired more slots than the limit");
        }
        assert_eq!(StmtPermit::live(), limit, "budget should be exhausted");
        assert_eq!(held.len(), limit - before);
        assert!(
            StmtPermit::acquire().is_none(),
            "must refuse past the limit"
        );
        drop(held);
        assert_eq!(StmtPermit::live(), before);
    }

    // Connection slots must be returned on drop, or the server would permanently
    // lose capacity every time a connection ended.
    #[test]
    fn conn_permits_are_released_on_drop() {
        let _guard = BUDGET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = ConnPermit::live();
        {
            let _a = ConnPermit::acquire().expect("slot available");
            let _b = ConnPermit::acquire().expect("slot available");
            assert_eq!(ConnPermit::live(), before + 2);
        }
        assert_eq!(ConnPermit::live(), before);
    }

    // The main budget admits exactly `max_connections` normal slots; beyond that
    // only the single administrator reserve is offered, and everything is fully
    // reclaimed once the permits drop.
    #[test]
    fn conn_budget_is_enforced_and_reclaimed() {
        let _guard = BUDGET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let limit = max_connections();
        assert!(limit > 0, "test assumes the limit is enabled");
        let before = ConnPermit::live();
        let mut normal = Vec::new();
        let mut reserved = Vec::new();
        while let Some(p) = ConnPermit::acquire() {
            if p.reserved {
                reserved.push(p);
            } else {
                normal.push(p);
            }
            assert!(
                normal.len() + reserved.len() <= limit + 1,
                "acquired more slots than the limit plus the reserve"
            );
        }
        assert_eq!(
            ConnPermit::live(),
            limit,
            "main budget should be exhausted (the reserve is counted separately)"
        );
        assert_eq!(reserved.len(), 1, "exactly one reserved slot");
        assert!(
            ConnPermit::acquire().is_none(),
            "must refuse once the budget and the reserve are both taken"
        );
        // Freeing one normal slot admits exactly one more normal connection.
        normal.pop();
        let one = ConnPermit::acquire().expect("a freed slot must be reusable");
        assert!(!one.reserved, "a freed normal slot is handed out as normal");
        assert!(ConnPermit::acquire().is_none(), "still full");
        drop(one);
        drop(reserved);
        drop(normal);
        assert_eq!(ConnPermit::live(), before);
    }

    // Once the main budget is full, one extra slot is still handed out (marked
    // reserved) so an administrator can always get in; a second attempt is refused.
    #[test]
    fn admin_slot_is_reserved_above_the_limit() {
        let _guard = BUDGET_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let limit = max_connections();
        let before = ConnPermit::live();
        let mut held = Vec::new();
        while let Some(p) = ConnPermit::acquire() {
            if p.reserved {
                held.push(p);
                break;
            }
            held.push(p);
            assert!(held.len() <= limit + 1);
        }
        // Exactly `limit` normal slots plus one reserved.
        assert_eq!(held.len(), limit - before + 1);
        assert!(
            held.last().unwrap().reserved,
            "the extra slot is the reserve"
        );
        assert!(
            ConnPermit::acquire().is_none(),
            "the reserve holds only one connection"
        );
        // Releasing the reserved slot makes it available again (and does not
        // corrupt the main budget).
        held.pop();
        let again = ConnPermit::acquire().expect("reserve freed");
        assert!(again.reserved);
        drop(again);
        drop(held);
        assert_eq!(ConnPermit::live(), before);
        assert!(ConnPermit::acquire().is_some_and(|p| !p.reserved));
    }
}

#[cfg(test)]
mod login_gate_tests {
    //! A session is only ever built for the account an authentication set.
    //! No MySQL value is involved: this pins ElyraSQL's own defence.
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn shim(auth: Auth) -> ElyraShim {
        let db = elyra_storage::Db::in_memory().expect("in-memory database");
        let auth = Arc::new(auth.with_db(db.clone()));
        ElyraShim::new(
            Engine::new(db),
            auth,
            Arc::new(Metrics::new(0)),
            Arc::new(ProcRegistry::new()),
            1,
            Arc::new(AtomicBool::new(false)),
            None,
            false,
            Arc::new(QueryCancel::new()),
        )
    }

    /// Without an authentication that set an account, the session is
    /// refused (1045): it would have run as no account, reading everything.
    #[tokio::test]
    async fn a_session_without_an_account_is_refused() {
        let shim = shim(Auth::single("root", "rootpw"));
        let refused = <ElyraShim as AsyncMysqlShim<Vec<u8>>>::post_auth_check(&shim, b"root").await;
        assert!(
            matches!(refused, Some((ErrorKind::ER_ACCESS_DENIED_ERROR, _))),
            "{refused:?}"
        );
        // A failed verification sets none either.
        assert!(
            !<ElyraShim as AsyncMysqlShim<Vec<u8>>>::caching_sha2_verify(&shim, b"root", b"x")
                .await
        );
        assert!(
            <ElyraShim as AsyncMysqlShim<Vec<u8>>>::post_auth_check(&shim, b"root")
                .await
                .is_some()
        );
        // One that succeeds does.
        assert!(
            <ElyraShim as AsyncMysqlShim<Vec<u8>>>::caching_sha2_verify(&shim, b"root", b"rootpw")
                .await
        );
        assert!(
            <ElyraShim as AsyncMysqlShim<Vec<u8>>>::post_auth_check(&shim, b"root")
                .await
                .is_none()
        );
    }

    /// A change of user starts with no account until its authentication
    /// sets one.
    #[tokio::test]
    async fn a_change_of_user_clears_the_account() {
        let mut shim = shim(Auth::single("root", "rootpw"));
        assert!(
            <ElyraShim as AsyncMysqlShim<Vec<u8>>>::caching_sha2_verify(&shim, b"root", b"rootpw")
                .await
        );
        <ElyraShim as AsyncMysqlShim<Vec<u8>>>::on_reset(&mut shim, true).await;
        assert!(
            <ElyraShim as AsyncMysqlShim<Vec<u8>>>::post_auth_check(&shim, b"root")
                .await
                .is_some()
        );
    }
}

#[cfg(test)]
mod startup_account_tests {
    //! The accounts configured at startup beside the stored ones. ElyraSQL's
    //! own rules: MySQL has no accounts configured at startup.
    use super::*;

    /// A stored account by the name of one configured at startup is listed
    /// for the warning at start: every login by that name uses the startup
    /// account, so the stored one's grants and lock never apply.
    #[tokio::test]
    async fn a_stored_account_shadowed_by_a_startup_one_is_found() {
        let db = elyra_storage::Db::in_memory().expect("in-memory database");
        let engine = Engine::new(db.clone());
        let sess = engine.session();
        for sql in [
            "CREATE USER 'boot'@'localhost' IDENTIFIED BY 'pw_boot1'",
            "CREATE USER 'boot'@'%' IDENTIFIED BY 'pw_boot1'",
            "CREATE USER other IDENTIFIED BY 'pw_other1'",
        ] {
            engine
                .execute(sql, elyra_core::Privilege::Admin, &sess)
                .await
                .unwrap();
        }
        let auth = Auth::single("boot", "bootpw").with_db(db);
        assert_eq!(shadowed_account_names(&engine, &auth).await, ["boot"]);
    }

    /// A stored role by a startup account's name is listed too: it is
    /// granted to every login by that name.
    #[tokio::test]
    async fn a_role_shadowed_by_a_startup_account_is_found() {
        let db = elyra_storage::Db::in_memory().expect("in-memory database");
        let engine = Engine::new(db.clone());
        let sess = engine.session();
        engine
            .execute("CREATE ROLE rboot", elyra_core::Privilege::Admin, &sess)
            .await
            .unwrap();
        let auth = Auth::single("rboot", "bootpw").with_db(db);
        assert_eq!(shadowed_account_names(&engine, &auth).await, ["rboot"]);
    }
}

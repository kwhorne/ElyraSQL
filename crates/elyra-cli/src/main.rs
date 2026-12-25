//! `elyrasql` — the ElyraSQL server binary.

mod mcp;

use std::path::PathBuf;

/// jemalloc on Linux rather than the system allocator. The Linux binaries
/// and the Docker image are static musl builds, and musl's allocator does not
/// scale: a query that runs on several threads, or several queries at once,
/// spent most of its time in it (a GROUP BY over 100k rows ran 16 times a
/// second on one connection, 425 with jemalloc). jemalloc rather than
/// mimalloc, which was as fast but held twice the memory at peak and kept it
/// when idle; jemalloc's background threads hand freed memory back within
/// seconds. Not on macOS: its own allocator is fast, and jemalloc there was
/// up to ten times slower.
#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

use clap::{Parser, Subcommand};
use elyra_engine::Engine;
use elyra_storage::Db;

/// ElyraSQL — a robust, MySQL-compatible SQL server written in Rust.
#[derive(Parser)]
#[command(name = "elyrasql", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the ElyraSQL server.
    Serve {
        /// Path to the single ElyraSQL database file.
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra.edb")]
        data: PathBuf,

        /// Address to bind the MySQL-compatible listener to.
        #[arg(long, env = "ELYRASQL_LISTEN", default_value = "127.0.0.1:3307")]
        listen: String,

        /// Require this username to connect (enables authentication).
        #[arg(long, env = "ELYRASQL_USER")]
        user: Option<String>,

        /// Password for --user.
        #[arg(long, env = "ELYRASQL_PASSWORD", default_value = "")]
        password: String,

        /// Additional user as `user:password:role` (role: admin|write|read).
        /// Repeatable. Enables authentication.
        #[arg(long = "auth", value_name = "USER:PASS:ROLE")]
        auth: Vec<String>,

        /// PEM certificate file to enable TLS.
        #[arg(long, env = "ELYRASQL_TLS_CERT", requires = "tls_key")]
        tls_cert: Option<PathBuf>,

        /// PEM private key file to enable TLS.
        #[arg(long, env = "ELYRASQL_TLS_KEY", requires = "tls_cert")]
        tls_key: Option<PathBuf>,

        /// Log queries taking at least this many milliseconds (0 disables).
        #[arg(long, env = "ELYRASQL_SLOW_QUERY_MS", default_value_t = 0)]
        slow_query_ms: u128,

        /// Serve Prometheus metrics at http://<addr>/metrics (e.g. 0.0.0.0:9090).
        #[arg(long, env = "ELYRASQL_METRICS_LISTEN")]
        metrics_listen: Option<String>,

        /// Append every executed statement to this audit log file.
        #[arg(long, env = "ELYRASQL_AUDIT_LOG")]
        audit_log: Option<PathBuf>,

        /// Serve the replication stream at this address (makes this a primary).
        #[arg(long, env = "ELYRASQL_REPLICATION_LISTEN")]
        replication_listen: Option<String>,

        /// Append every committed write-set to this binlog for point-in-time
        /// recovery.
        #[arg(long, env = "ELYRASQL_BINLOG")]
        binlog: Option<PathBuf>,

        /// How often to bring `CREATE EMBEDDING INDEX` targets up to date, in
        /// seconds (0 = never). Idle unless an embeddings provider is configured.
        #[arg(long, env = "ELYRASQL_EMBEDDING_SWEEP_SECS", default_value_t = 30)]
        embedding_sweep_secs: u64,

        /// Semi-synchronous replication: wait up to this many ms for a replica to
        /// acknowledge each commit before returning (0 = asynchronous).
        #[arg(long, env = "ELYRASQL_SEMI_SYNC_MS", default_value_t = 0)]
        semi_sync_ms: u64,

        /// Quorum/synchronous replication: number of replica acks each commit
        /// must collect before returning (0 = asynchronous). Overrides
        /// --semi-sync-ms's implicit count of 1 when set.
        #[arg(long, env = "ELYRASQL_SYNC_REPLICAS", default_value_t = 0)]
        sync_replicas: u64,

        /// Strict sync: on timeout, fail the commit-confirmation instead of
        /// silently degrading to asynchronous (no silent data-loss window).
        #[arg(long, env = "ELYRASQL_SYNC_STRICT", default_value_t = false)]
        sync_strict: bool,
    },
    /// Replay a binlog onto a database for point-in-time recovery. Apply onto a
    /// restored backup (or an empty file) up to a target LSN or timestamp.
    BinlogReplay {
        /// Target database file (a restored backup, or a fresh file).
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra.edb")]
        data: PathBuf,
        /// Binlog file to replay.
        #[arg(long)]
        binlog: PathBuf,
        /// Stop after this LSN (inclusive).
        #[arg(long)]
        until_lsn: Option<u64>,
        /// Stop at this Unix timestamp in milliseconds (inclusive).
        #[arg(long)]
        until_time_ms: Option<u64>,
    },
    /// Add or remove a cluster member at runtime. Send to the current leader
    /// (it propagates membership to followers via heartbeats). Start a new node
    /// before adding it so it can be reached.
    ClusterCtl {
        /// Control-plane address of a running node (preferably the leader).
        #[arg(long)]
        node: String,
        /// `add` or `remove`.
        #[arg(long)]
        action: String,
        /// The peer to add/remove, as `id@host:port` (remove only needs the id).
        #[arg(long)]
        peer: String,
    },
    /// Run as a cluster node with automatic failover (Raft-style leader
    /// election). The elected leader accepts writes; followers are read-only and
    /// replicate from the leader.
    Cluster {
        /// This node's numeric id (unique in the cluster).
        #[arg(long)]
        id: u64,
        /// Local database file.
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra.edb")]
        data: PathBuf,
        /// MySQL listener address.
        #[arg(long, env = "ELYRASQL_LISTEN", default_value = "127.0.0.1:3307")]
        listen: String,
        /// Control-plane (election) listen address.
        #[arg(long)]
        control_listen: String,
        /// Replication endpoint address (advertised to followers).
        #[arg(long)]
        replication_listen: String,
        /// Peer nodes as `id@host:port` (control addresses). Repeatable.
        #[arg(long = "peer", value_name = "ID@HOST:PORT")]
        peers: Vec<String>,

        /// Require this username to connect (enables authentication).
        #[arg(long, env = "ELYRASQL_USER")]
        user: Option<String>,

        /// Password for --user.
        #[arg(long, env = "ELYRASQL_PASSWORD", default_value = "")]
        password: String,

        /// Additional user as `user:password:role` (role: admin|write|read).
        /// Repeatable. Enables authentication.
        #[arg(long = "auth", value_name = "USER:PASS:ROLE")]
        auth: Vec<String>,
    },
    /// Run as a read-only replica of a primary. The --data file resumes from the
    /// last write it applied, catching up from the primary's binlog; it is
    /// recreated and bootstrapped from the primary when it cannot be continued.
    Replica {
        /// Address of the primary's replication endpoint.
        #[arg(long, env = "ELYRASQL_PRIMARY")]
        primary: String,
        /// Local database file (resumed on start when it can be).
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra-replica.edb")]
        data: PathBuf,
        /// Address to bind the (read-only) MySQL listener to.
        #[arg(long, env = "ELYRASQL_LISTEN", default_value = "127.0.0.1:3307")]
        listen: String,

        /// Require this username to connect (enables authentication).
        #[arg(long, env = "ELYRASQL_USER")]
        user: Option<String>,

        /// Password for --user.
        #[arg(long, env = "ELYRASQL_PASSWORD", default_value = "")]
        password: String,

        /// Additional user as `user:password:role` (role: admin|write|read).
        /// Repeatable. Enables authentication.
        #[arg(long = "auth", value_name = "USER:PASS:ROLE")]
        auth: Vec<String>,
    },
    /// Back up a database file to a new file (offline; the server must not be
    /// running against --data). For hot backups while serving, use the SQL
    /// command `BACKUP TO '<path>'` instead.
    Backup {
        /// Path to the source ElyraSQL database file.
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra.edb")]
        data: PathBuf,
        /// Destination file (must not already exist).
        #[arg(long)]
        out: PathBuf,
    },
    /// Restore a database file from a backup (offline). Copies the backup into
    /// place; refuses to overwrite an existing target unless --force.
    Restore {
        /// Backup file to restore from.
        #[arg(long)]
        input: PathBuf,
        /// Target ElyraSQL database file to write.
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra.edb")]
        data: PathBuf,
        /// Overwrite the target if it already exists.
        #[arg(long)]
        force: bool,
    },
    /// Print version and build information.
    /// Serve this database to an AI agent over the Model Context Protocol,
    /// speaking JSON-RPC on stdin/stdout. Read-only unless --allow-writes.
    ///
    /// The file is opened in-process, so no server may be running against it.
    Mcp {
        /// Path to the database file.
        #[arg(long, env = "ELYRASQL_DATA", default_value = "elyra.edb")]
        data: PathBuf,

        /// Let the agent modify data. Off by default, and never grants Admin.
        #[arg(long)]
        allow_writes: bool,
    },

    Version,
}

/// Parse a `user:password:role` auth spec (role optional, defaults to admin).
fn parse_auth_spec(spec: &str) -> anyhow::Result<(String, String, elyra_core::Privilege)> {
    let parts: Vec<&str> = spec.splitn(3, ':').collect();
    if parts.len() < 2 {
        anyhow::bail!("--auth must be user:password[:role], got '{spec}'");
    }
    let role = match parts
        .get(2)
        .copied()
        .unwrap_or("admin")
        .to_ascii_lowercase()
        .as_str()
    {
        "admin" => elyra_core::Privilege::Admin,
        "write" | "readwrite" => elyra_core::Privilege::Write,
        "read" | "readonly" => elyra_core::Privilege::Read,
        other => anyhow::bail!("unknown role '{other}' (use admin|write|read)"),
    };
    if parts[0].is_empty() {
        anyhow::bail!("--auth needs a user name, got '{spec}'");
    }
    Ok((parts[0].to_string(), parts[1].to_string(), role))
}

/// The accounts given with `--user`/`--password` and `--auth`.
fn bootstrap_accounts(
    user: Option<String>,
    password: String,
    auth: Vec<String>,
) -> anyhow::Result<Vec<(String, String, elyra_core::Privilege)>> {
    let mut entries = Vec::new();
    if let Some(u) = user {
        // An empty name would be an account no client names but one sending
        // an empty user name, and it would be an administrator.
        if u.is_empty() {
            anyhow::bail!("--user needs a user name");
        }
        entries.push((u, password, elyra_core::Privilege::Admin));
    }
    for spec in auth {
        entries.push(parse_auth_spec(&spec)?);
    }
    Ok(entries)
}

/// Authentication with `accounts`; open to any login when there are none.
fn auth_for(accounts: Vec<(String, String, elyra_core::Privilege)>) -> elyra_server::Auth {
    if accounts.is_empty() {
        elyra_server::Auth::open()
    } else {
        elyra_server::Auth::with_users(accounts)
    }
}

/// Resolves on SIGINT (Ctrl-C) or SIGTERM, the signal `docker stop`, systemd
/// and Kubernetes send to stop a service. Only SIGINT used to be handled, and
/// as PID 1 in a container a process ignores a signal it has no handler for:
/// `docker stop` waited out its timeout and then killed the server.
/// Open a replica's data file: resume it if it holds a completed bootstrap,
/// otherwise start it empty.
///
/// A replica used to delete its file on every start, so every restart -- an
/// upgrade, a reboot, a dropped connection -- copied the whole database from
/// the primary again, although it records the last LSN it applied and the
/// primary can stream just what it missed from its binlog. The file is still
/// discarded when there is nothing to resume: no completed bootstrap (a new
/// replica, or one stopped mid-snapshot), or a marker from `run_replica`
/// saying the data cannot be continued.
async fn open_replica(data: &std::path::Path) -> anyhow::Result<Db> {
    let marker = elyra_server::repl::resync_marker(data);
    let db = Db::open(data)?;
    if let Some(applied) = elyra_server::repl::applied_lsn(&db).await {
        if !marker.exists() {
            tracing::info!(
                applied_lsn = applied,
                "resuming replica from its applied LSN"
            );
            return Ok(db);
        }
    }
    let reason =
        std::fs::read_to_string(&marker).unwrap_or_else(|_| "no completed bootstrap".to_string());
    let closed = db.close_waiter();
    drop(db);
    if !closed.wait(std::time::Duration::from_secs(10)) {
        anyhow::bail!("the replica's data file is still in use; cannot reset it");
    }
    match std::fs::remove_file(data) {
        Ok(()) => tracing::info!(%reason, "bootstrapping the replica from scratch"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let _ = std::fs::remove_file(&marker);
    let db = Db::open(data)?;
    // Empty until the primary's data has arrived: refuse queries rather than
    // answer them from empty tables (lifted at the end of the copy).
    db.set_fence(Some(elyra_server::repl::COPYING.into()));
    Ok(db)
}

/// Put the backup `input` in place at `data` (`elyrasql restore`).
///
/// The backup is copied next to the target, checked there, and renamed over
/// the target. It used to be checked by opening it where it was -- which
/// writes to it, so a read-only backup could not be restored, and whose
/// release nobody waited for before reading it -- and then copied straight
/// over the target, which is truncated first: with `--force`, a server
/// running on the target went on writing into a file that changed under it,
/// and corrupted it. A target in use is refused now, and the target is held,
/// so that no server opens it, until the backup has taken its place.
fn restore(input: &std::path::Path, data: &std::path::Path, force: bool) -> anyhow::Result<()> {
    if !input.exists() {
        anyhow::bail!("backup file not found: {}", input.display());
    }
    if data.exists() && !force {
        anyhow::bail!(
            "target {} already exists (use --force to overwrite)",
            data.display()
        );
    }
    let mut copy = data.as_os_str().to_owned();
    copy.push(".restoring");
    let copy = PathBuf::from(copy);
    let restored = (|| {
        // A file of its own rather than `fs::copy`, which would give the copy
        // a read-only backup's permissions.
        let _ = std::fs::remove_file(&copy);
        let mut to = std::fs::File::create_new(&copy)?;
        std::io::copy(&mut std::fs::File::open(input)?, &mut to)?;
        to.sync_all()?;
        drop(to);
        // The backup must open as an ElyraSQL database before it is put in
        // place.
        close_db(Db::open(&copy)?)?;
        let held = if data.exists() {
            match Db::open(data) {
                Ok(db) => Some(db),
                Err(elyra_core::Error::StorageLocked(_)) => anyhow::bail!(
                    "target {} is in use (is a server running on it?); stop it before restoring",
                    data.display()
                ),
                // A damaged target, which is what a restore is for: replaced
                // without being held.
                Err(_) => None,
            }
        } else {
            None
        };
        std::fs::rename(&copy, data)?;
        if let Some(dir) = data.parent().filter(|d| !d.as_os_str().is_empty()) {
            if let Ok(dir) = std::fs::File::open(dir) {
                let _ = dir.sync_all();
            }
        }
        if let Some(db) = held {
            close_db(db)?;
        }
        Ok(())
    })();
    if restored.is_err() {
        let _ = std::fs::remove_file(&copy);
    }
    restored
}

/// Drop `db` and wait until its file is released.
fn close_db(db: Db) -> anyhow::Result<()> {
    let closed = db.close_waiter();
    drop(db);
    if !closed.wait(std::time::Duration::from_secs(10)) {
        anyhow::bail!("a database file is still in use after it was closed");
    }
    Ok(())
}

async fn shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => return "SIGINT",
                _ = term.recv() => return "SIGTERM",
            }
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    "SIGINT"
}

/// Stop on `signal`: flush first, so with relaxed durability every
/// acknowledged commit is on disk -- not only in the OS's buffers -- before the
/// process exits and the host is perhaps shut down after it.
fn shut_down(db: &Db, signal: &str) {
    tracing::info!(signal, "shutting down");
    // Those still running would hold the process until they are done.
    elyra_core::cancel::stop_all();
    if let Err(e) = db.flush() {
        tracing::error!(error = %e, "final flush failed");
    }
}

fn main() -> anyhow::Result<()> {
    // A generous worker-thread stack gives headroom for deep (but depth-guarded)
    // recursion via triggers and stored procedures.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()?;
    runtime.block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // `mcp` owns stdout for the protocol, so its logs go to stderr. Parsing
    // before the subscriber is set up is what makes that decidable.
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    if matches!(cli.command, Command::Mcp { .. }) {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    match cli.command {
        Command::Mcp { data, allow_writes } => {
            tracing::info!(?data, allow_writes, "starting MCP server on stdio");
            let db = Db::open(&data)?;
            let engine = Engine::new(db);
            engine.migrate_collation().await?;
            mcp::Server::new(engine, allow_writes).run().await?;
        }
        Command::Version => {
            println!(
                "{} {}",
                elyra_core::PRODUCT_NAME,
                elyra_core::SERVER_VERSION
            );
        }
        Command::Backup { data, out } => {
            if out.exists() {
                anyhow::bail!("backup target already exists: {}", out.display());
            }
            let db = Db::open(&data)?;
            let n = db.backup_to(out.clone()).await?;
            println!("backed up {n} rows to {}", out.display());
        }
        Command::Restore { input, data, force } => {
            restore(&input, &data, force)?;
            println!("restored {} -> {}", input.display(), data.display());
        }
        Command::Serve {
            data,
            listen,
            user,
            password,
            auth,
            tls_cert,
            tls_key,
            slow_query_ms,
            metrics_listen,
            audit_log,
            replication_listen,
            binlog,
            embedding_sweep_secs,
            semi_sync_ms,
            sync_replicas,
            sync_strict,
        } => {
            tracing::info!(?data, "opening ElyraSQL database file");
            if binlog.is_some() {
                tracing::info!(?binlog, "binlog (point-in-time recovery) enabled");
            }
            let db = Db::open_with_binlog(&data, binlog)?;
            if sync_replicas > 0 {
                tracing::info!(
                    sync_replicas,
                    timeout_ms = semi_sync_ms,
                    strict = sync_strict,
                    "quorum/synchronous replication enabled"
                );
                db.set_sync_policy(sync_replicas, semi_sync_ms, sync_strict);
            } else if semi_sync_ms > 0 {
                tracing::info!(
                    semi_sync_ms,
                    strict = sync_strict,
                    "semi-synchronous replication enabled"
                );
                db.set_sync_policy(1, semi_sync_ms, sync_strict);
            }
            let engine = Engine::new(db.clone());
            // Before any connection is accepted, so no query sees a half-migrated
            // keyspace. A database whose indexed text is pure ASCII is untouched.
            engine.migrate_collation().await?;
            // Temporary tables a crash left behind; every one belongs to a
            // session of an earlier run.
            let orphans = engine.drop_orphan_temp_tables().await?;
            if orphans > 0 {
                tracing::info!(orphans, "dropped temporary tables left by an earlier run");
            }

            // Embedding indexes are kept in step by a periodic sweep. It reads
            // its work from the data rather than from a write hook, so it also
            // covers rows that arrived by restore, binlog replay or replication.
            if embedding_sweep_secs > 0 {
                engine
                    .spawn_embedding_sweeper(std::time::Duration::from_secs(embedding_sweep_secs));
                tracing::debug!(secs = embedding_sweep_secs, "embedding sweeper started");
            }

            let entries = bootstrap_accounts(user, password, auth)?;
            let auth = std::sync::Arc::new(auth_for(entries).with_db(db.clone()));
            let tls = match (tls_cert, tls_key) {
                (Some(cert), Some(key)) => {
                    Some(std::sync::Arc::new(elyra_server::load_tls(&cert, &key)?))
                }
                (None, None) => None,
                _ => unreachable!("clap requires --tls-cert and --tls-key together"),
            };

            let config = elyra_server::ServerConfig {
                listen,
                auth,
                tls,
                slow_query_ms,
                metrics_listen,
                audit_log,
                replication_listen,
                read_only: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            };
            tokio::select! {
                result = elyra_server::serve(config, engine) => result?,
                signal = shutdown_signal() => shut_down(&db, signal),
            }
        }
        Command::BinlogReplay {
            data,
            binlog,
            until_lsn,
            until_time_ms,
        } => {
            let db = Db::open(&data)?;
            let n = elyra_storage::binlog::replay(&binlog, &db, until_lsn, until_time_ms).await?;
            println!("replayed {n} write-sets into {}", data.display());
        }
        Command::ClusterCtl { node, action, peer } => {
            let add = match action.to_ascii_lowercase().as_str() {
                "add" => true,
                "remove" => false,
                _ => return Err(anyhow::anyhow!("action must be 'add' or 'remove'")),
            };
            let p = elyra_server::cluster::parse_peer(&peer)?;
            elyra_server::cluster::send_membership(&node, add, p.id, p.control_addr).await?;
            println!("membership {action} acknowledged by {node}");
        }
        Command::Cluster {
            id,
            data,
            listen,
            control_listen,
            replication_listen,
            peers,
            user,
            password,
            auth,
        } => {
            // The accounts first: a mistake in one stops the node before it
            // opens anything.
            let accounts = bootstrap_accounts(user, password, auth)?;
            let db = Db::open(&data)?;
            let engine = Engine::new(db.clone());
            // The same migrations `serve` runs at open, before any connection
            // and before Raft is wired in: each node brings its own data up to
            // the current format, as the others do theirs. A cluster node used
            // to skip them, so one upgraded from before 1.12.17 kept indexes
            // over FLOAT/DOUBLE and binary columns that held no rows.
            engine.migrate_collation().await?;
            let read_only = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let peers = peers
                .iter()
                .map(|p| elyra_server::cluster::parse_peer(p))
                .collect::<std::io::Result<Vec<_>>>()?;
            let node = elyra_server::cluster::Node::new(
                elyra_server::cluster::ClusterConfig {
                    id,
                    control_listen,
                    replication_addr: replication_listen.clone(),
                    peers,
                    state_path: Some(data.with_extension("raftstate")),
                    log_path: Some(data.with_extension("raftlog")),
                },
                db.clone(),
            )?;
            // Route all writes through the Raft log (leader proposes; commit +
            // apply before the client is acknowledged).
            db.set_consensus(node.clone());
            tokio::spawn(elyra_server::cluster::follow_leadership(
                node.clone(),
                read_only.clone(),
            ));
            // A cluster node took no accounts at start: until one was made
            // with CREATE USER it accepted any login as Admin, and one
            // listening off loopback refused to start, pointing at options it
            // did not have.
            let auth = std::sync::Arc::new(auth_for(accounts).with_db(db.clone()));
            let config = elyra_server::ServerConfig {
                listen,
                auth,
                tls: None,
                slow_query_ms: 0,
                metrics_listen: None,
                audit_log: None,
                replication_listen: Some(replication_listen),
                read_only,
            };
            tokio::select! {
                result = node.run() => result?,
                result = elyra_server::serve(config, engine) => result?,
                signal = shutdown_signal() => shut_down(&db, signal),
            }
        }
        Command::Replica {
            primary,
            data,
            listen,
            user,
            password,
            auth,
        } => {
            // A replica serves replicated (often production) data over its
            // MySQL port. Refuse the credential-less default: without this,
            // any process that can reach the port is Admin on that data.
            let entries = bootstrap_accounts(user, password, auth)?;
            if entries.is_empty() && !elyra_server::env_flag("ELYRASQL_ALLOW_OPEN_AUTH") {
                anyhow::bail!(
                    "refusing to start an unauthenticated replica listener. \
                     Configure accounts (--user/--password or --auth USER:PASS:ROLE), \
                     or set ELYRASQL_ALLOW_OPEN_AUTH=1 to explicitly accept a \
                     credential-less replica."
                );
            }
            tracing::info!(?data, %primary, "starting ElyraSQL replica");
            let db = open_replica(&data).await?;
            let engine = Engine::new(db.clone());
            // Resumed data is in the format of the version that wrote it:
            // migrate it, as `serve` does, before the primary's stream -- in
            // the current format -- is applied on top of it.
            engine.migrate_collation().await?;

            // Apply the primary's stream in the background. `run_replica`
            // reconnects transparently on stream drops and returns when it
            // cannot go on in-process. Exit with EX_TEMPFAIL (75) so a
            // supervisor treats it as a restartable transient condition rather
            // than a crash: the next start resumes from the applied LSN, or
            // bootstraps again if `run_replica` marked the data for it.
            let rdb = db.clone();
            tokio::spawn(async move {
                match elyra_server::run_replica(primary, rdb).await {
                    Ok(()) => {
                        tracing::info!("replication ended; restarting");
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "replication stopped; restarting");
                    }
                }
                // Flush tracing output before terminating the process.
                std::process::exit(75);
            });

            let auth = std::sync::Arc::new(auth_for(entries).with_db(db.clone()));
            let config = elyra_server::ServerConfig {
                listen,
                auth,
                tls: None,
                slow_query_ms: 0,
                metrics_listen: None,
                audit_log: None,
                replication_listen: None,
                read_only: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            };
            tokio::select! {
                result = elyra_server::serve(config, engine) => result?,
                signal = shutdown_signal() => shut_down(&db, signal),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod startup_account_tests {
    use super::{bootstrap_accounts, parse_auth_spec};

    /// An account configured at startup must have a name: an empty one was
    /// an administrator that a client sending an empty user name logged in
    /// as.
    #[test]
    fn an_empty_startup_account_name_is_refused() {
        assert!(parse_auth_spec(":pw:admin").is_err());
        assert!(parse_auth_spec(":pw").is_err());
        assert!(bootstrap_accounts(Some(String::new()), "pw".into(), vec![]).is_err());
        assert!(parse_auth_spec("u:pw:read").is_ok());
        assert!(bootstrap_accounts(Some("root".into()), "pw".into(), vec![]).is_ok());
    }
}

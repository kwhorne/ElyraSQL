//! ElyraSQL query engine.
//!
//! Frontend is `sqlparser` with the MySQL dialect. Execution is **async and
//! streaming** end to end, layered on the high-concurrency [`Db`] handle:
//! reads scale across connections, writes group-commit, and result sets are
//! never fully materialised. This is what lets ElyraSQL handle large data
//! under high traffic.

#[cfg(test)]
mod account_clause_tests;
#[cfg(test)]
mod account_host_tests;
#[cfg(test)]
mod account_rename_tests;
#[cfg(test)]
mod account_session_tests;
#[cfg(test)]
mod account_statement_tests;
#[cfg(test)]
mod account_syntax_tests;
mod accountstmt;
mod aes;
#[cfg(test)]
mod aes_tests;
mod aggregate;
#[cfg(test)]
mod aggregate_function_tests;
mod aggspill;
mod aiembed;
#[cfg(test)]
mod alter_gap_tests;
mod assign;
#[cfg(test)]
mod assignment_tests;
#[cfg(test)]
mod before_trigger_sql_tests;
#[cfg(test)]
mod bit_value_tests;
mod bits;
mod builtin;
mod callform;
#[cfg(test)]
mod cast_type_tests;
pub mod casttype;
mod catalog;
#[cfg(test)]
mod catalog_leak_tests;
mod cexpr;
mod charset;
mod colcache;
mod collationfn;
pub mod collmig;
#[cfg(test)]
mod column_name_tests;
mod convert;
mod cpred;
#[cfg(test)]
mod cte_write_tests;
mod ctewrite;
#[cfg(test)]
mod date_number_json_path_tests;
#[cfg(test)]
mod ddl_tests;
mod ddlclause;
mod definer;
#[cfg(test)]
mod delete_order_tests;
pub mod diag;
mod dialect;
pub mod embedix;
mod eval;
mod exec;
#[cfg(test)]
mod found_rows_tests;
mod foundrows;
#[cfg(test)]
mod fromless_name_tests;
mod ft;
mod fullgroup;
#[cfg(test)]
mod function_compat_tests;
#[cfg(test)]
mod function_net_date_tests;
#[cfg(test)]
mod function_string_tests;
#[cfg(test)]
mod global_variable_tests;
mod grantees;
#[cfg(test)]
mod group_alias_tests;
#[cfg(test)]
mod group_subquery_tests;
mod hexlit;
#[cfg(test)]
mod hexlit_tests;
mod hybrid;
mod idalloc;
mod index;
#[cfg(test)]
mod index_hint_tests;
mod indexddl;
mod interval;
#[cfg(test)]
mod interval_tests;
mod itemname;
#[cfg(test)]
mod json_table_tests;
mod jsonerror;
mod jsontable;
mod jsonvalue;
mod keyenc;
pub mod kill;
#[cfg(test)]
mod lateral_tests;
#[cfg(test)]
mod limit_operand_tests;
mod loadfile;
#[cfg(test)]
mod loadfile_tests;
pub mod lockmgr;
#[cfg(test)]
mod matview_privilege_tests;
#[cfg(test)]
mod measured;
#[cfg(test)]
mod member_order_tests;
#[cfg(test)]
mod member_value_tests;
#[cfg(test)]
mod multi_table_dml_tests;
#[cfg(test)]
mod mysql_syntax_tests;
mod nestjoin;
#[cfg(test)]
mod null_default_tests;
mod numtype;
#[cfg(test)]
mod only_full_group_by_tests;
#[cfg(test)]
mod operand_tests;
mod operands;
mod opprec;
#[cfg(test)]
mod order_walk_tests;
mod orderwalk;
pub mod params;
mod partalter;
mod partdef;
#[cfg(test)]
mod partition_selection_tests;
mod partroute;
mod partsel;
#[cfg(test)]
mod pasted_mark_tests;
mod plancache;
mod predicate;
#[cfg(test)]
mod prepare_check_tests;
#[cfg(test)]
mod prepared_full_group_by_tests;
mod printedexpr;
#[cfg(test)]
mod privilege_error_tests;
#[cfg(test)]
mod privilege_view_tests;
mod proc;
mod procrun;
#[cfg(test)]
mod random_order_tests;
#[cfg(test)]
mod recorded;
mod regexfn;
#[cfg(test)]
mod regexp_function_tests;
mod renameuser;
mod revokeall;
#[cfg(test)]
mod role_host_tests;
mod roles;
#[cfg(test)]
mod roles_tests;
#[cfg(test)]
mod rollup_order_tests;
mod routine_check;
#[cfg(test)]
mod routine_lock_load_error_tests;
#[cfg(test)]
mod routine_privilege_tests;
#[cfg(test)]
mod routine_sql_mode_tests;
mod routineddl;
mod routinegrant;
mod rowcmp;
mod rowdec;
mod rowkey;
mod runas;
#[cfg(test)]
mod savepoint_tests;
mod schemacache;
#[cfg(test)]
mod select_position_tests;
mod selectref;
mod sessfn;
#[cfg(test)]
mod session_variable_tests;
#[cfg(test)]
mod statement_describe_tests;
#[cfg(test)]
mod statement_gap_tests;
#[cfg(test)]
mod statement_rights_tests;
#[cfg(test)]
mod stored_program_tests;
#[cfg(test)]
mod table_definition_tests;
mod temporal;
#[cfg(test)]
mod temporal_number_tests;
#[cfg(test)]
mod tool_statement_tests;
mod uniontype;
#[cfg(test)]
mod value_list_tests;
#[cfg(test)]
mod variable_type_tests;
#[cfg(test)]
mod window_from_tests;
#[cfg(test)]
mod window_group_tests;
mod windowspec;
#[cfg(test)]
mod write_privilege_tests;
pub use exec::{filter_status_rows, statement_bound};
pub use sessfn::Identity;
mod session;
mod setvar;
mod showstmt;
mod signal;
mod sleep;
mod sort;
pub mod sqllex;
pub mod sqlprepare;
mod stmtform;
#[cfg(test)]
mod stored_function_tests;
mod storedfn;
mod stream;
mod strfn;
mod sysvars;
mod tableopts;
pub mod tls;
mod trigger;
#[cfg(test)]
mod trigger_order_tests;
mod unknownfn;
mod users;
mod uservar;
mod vartype;
mod viewtype;
mod vindex;
mod zonemap;

pub use session::{client_table_names, Isolation, PreparedGroupCheck, Session};
pub use sort::cleanup_stale_tempfiles;

use crate::dialect::MySqlDialect;
use elyra_core::users::{priv_bits, RoutineKind};
use elyra_core::{CatalogError, ColumnType, Error, Privilege, Result, Schema, Value};
use elyra_storage::Db;
use sqlparser::ast::Statement;
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};
use std::borrow::Cow;

pub use stream::RowStream;

/// Whether `sql` is a `SIGNAL`, `RESIGNAL` or `GET DIAGNOSTICS` statement,
/// which cannot be prepared.
pub fn is_signal_statement(sql: &str) -> bool {
    signal::is_statement(sql)
}

#[derive(Clone)]
struct UpdateModifiers {
    base_sql: String,
    order_by: Vec<sqlparser::ast::OrderByExpr>,
    limit: Option<usize>,
}

struct DmlLimit {
    base_sql: String,
    limit: usize,
}

/// Outcome of a single SQL statement.
#[allow(clippy::large_enum_variant)]
pub enum QueryResult {
    /// A (streaming) result set.
    Rows(RowStream),
    /// A statement that changed state; carries affected row count.
    Affected(u64),
    /// An INSERT result, including the statement-local ID for the OK packet,
    /// and the info text MySQL sends with an INSERT of several rows or from a
    /// SELECT ("Records: 3  Duplicates: 0  Warnings: 0"; empty otherwise).
    Insert {
        affected_rows: u64,
        last_insert_id: u64,
        info: String,
    },
    /// A statement that changed state, with the info text MySQL's OK packet
    /// carries besides the count: an UPDATE's "Rows matched: 2  Changed: 1
    /// Warnings: 0", an ALTER TABLE's "Records: 0  Duplicates: 0  Warnings: 0".
    AffectedInfo { affected_rows: u64, info: String },
}

/// An ALTER TABLE's OK, with the info MySQL sends for one: "Records: 0
/// Duplicates: 0  Warnings: 0". MySQL counts the rows a copying ALTER wrote;
/// none of this server's ALTERs report rows, so it is 0 here.
fn with_records_info(r: QueryResult) -> QueryResult {
    match r {
        QueryResult::Affected(n) => QueryResult::AffectedInfo {
            affected_rows: n,
            info: exec::records_info(n, 0),
        },
        other => other,
    }
}

impl QueryResult {
    pub fn empty_ok() -> Self {
        QueryResult::Affected(0)
    }

    /// The rows a statement affected, or `None` for a result set.
    pub fn affected_rows(&self) -> Option<u64> {
        match self {
            QueryResult::Rows(_) => None,
            QueryResult::Affected(n)
            | QueryResult::Insert {
                affected_rows: n, ..
            }
            | QueryResult::AffectedInfo {
                affected_rows: n, ..
            } => Some(*n),
        }
    }

    /// One column, one row — used for `SELECT 1`, `@@version`, etc.
    pub fn scalar(col: &str, ty: ColumnType, value: Value) -> Self {
        let schema = Schema::new(vec![elyra_core::ColumnDef {
            name: col.into(),
            ty,
            nullable: true,
            collation: elyra_core::Collation::Ci,
            qualifier: Vec::new(),
            result_metadata: Default::default(),
        }]);
        QueryResult::Rows(RowStream::literal(schema, vec![vec![value]]))
    }
}

/// The ElyraSQL engine. Cheap to clone (shared, concurrent DB handle).
#[derive(Clone)]
pub struct Engine {
    db: Db,
    vindex: vindex::VectorRegistry,
    locks: std::sync::Arc<lockmgr::LockManager>,
    retry_gates: RetryGates,
    /// Text queries' plans, by shape (see `plancache`).
    plans: std::sync::Arc<plancache::PlanCache>,
    /// Set while this node only serves reads -- a replica, or a cluster node
    /// that is not the leader (see [`Engine::with_node_read_only`]).
    node_read_only: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The global system variables `SET GLOBAL` changes.
    globals: std::sync::Arc<session::GlobalVars>,
    /// Which names are accounts configured at startup (see
    /// [`Engine::set_startup_accounts`]).
    startup_accounts: SharedStartupAccounts,
    /// What carries out a `KILL` (see [`Engine::with_kill`]).
    kill: Option<kill::KillHandler>,
}

/// The tier an account configured at startup was given, by its name.
pub type StartupTier = std::sync::Arc<dyn Fn(&str) -> Option<Privilege> + Send + Sync>;

/// The accounts a server has that are stored nowhere: those configured at
/// startup, and, while it has no accounts at all, whoever logs in.
#[derive(Clone)]
pub struct StartupAccounts {
    /// Whether a name is an account configured at startup (`--user`,
    /// `--auth`). It matches every host, and every login by that name uses
    /// it.
    pub configured: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Whether the server has no accounts at all now: every login is its
    /// administrator, by any name.
    pub open: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    /// Whether `root`, when no stored account matches it, is the server's
    /// own administrator as a definer: on a server started with no account
    /// configured, the one procedures and triggers run as
    /// (`crate::sessfn::DEFINER`) and its first views were created by. Not
    /// on a server with accounts configured, where `root` is a name like
    /// any other.
    pub root_is_admin: bool,
    /// The tier an account configured at startup has: what a routine whose
    /// definer it is may do.
    pub tier: StartupTier,
    /// Every account configured at startup.
    pub list: std::sync::Arc<dyn Fn() -> Vec<StartupAccount> + Send + Sync>,
}

/// An account configured at startup, as the engine tells of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupAccount {
    pub name: String,
    /// Whether it has a password. The engine is never given it.
    pub password: bool,
}

impl StartupAccounts {
    /// The accounts of these that `sess` is told of, each at any host, as
    /// `'u'@'%'` is: those configured. A server without accounts takes a login
    /// by any name, without a password: of all those names, `root`, its own
    /// administrator ([`StartupAccounts::root_is_admin`]), and the one the
    /// session logged in by.
    pub(crate) fn accounts(&self, sess: &Session) -> Vec<StartupAccount> {
        if !(self.open)() {
            return (self.list)();
        }
        let mut names = vec![users::ROOT_DEFINER.to_string()];
        let own = sess.identity().user;
        if sess.logged_in() && !names.contains(&own) {
            names.push(own);
        }
        let open = |name| StartupAccount {
            name,
            password: false,
        };
        names.into_iter().map(open).collect()
    }

    /// A [`StartupAccounts::list`] of `names`, each with a password.
    #[cfg(test)]
    pub(crate) fn listing(
        names: &'static [&'static str],
    ) -> std::sync::Arc<dyn Fn() -> Vec<StartupAccount> + Send + Sync> {
        let account = |name: &&str| StartupAccount {
            name: name.to_string(),
            password: true,
        };
        std::sync::Arc::new(move || names.iter().map(account).collect())
    }

    /// The one of [`StartupAccounts::accounts`] whose id is `id`.
    pub(crate) fn account(&self, sess: &Session, id: &str) -> Option<StartupAccount> {
        let mut accounts = self.accounts(sess).into_iter();
        accounts.find(|account| account.name == id)
    }

    /// The tier of `name`, which is one of these accounts: `configured`'s
    /// own, and the administrator's for any other.
    pub(crate) fn tier_of(&self, name: &str) -> Privilege {
        if (self.open)() || !(self.configured)(name) {
            return Privilege::Admin;
        }
        (self.tier)(name).unwrap_or(Privilege::Read)
    }
}

impl Default for StartupAccounts {
    /// An embedded engine's: `root` (`CURRENT_USER()` is `root@%`).
    fn default() -> Self {
        Self {
            configured: std::sync::Arc::new(|name: &str| name == "root"),
            open: std::sync::Arc::new(|| false),
            root_is_admin: true,
            tier: std::sync::Arc::new(|_| Some(Privilege::Admin)),
            list: std::sync::Arc::new(|| {
                vec![StartupAccount {
                    name: users::ROOT_DEFINER.into(),
                    password: false,
                }]
            }),
        }
    }
}

/// An engine's [`StartupAccounts`], shared with its sessions.
pub(crate) type SharedStartupAccounts = std::sync::Arc<std::sync::RwLock<StartupAccounts>>;

/// One queue per table for autocommit statements re-run after losing a write
/// conflict (see [`Engine::acquire_retry_gates`]).
type RetryGates = std::sync::Arc<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
>;

/// A future of which only the result is known.
pub(crate) type Running<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>;

impl Engine {
    pub fn new(db: Db) -> Self {
        diag::carry_into_reads();
        Self {
            db,
            vindex: vindex::VectorRegistry::new(),
            locks: std::sync::Arc::new(lockmgr::LockManager::new()),
            retry_gates: RetryGates::default(),
            plans: std::sync::Arc::new(plancache::PlanCache::new()),
            node_read_only: None,
            globals: std::sync::Arc::default(),
            startup_accounts: std::sync::Arc::new(std::sync::RwLock::new(
                StartupAccounts::default(),
            )),
            kill: None,
        }
    }

    /// Tell the engine which accounts are stored nowhere -- the server's
    /// `--user` and `--auth` accounts, or any name while it has no accounts
    /// at all. Such an account holds the tier it was configured with and
    /// reads everything: a view whose definer it is runs with no checks. A
    /// view whose definer matches no account and is none of these is
    /// refused (1449), as in MySQL; a session whose account is none of
    /// these and no longer stored holds nothing. Until this is called,
    /// `root` is the one such account: an embedded session's
    /// (`CURRENT_USER()` is `root@%`).
    pub fn set_startup_accounts(&self, accounts: StartupAccounts) {
        *self
            .startup_accounts
            .write()
            .unwrap_or_else(|e| e.into_inner()) = accounts;
    }

    /// The stored accounts whose name has `::` in it or ends in `:` --
    /// created by an earlier version, and no longer: their grants' keys can
    /// be read as another account's (`'k::b'`'s grant on `secret` as
    /// `'k'`'s on `b::secret`).
    pub async fn ambiguous_account_names(&self) -> elyra_core::Result<Vec<String>> {
        Ok(self
            .stored_account_names()
            .await?
            .into_iter()
            .filter(|name| name.contains("::") || name.ends_with(':'))
            .collect())
    }

    /// The name of every stored account (users and roles), once per
    /// account: a name stored at two hosts is listed twice.
    pub async fn stored_account_names(&self) -> elyra_core::Result<Vec<String>> {
        let sess = self.own_session();
        let prefix = elyra_core::users::USER_PREFIX.to_vec();
        let mut names = Vec::new();
        let mut after = None;
        loop {
            let batch = sess.scan_batch(prefix.clone(), after, 512).await?;
            for (key, _) in &batch {
                let id = String::from_utf8_lossy(&key[prefix.len()..]).to_string();
                names.push(elyra_core::users::id_name(&id).to_string());
            }
            if batch.len() < 512 {
                break;
            }
            after = batch.last().map(|(k, _)| k.clone());
        }
        Ok(names)
    }

    fn startup_accounts(&self) -> StartupAccounts {
        self.startup_accounts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether `name` is an account stored nowhere: configured at startup,
    /// or anyone while the server has no accounts.
    fn is_startup_account(&self, name: &str) -> bool {
        let accounts = self.startup_accounts();
        (accounts.configured)(name) || (accounts.open)()
    }

    /// Whether `user`, as `sess` runs statements, is an account the server
    /// vouches for without a stored record: one stored nowhere
    /// ([`Engine::is_startup_account`]), the one the session logged in as
    /// while the server had no accounts ([`Identity::configured`]), or any
    /// account an embedded session -- one no server logged in -- is told
    /// to run as. It keeps the tier the connection was given.
    fn configured_account(&self, user: &str, sess: &Session) -> bool {
        if self.is_startup_account(user) || !sess.logged_in() {
            return true;
        }
        let identity = sess.identity();
        identity.configured && identity.user == user
    }

    /// Whether `user` reads every table by being a configured account that
    /// is stored nowhere ([`Engine::configured_account`]), as such an
    /// account always has. A stored one has its grants.
    async fn reads_every_table(&self, user: &str, sess: &Session) -> Result<bool> {
        Ok(self.configured_account(user, sess) && !users::is_stored_account(sess, user).await?)
    }

    /// The tier a connection's `privilege` is worth for its next statement:
    /// as given, unless the connection's account is a stored one that is
    /// stored no more -- dropped while the session was open, or dropped and
    /// created again, which is another account ([`Identity::instance`]).
    /// Such a session holds nothing past `Read`, and no grant (they went with
    /// the account, and the new one's are not its), so it reads no table
    /// either: an account without privileges. MySQL keeps a dropped
    /// account's global privileges in its open sessions until they end, and
    /// gives a session the privileges of an account created again under its
    /// name; ElyraSQL does neither. The tier the connection was given at
    /// login -- its global grants then -- used to stay, and with no record
    /// the account read every table.
    ///
    /// One lookup in the schema cache per statement (the account's
    /// instance), as the account's record was looked up before.
    async fn login_privilege(
        &self,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Privilege> {
        if user.is_empty() || self.configured_account(user, sess) {
            return Ok(privilege);
        }
        let current = match sess.login_instance(user) {
            // A login bound to the instance it logged in to.
            Some(instance) => {
                !sess.account_gone(user)
                    && users::stored_instance(sess, user).await? == Some(instance)
            }
            None => users::is_stored_account(sess, user).await?,
        };
        if current {
            return Ok(privilege);
        }
        if sess.login_instance(user).is_some() {
            // Every privilege read by its id answers as for no account now.
            sess.set_account_gone();
        }
        Ok(Privilege::Read)
    }

    /// Tell the engine when its node serves reads only: the flag a server
    /// holds for a replica, or for a cluster node while it is not the leader.
    /// The server already caps every connection at `Read` there; with the
    /// flag, the engine also never raises a connection past that by its
    /// account's grants or roles, and does not refresh a stale materialized
    /// view (a write) but reads it as last refreshed.
    pub fn with_node_read_only(
        mut self,
        flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.node_read_only = Some(flag);
        self
    }

    fn node_read_only(&self) -> bool {
        self.node_read_only
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// The privilege tier `user` holds now: `privilege` -- the connection's
    /// own, its account's or the tier it was configured with at startup --
    /// raised by every role granted to the account. Roles are read fresh, so
    /// one granted or revoked applies to the next statement. (The roles that
    /// count are those active on `sess`: every granted one, as with MySQL's
    /// `activate_all_roles_on_login`, until `SET ROLE` narrows them.)
    ///
    /// This is who the account is. The server asks it for what only an
    /// administrator may do outside any statement -- the reserved connection
    /// slot, `COM_DEBUG`, every session in the process list -- and so does not
    /// cap it on a read-only node: an operator must still get in to a replica.
    pub async fn account_privilege(
        &self,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Privilege> {
        let privilege = self.login_privilege(privilege, user, sess).await?;
        let cap = sess.privilege_cap();
        if privilege >= Privilege::Admin || user.is_empty() {
            return Ok(privilege.min(cap));
        }
        Ok(privilege
            .max(users::effective_global(sess, user).await?)
            .min(cap))
    }

    /// Read what `CURRENT_ROLE()` answers for `user` on `sess` before a
    /// statement, so every place that evaluates it -- the statement, a view,
    /// a column DEFAULT -- finds it in the session (`Session::current_role`).
    /// Read again only when the schema generation has moved (a grant, a
    /// revoke, a role dropped, anywhere) or SET ROLE changed it: otherwise
    /// it costs a lock and a load. A statement the engine runs for itself
    /// (no account) or inside a procedure or trigger keeps the caller's.
    async fn resolve_current_role(&self, user: &str, sess: &Session) -> Result<()> {
        if user.is_empty() {
            sess.forget_role_memo();
            return Ok(());
        }
        if !sess.has_roles() {
            return Ok(());
        }
        // Loaded before the read, so a change committed during it leaves the
        // memo stale rather than missed.
        let generation = elyra_storage::schema_generation();
        if sess.role_memo_holds(user, generation) {
            return Ok(());
        }
        let roles = roles::current_role(sess, user).await?;
        sess.set_role_memo(user, generation, roles);
        Ok(())
    }

    /// What a statement is checked against: [`Engine::account_privilege`],
    /// except on a read-only node, where it stays what the server gave the
    /// connection (`Read`). Raised there, an account granted writes -- its
    /// own or through a role -- wrote to a replica what its primary never had.
    async fn statement_privilege(
        &self,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Privilege> {
        if self.node_read_only() {
            return Ok(privilege);
        }
        self.account_privilege(privilege, user, sess).await
    }

    /// Queue behind the other statements re-running on the tables `stmt` writes.
    ///
    /// The first attempt at a statement never waits here. One that lost a
    /// conflict re-runs holding its tables' gates, so retriers on a hot row go
    /// one at a time instead of all re-reading at once and all but one losing
    /// again -- with 32 sessions on one row, pure retrying left some losing
    /// every attempt. Gates are taken in name order, so two statements never
    /// wait for each other's.
    async fn acquire_retry_gates(
        &self,
        stmt: &Statement,
        cancel: &elyra_core::cancel::QueryCancel,
    ) -> Result<Vec<tokio::sync::OwnedMutexGuard<()>>> {
        let mut tables: Vec<String> = stmt_targets(stmt)
            .into_iter()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        if tables.is_empty() {
            // A multi-table statement: no single table to queue on.
            tables.push(String::new());
        }
        tables.sort();
        tables.dedup();
        let gates: Vec<_> = {
            let mut map = self.retry_gates.lock().unwrap();
            tables
                .into_iter()
                .map(|t| map.entry(t).or_default().clone())
                .collect()
        };
        let mut held = Vec::with_capacity(gates.len());
        for gate in gates {
            held.push(lockmgr::unless_stopped(cancel, gate.lock_owned()).await?);
        }
        Ok(held)
    }

    /// Parse and execute one or more `;`-separated statements, enforcing that
    /// each statement is permitted at the caller's `privilege` level.
    /// Create a per-connection session over the shared database.
    /// Bring the database up to the current collation version, re-keying text
    /// primary keys and rebuilding text index entries if the folding changed.
    ///
    /// Must run before the server accepts connections: no query may observe a
    /// half-migrated keyspace.
    pub async fn migrate_collation(&self) -> elyra_core::Result<()> {
        crate::collmig::migrate(&self.own_session()).await?;
        crate::collmig::migrate_index_keys(&self.own_session()).await?;
        crate::exec::resume_generation_cleanup(&self.db).await
    }

    /// A session for a client: its variables start from the global ones.
    pub fn session(&self) -> Session {
        self.own_session().with_globals(self.globals.clone())
    }

    /// A session for the server's own work, which what `SET GLOBAL` says --
    /// `autocommit = 0`, a mode -- is not for.
    fn own_session(&self) -> Session {
        Session::new(self.db.clone(), self.locks.clone())
            .with_startup_accounts(self.startup_accounts.clone())
            .with_engine(self.clone())
    }

    /// Drop every temporary table left in the database by a run that ended
    /// without dropping them (a crash, a kill). Call it at start, before any
    /// session: a temporary table belongs to a session, and none survives
    /// its run. Returns how many were dropped.
    pub async fn drop_orphan_temp_tables(&self) -> elyra_core::Result<usize> {
        exec::drop_orphan_temp_tables(&self.own_session()).await
    }

    /// Drop `sess`'s temporary tables now, as its end does. For a caller
    /// that ends a session outside a runtime (an embedded connection), where
    /// the session's own drop cannot run them.
    pub async fn drop_temp_tables(&self, sess: &Session) -> elyra_core::Result<()> {
        sess.rollback();
        for stored in sess.take_temp_tables() {
            exec::drop_temp_table_storage(sess, &stored).await?;
        }
        Ok(())
    }

    /// Bring every declared embedding index up to date once, and wait for it.
    ///
    /// `Ok(None)` when no embeddings provider is configured. This is the
    /// synchronous counterpart to [`Engine::spawn_embedding_sweeper`], for a
    /// caller that wants the work done before it continues -- an embedded
    /// application, a test, an operator filling in a backlog by hand.
    pub async fn sweep_embeddings(&self) -> elyra_core::Result<Option<embedix::SweepReport>> {
        let embedder = embedix::live_embedder();
        embedix::sweep_all(&self.own_session(), &embedder).await
    }

    /// Keep every declared embedding index in step, sweeping on `interval`.
    ///
    /// The sweep derives what needs work from the data itself, so it catches
    /// every path that writes rows -- ordinary DML, bulk loads, restores, binlog
    /// replay, replication apply -- rather than only the ones a write hook would
    /// see. It is a no-op while no embeddings provider is configured.
    ///
    /// The returned handle owns the task: dropping it does not stop the loop,
    /// so a caller that needs shutdown should `abort()` it.
    pub fn spawn_embedding_sweeper(
        &self,
        interval: std::time::Duration,
    ) -> tokio::task::JoinHandle<()> {
        let engine = self.clone();
        tokio::spawn(async move {
            let embedder = embedix::live_embedder();
            loop {
                tokio::time::sleep(interval).await;
                let session = engine.own_session();
                match embedix::sweep_all(&session, &embedder).await {
                    Ok(None) => {}
                    Ok(Some(report)) => {
                        if report.embedded > 0 || report.failed > 0 {
                            tracing::info!(
                                embedded = report.embedded,
                                failed = report.failed,
                                conflicted = report.conflicted,
                                deferred = report.deferred,
                                "embedding sweep"
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "embedding sweep failed");
                    }
                }
            }
        })
    }

    /// The underlying database handle (used for replication).
    pub fn db(&self) -> Db {
        self.db.clone()
    }

    /// The *specific* privilege (INSERT/UPDATE/DELETE) `stmt` needs on each
    /// table it writes, within the write tier.
    async fn authorize_writes(
        &self,
        privilege: Privilege,
        user: &str,
        stmt: &Statement,
        sess: &Session,
    ) -> Result<()> {
        let need_bits = required_privset(stmt);
        // Only a stored account (CREATE USER) has grants to check. An account
        // configured at startup (`--auth user:pass:write`, `--user`) has no
        // record; its configured tier, already enforced above, is all it
        // has. Checking it against grants found none and fell back to read,
        // so a `write` account could not INSERT, UPDATE or DELETE at all.
        if need_bits != 0
            && privilege < Privilege::Admin
            && !user.is_empty()
            && users::is_stored_account(sess, user).await?
        {
            let targets = privilege_targets(sess, stmt).await?;
            if targets.is_empty() {
                let have = users::effective_global_privset(sess, user).await?;
                if have & need_bits != need_bits {
                    let missing = elyra_core::users::privset_to_names(need_bits & !have);
                    return Err(Error::Query(format!(
                        "access denied: {missing} command denied to user '{}'",
                        elyra_core::users::id_name(user)
                    )));
                }
            }
            for t in targets {
                let have = users::effective_table_privset(sess, user, &t).await?;
                if have & need_bits != need_bits {
                    let missing = elyra_core::users::privset_to_names(need_bits & !have);
                    return Err(users::table_denied(sess, user, &missing, &t));
                }
            }
        }
        Ok(())
    }

    /// What a statement that changes the definition of a table takes: the
    /// privileges `needs` has on each table, granted on it or on all, as in
    /// MySQL (1142 naming those missing). It used to take the administrator's
    /// tier, so `GRANT ALTER ON t` gave nothing.
    async fn authorize_definition(
        &self,
        privilege: Privilege,
        user: &str,
        sess: &Session,
        needs: &[(sqlparser::ast::ObjectName, u32)],
    ) -> Result<()> {
        let granted = self.statement_privilege(privilege, user, sess).await?;
        if granted >= Privilege::Admin {
            return Ok(());
        }
        // No account to ask, or a node or a session that is held below it
        // whatever the account has.
        let capped = self.node_read_only() || sess.privilege_cap() < Privilege::Admin;
        if user.is_empty() || self.node_read_only() {
            return require_privilege(granted, PrivilegedAction::AlterTable);
        }
        let stored = users::is_stored_account(sess, user).await?;
        for (table, need) in needs {
            let Some(table) = object_name_last(table) else {
                return require_privilege(granted, PrivilegedAction::AlterTable);
            };
            let have = match stored && !capped {
                true => users::definition_privset(sess, user, &table).await?,
                false => 0,
            };
            if have & need != *need {
                let missing = elyra_core::users::privset_to_names(need & !have);
                return Err(users::table_denied(sess, user, &missing, &table));
            }
        }
        Ok(())
    }

    /// What renaming the table `old` to `new` takes, as in MySQL: ALTER and
    /// DROP on the one, CREATE and INSERT on the other.
    async fn authorize_rename(
        &self,
        privilege: Privilege,
        user: &str,
        old: &str,
        new: &str,
        sess: &Session,
    ) -> Result<()> {
        use elyra_core::users::priv_bits::*;
        let stored = !user.is_empty() && users::is_stored_account(sess, user).await?;
        if self.node_read_only() || privilege >= Privilege::Admin || !stored {
            return require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::Rename,
            );
        }
        for (table, need) in [(old, DROP | ALTER), (new, INSERT | CREATE)] {
            let have = users::effective_table_privset(sess, user, table).await?;
            if have & need != need {
                let missing = elyra_core::users::privset_to_names(need & !have);
                return Err(users::table_denied(sess, user, &missing, table));
            }
        }
        Ok(())
    }

    /// `CHECK` and `CHECKSUM TABLE` take SELECT on every table they name;
    /// `OPTIMIZE`, `REPAIR` and `ANALYZE TABLE`, INSERT too.
    async fn authorize_maintenance(
        &self,
        privilege: Privilege,
        user: &str,
        what: exec::maintain::Maintenance,
        tables: &[sqlparser::ast::ObjectName],
        sess: &Session,
    ) -> Result<()> {
        use elyra_core::users::priv_bits::*;
        let (tier, need) = match what.writes() {
            true => (Privilege::Write, SELECT | INSERT),
            false => (Privilege::Read, SELECT),
        };
        if what.writes() && sess.read_only_now() {
            return Err(Error::ReadOnlyTransaction);
        }
        let stored = !user.is_empty() && users::is_stored_account(sess, user).await?;
        if self.node_read_only() && what.writes() || !stored {
            return require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::Statement(tier),
            );
        }
        if privilege >= Privilege::Admin {
            return Ok(());
        }
        for name in tables {
            // A table of another database is reported as a row.
            let Ok(table) = exec::object_ident(sess, name) else {
                continue;
            };
            if sess.temp_table(&table).is_some() {
                continue;
            }
            let have = users::effective_table_privset(sess, user, &table).await?;
            // CHECK TABLE takes any right on the table, though MySQL's error
            // names SELECT.
            let any = what == exec::maintain::Maintenance::Check && have & !GRANT_OPTION != 0;
            if have & need != need && !any {
                let missing = elyra_core::users::privset_to_names(need & !have);
                return Err(users::table_denied(sess, user, &missing, &table));
            }
        }
        Ok(())
    }

    /// Authorize every table `stmt` reads rows from, for `user`.
    ///
    /// As in MySQL, a table is readable with the SELECT privilege globally or
    /// on that table, or -- for the granted columns -- with column grants on
    /// it. Column grants restrict unless the user also has SELECT on that
    /// table itself: with only the global SELECT they still limit what can be
    /// read, which is how accounts created before new accounts started with
    /// no privileges use them. A column-restricted table is readable only
    /// through the one shape whose columns can be verified -- a plain `SELECT`
    /// from that single table -- and only the granted columns. Every table a statement reads is checked: set
    /// operations, subqueries, and the source of an `INSERT ... SELECT` or the
    /// tables of an `UPDATE`/`DELETE`, not only a top-level `SELECT`. The
    /// column check used to stop at a statement that was not a single
    /// `SELECT`, so `SELECT secret FROM t UNION SELECT 'x'` and
    /// `INSERT INTO mine SELECT secret FROM t` read ungranted columns.
    async fn authorize_reads(&self, user: &str, stmt: &Statement, sess: &Session) -> Result<()> {
        self.authorize_reads_at(user, stmt, sess, 0).await
    }

    /// [`Engine::authorize_reads`], `depth` views down.
    async fn authorize_reads_at(
        &self,
        user: &str,
        stmt: &Statement,
        sess: &Session,
        depth: usize,
    ) -> Result<()> {
        use sqlparser::ast::{SelectItem, SetExpr};

        // The `mysql` grant tables take global SELECT: ElyraSQL has no grants
        // on the `mysql` schema, which MySQL would also accept.
        if let Some(table) = grant_tables_read(stmt).first() {
            let global_select = self.reads_every_table(user, sess).await?
                || users::effective_global_privset(sess, user).await?
                    & elyra_core::users::priv_bits::SELECT
                    != 0;
            if !global_select {
                return Err(users::table_denied(sess, user, "SELECT", table));
            }
        }
        let tables = read_relations(stmt);
        if tables.is_empty() {
            return Ok(());
        }
        let restricted_possible = catalog::colgrants_exist(sess).await;
        // An account stored nowhere reads every table; it has no grants.
        let global_select = self.reads_every_table(user, sess).await?
            || users::effective_global_privset(sess, user).await?
                & elyra_core::users::priv_bits::SELECT
                != 0;
        for t in &tables {
            let table_select = users::table_grant_privset(sess, user, t).await?
                & elyra_core::users::priv_bits::SELECT
                != 0;
            let granted = if restricted_possible && !table_select {
                users::column_grants(sess, user, t).await?
            } else {
                None
            };
            let Some(granted) = granted else {
                if global_select || table_select {
                    continue;
                }
                // A name that is no table or view -- a CTE, or a typo the query
                // will report -- has no privileges to check.
                let is_relation = crate::schemacache::get(sess, catalog::catalog_key(t))
                    .await?
                    .is_some()
                    || catalog::load_view(sess, t).await?.is_some();
                if !is_relation {
                    continue;
                }
                return Err(users::table_denied(sess, user, "SELECT", t));
            };
            // Column-restricted: only a plain single-table SELECT can be verified.
            let simple = match stmt {
                Statement::Query(q) => match q.body.as_ref() {
                    SetExpr::Select(select) => {
                        select.from.len() == 1
                            && select.from[0].joins.is_empty()
                            && single_base_table(&select.from[0]).is_some()
                            && tables.len() == 1
                    }
                    _ => false,
                },
                _ => false,
            };
            let (Statement::Query(q), true) = (stmt, simple) else {
                return Err(Error::Query(format!(
                    "access denied: column-restricted table '{t}' cannot be used in this query"
                )));
            };
            let SetExpr::Select(select) = q.body.as_ref() else {
                unreachable!("checked above");
            };
            // Collect referenced columns; a wildcard means all table columns.
            let mut refs: Vec<String> = Vec::new();
            let mut ok = true;
            let mut all = false;
            for item in &select.projection {
                match item {
                    SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => all = true,
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                        ok &= collect_col_refs(e, &mut refs);
                    }
                }
            }
            if let Some(w) = &select.selection {
                ok &= collect_col_refs(w, &mut refs);
            }
            match &select.group_by {
                sqlparser::ast::GroupByExpr::All(_) => all = true,
                sqlparser::ast::GroupByExpr::Expressions(expressions, _) => {
                    for expression in expressions {
                        ok &= collect_col_refs(expression, &mut refs);
                    }
                }
            }
            if let Some(having) = &select.having {
                ok &= collect_col_refs(having, &mut refs);
            }
            for sqlparser::ast::NamedWindowDefinition(_, window) in &select.named_window {
                if let sqlparser::ast::NamedWindowExpr::WindowSpec(spec) = window {
                    ok &= collect_window_refs(spec, &mut refs);
                }
            }
            if let Some(ob) = &q.order_by {
                for o in &ob.exprs {
                    ok &= collect_col_refs(&o.expr, &mut refs);
                }
            }
            if all {
                // SELECT * requires every column of the table to be granted.
                let def = catalog::load(sess, t).await?;
                for c in &def.schema.columns {
                    refs.push(c.name.clone());
                }
            }
            if !ok {
                return Err(Error::Query(format!(
                    "access denied: query on column-restricted table '{t}' uses an \
                     expression that cannot be verified"
                )));
            }
            for r in &refs {
                if !granted
                    .iter()
                    .any(|column| predicate::identifier_eq(column, r))
                {
                    // `SELECT *` is refused for the table, a column named for
                    // the column, as in MySQL (1142, 1143).
                    if all {
                        return Err(users::table_denied(sess, user, "SELECT", t));
                    }
                    return Err(Error::ColumnAccessDenied(Box::new([
                        "SELECT".into(),
                        elyra_core::users::id_name(user).into(),
                        users::client_host(sess, user),
                        r.clone(),
                        t.clone(),
                    ])));
                }
            }
        }
        // What a view reads, it reads with its definer's privileges -- or,
        // `SQL SECURITY INVOKER`, with the querying user's -- as in MySQL. Both
        // are checked here, a view inside a view included. A definer that is
        // an account configured at startup reads everything; every view
        // created before definers were recorded is one (`root@%`). A definer
        // that matches no account is refused (1449). A refusal names the
        // view, not the table behind it.
        for t in &tables {
            if catalog::load_view(sess, t).await?.is_some() {
                Box::pin(self.authorize_view_body(user, t, sess, depth)).await?;
            }
        }
        Ok(())
    }

    /// Trigger DDL changes how its table is written, so it takes the table
    /// exclusively: it waits for another session's lock on it, and under this
    /// session's own LOCK TABLES needs the table locked WRITE.
    async fn lock_trigger_table(
        &self,
        sess: &Session,
        table: &str,
    ) -> Result<Option<lockmgr::LockGuard>> {
        if !self.locks.explicit_active() {
            return Ok(None);
        }
        if sess.holds_global_read_lock() {
            return Err(Error::ConflictingReadLock);
        }
        match sess.held_lock(table) {
            Some(lockmgr::LockMode::Exclusive) => Ok(None),
            Some(lockmgr::LockMode::Shared) => Err(Error::TableLockedForRead(table.to_string())),
            None if sess.holds_table_locks() => Err(Error::TableNotLocked(table.to_string())),
            None => Ok(Some(
                lockmgr::transient(
                    &self.locks,
                    table,
                    lockmgr::LockMode::Exclusive,
                    &sess.cancel_token(),
                )
                .await?,
            )),
        }
    }

    /// A view whose definer matches no account, as MySQL 8.4.3 answers it
    /// (measured): 1449 naming the definer to an administrator, and to
    /// anyone else 1045 naming their own account, which does not tell them
    /// the definer.
    async fn missing_definer(&self, sess: &Session, definer: &str) -> Result<Error> {
        let (name, host) = definer.rsplit_once('@').unwrap_or((definer, "%"));
        let caller = sess.identity().user;
        let caller_name = elyra_core::users::id_name(&caller).to_string();
        if self.is_startup_account(&caller)
            || users::effective_global(sess, &caller).await? >= Privilege::Admin
        {
            return Ok(Error::NoSuchDefiner(name.to_string(), host.to_lowercase()));
        }
        Ok(Error::AccessDeniedGlobalGrant(
            caller_name,
            users::stored_host(sess, &caller).await?,
        ))
    }

    async fn authorize_view_body(
        &self,
        user: &str,
        view: &str,
        sess: &Session,
        depth: usize,
    ) -> Result<()> {
        const MAX_DEPTH: usize = 32;
        if depth >= MAX_DEPTH {
            return Err(Error::Query(format!(
                "view {view} nests more than {MAX_DEPTH} views deep"
            )));
        }
        let Some(sql) = catalog::load_view(sess, view).await? else {
            return Ok(());
        };
        let body = Statement::Query(Box::new(exec::parse_query(&sql)?));
        let refused = || Error::ViewRights(format!("{}.{view}", sess.database()));
        // A view from before definers were recorded reads as it always has,
        // and whoever reads it calls its functions.
        let Some(security) = exec::recorded_view_security(sess, view).await? else {
            if self.authorize_calls(user, &body, sess).await.is_err() {
                return Err(refused());
            }
            for inner in read_relations(&body) {
                if catalog::load_view(sess, &inner).await?.is_some()
                    && exec::recorded_view_security(sess, &inner).await?.is_none()
                {
                    Box::pin(self.authorize_view_body(user, &inner, sess, depth + 1)).await?;
                }
            }
            return Ok(());
        };
        let reader = if security.invoker {
            user.to_string()
        } else {
            let accounts = self.startup_accounts();
            match users::definer_account(sess, &security.definer, &accounts).await? {
                users::Definer::Account(id) => id,
                users::Definer::Startup => return Ok(()),
                users::Definer::Missing => {
                    return Err(Box::pin(self.missing_definer(sess, &security.definer)).await?)
                }
            }
        };
        let allowed = match Box::pin(self.authorize_reads_at(&reader, &body, sess, depth + 1)).await
        {
            Ok(()) => self.authorize_calls(&reader, &body, sess).await,
            refused => refused,
        };
        match allowed {
            Ok(()) => Ok(()),
            Err(e @ Error::ViewRights(_)) => Err(e),
            Err(_) => Err(refused()),
        }
    }

    /// Whether `user` may execute every stored function `stmt` itself calls
    /// (a view's are checked with the view): 1370 for one it may not. The
    /// functions the called ones call are their own to check.
    async fn authorize_calls(&self, user: &str, stmt: &Statement, sess: &Session) -> Result<()> {
        for name in storedfn::recorded_calls(stmt) {
            if !self
                .may_execute(user, sess, RoutineKind::Function, &name)
                .await?
            {
                return Err(routinegrant::denied(sess, user, "execute", &name).await);
            }
        }
        Ok(())
    }

    /// `error`, unless it tells an account that a function is not there which
    /// it could not call if it were: MySQL answers 1370 for both.
    async fn hide_function(&self, error: Error, user: &str, sess: &Session) -> Error {
        let Error::RoutineMissing("FUNCTION", name) = &error else {
            return error;
        };
        // One without its database is SHOW CREATE FUNCTION's.
        let Some((_, name)) = name.split_once('.') else {
            return error;
        };
        match self
            .may_execute(user, sess, RoutineKind::Function, name)
            .await
        {
            Ok(true) => error,
            Ok(false) => routinegrant::denied(sess, user, "execute", name).await,
            Err(other) => other,
        }
    }

    /// Handle CREATE / REFRESH / DROP MATERIALIZED VIEW by driving ordinary
    /// CTAS / DROP / catalog writes.
    ///
    /// `granted` is what the caller holds for this statement (at least WRITE).
    /// CREATE and REFRESH need no more: the DROP TABLE and CREATE TABLE ... AS
    /// they run inside are the server's upkeep of the view and run with its
    /// own authority, as the refresh of a stale view on read does. What the
    /// view's query reads is checked against the caller first, so a view
    /// never shows anyone what they could not read themselves. DROP is the
    /// DROP TABLE it amounts to, checked as the caller's.
    async fn materialized_view(
        &self,
        sql: &str,
        privilege: Privilege,
        granted: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        let lower = sql.to_ascii_lowercase();
        // Position just after "... materialized view".
        let head_end = lower.find("materialized view").unwrap() + "materialized view".len();
        let rest = sql[head_end..].trim_start();
        let verb = lower.trim_start();

        if verb.starts_with("create") {
            let as_pos = rest.to_ascii_lowercase().find(" as ").ok_or_else(|| {
                Error::Parse("CREATE MATERIALIZED VIEW requires AS <query>".into())
            })?;
            let raw_name = rest[..as_pos].trim();
            let query = rest[as_pos + 4..].trim().trim_end_matches(';').to_string();
            if raw_name.is_empty() || query.is_empty() {
                return Err(Error::Parse(
                    "CREATE MATERIALIZED VIEW: name and query required".into(),
                ));
            }
            let name = mysql_table_name_fragment(raw_name)?;
            let name = exec::stored_table_ident(sess, &name)?;
            // Checked before it is stored: every refresh runs it again, with
            // the server's authority.
            let view = self.matview_definition(&name, &query, sess)?;
            let query = view.query;
            if granted < Privilege::Admin {
                self.authorize_matview_create(&name, user, sess).await?;
                if !user.is_empty() {
                    self.authorize_reads(user, &view.select, sess).await?;
                    self.authorize_calls(user, &view.select, sess).await?;
                }
            }
            {
                let _upkeep = runas::upkeep(sess);
                Box::pin(self.execute_as(&view.ctas, Privilege::Admin, "", sess)).await?;
            }
            let dep = exec::matview_deps_put(sess, &name, &query).await?;
            // Every refresh runs the query under the mode it was created in.
            let sql_mode = session::canonical_sql_mode(&sess.sql_mode());
            sess.commit_write(
                vec![
                    (catalog::matview_key(&name), query.into_bytes()),
                    (catalog::matview_mode_key(&name), sql_mode.into_bytes()),
                    dep,
                ],
                vec![],
            )
            .await?;
            return Ok(vec![QueryResult::empty_ok()]);
        }

        if verb.starts_with("refresh") {
            let raw_name = rest.trim().trim_end_matches(';');
            let name = mysql_table_name_fragment(raw_name)?;
            let name = exec::stored_table_ident(sess, &name)?;
            if granted < Privilege::Admin {
                let Some(query) = sess.get(catalog::matview_key(&name)).await? else {
                    return Err(Error::Catalog(
                        CatalogError::Missing,
                        format!("no such materialized view: {name}"),
                    ));
                };
                let view =
                    self.matview_definition(&name, &String::from_utf8_lossy(&query), sess)?;
                if !user.is_empty() {
                    self.authorize_reads(user, &view.select, sess).await?;
                    self.authorize_calls(user, &view.select, sess).await?;
                }
            }
            let _upkeep = runas::upkeep(sess);
            self.refresh_matview_atomic(&name, Privilege::Admin, "", sess)
                .await?;
            return Ok(vec![QueryResult::empty_ok()]);
        }

        // DROP [IF EXISTS] <name>
        let mut name = rest.trim().trim_end_matches(';');
        if let Some(stripped) = name.to_ascii_lowercase().strip_prefix("if exists") {
            let cut = name.len() - stripped.len();
            name = name[cut..].trim();
        }
        let name = mysql_table_name_fragment(name)?;
        let name = exec::stored_table_ident(sess, &name)?;
        if sess.get(catalog::matview_key(&name)).await?.is_none() {
            return Err(Error::Catalog(
                CatalogError::Missing,
                format!("no such materialized view: {name}"),
            ));
        }
        let drop = format!("DROP TABLE {}", quote_ident(&name));
        Box::pin(self.execute_as(&drop, privilege, user, sess)).await?;
        sess.commit_write(
            vec![],
            vec![
                catalog::matview_key(&name),
                catalog::matview_mode_key(&name),
                catalog::matdep_key(&name),
            ],
        )
        .await?;
        Ok(vec![QueryResult::empty_ok()])
    }

    /// What a materialized view `name` runs, from its stored `query`: the
    /// `CREATE TABLE ... AS` and the query alone, parsed, for the caller's
    /// read check (`authorize_reads`).
    ///
    /// That text runs with the server's authority, on create and on every
    /// refresh, so it is refused unless it is exactly one query, and the
    /// `CREATE TABLE` exactly one statement naming the view. The check is on
    /// the text as it will run: version comments, which run as code, are
    /// expanded first, and the name is quoted (a backtick doubled). Built
    /// from a name with a backtick, or a query that was more than one
    /// statement, it ran each of them -- a `DROP TABLE` of anyone's table
    /// included -- as ADMIN. A view stored by an earlier version is checked
    /// the same way when it is refreshed.
    fn matview_definition(&self, name: &str, query: &str, sess: &Session) -> Result<MatviewSql> {
        let expanded = sqllex::expand_version_comments(query, sqllex::mysql_version_id());
        let query = expanded.as_deref().unwrap_or(query).trim();
        let not_one_query = || {
            Error::Parse(format!(
                "the query of materialized view {name} must be one SELECT statement"
            ))
        };
        let parsed = self.parse_frontend(query, sess)?;
        let select = match <[Statement; 1]>::try_from(parsed.statements) {
            Ok([select @ Statement::Query(_)]) => select,
            _ => return Err(not_one_query()),
        };
        let ctas = format!("CREATE TABLE {} AS {query}", quote_ident(name));
        let names_the_view = match self.parse_frontend(&ctas, sess)?.statements.as_slice() {
            [Statement::CreateTable(ct)] => {
                ct.query.is_some() && matches!(ct.name.0.as_slice(), [ident] if ident.value == name)
            }
            _ => false,
        };
        if !names_the_view {
            return Err(not_one_query());
        }
        Ok(MatviewSql {
            ctas,
            query: query.to_string(),
            select,
        })
    }

    /// Whether `user` -- holding WRITE, short of ADMIN -- may create the
    /// materialized view `name`: an account created with CREATE USER needs the
    /// CREATE privilege, on every table or on that one, as for `CREATE TABLE
    /// ... AS SELECT` in MySQL. An account configured at startup with `write`
    /// has it.
    async fn authorize_matview_create(&self, name: &str, user: &str, sess: &Session) -> Result<()> {
        if user.is_empty() || !users::is_stored_account(sess, user).await? {
            return Ok(());
        }
        let have = users::effective_table_privset(sess, user, name).await?;
        if have & elyra_core::users::priv_bits::CREATE == 0 {
            return Err(users::table_denied(sess, user, "CREATE", name));
        }
        Ok(())
    }

    /// Recompute a materialized view (DROP + CTAS) and refresh its dependency
    /// write-counters. Used by explicit REFRESH and by auto-refresh.
    async fn refresh_matview(
        &self,
        name: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<()> {
        // The DROP and CREATE below are one refresh, inside the caller's
        // transaction: they must not commit it the way a user's DDL does.
        let _internal = sess.internal_statements();
        let query = match sess.get(catalog::matview_key(name)).await? {
            Some(b) => String::from_utf8_lossy(&b).into_owned(),
            None => {
                return Err(Error::Catalog(
                    CatalogError::Missing,
                    format!("no such materialized view: {name}"),
                ))
            }
        };
        let view = self.matview_definition(name, &query, sess)?;
        // Under the mode the view was created in, as a stored routine runs,
        // whoever reads or refreshes it: one stored by 1.13.34 with a loose
        // GROUP BY failed every read in a default session, refresh included.
        let sql_mode = catalog::matview_sql_mode(sess, name).await?;
        let _sql_mode = sess.switch_sql_mode(&sql_mode);
        let drop = format!("DROP TABLE {}", quote_ident(name));
        Box::pin(self.execute_as(&drop, privilege, user, sess)).await?;
        Box::pin(self.execute_as(&view.ctas, privilege, user, sess)).await?;
        let dep = exec::matview_deps_put(sess, name, &view.query).await?;
        sess.commit_write(vec![dep], vec![]).await?;
        Ok(())
    }

    /// Run an explicit materialized-view refresh as one recoverable unit. The
    /// rebuild drops the old table before executing its defining query, so a
    /// failure must restore both the table and its indexes.
    async fn refresh_matview_atomic(
        &self,
        name: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<()> {
        let mut refresh_transaction = false;
        let checkpoint = if sess.in_txn() {
            Some(sess.transaction_checkpoint()?)
        } else {
            sess.begin()?;
            refresh_transaction = true;
            None
        };

        match self.refresh_matview(name, privilege, user, sess).await {
            Ok(()) => {
                if refresh_transaction {
                    sess.commit().await?;
                } else if let Some(checkpoint) = checkpoint {
                    sess.release_transaction_checkpoint(checkpoint)?;
                }
                Ok(())
            }
            Err(error) => {
                if refresh_transaction {
                    sess.rollback();
                } else if let Some(checkpoint) = checkpoint {
                    sess.rollback_transaction_checkpoint(checkpoint)?;
                }
                Err(error)
            }
        }
    }

    /// Find every stale materialized view read anywhere in a query, including
    /// through derived tables, set operations, scalar subqueries, and views.
    async fn stale_matviews(&self, stmt: &Statement, sess: &Session) -> Result<Vec<String>> {
        let Statement::Query(q) = stmt else {
            return Ok(Vec::new());
        };
        let mut stale = Vec::new();
        for table in exec::query_materialized_relations(sess, q).await? {
            if sess.get(catalog::matview_key(&table)).await?.is_some()
                && exec::matview_is_stale(sess, &table).await?
            {
                stale.push(table);
            }
        }
        Ok(stale)
    }

    /// Execute a query and materialize all of its rows (for a cursor OPEN).
    async fn materialize_rows(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<Vec<Value>>> {
        let mut out = Vec::new();
        for res in Box::pin(self.execute_as(sql, privilege, user, sess)).await? {
            if let QueryResult::Rows(mut rs) = res {
                loop {
                    let batch = rs.next_batch(1024).await?;
                    if batch.is_empty() {
                        break;
                    }
                    out.extend(batch);
                }
            }
        }
        Ok(out)
    }

    /// The value of the expression `expr`, outside a query: with the user
    /// variables of the session, and with the stored functions it calls.
    async fn scalar(
        &self,
        expr: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Value> {
        let collated = self.scalar_collated(expr, privilege, user, sess).await?;
        Ok(collated.0)
    }

    /// [`Self::scalar`], and the collation of a string that has another than
    /// the default.
    async fn scalar_collated(
        &self,
        expr: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<(Value, Option<String>)> {
        let expr = exec::substitute_uvars(expr, &sess.user_vars_snapshot());
        if !procrun::is_query(&expr) && !contains_ci(&expr, "binary ") {
            return exec::eval_scalar_collated(sess, &expr);
        }
        let query = format!("SELECT {expr}");
        let (row_count, found_rows) = (sess.row_count(), sess.found_rows());
        let (schema, row, _) =
            Box::pin(self.select_into_row(&query, 1, privilege, user, sess)).await?;
        sess.set_row_count(row_count);
        sess.set_found_rows(found_rows);
        let value = row.and_then(|mut row| row.pop()).unwrap_or(Value::Null);
        Ok((value, collationfn::other_name_of_column(&schema.columns[0])))
    }

    /// Run any trigger bodies queued by the last DML (with definer/admin rights),
    /// depth-guarded against runaway recursion.
    ///
    /// What a trigger's statements raise is not the statement's that fired
    /// it: as in MySQL, once they succeed the diagnostics area is as it was.
    pub(crate) async fn fire_triggers(&self, sess: &Session) -> Result<()> {
        let pending = sess.take_triggers();
        if pending.is_empty() {
            return Ok(());
        }
        sess.enter_call()?;
        let around = trigger::Around::new(sess);
        let mut result = Ok(());
        for queued in pending {
            // Under the trigger's own sql_mode; the statement's comes back after.
            let _sql_mode = sess.switch_sql_mode(queued.sql_mode());
            let _strict = diag::strict_write(diag::in_strict_write() && sess.strict_sql_mode());
            result = trigger::WithStack(Box::pin(queued.run(self, sess))).await;
            if result.is_err() {
                break;
            }
        }
        sess.leave_call();
        around.end(result)
    }

    pub async fn execute(
        &self,
        sql: &str,
        privilege: Privilege,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        // A text as a client wrote it: see `execute_text`.
        self.check_client_text(sql)?;
        self.execute_as(sql, privilege, "", sess).await
    }

    /// Execute with the connection's user name, so per-table (scoped) grants can
    /// raise the effective privilege for the statement's target tables.
    /// Statically resolve the result columns of a simple `SELECT` for
    /// `COM_STMT_PREPARE` (no execution): `SELECT <cols|*> FROM <one base table>
    /// [WHERE ...]`. Returns `None` for anything else (execute-time still
    /// describes it). Placeholders are fine — only projection + FROM are read.
    pub async fn describe_query(&self, sql: &str, sess: &Session) -> Option<Schema> {
        use sqlparser::ast::{Expr, SelectItem, SetExpr, TableFactor};
        // Never parse a pathologically deep expression (stack-overflow guard).
        guard_sql_complexity(sql).ok()?;
        let sql = crate::sqllex::keep_like_escapes(sql).unwrap_or_else(|| sql.to_string());
        let mut stmts = opprec::parse_sql(&MySqlDialect {}, &sql).ok()?;
        itemname::name(&mut stmts, &sql);
        rowcmp::lower(&mut stmts).ok()?;
        if stmts.len() != 1 {
            return None;
        }
        // Named as execution names them: a string literal by its value.
        sessfn::keeping_column_names(&mut stmts[0], |_| {});
        let Statement::Query(q) = &stmts[0] else {
            return None;
        };
        if matches!(q.body.as_ref(), SetExpr::SetOperation { .. }) {
            return exec::describe_set_query(sess, q).await.ok();
        }
        let SetExpr::Select(sel) = q.body.as_ref() else {
            return None;
        };
        // What a CTE, a derived table or a JSON_TABLE has is known to the
        // executor's own typing only.
        let computed = |factor: &TableFactor| {
            matches!(
                factor,
                TableFactor::Derived { .. } | TableFactor::JsonTable { .. }
            )
        };
        let from_computed = sel.from.iter().any(|table| {
            computed(&table.relation) || table.joins.iter().any(|join| computed(&join.relation))
        });
        if q.with.is_some() || from_computed {
            if let Ok(schema) = Box::pin(exec::describe_set_query(sess, q)).await {
                return Some(schema);
            }
        }
        // USING/NATURAL changes both wildcard width and column order by
        // coalescing its key columns. The generic descriptor below only sees
        // independent physical relations, so returning those columns would
        // advertise a different binary result shape than execution produces.
        // Decline static metadata until describe-time join planning can reuse
        // the executor's logical-schema construction.
        let has_coalescing_join = sel.from.iter().flat_map(|table| &table.joins).any(|join| {
            use sqlparser::ast::{JoinConstraint, JoinOperator};
            matches!(
                &join.join_operator,
                JoinOperator::Inner(JoinConstraint::Using(_) | JoinConstraint::Natural)
                    | JoinOperator::LeftOuter(JoinConstraint::Using(_) | JoinConstraint::Natural)
                    | JoinOperator::RightOuter(JoinConstraint::Using(_) | JoinConstraint::Natural)
                    | JoinOperator::FullOuter(JoinConstraint::Using(_) | JoinConstraint::Natural)
            )
        });
        if has_coalescing_join {
            return None;
        }
        // Resolve every plain or virtual table in FROM (across commas and joins),
        // preserving its structured factor for qualified-wildcard binding.
        // `all_plain` stays true only if every FROM relation is describable --
        // required to know the exact column count for `*`.
        // (Explicit projection items are always described by best-effort type,
        // so what matters for a prepared statement is an exact column count.)
        let factors = sel
            .from
            .iter()
            .flat_map(|table| {
                std::iter::once(&table.relation)
                    .chain(table.joins.iter().map(|join| &join.relation))
            })
            .collect::<Vec<_>>();
        let mut relations: Vec<(&TableFactor, Schema)> = Vec::new();
        let mut all_plain = !sel.from.is_empty();
        for factor in factors {
            match exec::describe_relation_schema(sess, factor).await {
                Ok(schema) => relations.push((factor, schema)),
                Err(_) => all_plain = false,
            }
        }
        let col_by_name = |n: &str| -> Option<ColumnType> {
            let want = n.rsplit('.').next().unwrap_or(n);
            for (_, schema) in &relations {
                if let Some(c) = schema.columns.iter().find(|c| {
                    predicate::identifier_eq(&c.name, n) || predicate::identifier_eq(&c.name, want)
                }) {
                    return Some(c.ty.clone());
                }
            }
            None
        };
        // Best-effort result type of a projection expression.
        fn expr_type(e: &Expr, col: &dyn Fn(&str) -> Option<ColumnType>) -> ColumnType {
            use sqlparser::ast::Value as V;
            match e {
                Expr::Identifier(i) => col(&i.value).unwrap_or(ColumnType::Text),
                Expr::CompoundIdentifier(p) => p
                    .last()
                    .and_then(|x| col(&x.value))
                    .unwrap_or(ColumnType::Text),
                Expr::Value(V::Number(n, _)) => {
                    if n.contains('.') {
                        ColumnType::Float
                    } else {
                        ColumnType::Int
                    }
                }
                Expr::Value(V::SingleQuotedString(_)) | Expr::Value(V::DoubleQuotedString(_)) => {
                    ColumnType::Text
                }
                Expr::Value(V::Boolean(_)) => ColumnType::Int,
                Expr::Nested(inner) | Expr::Collate { expr: inner, .. } => expr_type(inner, col),
                Expr::Function(f) => {
                    match f
                        .name
                        .0
                        .last()
                        .map(|i| i.value.to_ascii_lowercase())
                        .as_deref()
                    {
                        Some("count" | "found_rows" | "row_count") => ColumnType::Int,
                        Some(
                            "sum" | "min" | "max" | "abs" | "round" | "floor" | "ceil" | "ceiling",
                        ) => ColumnType::Int,
                        Some(
                            "avg" | "stddev" | "stddev_pop" | "stddev_samp" | "variance"
                            | "var_pop" | "var_samp",
                        ) => ColumnType::Float,
                        _ => ColumnType::Text,
                    }
                }
                Expr::BinaryOp { .. } => ColumnType::Int,
                _ => ColumnType::Text,
            }
        }
        let mut out = Vec::new();
        for item in &sel.projection {
            match item {
                // `*`: every base table's columns, in FROM order. Requires all
                // FROM relations to be plain, loadable tables (else the count is
                // unknown -> None).
                SelectItem::Wildcard(_) => {
                    if !all_plain || relations.is_empty() {
                        return None;
                    }
                    for (_, schema) in &relations {
                        out.extend(schema.columns.iter().cloned());
                    }
                }
                // Bind the complete wildcard identity to one relation before
                // expanding its columns. This keeps same-final-name joins exact.
                SelectItem::QualifiedWildcard(obj, _) => {
                    let mut matches = relations
                        .iter()
                        .filter(|(factor, _)| exec::wildcard_matches_relation(sess, obj, factor));
                    let (_, schema) = matches.next()?;
                    if matches.next().is_some() {
                        return None;
                    }
                    out.extend(schema.columns.iter().cloned());
                }
                SelectItem::UnnamedExpr(e) => {
                    let name = match e {
                        Expr::Identifier(i) => i.value.clone(),
                        Expr::CompoundIdentifier(parts) => parts.last()?.value.clone(),
                        other => format!("{other}"),
                    };
                    out.push(elyra_core::ColumnDef {
                        name,
                        ty: expr_type(e, &col_by_name),
                        nullable: true,
                        collation: elyra_core::Collation::Ci,
                        qualifier: Vec::new(),
                        result_metadata: Default::default(),
                    });
                }
                SelectItem::ExprWithAlias { expr, alias } => {
                    out.push(elyra_core::ColumnDef {
                        name: alias.value.clone(),
                        ty: expr_type(expr, &col_by_name),
                        nullable: true,
                        collation: elyra_core::Collation::Ci,
                        qualifier: Vec::new(),
                        result_metadata: Default::default(),
                    });
                }
            }
        }
        Some(Schema::new(out))
    }

    pub async fn execute_as(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        // Boxed: the statement's future is large, and nested statements
        // (triggers, procedures) recurse through here.
        self.statement(
            sql,
            sess,
            Box::pin(self.execute_as_body(sql, privilege, user, sess)),
        )
        .await
    }

    /// Run `body`, the statement `sql`, as MySQL runs a statement against its
    /// diagnostics area (see `crate::diag`): a statement from the client
    /// clears it as it starts (unless it reads it: `SHOW WARNINGS`), raises
    /// its conditions into it as it runs -- its result set's rows too, read
    /// after it returns -- and ends it with its error if it fails. A
    /// statement run from inside another (a trigger's, a procedure's) leaves
    /// that to the outer one.
    async fn statement<F>(&self, sql: &str, sess: &Session, body: F) -> Result<Vec<QueryResult>>
    where
        F: std::future::Future<Output = Result<Vec<QueryResult>>>,
    {
        if let Some(statement) = diag::parse_diagnostic_statement(sql) {
            if !diag::in_scope() {
                sess.diagnostics().begin(true);
            }
            return Ok(vec![show_diagnostics(sess.diagnostics(), statement)]);
        }
        if !storedfn::is_current(sess) {
            Box::pin(storedfn::refresh(self, sess, sess.diagnostics())).await;
        }
        if diag::in_scope() {
            return body.await;
        }
        // Only what this statement leaves behind when it fails.
        sess.take_partial_results();
        let diagnostics = sess.diagnostics().clone();
        // `GET DIAGNOSTICS` reads the area, and a `RESIGNAL` outside a handler
        // adds its error to it. Any other error of theirs replaces what the
        // area had, but for the one of having no handler to read from.
        if signal::keeps_area(sql) {
            diagnostics.begin(true);
            let result = diag::scope(diagnostics.clone(), body).await;
            if let Err(error) = &result {
                match error.mysql_code() {
                    diag::GET_STACKED_WITHOUT_HANDLER => {}
                    signal::RESIGNAL_WITHOUT_HANDLER => diagnostics.push_error(error),
                    _ => {
                        diagnostics.clear();
                        diagnostics.push_error(error);
                    }
                }
            }
            return result;
        }
        // A SHOW the recogniser does not read but the parser reads as SHOW
        // WARNINGS or SHOW ERRORS reads the area too: it is not cleared.
        diagnostics.begin(diag::starts_with_show(sql) && parses_as_show_warnings(sql));
        let mut result = diag::scope(diagnostics.clone(), body).await;
        match &mut result {
            Err(error) => diagnostics.push_error(error),
            Ok(results) => {
                let called = sqllex::keyword_at(sql.trim_start(), 0, "call");
                for result in results.iter_mut() {
                    match result {
                        QueryResult::Rows(rows) => {
                            rows.set_diagnostics(diagnostics.clone());
                            // A SHOW's rows. (A CALL's statements were counted
                            // as they ran.)
                            if !rows.is_counted() && !called {
                                sess.count_found_rows(rows, 0);
                            }
                        }
                        QueryResult::Insert { info, .. }
                        | QueryResult::AffectedInfo { info, .. } => {
                            count_warnings(info, diagnostics.warning_count())
                        }
                        _ => {}
                    }
                }
            }
        }
        result
    }

    async fn execute_as_body(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        // Apply the query timeout for the duration of this statement. Held as a
        // guard so every exit path clears it, and nesting-aware so a trigger or
        // procedure body inherits the outer deadline instead of resetting it.
        let _cancel = CancelGuard::new(sess);
        // A Raft node installing a snapshot holds part old, part new data.
        if let Some(why) = self.db.fence() {
            return Err(Error::Storage(why));
        }
        // Reject pathologically deep expressions before any parsing/evaluation so
        // a hostile query can't overflow the worker stack and abort the process.
        guard_sql_complexity(sql)?;
        // A session whose account was dropped holds nothing more (its roles
        // included, so this comes first).
        let privilege = self.login_privilege(privilege, user, sess).await?;
        Box::pin(self.resolve_current_role(user, sess)).await?;
        // MySQL's version comments, `/*!50001 CREATE ... */`, are code up to
        // this server's version: mysqldump writes every view this way.
        if let Some(expanded) = sqllex::expand_version_comments(sql, sqllex::mysql_version_id()) {
            return Box::pin(self.execute_as(&expanded, privilege, user, sess)).await;
        }
        // `1--1` is `1 - -1` to MySQL, whose `--` starts a comment only before
        // a space or a control character; sqlparser starts one at any `--`.
        if let Some(spaced) = sqllex::separate_double_minus(sql) {
            return Box::pin(self.execute_as(&spaced, privilege, user, sess)).await;
        }
        // `CREATE [ALGORITHM=...] [DEFINER=...] [SQL SECURITY ...] VIEW` and
        // `CREATE DEFINER=... PROCEDURE|TRIGGER|...`, as mysqldump writes them:
        // the clauses are taken out, held for the statement, and the rest runs
        // as any other.
        if let Some((rewritten, clauses)) = definer::strip(sql) {
            sess.set_view_clauses(Some(clauses));
            let result = Box::pin(self.execute_as(&rewritten, privilege, user, sess)).await;
            sess.set_view_clauses(None);
            return result;
        }
        // Cheap keyword dispatch on a short prefix — statements can be huge
        // (bulk INSERT), so never lowercase the whole thing here.
        let trimmed = sql.trim_start();
        // Another spelling of a statement the parser reads.
        if let Some(rewritten) = showstmt::rewrite(trimmed)? {
            return Box::pin(self.execute_as(&rewritten, privilege, user, sess)).await;
        }
        // An account statement with comments, a tab or a newline between its
        // words, or a trailing `;` runs as its plain form: the checks below
        // that read the statement's first bytes (implicit commit, read-only
        // transaction) know it only in that form. `/* c */ CREATE USER ...`
        // was a syntax error, and `SHOW GRANTS;` on a read-only node refused.
        if users::is_user_stmt(trimmed) {
            let statement = trimmed.trim_end().trim_end_matches(';');
            let plain = sqllex::plain_code(statement);
            let plain = plain.as_deref().unwrap_or(statement);
            // Never longer, and the same once plain: this recurses at most a
            // few times.
            if plain != trimmed {
                return Box::pin(self.execute_as(plain, privilege, user, sess)).await;
            }
        }
        // So does one of a stored procedure or function.
        if let Some(plain) = routineddl::plain_head(trimmed) {
            return Box::pin(self.execute_as(&plain, privilege, user, sess)).await;
        }
        let head: String = trimmed
            .chars()
            .take(24)
            .collect::<String>()
            .to_ascii_lowercase();

        if let Some(killed) = self.run_kill(trimmed, privilege, user, sess).await {
            return killed.map(|()| vec![QueryResult::empty_ok()]);
        }

        // PREPARE / EXECUTE / DEALLOCATE PREPARE: before the implicit commit
        // (MySQL's do not commit) and the read-only check (DROP PREPARE is no
        // write); the statement EXECUTE runs gets both checks of its own.
        if sqlprepare::is_command(&head) {
            return self.run_sql_prepare(trimmed, privilege, user, sess).await;
        }

        // DDL, account statements, LOCK TABLES and a new BEGIN commit the open
        // transaction first, as in MySQL -- even when the statement then fails.
        // They used to run inside it, so a ROLLBACK undid the transaction's
        // earlier writes too, and a second BEGIN discarded them.
        // A trigger's statements may not: the statement that fired it is one
        // unit with them. (What its own body says was refused when it was
        // created; a procedure it calls may say it too.)
        if sess.in_trigger() && sess.implicit_commit_allowed() {
            routine_check::restricted_in_trigger(trimmed)?;
        }
        if sess.in_txn() && sess.implicit_commit_allowed() && text_commits_implicitly(&head) {
            sess.commit().await?;
        }

        // Writes handled as text below never reach the per-statement check in
        // `run_statements`, so a read-only transaction refuses them here.
        if text_statement_writes(&head) && sess.read_only_now() {
            return Err(Error::ReadOnlyTransaction);
        }

        // SET ROLE (this session's active roles) and SET DEFAULT ROLE (an
        // account's): parsed here, as the other account statements are.
        if head.starts_with("set") {
            if let Some(kind) = roles::role_statement(trimmed) {
                match kind {
                    // Boxed, as every branch here: inlined, each grew the
                    // future of every statement this function runs.
                    roles::RoleStatement::SetRole => {
                        Box::pin(roles::set_role(trimmed, sess, user)).await?
                    }
                    roles::RoleStatement::SetDefaultRole => {
                        // It writes accounts, as GRANT does: a read-only
                        // session refuses it however it is spelled.
                        if sess.read_only_now() {
                            return Err(Error::ReadOnlyTransaction);
                        }
                        let granted =
                            Box::pin(self.statement_privilege(privilege, user, sess)).await?;
                        let writable =
                            !self.node_read_only() && sess.privilege_cap() > Privilege::Read;
                        Box::pin(roles::set_default_role(
                            trimmed, sess, user, granted, writable,
                        ))
                        .await?
                    }
                }
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // START TRANSACTION with MySQL's modes, which sqlparser does not all
        // accept (`WITH CONSISTENT SNAPSHOT` -- every transaction here reads a
        // snapshot, so it is a no-op).
        if head.starts_with("start transaction") {
            if let Some(access) = start_transaction_modes(trimmed) {
                let access = access?;
                release_table_locks_for_transaction(sess);
                sess.begin_with_access(access)?;
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // `SET a = 1, @b = @@c, ...`: user and system variables mixed in one
        // list. Only the first assignment used to run -- the rest were dropped
        // without an error, so mysqldump's `SET @OLD_SQL_MODE=@@SQL_MODE,
        // SQL_MODE='NO_AUTO_VALUE_ON_ZERO'` never set the mode. As in MySQL,
        // every right-hand side reads the variables as they were before the
        // statement (`SET @x = 1, @y = @x` gives `@y` the old `@x`), and then
        // the assignments are made left to right.
        if head.starts_with("set") {
            let list = setvar::assignments(trimmed).filter(|list| {
                let mut scopes = list.iter().filter_map(|a| a.variable.as_ref());
                list.len() > 1 || scopes.any(|(scope, _)| *scope != setvar::Scope::Session)
            });
            if let Some(list) = list {
                Box::pin(self.set_variables(list, privilege, user, sess)).await?;
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // `ALTER TABLE t DISABLE KEYS` / `ENABLE KEYS`, which mysqldump wraps
        // around every table's rows: a no-op, as it is for InnoDB, once the
        // table is known to exist.
        if head.starts_with("alter table") {
            if let Some(table) = alter_table_keys(trimmed) {
                let name = mysql_table_name_fragment(&table)?;
                let needs = [(name.clone(), priv_bits::ALTER)];
                self.authorize_definition(privilege, user, sess, &needs)
                    .await?;
                let table = exec::stored_table_ident(sess, &name)?;
                if !catalog::exists(sess, &table).await? {
                    return Err(Error::Catalog(
                        CatalogError::Missing,
                        format!("no such table: {table}"),
                    ));
                }
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // sqlparser does not accept MySQL's `SET SESSION TRANSACTION ...`
        // spelling, so handle that narrow form before generic parsing.
        if head.starts_with("set") {
            if let Some(characteristics) = set_transaction_characteristics(trimmed) {
                let TransactionCharacteristics {
                    session,
                    global,
                    isolation,
                    read_only,
                } = characteristics?;
                if global {
                    self.require_variables_admin(privilege, user, sess).await?;
                    let level = isolation.map(|level| Value::Text(level.replace(' ', "-")));
                    let read_only = read_only.map(|on| Value::Int(i64::from(on)));
                    let set = [
                        ("transaction_isolation", level),
                        ("transaction_read_only", read_only),
                    ];
                    for (name, value) in set {
                        if let Some(value) = value {
                            let scope = setvar::Scope::Global;
                            let setting = setvar::check_value(scope, name, value, Value::Null)?;
                            self.globals.set(&setting);
                        }
                    }
                    return Ok(vec![QueryResult::empty_ok()]);
                }
                // Unscoped, it is aimed at the next transaction: MySQL refuses it
                // while one is open.
                if !session && sess.in_txn() {
                    return Err(Error::TransactionInProgress);
                }
                if let Some(level) = isolation {
                    sess.set_transaction_isolation(&level)?;
                }
                match (read_only, session) {
                    (Some(read_only), true) => sess.set_session_read_only(read_only),
                    (Some(read_only), false) => sess.set_next_read_only(read_only)?,
                    (None, _) => {}
                }
                return Ok(vec![QueryResult::empty_ok()]);
            }
            // SET @user = expr
            let after = trimmed[3..].trim_start();
            if let Some(rest) = after
                .strip_prefix('@')
                .filter(|rest| !rest.starts_with('@'))
            {
                if let Some(eq) = rest.find('=') {
                    // `SET @a := 1` is the same assignment.
                    let name = rest[..eq].trim().trim_end_matches(':').trim().to_string();
                    let expr = rest[eq + 1..].trim().trim_end_matches(';');
                    let (v, collation) =
                        Box::pin(self.scalar_collated(expr, privilege, user, sess)).await?;
                    sess.set_user_var_as(&name, v, collation);
                    return Ok(vec![QueryResult::empty_ok()]);
                }
            }
        }

        // SHOW INDEX / SHOW KEYS is not parsed by the SQL frontend; handle it here.
        if head.starts_with("show index") || head.starts_with("show key") {
            let name = mysql_show_index_table(trimmed)?;
            let name = exec::stored_table_ident(sess, &name)?;
            return Ok(vec![Box::pin(exec::show_index(sess, &name)).await?]);
        }

        // sqlparser flattens SHOW TABLE STATUS into an identifier list and
        // loses the dots/clause boundaries. Parse the optional database from
        // tokens so LIKE/WHERE is not mistaken for another name component.
        if head.starts_with("show table status") {
            let (database, pattern) = mysql_show_table_status_options(trimmed)?;
            if let Some(database) = database {
                exec::selected_database_ident(sess, &database)?;
            }
            return Ok(vec![
                exec::show_table_status(sess, pattern.as_deref()).await?,
            ]);
        }

        // SHOW {FUNCTION|PROCEDURE} STATUS, whose WHERE form the parser does
        // not take, and SHOW TRIGGERS, SHOW EVENTS and SHOW CREATE DATABASE,
        // which it does not take at all. mysqldump sends each of them.
        if head.starts_with("show function status") || head.starts_with("show procedure status") {
            let (_, filter) = mysql_show_tail(trimmed, 3)?;
            let procedures = head.starts_with("show procedure");
            return Ok(vec![
                exec::show_routine_status(sess, procedures, filter.as_ref()).await?,
            ]);
        }
        if head.starts_with("show triggers") || head.starts_with("show events") {
            let (database, filter) = mysql_show_tail(trimmed, 2)?;
            if let Some(database) = database {
                exec::selected_database_ident(sess, &database)?;
            }
            if head.starts_with("show events") {
                return Ok(vec![exec::show_events()?]);
            }
            return Ok(vec![exec::show_triggers(sess, filter.as_ref()).await?]);
        }
        if head.starts_with("show create database") || head.starts_with("show create schema") {
            let (database, if_not_exists) = mysql_show_create_database(trimmed)?;
            exec::selected_database_ident(sess, &database)?;
            return Ok(vec![exec::show_create_database(sess, if_not_exists)?]);
        }

        if let Some(answer) = showstmt::show(trimmed, &head, sess)? {
            return Ok(vec![answer]);
        }

        // SHOW [FULL] PROCESSLIST — handled in-engine so it works over the
        // prepared-statement path too (SHOW FULL PROCESSLIST also fails to parse).
        if head.starts_with("show processlist") || head.starts_with("show full processlist") {
            return Ok(vec![exec::show_processlist(sess)?]);
        }

        // Table options -- `COMMENT = '...'`, `AUTO_INCREMENT = 100`,
        // `ENGINE = InnoDB` -- as ALTER TABLE specifications, which sqlparser
        // rejects; see `tableopts`. The other specifications run as usual.
        if head.starts_with("alter table") {
            if let Some(alter) = tableopts::alter_table(trimmed) {
                let named = mysql_table_name_fragment(&alter.table)?;
                self.authorize_definition(privilege, user, sess, &[(named, priv_bits::ALTER)])
                    .await?;
                let table =
                    exec::stored_table_ident(sess, &mysql_table_name_fragment(&alter.table)?)?;
                // As for any ALTER, the table must exist (1146).
                catalog::load(sess, &table).await?;
                // The table's collation first: a column the same statement
                // adds takes it, as in MySQL.
                if let Some(collation) = alter.options.collation {
                    exec::set_table_collation(sess, &table, collation).await?;
                }
                let mut out = match &alter.rest {
                    Some(rest) => Box::pin(self.execute_as(rest, privilege, user, sess)).await?,
                    None => vec![QueryResult::AffectedInfo {
                        affected_rows: 0,
                        info: exec::records_info(0, 0),
                    }],
                };
                // After the other specifications, so the columns they add
                // are converted too.
                if let Some(collation) = alter.options.convert {
                    exec::convert_table_collation(sess, &table, collation).await?;
                }
                self.apply_table_options(&alter.table, &table, &alter.options, sess)
                    .await?;
                sess.set_row_count(0);
                if let Some(QueryResult::Affected(n)) = out.last() {
                    let n = *n;
                    *out.last_mut().expect("checked") = QueryResult::AffectedInfo {
                        affected_rows: n,
                        info: exec::records_info(n, 0),
                    };
                }
                return Ok(out);
            }
        }

        // A CREATE TABLE's `AUTO_INCREMENT = n` and `COMMENT = '...'`, which
        // the frontend drops with the other table options (see
        // `strip_create_table_options`): the table is created without them,
        // then they are applied -- unless IF NOT EXISTS found the table there.
        if head.starts_with("create") {
            if let Some(stripped) = strip_create_table_options(trimmed) {
                let column_list = stripped
                    .rsplit_once(TABLE_COLLATION)
                    // Not one in a comment: the list ends in a parenthesis.
                    .filter(|(_, name)| !name.contains(')'))
                    .map_or(stripped.as_str(), |(list, _)| list);
                if let Some((name, if_not_exists, options)) =
                    tableopts::create_table(trimmed, column_list)
                {
                    let object = mysql_table_name_fragment(&name)?;
                    // A temporary table exists for this purpose only as this
                    // session's; its stored name is known once it is created.
                    let existed = if_not_exists
                        && if head.starts_with("create temporary") {
                            sess.temp_table(&exec::object_ident(sess, &object)?)
                                .is_some()
                        } else {
                            catalog::exists(sess, &exec::object_ident(sess, &object)?).await?
                        };
                    let out = Box::pin(self.execute_as(&stripped, privilege, user, sess)).await?;
                    let table = exec::stored_table_ident(sess, &object)?;
                    if !existed {
                        self.apply_table_options(&name, &table, &options, sess)
                            .await?;
                        // DDL leaves ROW_COUNT() at 0; the counter's MAX()
                        // query moved it.
                        sess.set_row_count(0);
                    }
                    return Ok(out);
                }
            }
        }

        // sqlparser 0.53 does not recognize standalone RENAME TABLE.
        if let Some(named) = parse_mysql_rename(trimmed) {
            // RENAME TABLE names tables in the database, never a
            // session's temporary ones (1146 for those), as in MySQL.
            let mut pairs: Vec<(String, String)> = Vec::new();
            for (old, new) in &named {
                pairs.push((
                    exec::object_ident(sess, old)?,
                    exec::object_ident(sess, new)?,
                ));
            }
            for (old, new) in &pairs {
                self.authorize_rename(privilege, user, old, new, sess)
                    .await?;
            }
            for (at, (old, _)) in pairs.iter().enumerate() {
                if !pairs[..at].iter().any(|(_, new)| new == old) {
                    own_write_lock(sess, old)?;
                }
            }
            let result = Box::pin(exec::rename_tables(sess, &pairs)).await?;
            sess.set_row_count(0);
            return Ok(vec![result]);
        }

        // CHECK, CHECKSUM, OPTIMIZE, REPAIR and ANALYZE TABLE, over a list.
        if ["check ", "checksum ", "optimize ", "repair ", "analyze "]
            .iter()
            .any(|word| head.starts_with(word))
        {
            let read = mysql_ddl_tokens(trimmed).and_then(|t| exec::maintain::parse(&t));
            if let Some((what, tables)) = read {
                if sess.in_trigger() {
                    return Err(Error::Raised(
                        1415,
                        "Not allowed to return a result set from a trigger".into(),
                    ));
                }
                self.authorize_maintenance(privilege, user, what, &tables, sess)
                    .await?;
                let result =
                    Box::pin(exec::maintain::run(sess, &self.vindex, what, &tables)).await?;
                sess.set_row_count(-1);
                return Ok(vec![result]);
            }
        }

        // sqlparser 0.53 does not recognize MySQL's DROP INDEX / DROP FOREIGN
        // KEY forms. Parse these narrow DDL statements before the generic
        // frontend so schema tools can remove indexes and keys.
        if let Some(drop) = parse_mysql_drop(trimmed)? {
            // `DROP INDEX i ON t` needs INDEX; `ALTER TABLE t DROP ...`, ALTER.
            let need = if head.starts_with("drop") {
                priv_bits::INDEX
            } else {
                priv_bits::ALTER
            };
            self.authorize_definition(privilege, user, sess, &[(drop.table.clone(), need)])
                .await?;
            let table = exec::stored_table_ident(sess, &drop.table)?;
            own_write_lock(sess, &table)?;
            let result = match drop.kind {
                MysqlDropKind::Index => exec::drop_index(sess, &table, &drop.name).await?,
                MysqlDropKind::ForeignKey => {
                    exec::drop_foreign_key(sess, &table, &drop.name).await?
                }
            };
            sess.set_row_count(0);
            return Ok(vec![with_records_info(result)]);
        }

        // BACKUP [DATABASE] TO '<path>' — hot, consistent copy of the whole
        // database to a new file. Not standard SQL, so handled here.
        if head.starts_with("backup") {
            require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::Backup,
            )?;
            let toks: Vec<&str> = trimmed.split_whitespace().collect();
            let path = toks
                .iter()
                .position(|t| t.eq_ignore_ascii_case("to"))
                .and_then(|i| toks.get(i + 1))
                .map(|s| s.trim_matches(['`', '"', '\'', ';']).to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::Parse("usage: BACKUP [DATABASE] TO '<path>'".into()))?;
            let n = sess
                .raw_db()
                .backup_to(std::path::PathBuf::from(path))
                .await?;
            return Ok(vec![QueryResult::Affected(n)]);
        }

        // CREATE FULLTEXT INDEX (not reliably parsed by the frontend).
        if head.starts_with("create fulltext index") {
            let toks: Vec<&str> = trimmed.split_whitespace().collect();
            let name = toks
                .iter()
                .position(|t| t.eq_ignore_ascii_case("index"))
                .and_then(|i| toks.get(i + 1))
                .map(|s| s.trim_matches(['`', '"']).to_string())
                .ok_or_else(|| Error::Parse("CREATE FULLTEXT INDEX requires a name".into()))?;
            let on = trimmed
                .to_ascii_lowercase()
                .find(" on ")
                .ok_or_else(|| Error::Parse("CREATE FULLTEXT INDEX requires ON".into()))?;
            let rest = trimmed[on + 4..].trim();
            let open = rest
                .find('(')
                .ok_or_else(|| Error::Parse("CREATE FULLTEXT INDEX requires (columns)".into()))?;
            let table = mysql_table_name_fragment(rest[..open].trim())?;
            let needs = [(table.clone(), priv_bits::INDEX)];
            self.authorize_definition(privilege, user, sess, &needs)
                .await?;
            let table = exec::stored_table_ident(sess, &table)?;
            let close = rest
                .rfind(')')
                .ok_or_else(|| Error::Parse("CREATE FULLTEXT INDEX requires (columns)".into()))?;
            let cols: Vec<String> = rest[open + 1..close]
                .split(',')
                .map(|c| c.trim().trim_matches(['`', '"']).to_string())
                .filter(|c| !c.is_empty())
                .collect();
            let result = exec::create_fulltext_index(sess, &name, &table, &cols).await?;
            sess.set_row_count(0);
            return Ok(vec![with_records_info(result)]);
        }

        // CREATE TABLE ... PARTITION BY ... — sqlparser doesn't parse MySQL
        // partitioning, so strip the clause, create the base table, and store the
        // partition scheme as managed primary-key ranges (metadata + cheap
        // DROP/TRUNCATE PARTITION; scan pruning comes free from PK range scans).
        if head.starts_with("create table") {
            if let Some((base, duplicates)) = ddlclause::split_duplicates(trimmed) {
                sess.set_create_extras(ddlclause::CreateExtras {
                    duplicates: Some(duplicates),
                    ..Default::default()
                });
                let created = Box::pin(self.execute_as(&base, privilege, user, sess)).await;
                sess.take_create_extras();
                return created;
            }
            if let Some((base, clause)) = split_partition_by(trimmed) {
                let spec = partdef::read(sess, clause)?;
                // `exec::create_table` stores it with the table.
                sess.set_create_extras(ddlclause::CreateExtras {
                    partitioning: Some(spec),
                    ..sess.take_create_extras()
                });
                let created = Box::pin(self.execute_as(&base, privilege, user, sess)).await;
                sess.take_create_extras();
                return created;
            }
        }
        // ALTER TABLE t DROP|TRUNCATE PARTITION p
        if head.starts_with("alter table") {
            if let Some(change) = mysql_alter_partition(trimmed) {
                let change = change?;
                let needs = [(change.table.clone(), priv_bits::ALTER | priv_bits::DROP)];
                self.authorize_definition(privilege, user, sess, &needs)
                    .await?;
                let table = exec::stored_table_ident(sess, &change.table)?;
                let def = catalog::load(sess, &table).await?;
                let Some(spec) = catalog::load_partspec(sess, &table).await? else {
                    return Err(Error::Raised(
                        1505,
                        "Partition management on a not partitioned table is not possible".into(),
                    ));
                };
                let shown = session::temp_table_client_name(&table);
                let (rows, left) = partdef::changed(spec, shown, &def.schema, &change)?;
                let name = table.replace('`', "``");
                let del = format!("DELETE FROM `{name}` WHERE {rows}");
                // By the rights on the definition, checked above: it takes no
                // DELETE or SELECT.
                Box::pin(self.execute_as(&del, Privilege::Admin, "", sess)).await?;
                if change.drop {
                    let enc =
                        bincode::serialize(&left).map_err(|e| Error::Storage(e.to_string()))?;
                    sess.commit_write(vec![(catalog::partmeta_key(&table), enc)], vec![])
                        .await?;
                }
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // The other changes of partitions, and PARTITION BY.
        if head.starts_with("alter table") {
            if let Some(read) = partalter::parse(trimmed) {
                let (name, change) = read?;
                let name = mysql_table_name_fragment(name)?;
                if let partalter::Change::Maintain(what, names) = &change {
                    let tables = std::slice::from_ref(&name);
                    self.authorize_maintenance(privilege, user, *what, tables, sess)
                        .await?;
                    let done = exec::repartition::maintain(sess, &self.vindex, &name, *what, names);
                    let result = Box::pin(done).await?;
                    sess.set_row_count(-1);
                    return Ok(vec![result]);
                }
                let needs = [(name.clone(), priv_bits::ALTER)];
                self.authorize_definition(privilege, user, sess, &needs)
                    .await?;
                let table = exec::stored_table_ident(sess, &name)?;
                own_write_lock(sess, &table)?;
                exec::repartition::change(sess, &table, &change).await?;
                sess.set_row_count(0);
                return Ok(vec![with_records_info(QueryResult::Affected(0))]);
            }
        }

        // Materialized views: CREATE / REFRESH / DROP MATERIALIZED VIEW. The data
        // lives in a normal table of the same name (built via CREATE TABLE AS
        // SELECT); matview:: stores the defining query for REFRESH.
        if head.starts_with("create materialized")
            || head.starts_with("refresh materialized")
            || head.starts_with("drop materialized")
        {
            let granted = self.statement_privilege(privilege, user, sess).await?;
            require_privilege(granted, PrivilegedAction::MaterializedViews)?;
            return Box::pin(self.materialized_view(trimmed, privilege, granted, user, sess)).await;
        }

        // `RESET PERSIST`: nothing is persisted (`SET PERSIST` is refused).
        if head.starts_with("reset persist") {
            if let Some(reset) = reset_persist(trimmed) {
                self.require_variables_admin(privilege, user, sess).await?;
                reset?;
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // LOAD DATA INFILE '<server-side path>' INTO TABLE t ... — reads a file on
        // the server and bulk-inserts it (requires ADMIN, like MySQL's FILE priv).
        if head.starts_with("load data") {
            require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::LoadDataInfile,
            )?;
            return Box::pin(self.load_data(trimmed, privilege, user, sess)).await;
        }

        // FLUSH: mysqldump --lock-all-tables opens with `FLUSH /*!40101 LOCAL
        // */ TABLES` and `FLUSH TABLES WITH READ LOCK`. There is no table cache
        // to close, and grants take effect when they are made, so FLUSH TABLES
        // and FLUSH PRIVILEGES have nothing to do. The read lock is a READ
        // lock on every table, held until UNLOCK TABLES: other sessions' writes
        // to them wait, as in MySQL, but a table created meanwhile is not
        // locked.
        if head.starts_with("flush") {
            if let Some(flush) = mysql_flush(trimmed) {
                match flush? {
                    MysqlFlush::Tables => {
                        require_privilege(
                            self.statement_privilege(privilege, user, sess).await?,
                            PrivilegedAction::LockTables,
                        )?;
                    }
                    MysqlFlush::TablesWithReadLock => {
                        require_privilege(
                            self.statement_privilege(privilege, user, sess).await?,
                            PrivilegedAction::LockTables,
                        )?;
                        let tables = catalog::list_tables(sess)
                            .await?
                            .into_iter()
                            .map(|table| (table, lockmgr::LockMode::Shared))
                            .collect::<Vec<_>>();
                        sess.lock_tables(&tables, true).await?;
                    }
                    MysqlFlush::Privileges => {
                        require_privilege(
                            self.statement_privilege(privilege, user, sess).await?,
                            PrivilegedAction::Statement(Privilege::Admin),
                        )?;
                    }
                }
                return Ok(vec![QueryResult::empty_ok()]);
            }
        }

        // `CREATE DATABASE IF NOT EXISTS name` with options -- `DEFAULT
        // CHARACTER SET`, `COLLATE`, `ENCRYPTION` -- as mysqldump --databases
        // writes it: the parser takes none of them. For a database that is
        // there MySQL ignores them, and so does this.
        if head.starts_with("create database") || head.starts_with("create schema") {
            if let Some(if_not_exists) = mysql_create_database_with_options(trimmed)? {
                return Ok(vec![create_database_result(if_not_exists)?]);
            }
        }

        // Pessimistic table locking (LOCK TABLES / UNLOCK TABLES) — not parsed by
        // the SQL frontend.
        if head.starts_with("lock tables") || head.starts_with("lock table ") {
            require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::LockTables,
            )?;
            // Resolve every qualifier before taking the first lock. Otherwise a
            // later invalid database leaves the earlier locks held even though
            // the statement itself was rejected.
            let locks = mysql_lock_tables(trimmed)?
                .into_iter()
                .map(|(table, alias, mode)| {
                    Ok((exec::stored_table_ident(sess, &table)?, alias, mode))
                })
                .collect::<Result<Vec<_>>>()?;
            // Under FLUSH TABLES WITH READ LOCK a table cannot be locked for
            // writing: MySQL's 1223. Locking for reading keeps the global
            // lock until UNLOCK TABLES, as in MySQL; either used to release
            // it.
            let global = sess.under_global_read_lock();
            if global
                && locks
                    .iter()
                    .any(|(_, _, mode)| *mode == lockmgr::LockMode::Exclusive)
            {
                return Err(Error::ConflictingReadLock);
            }
            // A new LOCK TABLES first releases what the session held, as in
            // MySQL; it used to keep the old locks, so READ could not become
            // WRITE and a table no longer named stayed locked.
            if !global {
                sess.unlock_tables();
            }
            let mut named: Vec<String> = Vec::new();
            let mut all: Vec<(String, lockmgr::LockMode)> = Vec::new();
            for (table, alias, mode) in locks {
                // A table may be locked under several aliases (`t READ, t AS
                // s WRITE`), as in MySQL; one name twice is 1066.
                let name = alias.unwrap_or_else(|| table.clone());
                if named.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                    return Err(Error::NotUniqueTable(name));
                }
                named.push(name);
                // Locking a view locks the tables it reads, as in MySQL.
                let is_view = catalog::load_view(sess, &table).await?.is_some();
                if !is_view {
                    catalog::load(sess, &table).await?;
                }
                for base in base_tables(sess, std::slice::from_ref(&table)).await? {
                    all.push((base, mode));
                }
                all.push((table, mode));
            }
            if global {
                sess.lock_tables_under_global(&strongest_locks(all)).await?;
            } else {
                sess.lock_tables(&strongest_locks(all), false).await?;
            }
            return Ok(vec![QueryResult::empty_ok()]);
        }
        if head.starts_with("unlock tables") || head.starts_with("unlock table") {
            sess.unlock_tables();
            return Ok(vec![QueryResult::empty_ok()]);
        }

        // Triggers (MySQL CREATE/DROP TRIGGER, not parsed by the frontend).
        if head.starts_with("create trigger") {
            require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::CreateTrigger,
            )?;
            let (mut t, beside) = parse_create_trigger(trimmed)?;
            let trigger = mysql_named_object(trimmed, "trigger")?;
            t.name = exec::object_ident(sess, &trigger)?;
            let table = mysql_trigger_table(trimmed)?;
            t.table = exec::stored_table_ident(sess, &table)?;
            trigger::check(sess, trimmed, &t).await?;
            // Its body runs under the mode it is created under, as in MySQL.
            t.sql_mode = Some(session::canonical_sql_mode(&sess.sql_mode()));
            t.created = Some(predicate::wall_micros());
            if session::is_temp_table_name(&t.table) {
                return Err(Error::TriggerTempTable(
                    session::temp_table_client_name(&t.table).to_string(),
                ));
            }
            // And as its definer.
            t.definer = Some(Box::pin(runas::definer_of_new(sess, true)).await?);
            let _guard = self.lock_trigger_table(sess, &t.table).await?;
            // A trigger of that name: MySQL's 1359, or with IF NOT EXISTS
            // note 4099, the trigger kept. It was replaced, and IF NOT
            // EXISTS read as the trigger's name.
            let existing = catalog::find_trigger(sess, &t.name).await?;
            if let Some(existing) = existing {
                if !mysql_if_not_exists(trimmed, "trigger") {
                    return Err(Error::Raised(1359, "Trigger already exists".into()));
                }
                let database = sess.database();
                let name = t.name.clone();
                diag::note(4099, || {
                    format!(
                        "Trigger '{name}' already exists on the table '{database}'.'{}'.",
                        session::temp_table_client_name(&existing.table)
                    )
                });
                return Ok(vec![QueryResult::empty_ok()]);
            }
            // The table's triggers are numbered in the order they run in:
            // every one whose place changes is written again.
            let stored = catalog::stored_triggers(sess, &t.table).await?;
            let triggers = catalog::in_order(stored.into_iter().map(|(_, other)| other).collect());
            let beside = beside.as_ref().map(|(after, name)| (*after, name.as_str()));
            let placed = catalog::place(&triggers, &t, beside).ok_or_else(|| {
                Error::Raised(
                    3011,
                    format!(
                        "Referenced trigger '{}' for the given action time and event type does \
                         not exist.",
                        beside.map_or("", |(_, name)| name)
                    ),
                )
            })?;
            let mut puts = trigger_writes(&placed)?;
            // Name->table index for O(1) DROP TRIGGER.
            puts.push((catalog::trigname_key(&t.name), t.table.clone().into_bytes()));
            sess.commit_write(puts, vec![]).await?;
            return Ok(vec![QueryResult::empty_ok()]);
        }
        if head.starts_with("drop trigger") {
            require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::DropTrigger,
            )?;
            let trigger = mysql_named_object(trimmed, "trigger")?;
            let name = exec::object_ident(sess, &trigger)?;
            match catalog::find_trigger(sess, &name).await? {
                Some(t) => {
                    let _guard = self.lock_trigger_table(sess, &t.table).await?;
                    let stored = catalog::stored_triggers(sess, &t.table).await?;
                    let triggers =
                        catalog::in_order(stored.into_iter().map(|(_, other)| other).collect());
                    sess.commit_write(
                        trigger_writes(&catalog::close_gap(&triggers, &t))?,
                        vec![
                            catalog::trigger_key(&t.table, &t.name),
                            catalog::trigname_key(&t.name),
                        ],
                    )
                    .await?;
                }
                // MySQL's 1360, or with IF EXISTS its note; it was 1105 and
                // nothing.
                None if mysql_if_exists(trimmed, "trigger") => {
                    diag::note(1360, || "Trigger does not exist".to_string());
                }
                None => return Err(Error::TriggerMissing),
            }
            return Ok(vec![QueryResult::empty_ok()]);
        }

        // Binlog administration (not standard SQL).
        if head.starts_with("show binary logs") || head.starts_with("show master logs") {
            return Ok(vec![exec::show_binary_logs(sess).await?]);
        }
        if head.starts_with("purge binary") || head.starts_with("purge master") {
            require_privilege(
                self.statement_privilege(privilege, user, sess).await?,
                PrivilegedAction::PurgeBinaryLogs,
            )?;
            let toks: Vec<&str> = trimmed.split_whitespace().collect();
            let to = toks
                .iter()
                .position(|t| t.eq_ignore_ascii_case("to"))
                .and_then(|i| toks.get(i + 1))
                .map(|s| s.trim_matches(['`', '"', '\'', ';']).to_string())
                .ok_or_else(|| Error::Parse("usage: PURGE BINARY LOGS TO '<name>'".into()))?;
            return Ok(vec![exec::purge_binary_logs(sess, &to).await?]);
        }

        // Stored procedures and functions: the MySQL BEGIN..END body is not
        // parsed by the SQL frontend, so handle them here.
        if let Some((verb, kind)) = routine_statement(&head) {
            let caller = runas::Caller { privilege, user };
            return match verb {
                "create" => Box::pin(self.create_routine(trimmed, kind, caller, sess)).await,
                "drop" => Box::pin(self.drop_routine(trimmed, kind, caller, sess)).await,
                _ => Box::pin(self.alter_routine(trimmed, kind, caller, sess)).await,
            };
        }
        if head.starts_with("create aggregate ") {
            return Err(Error::Unsupported("CREATE AGGREGATE FUNCTION".into()));
        }
        // `DO expression, ...`: a SELECT whose row nobody reads.
        if sqllex::keyword_at(trimmed, 0, "do") {
            let expressions = trimmed[2..].trim().trim_end_matches(';');
            if sqllex::find_top_level(expressions, |s, c| {
                ["from", "into"]
                    .iter()
                    .any(|kw| sqllex::keyword_at(s, c.index, kw))
            })
            .is_some()
            {
                return Err(Error::Parse(format!("near '{expressions}'")));
            }
            let query = format!("SELECT {expressions}");
            sess.set_row_count(-1);
            Box::pin(self.materialize_rows(&query, privilege, user, sess)).await?;
            sess.set_row_count(0);
            return Ok(vec![QueryResult::empty_ok()]);
        }
        // SIGNAL, RESIGNAL and GET DIAGNOSTICS outside a stored program.
        if signal::is_statement(trimmed) {
            signal::run_statement(trimmed, sess)?;
            return Ok(vec![QueryResult::empty_ok()]);
        }
        if head.starts_with("call ") {
            let call = trimmed[4..].trim().trim_end_matches(';');
            let (name, def, source) = Box::pin(self.called_procedure(trimmed, user, sess)).await?;
            // Bind arguments to parameters (IN evaluated; OUT/INOUT bound to a
            // @user variable to write back).
            let mut env: std::collections::HashMap<String, Value> =
                std::collections::HashMap::new();
            let mut writeback: Vec<(String, String)> = Vec::new();
            // The arguments are converted to the parameters' types under the
            // caller's sql_mode, before the body starts: an error is the
            // CALL's, which no handler of the procedure takes.
            let types: std::collections::HashMap<String, vartype::VarType> = source
                .iter()
                .flat_map(|source| proc::Parameter::stored(&source.definition))
                .filter_map(|p| Some((p.name, p.ty?)))
                .collect();
            let strict = sess.strict_sql_mode();
            let argument = |parameter: &str, value: Value, source: &vartype::Source| match types
                .get(parameter)
            {
                Some(ty) => ty.store(parameter, value, source, strict),
                None => Ok(value),
            };
            let parens = (call.find('('), call.rfind(')'));
            if !matches!(parens, (Some(_), Some(_))) {
                check_call_arguments(sess, &name, &def, &[])?;
            }
            if let (Some(open), Some(close)) = parens {
                let args_s = &call[open + 1..close];
                // Split at the commas between arguments only: `CONCAT('a',
                // 'b')` is one.
                let args: Vec<String> = if args_s.trim().is_empty() {
                    Vec::new()
                } else {
                    crate::sqllex::split_top_level(args_s, ',')
                };
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                check_call_arguments(sess, &name, &def, &args)?;
                for (i, a) in args.iter().enumerate() {
                    let Some((pname, mode)) = def.params.get(i) else {
                        continue;
                    };
                    let a = a.trim();
                    match mode {
                        proc::ParamMode::In => {
                            let value = self.scalar(a, privilege, user, sess).await?;
                            let source = vartype::Source::of_literal(a);
                            env.insert(pname.clone(), argument(pname, value, &source)?);
                        }
                        proc::ParamMode::Out | proc::ParamMode::Inout => {
                            let var = user_var_name(a.trim_start_matches('@'));
                            if a.starts_with('@') {
                                writeback.push((pname.clone(), var.clone()));
                            }
                            let init = if *mode == proc::ParamMode::Inout {
                                sess.user_var(&var)
                            } else {
                                Value::Null
                            };
                            let init = argument(pname, init, &Default::default())?;
                            env.insert(pname.clone(), init);
                        }
                    }
                }
            }
            // The body runs under the sql_mode the procedure was created with,
            // and the caller's comes back when it ends, however it ends -- as
            // in MySQL. One from before modes were recorded runs under the
            // default it always ran under.
            let sql_mode = source
                .as_ref()
                .map_or(session::LEGACY_ROUTINE_SQL_MODE.to_string(), |source| {
                    source.sql_mode().to_string()
                });
            let _sql_mode = sess.switch_sql_mode(&sql_mode);
            let stmts = proc::parse(&def.body)?;
            let ctx = proc::ProcCtx {
                var_types: types,
                ..Default::default()
            };
            // The definer's rights, or the caller's (see `runas`).
            let invoker = source
                .as_ref()
                .and_then(|source| proc::definition_parts(&source.definition))
                .is_some_and(|(_, about, _)| about.invoker == Some(true));
            let program = Box::pin(runas::routine(
                sess,
                elyra_core::users::RoutineKind::Procedure,
                source.as_ref(),
                invoker,
                runas::Caller { privilege, user },
                None,
            ))
            .await?;
            sess.enter_procedure(&name)?;
            let mut frame = procrun::Frame {
                env,
                ctx,
                row: None,
                returns: None,
            };
            let r = {
                let runner = procrun::Runner {
                    engine: Some(self),
                    sess,
                    privilege: program.privilege,
                    user: &program.user,
                };
                runner.run(&stmts, &mut frame).await
            };
            sess.leave_procedure();
            drop(program);
            let procrun::Frame { env, mut ctx, .. } = frame;
            // Flow::Exit from an EXIT handler is normal completion.
            if let Err(error) = r {
                // The result sets it returned before it failed are the
                // client's still, as in MySQL (see `take_partial_results`).
                sess.put_partial_results(ctx.results);
                return Err(error);
            }
            for (pname, var) in writeback {
                sess.set_user_var(&var, env.get(&pname).cloned().unwrap_or(Value::Null));
            }
            // Every SELECT's result set, then the CALL's own OK, as MySQL sends
            // them. The server writes a CALL's results as one multi-result
            // response; the result sets used to be dropped.
            let mut out: Vec<QueryResult> = ctx
                .results
                .drain(..)
                .map(|(schema, rows)| QueryResult::Rows(RowStream::literal(schema, rows)))
                .collect();
            out.push(QueryResult::Affected(ctx.last_affected));
            // The CALL's own OK has no -1, which a SELECT leaves.
            sess.set_row_count(sess.row_count().max(0));
            return Ok(out);
        }

        // User management (CREATE USER / GRANT / REVOKE / ...): parsed and
        // executed here, not by the SQL frontend.
        if users::is_user_stmt(trimmed) {
            let granted = self.statement_privilege(privilege, user, sess).await?;
            // A read-only node refuses account changes for what it is, not
            // with MySQL's missing-privilege errors.
            // Nor does an account stored nowhere change accounts through a
            // definer's rights.
            if (self.node_read_only() || sess.privilege_cap() < Privilege::Admin)
                && granted < Privilege::Admin
                && !users::is_account_show(trimmed)
            {
                return Err(Error::Query(
                    "access denied: user management requires ADMIN privilege".into(),
                ));
            }
            return Ok(vec![
                Box::pin(users::execute(
                    sql,
                    sess,
                    user,
                    granted,
                    self.reads_every_table(user, sess).await?,
                    &self.startup_accounts(),
                ))
                .await?,
            ]);
        }

        // Embedding-index DDL: also parsed here, for the same reason.
        if embedix::is_embedding_stmt(trimmed) {
            let granted = self.statement_privilege(privilege, user, sess).await?;
            return Ok(vec![embedix::execute(sql, sess, granted).await?]);
        }

        if let Some(r) = self.intercept_session(sql, sess) {
            return Ok(vec![r]); // session/introspection: read-level
        }

        // SELECT ... INTO @var: run the query, assign its row. Recognised before
        // @user variables are substituted below, which used to turn `INTO @y`
        // into `INTO <value of @y>` -- a syntax error, or an INTO the parser
        // took and the engine ignored, returning the row instead.
        if starts_query(&head) {
            if let Some(split) = split_select_into(trimmed) {
                let (query, targets) = split?;
                // Outside a procedure only @variables exist, as in MySQL.
                if let Some(IntoTarget::Local(name)) =
                    targets.iter().find(|t| matches!(t, IntoTarget::Local(_)))
                {
                    return Err(Error::UndeclaredVariable(name.clone()));
                }
                let (schema, row, more) = self
                    .select_into_row(&query, targets.len(), privilege, user, sess)
                    .await?;
                let found = u64::from(row.is_some());
                if let Some(row) = row {
                    let row = schema.columns.iter().zip(row);
                    for (target, (column, value)) in targets.iter().zip(row) {
                        if let IntoTarget::User(name) = target {
                            let collation = collationfn::other_name_of_column(column);
                            sess.set_user_var_as(name, value, collation);
                        }
                    }
                }
                if more {
                    return Err(Error::TooManyRows);
                }
                sess.set_row_count(found as i64);
                return Ok(vec![QueryResult::Affected(found)]);
            }
        }

        let mut frontend = self.parse_frontend(sql, sess)?;
        // A prepared statement run from its text, its values put in.
        if let Some(names) = sess.take_parameter_names() {
            sqlprepare::name_parameter_items(&mut frontend.statements, &names)?;
        }
        self.run_statements(frontend, privilege, user, sess, None)
            .await
    }

    /// What a text as a client wrote it is checked for before it runs
    /// through [`Engine::execute_as`], which also runs the texts the engine
    /// puts values into: each statement's `LIMIT` operands and the types it
    /// casts to, as MySQL's grammar reads them (`LIMIT @v`, `LIMIT -1` and
    /// `CAST(a AS INT)` are 1064).
    pub fn check_client_text(&self, sql: &str) -> Result<()> {
        casttype::check(sql).map_err(Error::Parse)?;
        sqllex::check_limit_operands(sql, true).map_err(limit_operand_error)
    }

    /// Run a client's text query: through the plan cache when its shape is
    /// one the engine plans (see `plancache`), as `execute_as` runs it
    /// otherwise.
    pub async fn execute_text(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        // Several statements run one by one, each as if sent alone; see
        // `sqllex::split_statements`. A server that writes a result per
        // statement splits them itself.
        if let Some(statements) = sqllex::split_statements(sql) {
            let mut out = Vec::new();
            for statement in &statements {
                out.extend(Box::pin(self.execute_text(statement, privilege, user, sess)).await?);
            }
            return Ok(out);
        }
        // A `LIMIT` operand as MySQL's grammar takes it, in the text as the
        // client wrote it (`LIMIT -1`, `LIMIT '2'` are 1064 here; the plan
        // cache's shape would have `?` for them).
        self.check_client_text(sql)?;
        // `SHOW WARNINGS` reads the area a planned statement would clear.
        if !diag::is_diagnostic_statement(sql) {
            if let Some(res) = self.execute_cached(sql, privilege, user, sess).await {
                return res;
            }
        }
        self.execute_as(sql, privilege, user, sess).await
    }

    /// `sql` through its shape's plan, planning the shape the first time it
    /// is seen. `None`: the text path runs it.
    async fn execute_cached(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Option<Result<Vec<QueryResult>>> {
        if !sqlprepare::plans_enabled() {
            return None;
        }
        let (shape, literals) = plancache::normalize(sql)?;
        let key = (sess.ansi_quotes(), shape);
        let plan = match self.plans.lookup(&key) {
            Some(plan) => plan?,
            None => {
                let plan = self
                    .prepare_plan(&key.1, literals.len(), sess)
                    .map(std::sync::Arc::new);
                self.plans.insert(key, plan.clone());
                plan?
            }
        };
        self.run_plan(&plan, &literals, false, privilege, user, sess)
            .await
    }

    /// Prepare `numbered_sql` -- a prepared statement's text with its `params`
    /// placeholders numbered `?1`..`?N` -- for [`Engine::execute_plan`]: its
    /// text passes and parse run once here instead of on every execution.
    ///
    /// `COM_STMT_EXECUTE` used to substitute the parameters into the text as
    /// literals and run the whole statement through `execute_as` -- the text
    /// passes and a full parse, about 30% of a point lookup's time in the
    /// engine. `None` when the statement is not one this can take: anything
    /// but one SELECT, INSERT, REPLACE, UPDATE or DELETE that none of
    /// `execute_as`'s own paths handles, or that reads `@` variables (their
    /// values are substituted into the text, so they belong to an execution);
    /// such a statement keeps the text path.
    pub fn prepare_plan(
        &self,
        numbered_sql: &str,
        params: usize,
        sess: &Session,
    ) -> Option<PreparedPlan> {
        if !sqlprepare::plans_enabled() {
            return None;
        }
        let sql = numbered_sql;
        guard_sql_complexity(sql).ok()?;
        if sqllex::expand_version_comments(sql, sqllex::mysql_version_id()).is_some()
            || sqllex::separate_double_minus(sql).is_some()
            || definer::strip(sql).is_some()
            || exec::contains_uvar_reference(sql)
            || sql.contains("@@")
            || self.intercept_session(sql, sess).is_some()
        {
            return None;
        }
        let head: String = sql
            .trim_start()
            .chars()
            .take(24)
            .collect::<String>()
            .to_ascii_lowercase();
        let first = head
            .split(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or("");
        if !matches!(
            first,
            "select" | "insert" | "replace" | "update" | "delete" | "with" | "table" | "values"
        ) {
            return None;
        }
        // `SELECT ... INTO @var` assigns, through a path of its own. `BINARY
        // <operand>` is rewritten as text, which can lose an operand's
        // parameter.
        if (starts_query(&head) && split_select_into(sql.trim_start()).is_some())
            || contains_ci(sql, "binary")
        {
            return None;
        }
        let (frontend, item_names) =
            temporal::recording_item_names(|| self.parse_frontend(sql, sess));
        let frontend = frontend.ok()?;
        let [stmt] = frontend.statements.as_slice() else {
            return None;
        };
        if !matches!(
            stmt,
            Statement::Query(_)
                | Statement::Insert(_)
                | Statement::Update { .. }
                | Statement::Delete(_)
        ) {
            return None;
        }
        // Every `?k` exactly once: none lost, none duplicated by a text pass.
        let mut seen = vec![false; params];
        let mut count = 0usize;
        let mut ok = true;
        let _ = sqlparser::ast::visit_expressions(&frontend.statements, |e| {
            if let sqlparser::ast::Expr::Value(sqlparser::ast::Value::Placeholder(p)) = e {
                count += 1;
                match p.strip_prefix('?').and_then(|n| n.parse::<usize>().ok()) {
                    Some(k) if (1..=params).contains(&k) && !seen[k - 1] => seen[k - 1] = true,
                    _ => ok = false,
                }
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
        if !ok || count != params || seen.iter().any(|s| !s) {
            return None;
        }
        // A recursive CTE's working relation (`__cte_*`) belongs to the
        // session running it, not to the schema: such a query is checked
        // every time.
        let columns_checked = (matches!(stmt, Statement::Query(_)) && !contains_ci(sql, "__cte_"))
            .then(std::sync::Arc::default);
        let windows = !selectref::is_values_insert(stmt) && contains_ci(sql, "over");
        Some(PreparedPlan {
            frontend,
            params,
            windows,
            ansi_quotes: sess.ansi_quotes(),
            writes: text_statement_writes(&head),
            columns_checked,
            item_names: item_names.into(),
        })
    }

    /// Run `plan` with `literals` -- the parameters as SQL literals, in order
    /// -- as `execute_as` runs the statement with them in its text. `None`:
    /// this execution must take the text path instead (the session's
    /// `ANSI_QUOTES` changed since the prepare, or a parameter is not a plain
    /// literal).
    pub async fn execute_plan(
        &self,
        plan: &PreparedPlan,
        literals: &[impl AsRef<str>],
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Option<Result<Vec<QueryResult>>> {
        self.run_plan(plan, literals, true, privilege, user, sess)
            .await
    }

    /// [`Engine::execute_plan`], for parameters (`parameters`) or for the
    /// values the plan cache took out of a query's text, which are the
    /// query's own literals: `GROUP BY 1` in the text is a position, a
    /// parameter bound to 1 is a value.
    async fn run_plan(
        &self,
        plan: &PreparedPlan,
        literals: &[impl AsRef<str>],
        parameters: bool,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Option<Result<Vec<QueryResult>>> {
        if literals.len() != plan.params || sess.ansi_quotes() != plan.ansi_quotes {
            return None;
        }
        // A session whose account was dropped holds nothing more (its roles
        // included, so this comes first).
        let privilege = match self.login_privilege(privilege, user, sess).await {
            Ok(privilege) => privilege,
            Err(error) => return Some(Err(error)),
        };
        if let Err(error) = Box::pin(self.resolve_current_role(user, sess)).await {
            return Some(Err(error));
        }
        let mut values = Vec::with_capacity(literals.len());
        for literal in literals {
            values.push(literal_expr(literal.as_ref())?);
        }
        Some(
            self.statement(
                "",
                sess,
                Box::pin(async {
                    let _cancel = CancelGuard::new(sess);
                    if let Some(why) = self.db.fence() {
                        return Err(Error::Storage(why));
                    }
                    if plan.writes && sess.read_only_now() {
                        return Err(Error::ReadOnlyTransaction);
                    }
                    let mut frontend = plan.frontend.clone();
                    let statements = &mut frontend.statements;
                    let value_of = |placeholder: &str| {
                        let k = placeholder.strip_prefix('?')?.parse::<usize>().ok()?;
                        values.get(k.checked_sub(1)?).cloned()
                    };
                    if parameters {
                        if let Some(names) = sess.take_parameter_names() {
                            sqlprepare::name_parameter_items(statements, &names)?;
                        }
                        selectref::bind_position_parameters(statements, &value_of);
                        // A parameter an interval moves is typed by its value,
                        // not as the text literal it is bound as.
                        temporal::parenthesize_interval_parameters(statements);
                    }
                    let _ = sqlparser::ast::visit_expressions_mut(statements, |e| {
                        if let sqlparser::ast::Expr::Value(sqlparser::ast::Value::Placeholder(p)) =
                            e
                        {
                            if let Some(k) =
                                p.strip_prefix('?').and_then(|n| n.parse::<usize>().ok())
                            {
                                *e = values[k - 1].clone();
                            }
                        }
                        std::ops::ControlFlow::<()>::Continue(())
                    });
                    if plan.windows && !parameters {
                        windowspec::check_grammar(statements, false)?;
                    }
                    // A select item named by its text names it with the
                    // values, as the query wrote them.
                    temporal::bind_item_names(statements, &plan.item_names, &|k| {
                        if parameters {
                            Some("?".into())
                        } else {
                            literals
                                .get(k.checked_sub(1)?)
                                .map(|l| l.as_ref().to_string())
                        }
                    });
                    self.run_statements(
                        frontend,
                        privilege,
                        user,
                        sess,
                        plan.columns_checked.as_deref(),
                    )
                    .await
                }),
            )
            .await,
        )
    }

    /// Apply the table options that change anything here (see `tableopts`)
    /// to `table`, named `written` in the statement.
    async fn apply_table_options(
        &self,
        written: &str,
        table: &str,
        options: &tableopts::TableOptions,
        sess: &Session,
    ) -> Result<()> {
        if let Some(comment) = &options.comment {
            exec::set_table_comment(sess, table, comment).await?;
        }
        if let Some(next) = options.auto_increment {
            // MySQL goes no lower than one past the largest value held, which
            // it finds itself: the account needs no SELECT.
            let max = match exec::auto_increment_column(sess, table).await? {
                Some(column) => {
                    let sql = format!("SELECT MAX(`{}`) FROM {written}", column.replace('`', "``"));
                    let mut out =
                        Box::pin(self.execute_as(&sql, Privilege::Admin, "", sess)).await?;
                    let mut largest = 0i64;
                    if let Some(QueryResult::Rows(mut rows)) = out.pop() {
                        if let Some(row) = rows.next_batch(1).await?.first() {
                            largest = match row.first() {
                                Some(Value::Int(n)) => *n,
                                Some(Value::UInt(n)) => i64::try_from(*n).unwrap_or(i64::MAX),
                                _ => 0,
                            };
                        }
                    }
                    largest
                }
                None => 0,
            };
            exec::set_auto_increment(sess, table, next, max).await?;
        }
        Ok(())
    }

    /// The text passes and the parse, from the statement's text to what
    /// `run_statements` runs: everything `execute_as` does to a statement that
    /// none of its own paths took. Shared with `prepare_plan`, which runs it
    /// once on a prepared statement's text.
    fn parse_frontend(&self, sql: &str, sess: &Session) -> Result<Frontend> {
        let dialect = MySqlDialect {};
        // A `LIMIT` operand as MySQL's grammar takes it, read before user
        // variables are put into the text: `LIMIT @v` is 1064, as `LIMIT
        // 1+1` is. The text may hold values put in (an EXECUTE's, a
        // routine's), which the evaluation takes.
        sqllex::check_limit_operands(sql, false).map_err(limit_operand_error)?;
        if let Some(at) = ctewrite::split(sql)? {
            let head = self.parse_frontend(&format!("{} SELECT 1", &sql[..at]), sess)?;
            return ctewrite::join(head, self.parse_frontend(&sql[at..], sess)?);
        }
        let written = sql;
        let plain = uservar::plain_assignments(sql);
        let sql = plain.as_deref().unwrap_or(sql);
        // Substitute @user variables (leaving @@system vars) before parsing.
        let mut subst_sql: Cow<'_, str> = if exec::contains_uvar_reference(sql) {
            Cow::Owned(exec::substitute_uvars_pasted(
                sql,
                &sess.user_vars_snapshot(),
            ))
        } else {
            Cow::Borrowed(sql)
        };
        if let Some(rewritten) = rewrite_atat_session_set(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        if subst_sql.contains("@@") {
            subst_sql = Cow::Owned(exec::substitute_system_vars_pasted(&subst_sql, |name| {
                sess.system_var(name)
            }));
        }
        if sess.ansi_quotes() {
            subst_sql = Cow::Owned(rewrite_ansi_quoted_identifiers(&subst_sql));
        }
        if !sess.pipes_as_concat() {
            if let Some(rewritten) = opprec::pipes_as_or(&subst_sql) {
                subst_sql = Cow::Owned(rewritten);
            }
        }
        if let Some(rewritten) = rewrite_multi_set(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // `DELETE [LOW_PRIORITY] [QUICK] [IGNORE]`, which the parser reads as
        // names of tables.
        let mut delete_ignore = false;
        if let Some((stripped, ignore)) = strip_delete_modifiers(&subst_sql) {
            subst_sql = Cow::Owned(stripped);
            delete_ignore = ignore;
        }
        // Index hints, `TABLE t`, `VALUES ROW(...)`, a SELECT's modifiers: before
        // the passes that look for an `ORDER BY` or a `SET` of the statement's.
        let forms = stmtform::rewrite(&subst_sql)?;
        if let Some(rewritten) = &forms.sql {
            subst_sql = Cow::Owned(rewritten.clone());
        }
        // `LOCK IN SHARE MODE` is a synonym for `FOR SHARE` (not parsed by the
        // MySQL dialect on its own).
        if contains_ci(&subst_sql, "lock in share mode") {
            subst_sql = Cow::Owned(replace_ci(&subst_sql, "lock in share mode", "for share"));
        }
        // MySQL permits an odd digit count in 0x-prefixed literals and treats
        // the leading nibble as zero. sqlparser erases the distinction between
        // that form and X'..', which requires pairs, so normalize 0x first.
        if let Some(rewritten) = rewrite_odd_0x_literals(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // Strip trailing MySQL table options (ENGINE=, DEFAULT CHARSET/CHARACTER
        // SET, COLLATE, AUTO_INCREMENT, ROW_FORMAT, COMMENT, ...) from CREATE
        // TABLE, which the parser does not accept in all their spellings. They
        // are no-ops here (single storage engine, utf8mb4). This makes schema
        // dumps and ORM-emitted DDL parse.
        if let Some(stripped) = strip_create_table_options(&subst_sql) {
            subst_sql = Cow::Owned(stripped);
        }
        if let Some(rewritten) = printedexpr::rewrite(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // Index types, key-part directions and index options sqlparser 0.53
        // rejects (`KEY k (a DESC) USING BTREE COMMENT 'x'`), as mysqldump,
        // Navicat and SHOW CREATE TABLE write them; see `indexddl`.
        if let Some(normalized) = indexddl::normalize(&subst_sql) {
            subst_sql = Cow::Owned(normalized);
        }
        // sqlparser 0.53 represents inline key parts as bare identifiers and
        // rejects MySQL's optional `(length)` suffix. ElyraSQL's B-tree index
        // representation has no prefix-length field, so accept the MySQL DDL
        // spelling while retaining the existing full-column index behaviour.
        if let Some(stripped) = strip_index_prefix_lengths(&subst_sql) {
            subst_sql = Cow::Owned(stripped);
        }
        if let Some(rewritten) = rewrite_text_lengths(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // `DECIMAL(5,2) UNSIGNED`, `FLOAT(7,3)`, `INT ZEROFILL`: see `numtype`.
        if let Some(rewritten) = numtype::rewrite(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // CHANGE/MODIFY parse column options manually in sqlparser 0.53 and
        // omit COLLATE. Rewrite only top-level ALTER TABLE collation clauses to
        // the equivalent CHARACTER SET option, which that parser path retains.
        if let Some(rewritten) = rewrite_alter_column_collations(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        let mut update_modifiers = None;
        if let Some(parsed) = parse_update_modifiers(&subst_sql)? {
            subst_sql = Cow::Owned(parsed.base_sql.clone());
            update_modifiers = Some(parsed);
        }
        let mut dml_limit = None;
        // sqlparser does not accept a trailing LIMIT on every MySQL UPDATE and
        // DELETE shape. Parse it separately and pass the row bound to execution.
        if update_modifiers.is_none() {
            if let Some(parsed) = parse_dml_limit(&subst_sql) {
                subst_sql = Cow::Owned(parsed.base_sql);
                dml_limit = Some(parsed.limit);
            }
        }
        // Rewrite MySQL's `INSERT ... SET col = val, ...` shorthand into the
        // standard `INSERT ... (cols) VALUES (...)` the parser accepts.
        if let Some(rewritten) = rewrite_insert_set(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // `UPDATE [LOW_PRIORITY] IGNORE` into the `UPDATE OR IGNORE` the parser
        // knows (it read `IGNORE` as the table name).
        if let Some(rewritten) = rewrite_update_ignore(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // Rewrite comma-style multi-table `UPDATE t1, t2 SET ... WHERE ...` into
        // `UPDATE t1 CROSS JOIN t2 SET ... WHERE ...` (the WHERE supplies the
        // join condition, as in the comma form).
        if let Some(rewritten) = rewrite_comma_update(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        if let Some(rewritten) = strip_update_histogram(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        if let Some(rewritten) = rewrite_binary_operator(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // `\_` and `\%` keep their backslash, as in MySQL (see the function).
        if let Some(rewritten) = crate::sqllex::keep_like_escapes(&subst_sql) {
            subst_sql = Cow::Owned(rewritten);
        }
        // Values were put into the text marked (`@v`, a parameter, a
        // routine's variable): the mark is the parse's, and an error about
        // the text does not show it.
        let pasted = subst_sql.contains(params::PASTED);
        let parse_error = |e: &dyn std::fmt::Display| {
            let message = e.to_string();
            Error::Parse(if pasted {
                params::unmark_text(&message).into_owned()
            } else {
                message
            })
        };
        let mut statements = match opprec::parse_rewritten(&dialect, subst_sql.as_ref()) {
            Ok(s) => s,
            Err(e) => {
                // The MySQL dialect rejects `GROUP BY ... WITH ROLLUP`; the
                // generic dialect parses it into a group-by modifier. Only
                // retry for that so all other syntax stays on the MySQL dialect.
                if contains_ci(&subst_sql, "rollup") {
                    opprec::parse_rewritten(&crate::dialect::GenericDialect {}, subst_sql.as_ref())
                        .map_err(|_| parse_error(&e))?
                } else {
                    return Err(parse_error(&e));
                }
            }
        };
        let extras = stmtform::finish(&mut statements, &forms)?;
        // A value put into the text is not what the query wrote.
        if !written.contains(params::PASTED) {
            temporal::record_item_names(&itemname::name(&mut statements, written));
        }
        // An invalid `DATE '…'` / `TIME '…'` / `TIMESTAMP '…'` is an error
        // before the statement runs, as in MySQL (1525), even where it would
        // never be evaluated.
        let rows = temporal::check(&statements)?;
        // `(a, b) = (1, 2)` as comparisons of the columns, and MySQL's 1241.
        if rows {
            rowcmp::lower(&mut statements)?;
        }
        if !statements.iter().all(selectref::is_values_insert) && contains_ci(&subst_sql, "over") {
            windowspec::check_grammar(&statements, pasted)?;
        }
        // Values put into the text (`@v`, a parameter, a routine's variable)
        // are values, never positions: `GROUP BY @v`.
        if pasted {
            selectref::unmark_pasted(&mut statements);
        }
        if exec::contains_uvar_reference(sql)
            && statements
                .iter()
                .any(|s| matches!(s, Statement::CreateView { .. }))
        {
            return Err(Error::Raised(
                1351,
                "View's SELECT contains a variable or parameter".into(),
            ));
        }
        if exec::contains_uvar_reference(sql) && statements.iter().any(uservar::defines_table) {
            // Read as variables, not as their values.
            let named = exec::name_uvars(sql);
            match named != sql {
                true => {
                    let named = self.parse_frontend(&named, sess)?;
                    uservar::check_definitions(&named.statements)?;
                }
                false => uservar::check_definitions(&statements)?,
            }
        }
        if sql.contains(":=") && uservar::uses(&statements) {
            uservar::check(&statements)?;
            diag::set_assigns();
        }

        Ok(Frontend {
            statements,
            update_modifiers,
            dml_limit,
            delete_ignore,
            extras,
        })
    }

    /// Run the query of a `SELECT ... INTO`, as MySQL does: the select list must
    /// have one column per target (1222, even when no row is found). Returns
    /// the first row, if any, and whether there was another -- which the
    /// caller reports as 1172 after assigning the first, as MySQL does. The
    /// query itself runs as any other, privileges included.
    async fn select_into_row(
        &self,
        query: &str,
        targets: usize,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<(Schema, Option<Vec<Value>>, bool)> {
        let mut results = Box::pin(self.execute_as(query, privilege, user, sess)).await?;
        let Some(QueryResult::Rows(mut rows)) = results.pop() else {
            return Err(Error::Query(
                "SELECT ... INTO: the query returned no rows".into(),
            ));
        };
        if rows.schema.columns.len() != targets {
            return Err(Error::IntoColumnCount);
        }
        let mut found = rows.next_batch(2).await?;
        if found.is_empty() {
            return Ok((rows.schema, None, false));
        }
        let first = found.remove(0);
        Ok((rows.schema, Some(first), !found.is_empty()))
    }

    /// For each `?` of the prepared `CALL` text `sql`, in order: the name of
    /// the OUT or INOUT parameter it is the whole argument for, or `None`.
    /// Empty when `sql` is no `CALL` of a procedure that exists. A client
    /// that executes it over the binary protocol gets those parameters'
    /// values back, as MySQL sends them.
    pub async fn call_out_parameters(&self, sql: &str, sess: &Session) -> Vec<Option<String>> {
        let Ok(procedure) = mysql_named_object(sql, "call") else {
            return Vec::new();
        };
        let Ok(name) = routine_ident(sess, &procedure, "PROCEDURE") else {
            return Vec::new();
        };
        let Ok(Some(bytes)) = sess.get(catalog::proc_key(&name)).await else {
            return Vec::new();
        };
        let Ok(def) = bincode::deserialize::<proc::ProcDef>(&bytes) else {
            return Vec::new();
        };
        let call = sql.trim().trim_end_matches(';');
        let (Some(open), Some(close)) = (call.find('('), call.rfind(')')) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, arg) in crate::sqllex::split_top_level(&call[open + 1..close], ',')
            .iter()
            .enumerate()
        {
            let count = params::count_placeholders(arg);
            match def.params.get(i) {
                Some((pname, mode)) if *mode != proc::ParamMode::In && arg.trim() == "?" => {
                    out.push(Some(pname.clone()));
                }
                _ => out.extend(std::iter::repeat_n(None, count)),
            }
        }
        out
    }

    /// Set user variable `name` to the value of the SQL literal `literal`.
    pub fn set_user_var_literal(&self, sess: &Session, name: &str, literal: &str) -> Result<()> {
        let value = exec::eval_scalar_as(sess, literal)?;
        sess.set_user_var(name, value);
        Ok(())
    }

    /// The result set of a prepared `CALL`'s OUT and INOUT parameters, one
    /// row of `(name, value)`, as MySQL sends it over the binary protocol.
    pub fn out_parameters_result(parameters: Vec<(String, Value)>) -> QueryResult {
        let columns = parameters
            .iter()
            .map(|(name, value)| {
                elyra_core::ColumnDef::new(name.clone(), eval::infer_type(value), true)
            })
            .collect();
        let row = parameters.into_iter().map(|(_, value)| value).collect();
        QueryResult::Rows(RowStream::literal(Schema::new(columns), vec![row]))
    }

    /// `LOAD DATA [LOCAL] INFILE`, its privilege checked. A future of its own,
    /// boxed by the caller, so its state takes no room in the statement
    /// dispatcher's (whose frame a deep expression on a small stack needs).
    async fn load_data(
        &self,
        trimmed: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        let spec = loadfile::parse_load_data(trimmed)?;
        let table = exec::stored_table_ident(sess, &spec.table)?;
        if spec.has_wide_separator() {
            diag::warning(1638, || {
                "Non-ASCII separator arguments are not fully supported".into()
            });
        }
        // The columns the fields go to: the column list, or the table's.
        let columns: Vec<String> = if spec.cols.is_empty() {
            let def = catalog::load(sess, &table).await?;
            def.schema.columns.iter().map(|c| c.name.clone()).collect()
        } else {
            spec.cols.clone()
        };
        let width = columns.len();
        let content = read_load_file(&spec).await?;
        // In strict mode a row with too few or too many fields is an
        // error, unless IGNORE or LOCAL make it a warning, as in MySQL.
        let strict = sess.strict_sql_mode() && !spec.lenient();
        let mut row_number = 0usize;
        let mut written = 0usize;
        // Keep LOAD DATA on the plain-INSERT writer fast path while
        // amortising durable commits over a genuinely bulk-sized unit. Each
        // batch is built as an INSERT statement directly -- no SQL text to
        // parse -- and one at a time, so a large file never exists as
        // statements all at once.
        let mut total = 0u64;
        let mut records = 0u64;
        let mut reader = loadfile::Reader::new(&spec, &content, width);
        loop {
            let mut rows = Vec::new();
            for row in reader.by_ref().take(50_000) {
                row_number += 1;
                fit_load_row(&row, width, row_number, strict)?;
                rows.push(row.fields);
            }
            if rows.is_empty() {
                break;
            }
            records += rows.len() as u64;
            // A short row loads into the columns it has fields for, the
            // rest taking their defaults: consecutive rows of one width
            // go as one INSERT, in file order.
            let mut runs: Vec<(usize, Vec<Vec<sqlparser::ast::Expr>>)> = Vec::new();
            for row in rows {
                match runs.last_mut() {
                    Some((fields, run)) if *fields == row.len() => run.push(row),
                    _ => runs.push((row.len(), vec![row])),
                }
            }
            for (fields, run) in runs {
                let first_row = written;
                written += run.len();
                let cols = match fields == width {
                    true => &spec.cols[..],
                    false => &columns[..fields],
                };
                let stmt = loadfile::load_insert(&spec, &table, cols, run)?;
                let frontend = Frontend {
                    statements: vec![stmt],
                    ..Default::default()
                };
                let run = self.run_statements(frontend, privilege, user, sess, None);
                let first_row = std::cell::Cell::new(Some(first_row));
                for r in exec::LOADED.scope(first_row, run).await? {
                    total += r.affected_rows().unwrap_or(0);
                }
            }
        }
        sess.set_row_count(total as i64);
        Ok(vec![QueryResult::AffectedInfo {
            affected_rows: total,
            info: exec::load_data_info(records, total),
        }])
    }

    /// Run parsed statements: the per-statement privilege checks, session
    /// function rewrites, implicit transactions, materialised-view refreshes and
    /// `ROW_COUNT()` tracking, then execution. Every statement goes through here,
    /// whether parsed from SQL text or built directly (`LOAD DATA`).
    ///
    /// `columns_checked`: a plan's record of its query's column check (see
    /// [`ColumnsChecked`]); `None` checks every time.
    async fn run_statements(
        &self,
        frontend: Frontend,
        privilege: Privilege,
        user: &str,
        sess: &Session,
        columns_checked: Option<&ColumnsChecked>,
    ) -> Result<Vec<QueryResult>> {
        let Frontend {
            statements,
            mut update_modifiers,
            dml_limit,
            delete_ignore,
            extras,
        } = frontend;
        let mut out = Vec::with_capacity(statements.len());
        for stmt in statements {
            // Boxed: a statement is 1.9 KB, and held by value it was copied
            // into each future down to execution -- this one, the attempt and
            // `execute_stmt` -- about half of the 18 KB the attempt's future
            // allocated and copied for every statement.
            let mut stmt = Box::new(stmt);
            storedfn::name_calls(&mut *stmt);
            // Resolve session-backed functions before execution because the
            // stateless evaluator cannot read connection state.
            let database = sess.database();
            // One instant per statement, so every NOW()-family read agrees,
            // and a TIME read as a date is on CURDATE()'s date.
            // A trigger's statements have the instant of the one that fired it.
            let now = match diag::statement_clock() {
                Some((started, _)) if sess.in_trigger() => started,
                _ => predicate::wall_micros(),
            };
            sess.diagnostics()
                .set_clock(now, i64::from(sess.time_zone_offset_minutes()) * 60_000_000);
            if rewrite_session_functions(&mut stmt, sess, &database, now) {
                Box::pin(hexlit::resolve(sess, &mut stmt)).await?;
            }
            // `ORDER BY c` where the select list has `'c'` and `c`: the item
            // MySQL means, or its 1052.
            selectref_resolve(sess, &mut stmt).await?;
            predicate::check_collations(&stmt)?;
            let need = self.check_privileges(&stmt, privilege, user, sess).await?;
            // A write to a view is one to its table from here on.
            let rule = match &*stmt {
                Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_) => {
                    self.write_through_view(
                        &mut stmt,
                        &mut update_modifiers,
                        dml_limit,
                        privilege,
                        user,
                        sess,
                    )
                    .await?
                }
                _ => None,
            };
            if !extras.hints.is_empty() {
                Box::pin(exec::check_index_hints(sess, &extras.hints)).await?;
            }
            if extras.partitions {
                Box::pin(partsel::apply(sess, &mut stmt)).await?;
            }
            // `ONLY_FULL_GROUP_BY`: MySQL's 1055 / 1140 / 3065, after the
            // privilege checks as in MySQL. `ANY_VALUE(x)` is `x` once checked.
            // A prepared statement was checked when it was prepared, under the
            // mode of then (see `Engine::prepared_group_check`).
            if !sess.take_group_checked_at_prepare() && sess.only_full_group_by() {
                if let Err(error) = Box::pin(fullgroup::check(sess, &stmt)).await {
                    // MySQL resolves every name before it looks at the
                    // groups: an unknown one is the error.
                    let query = match &*stmt {
                        Statement::Query(query) => Some(query),
                        Statement::Insert(insert) => insert.source.as_ref(),
                        Statement::CreateTable(create) => create.query.as_ref(),
                        _ => None,
                    };
                    if let Some(query) = query {
                        let names = Box::pin(exec::validate_query_columns(sess, query)).await;
                        if let Err(unknown) = names {
                            if matches!(unknown.mysql_code(), 1054 | 1305) {
                                return Err(Box::pin(self.hide_function(unknown, user, sess)).await);
                            }
                        }
                    }
                    return Err(error);
                }
            }
            fullgroup::strip_any_value_in(&mut stmt);
            // A statement after the first in one query string: the same implicit
            // commit as above, per statement.
            if sess.in_txn() && sess.implicit_commit_allowed() && commits_implicitly(&stmt) {
                sess.commit().await?;
            }
            // A read-only transaction (or session) refuses every write before it
            // runs. It used to accept START TRANSACTION READ ONLY and then let
            // writes through, so only a ROLLBACK undid them.
            if sess.read_only_now() && statement_writes(&stmt) {
                return Err(Error::ReadOnlyTransaction);
            }
            // An autocommit statement that touches a table is its own
            // transaction: it uses up a pending `SET TRANSACTION` access mode.
            // One that touches none (`SELECT 1`, `SELECT @@var`) does not, as
            // in MySQL.
            if statement_writes(&stmt) || !read_relations(&stmt).is_empty() {
                sess.consume_next_access_unless_implicit();
            }
            // Outbound embedding calls are side effects and resource consumers;
            // resolve them only after every statement-level authorization gate.
            aiembed::resolve_stmt(&mut stmt).await?;
            if statement_starts_implicit_transaction(&stmt) {
                sess.begin_implicit_transaction()?;
            }
            // An autocommit statement that reads rows and writes them back
            // (`UPDATE t SET n = n + 1`) runs in its own transaction, so the
            // commit checks that no other session changed those rows since they
            // were read. Without it, two such statements on the same row both
            // read the old value and the second silently overwrote the first.
            // A conflict re-runs the statement on fresh data, as MySQL's row
            // lock would have made it wait for the first; only a statement that
            // keeps losing reports 1213.
            //
            // So does one that fires triggers: a trigger that fails undoes
            // the statement, and what the triggers before it wrote.
            let fires = trigger::fired_by(sess, &stmt).await?;
            // What a trigger runs may not write a table that a statement
            // around it uses.
            if sess.in_trigger() {
                for table in write_targets(&stmt) {
                    if sess.table_in_use(&sess.temp_table(&table).unwrap_or(table.clone())) {
                        return Err(table_used_outside(&table));
                    }
                }
            }
            //
            // And so does one that calls a stored function, which is not to
            // write a table the statement uses either.
            let calls = Box::pin(storedfn::called(sess, &stmt)).await?;
            if calls
                || matches!(
                    *stmt,
                    Statement::CreateTable(_) | Statement::AlterTable { .. }
                )
            {
                storedfn::refuse_in_definition(&stmt)?;
            }
            let _running = calls.then(|| storedfn::run(sess, &stmt, privilege, user));
            let fires = fires || calls;
            let used_tables = match fires {
                true => Some(Box::pin(used_tables(sess, &stmt)).await?),
                false => None,
            };
            let statement_transaction = !sess.in_txn() && (fires || reads_then_writes_rows(&stmt));
            let undo = if fires && sess.in_txn() {
                Some(sess.transaction_checkpoint()?)
            } else {
                None
            };
            // `SQL_CALC_FOUND_ROWS`: every row is made, to be counted, and
            // those of the LIMIT are kept.
            let kept = if extras.calc_found_rows {
                foundrows::take_limit(&mut stmt)?
            } else {
                None
            };
            let counted = foundrows::Counted::of(&stmt);
            let mut attempt: u32 = 0;
            let mut retry_gates = Vec::new();
            let variables = diag::assigned_vars();
            let mut pending = Some(stmt);
            let r = loop {
                let stmt = if statement_transaction {
                    pending.clone().expect("the statement is kept for a retry")
                } else {
                    pending
                        .take()
                        .expect("a statement without a retry runs once")
                };
                let running = self.run_statement_attempt(
                    stmt,
                    sess,
                    need,
                    update_modifiers.as_ref(),
                    dml_limit,
                    delete_ignore,
                    statement_transaction,
                    columns_checked,
                    used_tables.as_deref(),
                );
                let outcome = exec::viewwrite::under(rule.as_ref(), running).await;
                match outcome {
                    Err(Error::Conflict(_))
                        if statement_transaction && attempt < STATEMENT_CONFLICT_RETRIES =>
                    {
                        attempt += 1;
                        if let Some(variables) = &variables {
                            diag::with_user_vars(|vars| vars.clone_from(variables))?;
                        }
                        if retry_gates.is_empty() {
                            let stmt = pending.as_ref().expect("the statement is kept for a retry");
                            let cancel = sess.cancel_token();
                            retry_gates = match self.acquire_retry_gates(stmt, &cancel).await {
                                Ok(gates) => gates,
                                Err(error) => break Err(error),
                            };
                        } else {
                            conflict_backoff(attempt).await;
                        }
                    }
                    outcome => break outcome,
                }
            };
            drop(retry_gates);
            // In a transaction only the statement is undone. (A trigger that
            // ended the transaction has left no checkpoint to go back to.)
            if let Some(checkpoint) = undo {
                let _ = match &r {
                    Ok(_) => sess.release_transaction_checkpoint(checkpoint),
                    Err(_) => sess.rollback_transaction_checkpoint(checkpoint),
                };
            }
            let r = match r {
                Ok(r) => r,
                Err(error) => return Err(Box::pin(self.hide_function(error, user, sess)).await),
            };
            // Track ROW_COUNT(): rows changed by DML, or -1 after a result set
            // (matches MySQL).
            sess.set_row_count(r.affected_rows().map_or(-1, |n| n as i64));
            let r = Box::pin(self.count_found_rows(sess, kept, counted, variables, r)).await?;
            out.push(r);
        }
        Ok(out)
    }

    /// What `stmt` needs `user` to hold, checked before it runs or is
    /// prepared: its tier, the specific privileges on each table it writes,
    /// and the reads. Returns the tier.
    async fn check_privileges(
        &self,
        stmt: &Statement,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Privilege> {
        let need = required_privilege(stmt);
        let effective = self
            .effective_privilege(privilege, user, stmt, sess)
            .await?;
        let definition = match effective < need {
            true => definition_needs(sess, stmt),
            false => None,
        };
        if let Some(needs) = &definition {
            self.authorize_definition(privilege, user, sess, needs)
                .await?;
        }
        let checked = match definition {
            Some(_) => Ok(()),
            None => require_privilege(effective, PrivilegedAction::Statement(need)),
        };
        checked.map_err(|error| {
            // A session with no account (the MCP server's) keeps the
            // tier's message, MySQL's naming an account; so does a
            // read-only node, whose cap is no missing privilege.
            match statement_denial(stmt) {
                Some((privileges, table)) if !user.is_empty() && !self.node_read_only() => {
                    users::table_denied(sess, user, privileges, &table)
                }
                _ => error,
            }
        })?;
        if let Statement::AlterTable {
            name, operations, ..
        } = stmt
        {
            for operation in operations {
                if let sqlparser::ast::AlterTableOperation::RenameTable { table_name } = operation {
                    let old = exec::stored_table_ident(sess, name)?;
                    if !session::is_temp_table_name(&old) {
                        let new = exec::object_ident(sess, table_name)?;
                        self.authorize_rename(privilege, user, &old, &new, sess)
                            .await?;
                    }
                }
            }
        }
        // Fine-grained write enforcement, before the reads as in MySQL
        // (`REPLACE INTO t SELECT ... FROM s` names DELETE on `t` before
        // SELECT on `s`): within the write tier, require the
        // *specific* privilege (INSERT/UPDATE/DELETE) on each target table,
        // not merely "some write". Skipped for Admin/open-auth connections
        // (full access) and for reads/DDL (handled by the tier/Admin gates).
        self.authorize_writes(privilege, user, stmt, sess).await?;
        // Every table the statement reads, column grants included, and then
        // the functions it calls, in MySQL's order.
        if !user.is_empty() {
            self.authorize_reads(user, stmt, sess).await?;
            self.authorize_calls(user, stmt, sess).await?;
        }
        Ok(need)
    }

    /// One attempt at a statement, in its own transaction when
    /// `statement_transaction` (see `run_statements`), committed or rolled
    /// back before it returns.
    ///
    /// Boxed: inlined into `run_statements`, the extra state of the retry loop
    /// grew its future past what small thread stacks hold. And its type ends
    /// here: with all that may run inside a statement it is nested too deep for
    /// the compiler to see through.
    #[allow(clippy::too_many_arguments)]
    fn run_statement_attempt<'a>(
        &'a self,
        stmt: Box<Statement>,
        sess: &'a Session,
        need: Privilege,
        update_modifiers: Option<&'a UpdateModifiers>,
        dml_limit: Option<usize>,
        delete_ignore: bool,
        statement_transaction: bool,
        columns_checked: Option<&'a ColumnsChecked>,
        used_tables: Option<&'a [String]>,
    ) -> Running<'a, QueryResult> {
        Box::pin(self.attempt_statement(
            stmt,
            sess,
            need,
            update_modifiers,
            dml_limit,
            delete_ignore,
            statement_transaction,
            columns_checked,
            used_tables,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn attempt_statement(
        &self,
        stmt: Box<Statement>,
        sess: &Session,
        need: Privilege,
        update_modifiers: Option<&UpdateModifiers>,
        dml_limit: Option<usize>,
        delete_ignore: bool,
        statement_transaction: bool,
        columns_checked: Option<&ColumnsChecked>,
        used_tables: Option<&[String]>,
    ) -> Result<QueryResult> {
        if statement_transaction {
            sess.begin_statement()?;
        }
        // Refreshes and the query that consumes them are one atomic unit.
        // Autocommit uses a temporary transaction; an explicit transaction
        // uses a private checkpoint outside the client's savepoint namespace.
        // Refreshing a stale materialized view is a write; a read-only
        // transaction, and a read-only node (a replica, a cluster follower),
        // read it as last refreshed.
        let stale_matviews = if !sess.read_only_now()
            && !self.node_read_only()
            && catalog::matviews_exist(sess).await
        {
            match self.stale_matviews(&stmt, sess).await {
                Ok(views) => views,
                Err(error) => {
                    if statement_transaction {
                        sess.rollback();
                    }
                    return Err(error);
                }
            }
        } else {
            Vec::new()
        };
        let mut refresh_transaction = false;
        let refresh_checkpoint = if stale_matviews.is_empty() {
            None
        } else if sess.in_txn() {
            match sess.transaction_checkpoint() {
                Ok(checkpoint) => Some(checkpoint),
                Err(error) => {
                    if statement_transaction {
                        sess.rollback();
                    }
                    return Err(error);
                }
            }
        } else {
            sess.begin()?;
            refresh_transaction = true;
            None
        };
        let own_transaction = refresh_transaction || statement_transaction;
        let reads = matches!(*stmt, Statement::Query(_));

        let statement_result: Result<QueryResult> = async {
            // The refresh is the server's upkeep, not the reader's statement:
            // it runs with internal authority, whoever's query found the view
            // stale. With the reader's own privilege its DROP TABLE and CREATE
            // TABLE ... AS needed ADMIN, so every other reader's SELECT failed.
            // It shows the reader nothing new: the view's rows are what its
            // definition selects, refreshed or not, and the reader's right to
            // read the view was checked before this statement got here.
            let _upkeep = (!stale_matviews.is_empty()).then(|| runas::upkeep(sess));
            for table in &stale_matviews {
                self.refresh_matview(table, Privilege::Admin, "", sess)
                    .await?;
            }
            drop(_upkeep);

            // Pessimistic locking, skipped entirely while no session holds
            // an explicit lock. This session, under LOCK TABLES, may use
            // only what it locked; every table it uses that it did not lock
            // is locked for the statement's duration -- what it writes
            // exclusively, what it reads (through views too) shared -- so
            // it waits for another session's lock.
            let mut _guards: Vec<lockmgr::LockGuard> = Vec::new();
            if self.locks.explicit_active() {
                let access = lock_access(sess, &stmt).await?;
                check_own_locks(sess, &stmt, &access, need)?;
                for (t, mode) in transient_locks(sess, &access).await? {
                    _guards.push(
                        lockmgr::transient(&self.locks, &t, mode, &sess.cancel_token()).await?,
                    );
                }
            }
            // Once its own locks are taken: what its triggers run need not
            // wait for them.
            let _used = used_tables.map(|tables| sess.use_tables(tables.to_vec()));
            // The constants this statement reads once are its own.
            let _once = diag::once_scope();
            let result = self
                .execute_stmt(
                    stmt,
                    sess,
                    update_modifiers,
                    dml_limit,
                    delete_ignore,
                    columns_checked,
                )
                .await?;
            // The rows of a query that calls a stored function are read while
            // it can be called, and in the statement's transaction.
            match result {
                QueryResult::Rows(rows) if used_tables.is_some() => {
                    rows.read_all().await.map(QueryResult::Rows)
                }
                result => Ok(result),
            }
        }
        .await;

        match statement_result {
            Ok(result) => {
                let released = match refresh_checkpoint {
                    Some(checkpoint) => sess.release_transaction_checkpoint(checkpoint),
                    None => Ok(()),
                };
                match released {
                    Err(error) => {
                        if own_transaction {
                            sess.rollback();
                        }
                        Err(error)
                    }
                    Ok(()) if own_transaction => sess.commit().await.map(|()| result),
                    Ok(()) => {
                        // The rows it sends are still its work, and can be
                        // stopped: nothing it wrote is committed.
                        let mut result = result;
                        if let (true, QueryResult::Rows(rows)) = (reads, &mut result) {
                            rows.set_cancel(sess.cancel_token());
                        }
                        Ok(result)
                    }
                }
            }
            Err(error) => {
                if own_transaction {
                    sess.rollback();
                } else if let Some(checkpoint) = refresh_checkpoint {
                    sess.rollback_transaction_checkpoint(checkpoint)?;
                }
                Err(error)
            }
        }
    }

    /// Effective privilege for a statement: the global level, raised by any
    /// per-table grant on the statement's target tables. Reads are always
    /// allowed at the global baseline; when a write/DDL target cannot be
    /// determined, the global level is required (deny-safe).
    async fn effective_privilege(
        &self,
        global: Privilege,
        user: &str,
        stmt: &Statement,
        sess: &Session,
    ) -> Result<Privilege> {
        let need = required_privilege(stmt);
        // Fast path: the connection's own privilege already satisfies the
        // statement. Roles and per-table grants only ever *add* privileges, so
        // no grant lookup (a storage read on every statement) is needed here.
        if global >= need {
            return Ok(global);
        }
        // A read-only node grants nothing past what the server gave the
        // connection (see `statement_privilege`), per table neither.
        if self.node_read_only() {
            return Ok(global);
        }
        // Raise the connection's baseline by any roles granted to the user.
        let global = self.account_privilege(global, user, sess).await?;
        if need <= Privilege::Read {
            return Ok(global.max(Privilege::Read));
        }
        let targets = privilege_targets(sess, stmt).await?;
        if targets.is_empty() {
            return Ok(global);
        }
        // The statement is allowed only if every target satisfies `need`, so the
        // effective level is the minimum of per-target max(global, grant). Grants
        // include those inherited from the user's roles.
        let mut eff = Privilege::Admin;
        for t in targets {
            let e = global.max(users::effective_table_grant(sess, user, &t).await?);
            if e < eff {
                eff = e;
            }
        }
        Ok(eff.min(sess.privilege_cap()))
    }

    async fn execute_stmt(
        &self,
        stmt: Box<Statement>,
        sess: &Session,
        update_modifiers: Option<&UpdateModifiers>,
        dml_limit: Option<usize>,
        delete_ignore: bool,
        columns_checked: Option<&ColumnsChecked>,
    ) -> Result<QueryResult> {
        if matches!(
            *stmt,
            Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_)
        ) {
            check_subquery_targets(sess, &stmt).await?;
            exec::viewwrite::prepare(sess, &self.vindex).await?;
        }
        // From here on it is not stopped for its client being gone. A stored
        // function may write.
        if statement_writes(&stmt) || !storedfn::recorded_calls(&stmt).is_empty() {
            sess.cancel_token().writes();
        }
        match *stmt {
            Statement::Query(q) => {
                if query_has_from(&q) {
                    // Resolve columns against the same structured schemas used
                    // by CREATE VIEW and EXPLAIN before execution. The row
                    // evaluator intentionally accepts qualified references on
                    // an unqualified single-table scan, so this preflight is
                    // what prevents an unknown qualifier from degrading into a
                    // unique bare-column match. A plan's query passes it once
                    // per schema (see `ColumnsChecked`).
                    if !columns_checked.is_some_and(|checked| checked.holds(sess)) {
                        let tag = catalog::cache_tag();
                        exec::validate_query_columns(sess, &q).await?;
                        if let Some(checked) = columns_checked {
                            checked.record(tag, sess);
                        }
                    }
                    exec::select(sess, &self.vindex, &q).await
                } else {
                    eval::eval_literal_select(&q).await
                }
            }
            Statement::CreateTable(ct) => {
                Box::pin(exec::create_table(sess, &self.vindex, ct)).await
            }
            Statement::Truncate { table_names, .. } => {
                let name = table_names
                    .first()
                    .map(|t| exec::stored_table_ident(sess, &t.name))
                    .transpose()?
                    .ok_or_else(|| {
                        Error::Catalog(CatalogError::Missing, "empty table name".into())
                    })?;
                exec::truncate(sess, &name).await
            }
            Statement::CreateView {
                name,
                columns,
                query,
                or_replace,
                ..
            } => exec::create_view(sess, &name, &columns, &query, or_replace).await,
            Statement::CreateIndex(ci) => Box::pin(exec::create_index(sess, ci))
                .await
                .map(with_records_info),
            Statement::AlterTable {
                name, operations, ..
            } => {
                let r = Box::pin(exec::alter_table(sess, &name, &operations)).await?;
                for operation in &operations {
                    if let sqlparser::ast::AlterTableOperation::RenameTable { table_name } =
                        operation
                    {
                        let old = exec::object_ident(sess, &name)?;
                        let new = exec::object_ident(sess, table_name)?;
                        sess.rename_held_lock(&old, &new).await?;
                    }
                }
                // A rename alone answers without MySQL's info, as MySQL's does.
                Ok(match operations.as_slice() {
                    [sqlparser::ast::AlterTableOperation::RenameTable { .. }] => r,
                    _ => with_records_info(r),
                })
            }
            Statement::Insert(ins) => {
                let r = exec::insert(sess, &self.vindex, ins).await?;
                self.fire_triggers(sess).await?;
                Ok(r)
            }
            Statement::Update {
                table,
                assignments,
                selection,
                or,
                ..
            } => {
                // `OR IGNORE` is only ever `rewrite_update_ignore`'s spelling of
                // MySQL's `UPDATE IGNORE`; SQLite's other conflict clauses are not
                // MySQL syntax.
                let ignore = match or {
                    None => false,
                    Some(sqlparser::ast::SqliteOnConflict::Ignore) => true,
                    Some(other) => {
                        return Err(Error::Parse(format!("UPDATE {other} is not MySQL syntax")))
                    }
                };
                let order_by = update_modifiers
                    .map(|modifiers| modifiers.order_by.as_slice())
                    .unwrap_or_default();
                let limit = update_modifiers
                    .and_then(|modifiers| modifiers.limit)
                    .or(dml_limit);
                let r = exec::update(
                    sess,
                    &self.vindex,
                    &table,
                    &assignments,
                    selection.as_ref(),
                    order_by,
                    limit,
                    ignore,
                )
                .await?;
                self.fire_triggers(sess).await?;
                Ok(r)
            }
            Statement::Delete(del) => {
                let r = exec::delete(sess, &self.vindex, &del, dml_limit, delete_ignore).await?;
                self.fire_triggers(sess).await?;
                Ok(r)
            }
            Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Table,
                names,
                if_exists,
                temporary,
                ..
            } => {
                // Each name drops the session's temporary table of that name
                // if it has one, the table in the database if not; `DROP
                // TEMPORARY TABLE` drops only temporary tables, as in MySQL.
                // A missing table drops nothing: 1051 names every one.
                let mut targets = Vec::with_capacity(names.len());
                let mut missing = Vec::new();
                for name in names {
                    let client = exec::object_ident(sess, &name)?;
                    match sess.temp_table(&client) {
                        Some(stored) => targets.push((client, stored, true)),
                        None if temporary => missing.push(client),
                        None if !catalog::exists(sess, &client).await? => missing.push(client),
                        None => targets.push((client.clone(), client, false)),
                    }
                }
                let database = sess.database();
                if if_exists {
                    // A note for each, as MySQL raises them.
                    for table in &missing {
                        diag::note(1051, || format!("Unknown table '{database}.{table}'"));
                    }
                } else if !missing.is_empty() {
                    return Err(Error::BadTable(
                        missing
                            .iter()
                            .map(|table| format!("{database}.{table}"))
                            .collect::<Vec<_>>()
                            .join(","),
                    ));
                }
                let dropped: Vec<String> = targets
                    .iter()
                    .filter(|(_, _, temp)| !temp)
                    .map(|(_, stored, _)| stored.clone())
                    .collect();
                exec::refuse_referenced(sess, &dropped, false).await?;
                for (client, stored, temp) in targets {
                    if temp {
                        exec::drop_temp_table_storage(sess, &stored).await?;
                        sess.forget_dropped_temp_table(&client, &stored);
                    } else {
                        exec::drop_table(sess, &stored, true).await?;
                    }
                }
                Ok(QueryResult::Affected(0))
            }
            Statement::Drop {
                object_type: sqlparser::ast::ObjectType::View,
                names,
                if_exists,
                ..
            } => {
                let view_names = names
                    .iter()
                    .map(|name| exec::stored_table_ident(sess, name))
                    .collect::<Result<Vec<_>>>()?;
                for name in &view_names {
                    if catalog::load_view(sess, name).await?.is_none() {
                        if !if_exists {
                            return Err(Error::Catalog(
                                CatalogError::Missing,
                                format!("no such view: {name}"),
                            ));
                        }
                        let database = sess.database();
                        diag::note(1051, || format!("Unknown table '{database}.{name}'"));
                    }
                }
                for name in view_names {
                    exec::drop_view(sess, &name, true).await?;
                }
                Ok(QueryResult::Affected(0))
            }
            Statement::StartTransaction { modes, .. } => {
                release_table_locks_for_transaction(sess);
                let access = modes.iter().rev().find_map(|mode| match mode {
                    sqlparser::ast::TransactionMode::AccessMode(access) => {
                        Some(*access == sqlparser::ast::TransactionAccessMode::ReadOnly)
                    }
                    _ => None,
                });
                sess.begin_with_access(access)?;
                Ok(QueryResult::empty_ok())
            }
            Statement::Commit { chain } => {
                let access = sess.transaction_access();
                sess.commit().await?;
                if chain {
                    chain_transaction(sess, access)?;
                }
                Ok(QueryResult::empty_ok())
            }
            Statement::Rollback { savepoint, chain } => {
                let access = sess.transaction_access();
                match savepoint {
                    Some(name) => sess.rollback_to(&name.value)?,
                    None => sess.rollback(),
                }
                if chain {
                    chain_transaction(sess, access)?;
                }
                Ok(QueryResult::empty_ok())
            }
            Statement::Savepoint { name } => {
                sess.savepoint(&name.value)?;
                Ok(QueryResult::empty_ok())
            }
            Statement::Analyze { table_name, .. } => {
                let name = exec::stored_table_ident(sess, &table_name)?;
                exec::analyze_table(sess, &name).await
            }
            Statement::ReleaseSavepoint { name } => {
                sess.release_savepoint(&name.value)?;
                Ok(QueryResult::empty_ok())
            }
            Statement::ShowTables {
                full, show_options, ..
            } => {
                if let Some(database) = show_options.show_in.and_then(|show| show.parent_name) {
                    exec::selected_database_ident(sess, &database)?;
                }
                let filter = show_options.filter_position.map(|position| match position {
                    sqlparser::ast::ShowStatementFilterPosition::Infix(f)
                    | sqlparser::ast::ShowStatementFilterPosition::Suffix(f) => f,
                });
                exec::show_tables(sess, full, filter.as_ref()).await
            }
            Statement::ShowCreate { obj_type, obj_name } => {
                use sqlparser::ast::ShowCreateObject;
                // MySQL names a routine it does not have without its database.
                let routine = match obj_type {
                    ShowCreateObject::Procedure => Some("PROCEDURE"),
                    ShowCreateObject::Function => Some("FUNCTION"),
                    _ => None,
                };
                let name = match (exec::stored_table_ident(sess, &obj_name), routine) {
                    (Err(Error::UnknownDatabase(_)), Some(kind)) => {
                        let name = obj_name.0.last().map(|ident| ident.value.clone());
                        Err(Error::RoutineMissing(kind, name.unwrap_or_default()))
                    }
                    (name, _) => name,
                }?;
                match obj_type {
                    // A view answers SHOW CREATE TABLE as SHOW CREATE VIEW, as
                    // in MySQL; mysqldump asks for every view this way.
                    ShowCreateObject::Table => match exec::show_create_view(sess, &name).await? {
                        Some(view) => Ok(view),
                        None => Box::pin(exec::show_create_table(sess, &name)).await,
                    },
                    ShowCreateObject::View => match exec::show_create_view(sess, &name).await? {
                        Some(view) => Ok(view),
                        None if catalog::exists(sess, &name).await? => {
                            Err(Error::NotView(format!("{}.{name}", sess.database())))
                        }
                        None => Err(Error::Catalog(
                            CatalogError::Missing,
                            format!("no such table: {name}"),
                        )),
                    },
                    ShowCreateObject::Trigger => exec::show_create_trigger(sess, &name).await,
                    ShowCreateObject::Procedure => {
                        exec::show_create_routine(sess, RoutineKind::Procedure, &name).await
                    }
                    ShowCreateObject::Function => {
                        exec::show_create_routine(sess, RoutineKind::Function, &name).await
                    }
                    ShowCreateObject::Event => {
                        Err(Error::Unsupported("events are not supported".into()))
                    }
                }
            }
            Statement::ShowColumns {
                full, show_options, ..
            } => {
                use sqlparser::ast::ShowStatementFilterPosition as Position;
                let filter = show_options.filter_position.map(|position| match position {
                    Position::Infix(filter) | Position::Suffix(filter) => filter,
                });
                let name = show_options
                    .show_in
                    .and_then(|si| si.parent_name)
                    .ok_or_else(|| {
                        Error::Catalog(
                            CatalogError::Missing,
                            "SHOW COLUMNS requires a table".into(),
                        )
                    })?;
                let name = exec::stored_table_ident(sess, &name)?;
                Box::pin(exec::show_columns(
                    sess,
                    &self.vindex,
                    &name,
                    full,
                    filter.as_ref(),
                ))
                .await
            }
            Statement::ExplainTable { table_name, .. } => {
                let name = exec::stored_table_ident(sess, &table_name)?;
                Box::pin(exec::show_columns(sess, &self.vindex, &name, false, None)).await
            }
            Statement::SetVariable {
                variables, value, ..
            } => {
                Box::pin(self.apply_session_variables(sess, variables, value)).await?;
                Ok(QueryResult::empty_ok())
            }
            // ElyraSQL always uses utf8mb4, so changing its connection encoding
            // to that same fixed charset is an honest no-op. This form commonly
            // shares a comma-separated SET statement with real session settings.
            Statement::SetNames {
                charset_name,
                collation_name,
            } => {
                setvar::check_names(&charset_name, collation_name.as_deref())?;
                Ok(QueryResult::empty_ok())
            }
            Statement::SetNamesDefault {} => Ok(QueryResult::empty_ok()),
            Statement::Use(use_expr) => {
                use sqlparser::ast::Use;
                let database = match use_expr {
                    Use::Database(name) | Use::Schema(name) | Use::Object(name) => {
                        object_name_last(&name).ok_or_else(|| {
                            Error::Catalog(CatalogError::Missing, "empty database name".into())
                        })?
                    }
                    Use::Default => "elyra".into(),
                    other => {
                        return Err(Error::Unsupported(format!(
                            "USE target is not supported: {other}"
                        )))
                    }
                };
                sess.set_database(&database);
                Ok(QueryResult::empty_ok())
            }
            // ElyraSQL is a single logical schema backed by one file. Reporting
            // success for an unconditional `CREATE DATABASE other` would make the
            // caller believe it got an isolated database when every connection
            // still shares `elyra`, so that form is refused. The conditional forms
            // are how tooling asks "make sure this exists" rather than "give me a
            // fresh one" -- Laravel's MigrateCommand, container entrypoints and our
            // own benches all issue `IF NOT EXISTS` -- so they succeed as no-ops,
            // as does naming the database that already exists.
            Statement::CreateDatabase { if_not_exists, .. } => {
                create_database_result(if_not_exists)
            }
            Statement::CreateSchema { if_not_exists, .. } => create_database_result(if_not_exists),
            Statement::Explain { statement, .. } => {
                if let Statement::Query(query) = statement.as_ref() {
                    exec::validate_query_relations(sess, query).await?;
                    exec::validate_query_columns(sess, query).await?;
                }
                exec::explain(sess, &statement).await
            }
            Statement::Drop {
                object_type:
                    sqlparser::ast::ObjectType::Database | sqlparser::ast::ObjectType::Schema,
                if_exists,
                names,
                ..
            } => {
                let target = names.first().and_then(object_name_last);
                drop_database_result(&sess.database(), if_exists, target.as_deref())
            }
            // Session/introspection queries GUI tools and ORMs fire on connect.
            Statement::ShowVariables { filter, global, .. } => {
                exec::show_variables(sess, filter.as_ref(), global)
            }
            Statement::ShowStatus { filter, .. } => exec::show_status(filter.as_ref()),
            Statement::ShowCollation { filter } => exec::show_collation(filter.as_ref()),
            Statement::ShowVariable { variable } => {
                let kw = variable
                    .iter()
                    .map(|i| i.value.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join(" ");
                match kw.as_str() {
                    "warnings" | "errors" => Ok(show_diagnostics(
                        sess.diagnostics(),
                        diag::DiagnosticStatement {
                            count: false,
                            errors: kw == "errors",
                            offset: 0,
                            limit: None,
                        },
                    )),
                    _ if kw.starts_with("table status") => {
                        exec::show_table_status(sess, None).await
                    }
                    _ => Err(Error::Unsupported(format!(
                        "statement not yet implemented: SHOW {kw}"
                    ))),
                }
            }
            other => Err(Error::Unsupported(format!(
                "statement not yet implemented: {other}"
            ))),
        }
    }

    async fn apply_session_variables(
        &self,
        sess: &Session,
        variables: sqlparser::ast::OneOrManyWithParens<sqlparser::ast::ObjectName>,
        values: Vec<sqlparser::ast::Expr>,
    ) -> Result<()> {
        let variables: Vec<_> = variables.into_iter().collect();
        if variables.len() != values.len() {
            return Err(Error::Parse(
                "SET variable and value counts do not match".into(),
            ));
        }
        for (variable, expr) in variables.into_iter().zip(values) {
            let name = session_variable_name(&variable);
            let scope = setvar::Scope::Session;
            setvar::check_target(scope, &name)?;
            let value = match scalar_subquery(&expr) {
                // `SET sql_mode = (SELECT CONCAT(@@sql_mode, ',...'))` is how
                // sqlx opens every connection. The scalar evaluator has no
                // notion of a query, so this ran the whole statement into
                // "a subquery is not supported in this expression" -- and with
                // it, every sqlx application, before its first real query. A
                // subquery
                // in this position is a query like any other: run it, and
                // require the one row and one column MySQL requires.
                Some(query) => self.set_value_from_query(sess, query).await?,
                None if is_default_keyword(&expr) => sess.system_var(&format!("global.{name}")),
                None if storedfn::text_calls(&expr.to_string()) => {
                    let query = exec::parse_query(&format!("SELECT {expr}"))?;
                    self.set_value_from_query(sess, &query).await?
                }
                None => set_expression_value(&expr)?,
            };
            let setting = setvar::check_value(scope, &name, value, sess.system_var(&name))?;
            take_session_setting(sess, &setting).await?;
        }
        Ok(())
    }

    /// `SET` of several variables, or of global ones. As in MySQL, every name
    /// and value is checked, and every value read, before any is set.
    async fn set_variables(
        &self,
        list: Vec<setvar::Assignment>,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<()> {
        use setvar::Scope;
        let variables = || list.iter().filter_map(|a| a.variable.as_ref());
        for (scope, name) in variables() {
            setvar::check_target(*scope, name)?;
        }
        if variables().any(|(scope, _)| *scope != Scope::Session) {
            self.require_variables_admin(privilege, user, sess).await?;
        }
        if variables().any(|(scope, _)| *scope == Scope::Persist) {
            return Err(Error::Unsupported(
                "SET PERSIST: a global value lasts until the server stops; use SET GLOBAL".into(),
            ));
        }
        let uvars = sess.user_vars_snapshot();
        let mut settings = Vec::with_capacity(list.len());
        for assignment in &list {
            let text = exec::substitute_uvars(&assignment.value, &uvars);
            let text = exec::substitute_system_vars(&text, |name| sess.system_var(name));
            let Some((scope, name)) = &assignment.variable else {
                let value = self.scalar_collated(&text, privilege, user, sess).await?;
                settings.push((assignment, Err(value)));
                continue;
            };
            let global = sess.system_var(&format!("global.{name}"));
            let now = match scope {
                Scope::Session => sess.system_var(name),
                _ => global.clone(),
            };
            let value = match spanned_tokens(&text).as_slice() {
                [(SpanTok::Word, _)] if text.trim().eq_ignore_ascii_case("default") => {
                    match scope {
                        Scope::Session => global,
                        _ => setvar::default_value(name).unwrap_or(Value::Null),
                    }
                }
                // A bare word is its own value: `SET autocommit = ON`.
                [(SpanTok::Word, range)] if is_bare_word(&text[range.clone()]) => {
                    Value::Text(text[range.clone()].to_string())
                }
                _ => self.scalar(&text, privilege, user, sess).await?,
            };
            let setting = setvar::check_value(*scope, name, value, now)?;
            settings.push((assignment, Ok(setting)));
        }
        for (assignment, setting) in settings {
            match (setting, &assignment.variable) {
                (Err((value, collation)), _) => {
                    let name = assignment.target.trim_start_matches('@').trim();
                    sess.set_user_var_as(name, value, collation);
                }
                (Ok(setting), Some((Scope::Session, _))) => {
                    take_session_setting(sess, &setting).await?;
                }
                (Ok(setting), _) if setting.is_kept() => self.globals.set(&setting),
                _ => {}
            }
        }
        Ok(())
    }

    /// 1227 unless the account may set global variables.
    async fn require_variables_admin(
        &self,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<()> {
        if self.statement_privilege(privilege, user, sess).await? < Privilege::Admin {
            return Err(Error::SpecificAccessDenied(
                "SUPER or SYSTEM_VARIABLES_ADMIN",
            ));
        }
        Ok(())
    }

    /// Handle the well-known session/introspection queries MySQL drivers send.
    fn intercept_session(&self, sql: &str, sess: &Session) -> Option<QueryResult> {
        let t = sql.trim().trim_end_matches(';').trim();
        if t.len() > 48 {
            return None;
        }
        let lower = t.to_ascii_lowercase();
        // The column is named as the query wrote it.
        let name = t.split_ascii_whitespace().nth(1).unwrap_or_default();

        match lower.as_str() {
            "select @@version_comment limit 1" | "select @@version_comment" => {
                Some(QueryResult::scalar(
                    "@@version_comment",
                    ColumnType::Text,
                    Value::Text("ElyraSQL — MIT licensed, robust SQL server".into()),
                ))
            }
            "select @@version" | "select version()" => Some(QueryResult::scalar(
                name,
                ColumnType::Text,
                Value::Text(elyra_core::SERVER_VERSION.into()),
            )),
            "select database()" | "select schema()" => Some(QueryResult::scalar(
                name,
                ColumnType::Text,
                Value::Text(sess.database()),
            )),
            _ => None,
        }
    }
}

/// The result of a diagnostic statement (see `crate::diag`): the conditions
/// of the last statement, or their count, as MySQL lists them.
fn show_diagnostics(
    diagnostics: &diag::Diagnostics,
    statement: diag::DiagnosticStatement,
) -> QueryResult {
    if statement.count {
        let (name, count) = if statement.errors {
            ("@@session.error_count", diagnostics.error_count())
        } else {
            ("@@session.warning_count", diagnostics.warning_count())
        };
        return QueryResult::scalar(name, ColumnType::UInt, Value::UInt(count));
    }
    let rows: Vec<Vec<Value>> = diagnostics
        .conditions()
        .into_iter()
        .filter(|condition| !statement.errors || condition.level == diag::Level::Error)
        .skip(statement.offset)
        .take(statement.limit.unwrap_or(usize::MAX))
        .map(|condition| {
            vec![
                Value::Text(condition.level.name().into()),
                Value::UInt(u64::from(condition.code)),
                Value::Text(condition.message),
            ]
        })
        .collect();
    let schema = Schema::new(vec![
        elyra_core::ColumnDef::new("Level", ColumnType::Text, false),
        elyra_core::ColumnDef::new("Code", ColumnType::UInt, false),
        elyra_core::ColumnDef::new("Message", ColumnType::Text, false),
    ]);
    QueryResult::Rows(RowStream::literal(schema, rows))
}

/// Whether the parser reads `sql` as `SHOW WARNINGS` or `SHOW ERRORS`.
fn parses_as_show_warnings(sql: &str) -> bool {
    let Ok(statements) = sqlparser::parser::Parser::parse_sql(&MySqlDialect {}, sql) else {
        return false;
    };
    matches!(statements.as_slice(), [Statement::ShowVariable { variable }]
        if variable.len() == 1
            && ["warnings", "errors"]
                .iter()
                .any(|word| variable[0].value.eq_ignore_ascii_case(word)))
}

/// Put the statement's warning count in its info text, which the statement
/// wrote before its rows' warnings were all counted: `Records: 2
/// Duplicates: 0  Warnings: 1`.
fn count_warnings(info: &mut String, warnings: u64) {
    if let Some(at) = info.rfind("Warnings: ") {
        info.truncate(at + "Warnings: ".len());
        info.push_str(&warnings.to_string());
    }
}

/// A prepared statement's text passes and parse, done once (see
/// [`Engine::prepare_plan`]).
#[derive(Clone)]
pub struct PreparedPlan {
    frontend: Frontend,
    params: usize,
    /// Whether it may have a window function, whose arguments MySQL's grammar
    /// limits: checked with a query's own literals put in (`NTILE(2)` is one,
    /// `NTILE('2')` a syntax error of the same plan).
    windows: bool,
    ansi_quotes: bool,
    writes: bool,
    /// For a SELECT: when its column check last passed. Shared by the clones
    /// of a plan, as by the sessions that run it from the plan cache.
    columns_checked: Option<std::sync::Arc<ColumnsChecked>>,
    /// The names `temporal::rewrite` gave select items from the statement's
    /// text, which hold its placeholders (see `temporal::bind_item_names`).
    item_names: std::sync::Arc<[String]>,
}

/// When a plan's query last passed the column check `execute_stmt` runs
/// before a SELECT (`exec::validate_query_columns`): the schema it was
/// checked against, as the catalog cache tags it, and the session's database,
/// which resolves its unqualified table names.
///
/// The check resolves every column reference against the schemas of the
/// tables and views the query names, and a parameter is a literal, never a
/// name: its result is the same for every execution of the plan while that
/// schema and database are. It cost a point lookup by primary key 4.7 of its
/// 18 µs, run again on every execution.
#[derive(Default)]
pub(crate) struct ColumnsChecked(std::sync::Mutex<Option<(catalog::CacheTag, String)>>);

impl ColumnsChecked {
    /// Whether the query passed the check against the schema `sess` reads
    /// now: the current one, through the caches (`schema_cache_ok`: not a
    /// transaction that wrote schema, or began before a schema change), in
    /// the same database.
    ///
    /// Never with temporary tables: a name the query uses may be one of
    /// them, with columns of its own (and the plan is the server's).
    fn holds(&self, sess: &Session) -> bool {
        sess.schema_cache_ok()
            && !sess.has_temp_tables()
            && self
                .0
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|(tag, database)| {
                    *tag == catalog::cache_tag() && sess.database_is(database)
                })
    }

    /// The query passed the check, which read the schema at `tag` (taken
    /// before it): a schema change committed since moved the tag on, so a
    /// later `holds` checks again.
    fn record(&self, tag: catalog::CacheTag, sess: &Session) {
        if sess.may_cache_schema(tag.1) && !sess.has_temp_tables() {
            *self.0.lock().unwrap() = Some((tag, sess.database()));
        }
    }
}

/// A parameter literal (as `COM_STMT_EXECUTE` renders it) as the expression
/// the parser makes of it inside a statement: through the same literal pass
/// (`keep_like_escapes`) and parser. `None` for anything but a literal -- a
/// float rendered as `NaN` or `inf` parses as a column name, and the text
/// path is left to report that as it does.
fn literal_expr(literal: &str) -> Option<sqlparser::ast::Expr> {
    use sqlparser::ast::{Expr, UnaryOperator};
    if let Some(expr) = plain_literal_expr(literal) {
        return Some(expr);
    }
    let escaped = sqllex::keep_like_escapes(literal);
    let text = escaped.as_deref().unwrap_or(literal);
    let expr = Parser::new(&MySqlDialect {})
        .try_with_sql(text)
        .ok()?
        .parse_expr()
        .ok()?;
    let plain = match &expr {
        Expr::Value(_) | Expr::IntroducedString { .. } => true,
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => matches!(expr.as_ref(), Expr::Value(_)),
        _ => false,
    };
    plain.then_some(expr)
}

/// The common literals -- `42`, `-1.50`, `'text'` without a backslash,
/// `NULL` -- as [`literal_expr`]'s parse makes them, without the parser
/// (which costs ~0.4 µs a literal, more than the rest of putting it in the
/// plan). `None` for any other: the parser reads it.
fn plain_literal_expr(literal: &str) -> Option<sqlparser::ast::Expr> {
    use sqlparser::ast::{Expr, UnaryOperator, Value};
    let trimmed = literal.trim_start();
    let (negative, body) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let number = match body.split_once('.') {
        Some((int, frac)) => digits(int) && digits(frac),
        None => digits(body),
    };
    let value = if number {
        Value::Number(body.to_string(), false)
    } else if negative {
        return None;
    } else if body.len() >= 2
        && body.starts_with('\'')
        && body.ends_with('\'')
        && !body.contains('\\')
    {
        let mut text = String::with_capacity(body.len() - 2);
        let mut chars = body[1..body.len() - 1].chars();
        while let Some(c) = chars.next() {
            // Inside, a quote comes doubled; a lone one ends the literal.
            if c == '\'' && chars.next() != Some('\'') {
                return None;
            }
            text.push(c);
        }
        Value::SingleQuotedString(text)
    } else if body.eq_ignore_ascii_case("null") {
        Value::Null
    } else {
        return None;
    };
    let expr = Expr::Value(value);
    Some(if negative {
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr: Box::new(expr),
        }
    } else {
        expr
    })
}

/// What a materialized view runs (see [`Engine::matview_definition`]).
struct MatviewSql {
    /// `CREATE TABLE <name> AS <query>`.
    ctas: String,
    /// The query, as stored and run.
    query: String,
    /// The query, parsed.
    select: Statement,
}

/// `name` as an identifier in SQL text: in backticks, each backtick doubled.
fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// A statement through the text passes and the parse (see
/// `Engine::parse_frontend`).
#[derive(Clone, Default)]
struct Frontend {
    statements: Vec<Statement>,
    update_modifiers: Option<UpdateModifiers>,
    dml_limit: Option<usize>,
    /// `DELETE IGNORE`.
    delete_ignore: bool,
    extras: stmtform::Extras,
}

/// The UPDATE or DELETE in `sql`, a `WITH ... UPDATE` or `WITH ... DELETE`.
pub fn write_after_with(sql: &str) -> Option<&str> {
    ctewrite::split(sql).ok().flatten().map(|at| &sql[at..])
}

/// The query inside `(SELECT ...)` when a SET value is a scalar subquery.
fn scalar_subquery(expr: &sqlparser::ast::Expr) -> Option<&sqlparser::ast::Query> {
    match expr {
        sqlparser::ast::Expr::Subquery(query) => Some(query),
        sqlparser::ast::Expr::Nested(inner) => scalar_subquery(inner),
        _ => None,
    }
}

impl Engine {
    /// Run a scalar subquery used as a SET value and return its single cell.
    async fn set_value_from_query(
        &self,
        sess: &Session,
        query: &sqlparser::ast::Query,
    ) -> Result<Value> {
        let result = exec::select(sess, &self.vindex, query).await?;
        let QueryResult::Rows(mut stream) = result else {
            return Err(Error::Query(
                "subquery in SET must return a result set".into(),
            ));
        };
        // Pull two so a second row is detected without draining a large result.
        let mut rows = stream.next_batch(2).await?;
        if rows.len() != 1 {
            // MySQL: ER_SUBQUERY_NO_1_ROW for many, and NULL for none. A SET
            // value of NULL is almost never what a caller meant, so both are
            // reported rather than silently assigning nothing.
            return Err(Error::Query(format!(
                "subquery in SET must return exactly one row, got {}",
                if rows.is_empty() {
                    "none".to_string()
                } else {
                    "more than one".to_string()
                }
            )));
        }
        let mut row = rows.remove(0);
        if row.len() != 1 {
            return Err(Error::Query(format!(
                "subquery in SET must return exactly one column, got {}",
                row.len()
            )));
        }
        Ok(row.remove(0))
    }
}

fn session_variable_name(variable: &sqlparser::ast::ObjectName) -> String {
    let mut parts = variable
        .0
        .iter()
        .map(|part| part.value.to_ascii_lowercase())
        .collect::<Vec<_>>();
    if parts
        .first()
        .is_some_and(|part| matches!(part.as_str(), "session" | "local"))
    {
        parts.remove(0);
    }
    parts.join(".")
}

/// `DEFAULT` as the value of a `SET`, unquoted.
fn is_default_keyword(expr: &sqlparser::ast::Expr) -> bool {
    matches!(expr, sqlparser::ast::Expr::Identifier(identifier)
        if identifier.quote_style.is_none() && identifier.value.eq_ignore_ascii_case("default"))
}

fn set_expression_value(expr: &sqlparser::ast::Expr) -> Result<Value> {
    // A bare word assigned to a system variable is its value, as in MySQL:
    // `SET autocommit = ON`, `SET character_set_client = utf8mb4`.
    if let sqlparser::ast::Expr::Identifier(identifier) = expr {
        let value = identifier.value.to_ascii_uppercase();
        if matches!(value.as_str(), "ON" | "OFF" | "TRUE" | "FALSE") {
            return Ok(Value::Text(value));
        }
        if identifier.quote_style.is_none() {
            return Ok(Value::Text(identifier.value.clone()));
        }
    }
    eval::eval_expr(expr)
}

/// Whether `word`, the whole value of a variable, stands for itself.
fn is_bare_word(word: &str) -> bool {
    !word.starts_with(|c: char| c.is_ascii_digit())
        && !["null", "true", "false"]
            .iter()
            .any(|literal| word.eq_ignore_ascii_case(literal))
}

/// Set a variable of the session.
async fn take_session_setting(sess: &Session, setting: &setvar::Setting) -> Result<()> {
    if setting.name == "autocommit" {
        sess.set_autocommit(setting.number() == 1).await?;
    } else if setting.sets() {
        sess.take_setting(setting)?;
    } else if setting.is_kept() {
        sess.keep_setting(setting);
    }
    Ok(())
}

/// `RESET PERSIST [[IF EXISTS] name]`: 3615 for a name, a warning with `IF
/// EXISTS`, since no variable is persisted. `None` for anything else.
fn reset_persist(sql: &str) -> Option<Result<()>> {
    let sql = sql.trim().trim_end_matches(';').trim_end();
    let words: Vec<&str> = sql.split_ascii_whitespace().collect();
    let missing = |name: &str| {
        let name = name.trim_matches('`');
        format!("Variable {name} does not exist in persisted config file")
    };
    Some(match words[2..] {
        [] => Ok(()),
        [name] => Err(Error::Raised(3615, missing(name))),
        [a, b, name] if a.eq_ignore_ascii_case("if") && b.eq_ignore_ascii_case("exists") => {
            diag::warning(3615, || missing(name));
            Ok(())
        }
        _ => return None,
    })
}

/// The table of `ALTER TABLE t {DISABLE|ENABLE} KEYS`, unquoted, or `None`.
fn alter_table_keys(sql: &str) -> Option<String> {
    let body = sql.trim().trim_end_matches(';').trim_end();
    let low = body.to_ascii_lowercase();
    let without = low.strip_suffix("keys")?.trim_end();
    let without = without
        .strip_suffix("disable")
        .or_else(|| without.strip_suffix("enable"))?
        .trim_end();
    let name = without
        .strip_prefix("alter")?
        .trim_start()
        .strip_prefix("table")?;
    if !name.starts_with(char::is_whitespace) {
        return None;
    }
    // The original spelling (case) of the name, quotes and all: `name` is a
    // slice of `low`, and lowercasing ASCII keeps every byte offset.
    let start = name.as_ptr() as usize - low.as_ptr() as usize;
    let original = body[start..start + name.len()].trim();
    if original.is_empty() {
        return None;
    }
    Some(original.to_string())
}

/// `SET [SESSION | LOCAL | GLOBAL] TRANSACTION <characteristic> [, <characteristic>]`,
/// where a characteristic is `ISOLATION LEVEL <level>`, `READ ONLY` or `READ
/// WRITE`. `session` is false for the unscoped form, which MySQL aims at the
/// next transaction only. sqlparser does not accept MySQL's spellings of these,
/// so they are read here. `None` when the statement is not this form at all.
struct TransactionCharacteristics {
    session: bool,
    global: bool,
    isolation: Option<String>,
    read_only: Option<bool>,
}

fn set_transaction_characteristics(sql: &str) -> Option<Result<TransactionCharacteristics>> {
    let sql = sql.trim().trim_end_matches(';').trim();
    let mut words = sql.split_ascii_whitespace();
    if !words.next()?.eq_ignore_ascii_case("set") {
        return None;
    }
    let mut word = words.next()?;
    let session = word.eq_ignore_ascii_case("session") || word.eq_ignore_ascii_case("local");
    let global = word.eq_ignore_ascii_case("global");
    if session || global {
        word = words.next()?;
    }
    if !word.eq_ignore_ascii_case("transaction") {
        return None;
    }
    let rest = words.collect::<Vec<_>>().join(" ");
    let mut characteristics = TransactionCharacteristics {
        session,
        global,
        isolation: None,
        read_only: None,
    };
    for part in rest.split(',') {
        let part = part.split_ascii_whitespace().collect::<Vec<_>>();
        let upper: Vec<String> = part.iter().map(|w| w.to_ascii_uppercase()).collect();
        let upper: Vec<&str> = upper.iter().map(String::as_str).collect();
        match upper.as_slice() {
            ["READ", "ONLY"] => characteristics.read_only = Some(true),
            ["READ", "WRITE"] => characteristics.read_only = Some(false),
            ["ISOLATION", "LEVEL", level @ ..] if !level.is_empty() => {
                characteristics.isolation = Some(part[2..].join(" "));
            }
            _ => {
                return Some(Err(Error::Parse(format!(
                    "SET TRANSACTION: expected ISOLATION LEVEL, READ ONLY or READ WRITE, \
                     found `{}`",
                    part.join(" ")
                ))))
            }
        }
    }
    Some(Ok(characteristics))
}

/// The access mode of `START TRANSACTION [<mode> [, <mode>]]`, where a mode is
/// `READ ONLY`, `READ WRITE` or `WITH CONSISTENT SNAPSHOT`: `Some(Ok(None))`
/// when none is given. `None` when the text is not this statement.
fn start_transaction_modes(sql: &str) -> Option<Result<Option<bool>>> {
    let sql = sql.trim().trim_end_matches(';').trim();
    let mut words = sql.split_ascii_whitespace();
    if !words.next()?.eq_ignore_ascii_case("start")
        || !words.next()?.eq_ignore_ascii_case("transaction")
    {
        return None;
    }
    let rest = words.collect::<Vec<_>>().join(" ");
    let mut access = None;
    for part in rest.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let upper = part
            .split_ascii_whitespace()
            .map(str::to_ascii_uppercase)
            .collect::<Vec<_>>()
            .join(" ");
        match upper.as_str() {
            "READ ONLY" => access = Some(true),
            "READ WRITE" => access = Some(false),
            "WITH CONSISTENT SNAPSHOT" => {}
            _ => {
                return Some(Err(Error::Parse(format!(
                    "START TRANSACTION: expected READ ONLY, READ WRITE or WITH \
                     CONSISTENT SNAPSHOT, found `{part}`"
                ))))
            }
        }
    }
    Some(Ok(access))
}

/// Statements MySQL commits the open transaction before, by their opening
/// words: DDL (except on temporary tables), account statements, `LOCK
/// TABLES`, table maintenance, and starting a new transaction. `REFRESH
/// MATERIALIZED VIEW` -- ElyraSQL's own, rewriting a table's rows rather than
/// its definition -- stays inside the transaction, like the DML it amounts to.
fn text_commits_implicitly(head: &str) -> bool {
    if head.starts_with("create temporary") || head.starts_with("drop temporary") {
        return false;
    }
    [
        "create ",
        "drop ",
        "alter ",
        "rename ",
        "truncate",
        "grant ",
        "revoke ",
        "set password",
        "set default role",
        "lock table",
        "flush ",
        "analyze ",
        "optimize ",
        "repair ",
        "check table",
        "begin",
        "start transaction",
    ]
    .iter()
    .any(|prefix| head.starts_with(prefix))
}

/// [`text_commits_implicitly`] for a parsed statement.
fn commits_implicitly(stmt: &Statement) -> bool {
    match stmt {
        Statement::CreateTable(ct) => !ct.temporary,
        Statement::Drop { temporary, .. } => !temporary,
        Statement::CreateView { .. }
        | Statement::CreateIndex(_)
        | Statement::CreateFunction(_)
        | Statement::CreateProcedure { .. }
        | Statement::CreateTrigger { .. }
        | Statement::CreateDatabase { .. }
        | Statement::CreateSchema { .. }
        | Statement::AlterTable { .. }
        | Statement::AlterView { .. }
        | Statement::AlterIndex { .. }
        | Statement::DropFunction { .. }
        | Statement::DropProcedure { .. }
        | Statement::DropTrigger { .. }
        | Statement::Truncate { .. }
        | Statement::Analyze { .. }
        | Statement::Grant { .. }
        | Statement::Revoke { .. }
        | Statement::StartTransaction { .. } => true,
        _ => false,
    }
}

/// Whether `stmt` writes: data, schema, or row locks for update. In a read-only
/// transaction these are refused before they run (MySQL 1792), whether or not
/// they would have changed anything. `SELECT ... FOR SHARE` is allowed, as in
/// MySQL. DDL is refused too: here it is part of the open transaction rather
/// than committing it implicitly, so it would be a write inside it.
fn statement_writes(stmt: &Statement) -> bool {
    match stmt {
        Statement::Query(q) => q
            .locks
            .iter()
            .any(|lock| lock.lock_type == sqlparser::ast::LockType::Update),
        Statement::Insert(_)
        | Statement::Update { .. }
        | Statement::Delete(_)
        | Statement::Merge { .. }
        | Statement::CreateTable(_)
        | Statement::CreateView { .. }
        | Statement::CreateIndex(_)
        | Statement::CreateFunction(_)
        | Statement::CreateProcedure { .. }
        | Statement::CreateTrigger { .. }
        | Statement::AlterTable { .. }
        | Statement::AlterView { .. }
        | Statement::AlterIndex { .. }
        | Statement::Drop { .. }
        | Statement::DropFunction { .. }
        | Statement::DropProcedure { .. }
        | Statement::DropTrigger { .. }
        | Statement::Truncate { .. } => true,
        _ => false,
    }
}

/// Statements handled as text before parsing that write -- refused in a
/// read-only transaction before they are dispatched.
fn text_statement_writes(head: &str) -> bool {
    [
        "insert",
        "replace",
        "update",
        "delete",
        "create ",
        "drop ",
        "alter ",
        "rename ",
        "truncate",
        "load data",
        "grant ",
        "revoke ",
        "set default role",
        "refresh materialized",
    ]
    .iter()
    .any(|prefix| head.starts_with(prefix))
}

/// A target of `SELECT ... INTO`: a session `@variable`, or (inside a stored
/// procedure) a local.
#[derive(Debug, Clone, PartialEq)]
enum IntoTarget {
    User(String),
    Local(String),
}

/// Whether a statement whose first letters, in lower case, are `head` is a
/// query [`split_select_into`] reads.
fn starts_query(head: &str) -> bool {
    ["select", "table", "values", "with"]
        .iter()
        .any(|word| head.starts_with(word))
}

/// Split `SELECT ... INTO a [, @b ...] ...` into the query without the INTO
/// clause and its targets. MySQL accepts the clause after the select list or at
/// the end; either way it is the top-level `INTO`, outside literals, comments
/// and subqueries. `None` when the statement has no such clause, or it is
/// `INTO OUTFILE`/`DUMPFILE`.
fn split_select_into(sql: &str) -> Option<Result<(String, Vec<IntoTarget>)>> {
    use crate::sqllex::{find_top_level, keyword_at};
    let sql = sql.trim().trim_end_matches(';').trim_end();
    if !["select", "table", "values", "with"]
        .iter()
        .any(|word| keyword_at(sql, 0, word))
    {
        return None;
    }
    // `WITH ... INSERT INTO t`, which the parse refuses.
    if !matches!(ctewrite::split(sql), Ok(None)) {
        return None;
    }
    let into = find_top_level(sql, |s, c| keyword_at(s, c.index, "into"))?;
    let bytes = sql.as_bytes();
    let skip_ws = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let ident = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$';
    let mut at = skip_ws(into + "into".len());
    if keyword_at(sql, at, "outfile") || keyword_at(sql, at, "dumpfile") {
        return None;
    }
    let mut targets = Vec::new();
    loop {
        let user = bytes.get(at) == Some(&b'@');
        if user && bytes.get(at + 1) == Some(&b'@') {
            return Some(Err(Error::Parse(
                "SELECT ... INTO: a system variable cannot be a target".into(),
            )));
        }
        let start = if user { at + 1 } else { at };
        let mut end = start;
        while bytes
            .get(end)
            .is_some_and(|c| ident(c) || (user && *c == b'.'))
        {
            end += 1;
        }
        if end == start {
            return Some(Err(Error::Parse(
                "SELECT ... INTO: expected a variable".into(),
            )));
        }
        let name = sql[start..end].to_string();
        targets.push(if user {
            IntoTarget::User(name)
        } else {
            IntoTarget::Local(name)
        });
        let next = skip_ws(end);
        if bytes.get(next) == Some(&b',') {
            at = skip_ws(next + 1);
            continue;
        }
        let query = format!("{} {}", sql[..into].trim_end(), sql[end..].trim_start());
        return Some(Ok((query.trim().to_string(), targets)));
    }
}

/// How many times an autocommit statement that lost a write conflict is re-run
/// before 1213 is reported. Each retry reads fresh data; it loses again only if
/// yet another session committed to the same rows in between.
const STATEMENT_CONFLICT_RETRIES: u32 = 64;

/// A short, growing, jittered pause before re-running a statement that lost a
/// write conflict again while holding its retry gates (see
/// [`Engine::acquire_retry_gates`]): only first attempts compete with it then.
async fn conflict_backoff(attempt: u32) {
    use std::hash::{BuildHasher, Hasher};
    let ceiling_us = 50u64 << attempt.min(6); // 100 us .. 3.2 ms
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u32(attempt);
    let jitter_us = hasher.finish() % ceiling_us;
    tokio::time::sleep(std::time::Duration::from_micros(ceiling_us / 2 + jitter_us)).await;
}

/// Whether an autocommit statement reads rows and writes back values derived
/// from them, and so must run as a transaction to notice a concurrent write to
/// the same rows. A plain `INSERT` only adds rows, and its write already fails
/// on a duplicate key, so it keeps the faster path.
fn reads_then_writes_rows(statement: &Statement) -> bool {
    match statement {
        Statement::Update { .. } | Statement::Delete(_) => true,
        Statement::Insert(insert) => insert.replace_into || insert.ignore || insert.on.is_some(),
        _ => false,
    }
}

fn statement_starts_implicit_transaction(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::Query(_)
            | Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete(_)
    )
}

/// A statement whose expressions are evaluated as it runs, never stored.
fn runs_now(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::Query(_)
            | Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete(_)
    )
}

/// Give every `||` in `node` its meaning: logical `OR` by default, `CONCAT`
/// under `PIPES_AS_CONCAT` (`concat`). sqlparser parses both as one operator,
/// which the evaluator concatenates, so in the default mode it becomes `OR`.
///
/// Every expression is reached, a view's query, a `CHECK`, a `DEFAULT` and a
/// generated column included: MySQL fixes the meaning when it parses the
/// statement, in the mode of the moment, and stores `(a or b)` or
/// `concat(a,b)`. Only the statements that run now, which need no
/// `CONCAT`, are left to the evaluator under `PIPES_AS_CONCAT`.
pub(crate) fn rewrite_pipes<V: sqlparser::ast::VisitMut>(node: &mut V, concat: bool) {
    use sqlparser::ast::{BinaryOperator, Expr};
    let _ = sqlparser::ast::visit_expressions_mut(node, |e| {
        if let Expr::BinaryOp {
            left,
            op: op @ BinaryOperator::StringConcat,
            right,
        } = e
        {
            if concat {
                let null = || Box::new(Expr::Value(sqlparser::ast::Value::Null));
                let args = vec![
                    *std::mem::replace(left, null()),
                    *std::mem::replace(right, null()),
                ];
                *e = sessfn::call_expr("concat", args);
            } else {
                *op = BinaryOperator::Or;
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

/// MySQL's character set introducers on string literals: `_binary 'x'` is the
/// bytes of `'x'`, and `_utf8mb4 'x'` (or `_utf8mb3`, `_utf8`) the string as
/// it is, which every string here already is. mysqldump writes every BLOB
/// value as `_binary '...'`, and the evaluator took neither form.
///
/// A hex or bit literal without one is marked for [`hexlit::resolve`]; `true`
/// when there is any.
pub(crate) fn rewrite_introducers<V: sqlparser::ast::VisitMut>(stmt: &mut V) -> bool {
    use sqlparser::ast::{Expr, Value as SqlValue};
    let mut marked = false;
    let _ = sqlparser::ast::visit_expressions_mut(stmt, |e| {
        if hexlit::mark(e) {
            marked = true;
        } else if let Expr::IntroducedString { introducer, value } = e {
            let replacement = match (introducer.to_ascii_lowercase().as_str(), &*value) {
                ("_binary", SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s)) => {
                    let hex: String = s.bytes().map(|b| format!("{b:02x}")).collect();
                    Some(SqlValue::HexStringLiteral(hex))
                }
                ("_binary", SqlValue::HexStringLiteral(_)) => Some(value.clone()),
                ("_utf8mb4" | "_utf8mb3" | "_utf8", SqlValue::HexStringLiteral(hex)) => {
                    let text = hexlit::bytes(hex).and_then(|b| String::from_utf8(b).ok());
                    // Bytes that are no text stay, for `hexlit` to refuse.
                    marked |= text.is_none();
                    text.map(SqlValue::SingleQuotedString)
                }
                ("_utf8mb4" | "_utf8mb3" | "_utf8", _) => Some(value.clone()),
                _ => None,
            };
            if let Some(value) = replacement {
                *e = Expr::Value(value);
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    marked
}

/// sqlparser accepts one SET assignment at a time, while MySQL accepts a
/// comma-separated list (including `SET NAMES ..., SESSION sql_mode = ...`).
/// Split only top-level commas so commas inside mode strings, function calls,
/// and parenthesized tuple assignments remain intact.
fn rewrite_multi_set(sql: &str) -> Option<String> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if !trimmed
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("set"))
    {
        return None;
    }
    let rest = trimmed.get(3..)?;
    if rest
        .chars()
        .next()
        .is_some_and(|character| !character.is_ascii_whitespace())
    {
        return None;
    }
    let rest = rest.trim_start();
    let assignments = split_top_level(rest, ',');
    (assignments.len() > 1).then(|| {
        assignments
            .into_iter()
            .map(|assignment| format!("SET {}", assignment.trim()))
            .collect::<Vec<_>>()
            .join("; ")
    })
}

/// Normalize MySQL's `SET @@session.variable = value` spelling to the
/// `SET SESSION variable = value` form sqlparser accepts. Do this before
/// system-variable expression substitution so the assignment target remains a
/// variable rather than becoming its current literal value.
fn rewrite_atat_session_set(sql: &str) -> Option<String> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if !trimmed
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("set"))
    {
        return None;
    }
    let rest = trimmed.get(3..)?.trim_start();
    let after_atat = rest.strip_prefix("@@")?;
    let variable = if after_atat
        .get(..8)
        .is_some_and(|scope| scope.eq_ignore_ascii_case("session."))
    {
        after_atat.get(8..)?
    } else if after_atat
        .get(..6)
        .is_some_and(|scope| scope.eq_ignore_ascii_case("local."))
    {
        after_atat.get(6..)?
    } else {
        after_atat
    };
    Some(format!("SET {variable}"))
}

/// In ANSI_QUOTES mode, MySQL treats double quotes as identifier delimiters.
/// sqlparser's MySQL dialect does not expose that mode, so normalize those
/// delimiters to its always-supported backtick form before parsing.
fn rewrite_ansi_quoted_identifiers(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\'' | '`' => index = exec::copy_quoted_segment(&chars, index, &mut out),
            '"' => {
                out.push('`');
                index += 1;
                while index < chars.len() {
                    let character = chars[index];
                    if character == '"' {
                        if chars.get(index + 1) == Some(&'"') {
                            out.push_str("``");
                            index += 2;
                            continue;
                        }
                        out.push('`');
                        index += 1;
                        break;
                    }
                    out.push(character);
                    index += 1;
                }
            }
            character => {
                out.push(character);
                index += 1;
            }
        }
    }
    out
}

/// Minimum privilege required to run a statement.
/// SQL truthiness for procedure IF/WHILE conditions.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        other => other.as_f64().map(|n| n != 0.0).unwrap_or(true),
    }
}

/// Resolve both variable kinds in a procedure-body expression: session
/// `@user` variables from the session (`@x` -> its value, unset -> NULL), then
/// procedure-local `DECLARE`d names and parameters from `env`. The two token
/// shapes are disjoint (`@name` vs a bare identifier), and `@@system` variables
/// are left for the dispatcher. This is what lets a body read a `@var` the
/// caller set and accumulate into one across loop iterations. The condition and
/// SET/DECLARE right-hand sides evaluate directly (not via `execute_as`, which
/// resolves `@vars` itself), so they need this pre-pass.
fn subst_proc(
    sql: &str,
    env: &std::collections::HashMap<String, Value>,
    types: &std::collections::HashMap<String, vartype::VarType>,
    sess: &Session,
) -> String {
    let sql = exec::substitute_uvars(sql, &sess.user_vars_snapshot());
    // `@@name` reads the session's variable, as it does outside a body -- the
    // routine's sql_mode for `@@sql_mode` -- and before the body's variables
    // are put in, so that a parameter or local named `sql_mode` is not.
    // An expression the body evaluates itself (`SET x = @@sql_mode`) used to
    // read the server default.
    let sql = if sql.contains("@@") {
        exec::substitute_system_vars(&sql, |name| sess.system_var(name))
    } else {
        sql
    };
    exec::substitute_typed_vars(&sql, env, types)
}

fn object_name_last(name: &sqlparser::ast::ObjectName) -> Option<String> {
    name.0.last().map(|i| i.value.clone())
}

/// `CREATE DATABASE`/`SCHEMA` against a server that has exactly one database.
///
/// `IF NOT EXISTS` asks for the database to *be there*, which it already is, so
/// it is an honest no-op — and it is the form tooling uses (Laravel's
/// `MigrateCommand`, container entrypoints, our own benches). An unconditional
/// `CREATE DATABASE` asks for a *new, empty* database, which this server cannot
/// give, so refusing beats silently sharing `elyra`.
fn create_database_result(if_not_exists: bool) -> Result<QueryResult> {
    if if_not_exists {
        return Ok(QueryResult::empty_ok());
    }
    Err(Error::Unsupported(
        "CREATE DATABASE is not supported; ElyraSQL uses the single `elyra` database \
         (use CREATE DATABASE IF NOT EXISTS to make this a no-op)"
            .into(),
    ))
}

/// `DROP DATABASE`/`SCHEMA` under the single-database model.
///
/// Every table lives in one database. A connection may select it under any
/// name -- `elyra`, or the application's own (`USE app_test`, a `DB_DATABASE`),
/// which the catalog then reports as the table schema, as Laravel expects.
/// Dropping a name that is this connection's name for it, or `elyra`, would
/// drop every table, and is refused. Any other name holds nothing: it is MySQL's
/// 1008 *database doesn't exist*, or a no-op with `IF EXISTS`. That used to be
/// "not supported", which read as if something were there that could not be
/// removed.
fn drop_database_result(
    current: &str,
    if_exists: bool,
    target: Option<&str>,
) -> Result<QueryResult> {
    let target = target.unwrap_or_default();
    let holds_every_table = [current, "elyra", "information_schema"]
        .iter()
        .any(|name| name.eq_ignore_ascii_case(target));
    if holds_every_table {
        return Err(Error::Unsupported(format!(
            "DROP DATABASE `{target}`: on this connection that names ElyraSQL's single \
             database, which holds every table; drop the tables instead"
        )));
    }
    if if_exists {
        return Ok(QueryResult::empty_ok());
    }
    Err(Error::DatabaseMissing(target.to_string()))
}

#[cfg(test)]
mod database_ddl_tests {
    use super::{create_database_result, drop_database_result};

    #[test]
    fn conditional_create_is_a_no_op() {
        assert!(create_database_result(true).is_ok());
        assert!(create_database_result(false).is_err());
    }

    #[test]
    fn conditional_drop_spares_everything_but_the_live_database() {
        assert!(drop_database_result("elyra", true, Some("scratch")).is_ok());
        assert!(drop_database_result("elyra", true, Some("ELYRA")).is_err());
        assert!(drop_database_result("elyra", false, Some("scratch")).is_err());
    }

    /// A name that holds nothing is MySQL's 1008, not "unsupported"; the
    /// connection's own alias and `elyra` hold every table and are refused.
    #[test]
    fn dropping_a_name_that_holds_nothing_says_it_does_not_exist() {
        let missing = drop_database_result("elyra", false, Some("probe_ro"))
            .err()
            .expect("a missing database cannot be dropped");
        assert_eq!(missing.mysql_code(), 1008);
        assert_eq!(
            missing.to_string(),
            "Can't drop database 'probe_ro'; database doesn't exist"
        );
        for (current, target) in [
            ("app_test", "app_test"),
            ("app_test", "APP_TEST"),
            ("app_test", "elyra"),
            ("elyra", "information_schema"),
        ] {
            for if_exists in [true, false] {
                let refused = drop_database_result(current, if_exists, Some(target))
                    .err()
                    .unwrap_or_else(|| panic!("{current}: DROP {target} must be refused"));
                assert_eq!(refused.mysql_code(), 1235, "{current}: {target}");
            }
        }
    }
}

#[cfg(test)]
mod describe_wildcard_tests {
    use super::{Engine, Privilege};

    #[tokio::test]
    async fn qualified_wildcard_metadata_uses_the_bound_relation() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        engine
            .execute(
                "CREATE TABLE TABLES (stored_id INT PRIMARY KEY, stored_label VARCHAR(16))",
                Privilege::Admin,
                &session,
            )
            .await
            .unwrap();

        let schema = engine
            .describe_query(
                "SELECT information_schema.TABLES.*
                 FROM information_schema.TABLES
                 JOIN TABLES ON TABLES.stored_id = 1
                 WHERE information_schema.TABLES.TABLE_NAME = ?",
                &session,
            )
            .await
            .unwrap();
        let names = schema
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "TABLE_SCHEMA",
                "TABLE_NAME",
                "TABLE_TYPE",
                "ENGINE",
                "TABLE_ROWS",
                "DATA_LENGTH",
                "INDEX_LENGTH",
                "TABLE_COMMENT",
                "TABLE_COLLATION",
                "AUTO_INCREMENT",
                "CREATE_OPTIONS",
            ]
        );

        let schema = engine
            .describe_query("SELECT elyra.t.* FROM elyra.TABLES AS t", &session)
            .await
            .unwrap();
        assert_eq!(
            schema
                .columns
                .iter()
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>(),
            ["stored_id", "stored_label"]
        );

        assert!(engine
            .describe_query(
                "SELECT def.information_schema.TABLES.*
                     FROM def.information_schema.TABLES",
                &session,
            )
            .await
            .is_none());
    }

    #[tokio::test]
    async fn logical_join_shapes_decline_physical_static_metadata() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        for sql in [
            "CREATE TABLE describe_l (id INT PRIMARY KEY, lval VARCHAR(8))",
            "CREATE TABLE describe_r (id INT PRIMARY KEY, rval VARCHAR(8))",
        ] {
            engine
                .execute(sql, Privilege::Admin, &session)
                .await
                .unwrap();
        }

        for sql in [
            "SELECT * FROM describe_l JOIN describe_r USING(id)",
            "SELECT * FROM describe_l NATURAL JOIN describe_r",
            "SELECT * FROM describe_l RIGHT JOIN describe_r USING(id)",
        ] {
            assert!(
                engine.describe_query(sql, &session).await.is_none(),
                "{sql} must not advertise its uncoalesced physical columns"
            );
        }
    }
}

/// Collect the column names referenced by an expression. Returns `false` if it
/// hits a node it doesn't understand (so the caller can be deny-safe).
fn collect_col_refs(e: &sqlparser::ast::Expr, out: &mut Vec<String>) -> bool {
    use sqlparser::ast::Expr::*;
    match e {
        Identifier(i) => {
            out.push(i.value.clone());
            true
        }
        CompoundIdentifier(parts) => {
            if let Some(last) = parts.last() {
                out.push(last.value.clone());
            }
            true
        }
        Value(_) => true,
        Nested(inner)
        | UnaryOp { expr: inner, .. }
        | Cast { expr: inner, .. }
        | IsNull(inner)
        | IsNotNull(inner) => collect_col_refs(inner, out),
        BinaryOp { left, right, .. } => collect_col_refs(left, out) && collect_col_refs(right, out),
        Between {
            expr, low, high, ..
        } => {
            collect_col_refs(expr, out) && collect_col_refs(low, out) && collect_col_refs(high, out)
        }
        InList { expr, list, .. } => {
            collect_col_refs(expr, out) && list.iter().all(|x| collect_col_refs(x, out))
        }
        Like { expr, pattern, .. } | ILike { expr, pattern, .. } => {
            collect_col_refs(expr, out) && collect_col_refs(pattern, out)
        }
        Function(f) => {
            use sqlparser::ast::{
                FunctionArg, FunctionArgExpr, FunctionArgumentClause, FunctionArguments, WindowType,
            };
            // What a window sorts by shows in its values.
            if let Some(WindowType::WindowSpec(spec)) = &f.over {
                if !collect_window_refs(spec, out) {
                    return false;
                }
            }
            if let FunctionArguments::List(list) = &f.args {
                for a in &list.args {
                    match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(x))
                        | FunctionArg::Named {
                            arg: FunctionArgExpr::Expr(x),
                            ..
                        } => {
                            if !collect_col_refs(x, out) {
                                return false;
                            }
                        }
                        // A `*` argument (COUNT(*)) references no specific column.
                        FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => {}
                        _ => return false,
                    }
                }
                // Nor does the order leave the values out: `GROUP_CONCAT(id
                // ORDER BY secret)`.
                list.clauses.iter().all(|clause| match clause {
                    FunctionArgumentClause::OrderBy(order) => {
                        order.iter().all(|o| collect_col_refs(&o.expr, out))
                    }
                    FunctionArgumentClause::Separator(_)
                    | FunctionArgumentClause::IgnoreOrRespectNulls(_) => true,
                    _ => false,
                }) && f.filter.is_none()
                    && f.within_group.is_empty()
                    && matches!(f.parameters, FunctionArguments::None)
            } else {
                false
            }
        }
        Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            if let Some(o) = operand {
                if !collect_col_refs(o, out) {
                    return false;
                }
            }
            for c in conditions {
                if !collect_col_refs(c, out) {
                    return false;
                }
            }
            for r in results {
                if !collect_col_refs(r, out) {
                    return false;
                }
            }
            if let Some(er) = else_result {
                return collect_col_refs(er, out);
            }
            true
        }
        _ => false, // unknown node: be conservative
    }
}

/// [`collect_col_refs`] of a window: its frame names no column.
fn collect_window_refs(spec: &sqlparser::ast::WindowSpec, out: &mut Vec<String>) -> bool {
    spec.partition_by
        .iter()
        .chain(spec.order_by.iter().map(|order| &order.expr))
        .all(|expr| collect_col_refs(expr, out))
}

/// Allocation-free ASCII case-insensitive substring search.
fn contains_ci(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    !needle.is_empty()
        && haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Case-insensitive replace of `needle` where it is code (used to normalize
/// `LOCK IN SHARE MODE`): not inside a string, quoted identifier or comment.
/// It used to replace everywhere, so `INSERT ... VALUES ('lock in share
/// mode')` stored `for share`.
fn replace_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() {
        return haystack.to_owned();
    }
    let code: Vec<usize> = sqllex::code_bytes(haystack).map(|c| c.index).collect();
    // A match is code when its bytes are a run of code bytes.
    let in_code = |at: usize| {
        code.binary_search(&at).is_ok_and(|k| {
            code.get(k + needle_bytes.len() - 1) == Some(&(at + needle_bytes.len() - 1))
        })
    };
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0;
    let mut from = 0;
    while let Some(pos) = haystack.as_bytes()[from..]
        .windows(needle_bytes.len())
        .position(|window| window.eq_ignore_ascii_case(needle_bytes))
    {
        let at = from + pos;
        if !in_code(at) {
            from = at + 1;
            continue;
        }
        out.push_str(&haystack[i..at]);
        out.push_str(replacement);
        i = at + needle.len();
        from = i;
    }
    out.push_str(&haystack[i..]);
    out
}

fn rewrite_odd_0x_literals(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut insertions = Vec::new();
    let mut quote = None;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if let Some(delimiter) = quote {
            if byte == b'\\' && delimiter != b'`' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if byte == delimiter {
                if bytes.get(i + 1) == Some(&delimiter) {
                    i += 2;
                    continue;
                }
                quote = None;
            }
            i += 1;
            continue;
        }
        if matches!(byte, b'\'' | b'"' | b'`') {
            quote = Some(byte);
            i += 1;
            continue;
        }

        let has_prefix = byte == b'0'
            && bytes
                .get(i + 1)
                .is_some_and(|next| matches!(next, b'x' | b'X'))
            && i.checked_sub(1)
                .and_then(|previous| bytes.get(previous))
                .is_none_or(|previous| !previous.is_ascii_alphanumeric() && *previous != b'_');
        if has_prefix {
            let digits = i + 2;
            let mut end = digits;
            while bytes.get(end).is_some_and(u8::is_ascii_hexdigit) {
                end += 1;
            }
            let has_token_boundary = bytes
                .get(end)
                .is_none_or(|next| !next.is_ascii_alphanumeric() && *next != b'_');
            if end > digits && (end - digits) % 2 == 1 && has_token_boundary {
                insertions.push(digits);
            }
            i = end.max(i + 1);
            continue;
        }
        i += 1;
    }

    if insertions.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(sql.len() + insertions.len());
    let mut copied = 0;
    for insertion in insertions {
        out.push_str(&sql[copied..insertion]);
        out.push('0');
        copied = insertion;
    }
    out.push_str(&sql[copied..]);
    Some(out)
}

/// A single plain (unjoined) base table in `twj`, if that's what it is.
fn single_base_table(twj: &sqlparser::ast::TableWithJoins) -> Option<String> {
    if !twj.joins.is_empty() {
        return None;
    }
    match &twj.relation {
        sqlparser::ast::TableFactor::Table { name, .. } => object_name_last(name),
        _ => None,
    }
}

/// The tables `stmt` reads rows from, by name. Relations in `information_schema`
/// and the other system schemas are left out; statements that only change
/// their own targets' definitions read nothing.
///
/// The write target of an `UPDATE` or `DELETE` counts as read when the
/// statement has a `WHERE`, joins, or computes a value (its columns decide
/// what is written), and an `INSERT` target when `ON DUPLICATE KEY UPDATE` can
/// copy one of its columns into another. Anything not recognised reads every
/// relation it mentions (deny-safe).
fn read_relations(stmt: &Statement) -> Vec<String> {
    use sqlparser::ast::{Expr, FromTable, ObjectName, Visit, Visitor};
    use std::ops::ControlFlow;

    #[derive(Default)]
    struct Relations(Vec<ObjectName>);
    impl Visitor for Relations {
        type Break = ();
        fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<()> {
            self.0.push(relation.clone());
            ControlFlow::Continue(())
        }
    }
    fn relations<V: Visit>(node: &V) -> Vec<ObjectName> {
        let mut r = Relations::default();
        let _ = node.visit(&mut r);
        r.0
    }

    let names: Vec<ObjectName> = match stmt {
        Statement::Insert(ins) => {
            let mut v = ins.source.as_ref().map(relations).unwrap_or_default();
            if let Some(on) = &ins.on {
                v.extend(relations(on));
                // `ON DUPLICATE KEY UPDATE c = <literal>` reads nothing of the
                // row it updates, and MySQL asks no SELECT for it; any other
                // expression may (`c = c + 1`, `VALUES(c)`), and takes SELECT
                // on the table.
                let reads_row = match on {
                    sqlparser::ast::OnInsert::DuplicateKeyUpdate(assignments) => assignments
                        .iter()
                        .any(|a| !matches!(a.value, Expr::Value(_))),
                    _ => true,
                };
                if reads_row {
                    v.push(ins.table_name.clone());
                }
            }
            v
        }
        Statement::Update {
            table,
            assignments,
            from,
            selection,
            ..
        } => {
            let all = relations(stmt);
            let computes = assignments
                .iter()
                .any(|a| !matches!(a.value, Expr::Value(_)));
            // A join decides which rows are written, so it is read.
            if selection.is_some() || from.is_some() || !table.joins.is_empty() || computes {
                all
            } else {
                // `UPDATE t SET c = <literal>` reads nothing.
                Vec::new()
            }
        }
        Statement::Delete(del) => {
            let joined = match &del.from {
                FromTable::WithFromKeyword(v) | FromTable::WithoutKeyword(v) => {
                    v.len() > 1 || v.iter().any(|t| !t.joins.is_empty())
                }
            };
            if del.selection.is_some()
                || del.using.is_some()
                || !del.tables.is_empty()
                || joined
                || !del.order_by.is_empty()
            {
                relations(stmt)
            } else {
                Vec::new()
            }
        }
        Statement::CreateTable(ct) => ct.query.as_ref().map(relations).unwrap_or_default(),
        Statement::CreateView { query, .. } => relations(query),
        Statement::Explain { statement, .. } => return read_relations(statement),
        Statement::Drop { .. }
        | Statement::Truncate { .. }
        | Statement::AlterTable { .. }
        | Statement::CreateIndex(_) => Vec::new(),
        _ => relations(stmt),
    };
    let mut tables: Vec<String> = names
        .iter()
        .filter(|name| {
            !(name.0.len() > 1
                && ["information_schema", "performance_schema", "mysql", "sys"]
                    .iter()
                    .any(|s| name.0[0].value.eq_ignore_ascii_case(s)))
        })
        .filter_map(object_name_last)
        .collect();
    tables.sort_unstable();
    tables.dedup();
    tables
}

/// The `mysql` grant tables `stmt` reads: `user`, `db`, `role_edges` and
/// `default_roles`, every one ElyraSQL has. MySQL lets only an account with
/// SELECT on them (or on `mysql.*` or `*.*`) read them: 1142 otherwise.
fn grant_tables_read(stmt: &Statement) -> Vec<String> {
    use sqlparser::ast::{ObjectName, Visit, Visitor};
    use std::ops::ControlFlow;

    #[derive(Default)]
    struct Relations(Vec<String>);
    impl Visitor for Relations {
        type Break = ();
        fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<()> {
            if let [schema, table] = relation.0.as_slice() {
                let table = table.value.to_ascii_lowercase();
                if schema.value.eq_ignore_ascii_case("mysql")
                    && matches!(
                        table.as_str(),
                        "user" | "db" | "role_edges" | "default_roles"
                    )
                {
                    self.0.push(table);
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut r = Relations::default();
    let _ = stmt.visit(&mut r);
    r.0
}

/// The tables a statement uses, for table locks: those it writes, and those
/// it reads besides (views by name, not yet expanded). Names that are no table
/// or view -- a CTE, a system schema's -- are left out.
struct LockAccess {
    writes: Vec<String>,
    reads: Vec<String>,
}

async fn lock_access(sess: &Session, stmt: &Statement) -> Result<LockAccess> {
    let writes = write_targets(stmt);
    let mut reads = Vec::new();
    for t in read_relations(stmt) {
        if writes.iter().any(|w| w.eq_ignore_ascii_case(&t)) {
            continue;
        }
        let is_relation = crate::schemacache::get(sess, catalog::catalog_key(&t))
            .await?
            .is_some()
            || catalog::load_view(sess, &t).await?.is_some();
        if is_relation {
            reads.push(t);
        }
    }
    Ok(LockAccess { writes, reads })
}

/// Under this session's own locks: with `FLUSH TABLES WITH READ LOCK` it may
/// read but not write (1223); under `LOCK TABLES` a query or DML statement may
/// use only the tables it locked (1100), and write only those it locked
/// `WRITE` (1099), as in MySQL. A table's alias need not be locked separately,
/// where MySQL wants it locked under that alias, and a trigger body or a
/// procedure is not checked: MySQL locks the tables a table's triggers use
/// along with it.
fn check_own_locks(
    sess: &Session,
    stmt: &Statement,
    access: &LockAccess,
    need: Privilege,
) -> Result<()> {
    if sess.holds_global_read_lock() {
        return if need >= Privilege::Write {
            Err(Error::ConflictingReadLock)
        } else {
            Ok(())
        };
    }
    let dml = matches!(
        stmt,
        Statement::Query(_)
            | Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete(_)
    );
    if !sess.holds_table_locks() || sess.in_trigger() {
        return Ok(());
    }
    if let Some(checked) = ddl_own_locks(sess, stmt) {
        return checked;
    }
    if !dml {
        return Ok(());
    }
    // A temporary table is not locked, nor needs to be: it used to be
    // refused (1100).
    let temporary = |t: &str| session::is_temp_table_name(t) || sess.temp_table(t).is_some();
    for t in &access.writes {
        own_write_lock(sess, t)?;
    }
    // `SELECT ... FOR UPDATE` writes, to MySQL's locks: 1099 under READ.
    let for_update = matches!(stmt, Statement::Query(q) if q.locks.iter().any(|l| {
        l.lock_type == sqlparser::ast::LockType::Update
    }));
    for t in access.reads.iter().filter(|t| !temporary(t)) {
        match sess.held_lock(t) {
            None => return Err(Error::TableNotLocked(t.clone())),
            Some(lockmgr::LockMode::Shared) if for_update => {
                return Err(Error::TableLockedForRead(t.clone()))
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// `START TRANSACTION` / `BEGIN` releases the session's `LOCK TABLES` locks,
/// as in MySQL; a global read lock stays. They used to be kept, and the
/// transaction could use only the tables locked.
fn release_table_locks_for_transaction(sess: &Session) {
    if sess.holds_table_locks() && !sess.in_routine() {
        sess.release_table_locks();
    }
}

/// Under this session's `LOCK TABLES`, a statement that changes table
/// `table` needs it locked `WRITE`: 1099 for a `READ` lock, 1100 for none, as
/// in MySQL. A temporary table needs no lock.
fn own_write_lock(sess: &Session, table: &str) -> Result<()> {
    if !sess.holds_table_locks()
        || sess.in_trigger()
        || session::is_temp_table_name(table)
        || sess.temp_table(table).is_some()
    {
        return Ok(());
    }
    match sess.held_lock(table) {
        Some(lockmgr::LockMode::Exclusive) => Ok(()),
        Some(lockmgr::LockMode::Shared) => Err(Error::TableLockedForRead(table.to_string())),
        None => Err(Error::TableNotLocked(table.to_string())),
    }
}

/// What MySQL refuses of a schema statement under `LOCK TABLES`, or `None`
/// for a statement that is none: `TRUNCATE`, `DROP TABLE`, `ALTER TABLE` and
/// `CREATE INDEX` need their table locked `WRITE` (1099, 1100), `CREATE
/// TABLE` makes a table that is not locked (1100), and `CREATE VIEW` cannot
/// run at all (1192). A temporary table is not locked, nor needs to be. These
/// all used to run, and dropped or changed a table another statement was
/// told it held.
fn ddl_own_locks(sess: &Session, stmt: &Statement) -> Option<Result<()>> {
    use sqlparser::ast::ObjectType;
    let write = |name: &sqlparser::ast::ObjectName| match exec::object_ident(sess, name) {
        Ok(table) => own_write_lock(sess, &table),
        // Another database's: the statement reports it.
        Err(_) => Ok(()),
    };
    Some(match stmt {
        Statement::Truncate { table_names, .. } => {
            table_names.iter().try_for_each(|t| write(&t.name))
        }
        Statement::Drop {
            object_type: ObjectType::Table,
            names,
            temporary: false,
            ..
        } => names.iter().try_for_each(write),
        Statement::AlterTable { name, .. } => write(name),
        Statement::CreateIndex(index) => write(&index.table_name),
        Statement::CreateTable(table) if !table.temporary => {
            match exec::object_ident(sess, &table.name) {
                // `IF NOT EXISTS` of a table this session locked: nothing to
                // create.
                Ok(name) if table.if_not_exists && sess.held_lock(&name).is_some() => Ok(()),
                // Under a global read lock as well, nothing is created: 1223.
                Ok(_) if sess.under_global_read_lock() => Err(Error::ConflictingReadLock),
                Ok(name) => Err(Error::TableNotLocked(name)),
                Err(_) => Ok(()),
            }
        }
        Statement::CreateView { .. } => Err(Error::Raised(
            1192,
            "Can't execute the given command because you have active locked tables or an active transaction"
                .into(),
        )),
        _ => return None,
    })
}

/// The statement-long locks to wait for: every table written, exclusively, and
/// every table read -- through views down to their tables -- shared, except
/// those this session holds already. In name order, so two statements take
/// them in the same order.
async fn transient_locks(
    sess: &Session,
    access: &LockAccess,
) -> Result<Vec<(String, lockmgr::LockMode)>> {
    let mut locks: Vec<(String, lockmgr::LockMode)> = access
        .writes
        .iter()
        .map(|t| (t.clone(), lockmgr::LockMode::Exclusive))
        .collect();
    for t in base_tables(sess, &access.reads).await? {
        locks.push((t, lockmgr::LockMode::Shared));
    }
    locks.extend(
        access
            .reads
            .iter()
            .map(|t| (t.clone(), lockmgr::LockMode::Shared)),
    );
    Ok(strongest_locks(locks)
        .into_iter()
        .filter(|(t, _)| sess.held_lock(t).is_none() && !sess.table_in_use(t))
        .collect())
}

/// The tables `stmt` uses, those its views read included.
async fn used_tables(sess: &Session, stmt: &Statement) -> Result<Vec<String>> {
    let access = lock_access(sess, stmt).await?;
    let mut tables = base_tables(sess, &access.reads).await?;
    tables.extend(access.writes);
    tables.extend(access.reads);
    for table in &mut tables {
        if let Some(stored) = sess.temp_table(table) {
            *table = stored;
        }
    }
    Ok(tables)
}

/// MySQL's error for a trigger that writes a table in use around it.
fn table_used_outside(table: &str) -> Error {
    Error::Raised(
        1442,
        format!(
            "Can't update table '{table}' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."
        ),
    )
}

/// One lock per table, the strongest asked for, in name order.
fn strongest_locks(locks: Vec<(String, lockmgr::LockMode)>) -> Vec<(String, lockmgr::LockMode)> {
    let mut out: Vec<(String, lockmgr::LockMode)> = Vec::new();
    for (table, mode) in locks {
        match out.iter_mut().find(|(t, _)| t.eq_ignore_ascii_case(&table)) {
            Some(existing) => {
                if mode == lockmgr::LockMode::Exclusive {
                    existing.1 = mode;
                }
            }
            None => out.push((table, mode)),
        }
    }
    out.sort_by_key(|(t, _)| t.to_ascii_lowercase());
    out
}

/// The tables the views among `names` read, through nested views; the names
/// that are tables are left out.
async fn base_tables(sess: &Session, names: &[String]) -> Result<Vec<String>> {
    const MAX_DEPTH: usize = 32;
    let mut out = Vec::new();
    let mut frontier = names.to_vec();
    for _ in 0..MAX_DEPTH {
        let mut next = Vec::new();
        for name in &frontier {
            let Some(sql) = catalog::load_view(sess, name).await? else {
                continue;
            };
            let body = Statement::Query(Box::new(exec::parse_query(&sql)?));
            for t in read_relations(&body) {
                if catalog::load_view(sess, &t).await?.is_some() {
                    next.push(t);
                } else if crate::schemacache::get(sess, catalog::catalog_key(&t))
                    .await?
                    .is_some()
                {
                    out.push(t);
                }
            }
        }
        if next.is_empty() {
            return Ok(out);
        }
        frontier = next;
    }
    Err(Error::Query(format!(
        "views nest more than {MAX_DEPTH} deep"
    )))
}

/// Refuse a write whose subquery reads a table the statement writes, as MySQL
/// does: 1093 for the table itself, 1443 for a view over it. That covers the
/// assigned values and `WHERE` of an `UPDATE` or `DELETE`, its `JOIN ... ON`
/// conditions, and the `VALUES` and `ON DUPLICATE KEY UPDATE` of an `INSERT`.
/// A derived table or a CTE is materialized before the write starts, so
/// reading the table through one is allowed, as is `INSERT ... SELECT`.
async fn check_subquery_targets(sess: &Session, stmt: &Statement) -> Result<()> {
    use sqlparser::ast::{
        Expr, FromTable, ObjectName, OnInsert, Query, SetExpr, TableFactor, TableWithJoins, Visit,
        Visitor,
    };
    use std::ops::ControlFlow;

    /// The relations read inside subqueries, outside derived tables and CTEs.
    #[derive(Default)]
    struct SubqueryReads {
        subquery: usize,
        materialized: usize,
        /// The addresses of the CTE bodies met so far, to know one when it
        /// is visited.
        ctes: Vec<usize>,
        out: Vec<ObjectName>,
    }
    impl Visitor for SubqueryReads {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(
                expr,
                Expr::Subquery(_) | Expr::InSubquery { .. } | Expr::Exists { .. }
            ) {
                self.subquery += 1;
            }
            ControlFlow::Continue(())
        }
        fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(
                expr,
                Expr::Subquery(_) | Expr::InSubquery { .. } | Expr::Exists { .. }
            ) {
                self.subquery -= 1;
            }
            ControlFlow::Continue(())
        }
        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            if let Some(with) = &query.with {
                self.ctes.extend(
                    with.cte_tables
                        .iter()
                        .map(|cte| &*cte.query as *const Query as usize),
                );
            }
            if self.ctes.contains(&(query as *const Query as usize)) {
                self.materialized += 1;
            }
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            if self.ctes.contains(&(query as *const Query as usize)) {
                self.materialized -= 1;
            }
            ControlFlow::Continue(())
        }
        fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
            if matches!(factor, TableFactor::Derived { .. }) {
                self.materialized += 1;
            }
            ControlFlow::Continue(())
        }
        fn post_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
            if matches!(factor, TableFactor::Derived { .. }) {
                self.materialized -= 1;
            }
            ControlFlow::Continue(())
        }
        fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<()> {
            if self.subquery > 0 && self.materialized == 0 {
                self.out.push(relation.clone());
            }
            ControlFlow::Continue(())
        }
    }
    fn join_conditions<'a>(twj: &'a TableWithJoins, out: &mut Vec<&'a Expr>) {
        use sqlparser::ast::{JoinConstraint, JoinOperator};
        for join in &twj.joins {
            let constraint = match &join.join_operator {
                JoinOperator::Inner(c)
                | JoinOperator::LeftOuter(c)
                | JoinOperator::RightOuter(c)
                | JoinOperator::FullOuter(c) => Some(c),
                _ => None,
            };
            if let Some(JoinConstraint::On(on)) = constraint {
                out.push(on);
            }
            if let TableFactor::NestedJoin {
                table_with_joins, ..
            } = &join.relation
            {
                join_conditions(table_with_joins, out);
            }
        }
    }

    let (operation, exprs): (&'static str, Vec<&Expr>) = match stmt {
        Statement::Update {
            table,
            assignments,
            selection,
            ..
        } => {
            let mut exprs: Vec<&Expr> = assignments.iter().map(|a| &a.value).collect();
            exprs.extend(selection.iter());
            join_conditions(table, &mut exprs);
            ("UPDATE", exprs)
        }
        Statement::Delete(del) => {
            let mut exprs: Vec<&Expr> = del.selection.iter().collect();
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &del.from;
            for twj in from.iter().chain(del.using.iter().flatten()) {
                join_conditions(twj, &mut exprs);
            }
            ("DELETE", exprs)
        }
        Statement::Insert(ins) => {
            let mut exprs: Vec<&Expr> = Vec::new();
            if let Some(source) = &ins.source {
                if let SetExpr::Values(values) = source.body.as_ref() {
                    exprs.extend(values.rows.iter().flatten());
                }
            }
            if let Some(OnInsert::DuplicateKeyUpdate(assignments)) = &ins.on {
                exprs.extend(assignments.iter().map(|a| &a.value));
            }
            ("INSERT", exprs)
        }
        _ => return Ok(()),
    };
    if !exprs.iter().any(|e| exec::expr_has_subquery(e)) {
        return Ok(());
    }
    let targets = write_targets(stmt);
    let is_target = |name: &str| targets.iter().find(|t| t.eq_ignore_ascii_case(name));
    let mut reads = SubqueryReads::default();
    for expr in exprs {
        let _ = expr.visit(&mut reads);
    }
    for relation in reads.out {
        let Some(name) = object_name_last(&relation) else {
            continue;
        };
        if let Some(target) = is_target(&name) {
            return Err(Error::TargetInSubquery(target.clone()));
        }
        if catalog::load_view(sess, &name).await?.is_some() {
            for base in base_tables(sess, std::slice::from_ref(&name)).await? {
                if let Some(target) = is_target(&base) {
                    return Err(Error::ViewPreventsOperation(
                        name,
                        operation,
                        target.clone(),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The tables a statement writes rows to or changes the definition of. A
/// multi-table `UPDATE` writes the tables whose columns it assigns (every
/// table, if a column is unqualified), and a multi-table `DELETE` the tables
/// it names before `FROM`.
fn write_targets(stmt: &Statement) -> Vec<String> {
    write_targets_by(stmt, &|_| None)
}

/// [`write_targets`], with `owner` naming the table that has an unqualified
/// column, if it is one.
fn write_targets_by(stmt: &Statement, owner: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    use sqlparser::ast::{AssignmentTarget, FromTable};

    fn resolve(names: &[(String, String)], qualifier: &str) -> Option<String> {
        names
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(qualifier))
            .map(|(_, table)| table.clone())
    }

    let names = joined_tables(stmt);
    let mut out: Vec<String> = match stmt {
        Statement::Update {
            table,
            from,
            assignments,
            ..
        } if from.is_some() || !table.joins.is_empty() => {
            let mut out = Vec::new();
            for a in assignments {
                let written = match &a.target {
                    AssignmentTarget::ColumnName(n) if n.0.len() >= 2 => {
                        resolve(&names, &n.0[n.0.len() - 2].value)
                    }
                    AssignmentTarget::ColumnName(n) => n.0.last().and_then(|c| owner(&c.value)),
                    _ => None,
                };
                match written {
                    Some(t) => out.push(t),
                    None => {
                        out.extend(names.iter().map(|(_, t)| t.clone()));
                        break;
                    }
                }
            }
            out
        }
        Statement::Delete(del) if !del.tables.is_empty() => del
            .tables
            .iter()
            .filter_map(object_name_last)
            .map(|t| resolve(&names, &t).unwrap_or(t))
            .collect(),
        Statement::Delete(del) if del.using.is_some() => {
            let mut named = Vec::new();
            match &del.from {
                FromTable::WithFromKeyword(v) | FromTable::WithoutKeyword(v) => {
                    v.iter().for_each(|t| table_factors(t, &mut named))
                }
            }
            named
                .into_iter()
                .map(|(_, t)| resolve(&names, &t).unwrap_or(t))
                .collect()
        }
        _ => stmt_targets(stmt),
    };
    out.sort_unstable_by_key(|t| t.to_ascii_lowercase());
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

/// `(alias or name, table)` for each table in `twj`, nested joins included.
fn table_factors(twj: &sqlparser::ast::TableWithJoins, out: &mut Vec<(String, String)>) {
    use sqlparser::ast::TableFactor;
    fn factor(tf: &TableFactor, out: &mut Vec<(String, String)>) {
        match tf {
            TableFactor::Table { name, alias, .. } => {
                if let Some(table) = object_name_last(name) {
                    let key = alias
                        .as_ref()
                        .map(|a| a.name.value.clone())
                        .unwrap_or_else(|| table.clone());
                    out.push((key, table));
                }
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => table_factors(table_with_joins, out),
            _ => {}
        }
    }
    factor(&twj.relation, out);
    for join in &twj.joins {
        factor(&join.relation, out);
    }
}

/// The tables a multi-table UPDATE or DELETE joins, as [`table_factors`] has
/// them. None for any other statement.
fn joined_tables(stmt: &Statement) -> Vec<(String, String)> {
    use sqlparser::ast::FromTable;
    let mut names = Vec::new();
    match stmt {
        Statement::Update { table, from, .. } if from.is_some() || !table.joins.is_empty() => {
            table_factors(table, &mut names);
            if let Some(from) = from {
                table_factors(from, &mut names);
            }
        }
        Statement::Delete(del) if !del.tables.is_empty() || del.using.is_some() => {
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &del.from;
            for table in del.using.as_ref().unwrap_or(from) {
                table_factors(table, &mut names);
            }
        }
        _ => {}
    }
    names
}

/// The tables whose privileges a write needs. As [`stmt_targets`], but for a
/// multi-table UPDATE or DELETE the tables it writes, an unqualified column
/// being the one table's that has it.
async fn privilege_targets(sess: &Session, stmt: &Statement) -> Result<Vec<String>> {
    let joined = joined_tables(stmt);
    if joined.is_empty() {
        return Ok(stmt_targets(stmt));
    }
    let mut columns: Vec<(String, String)> = Vec::new();
    for (_, table) in &joined {
        if catalog::exists(sess, table).await? {
            let def = catalog::load(sess, table).await?;
            let names = def.schema.columns.iter().map(|c| c.name.clone());
            columns.extend(names.map(|c| (c, table.clone())));
        }
    }
    let owner = |column: &str| {
        let mut having = columns
            .iter()
            .filter(|(c, _)| c.eq_ignore_ascii_case(column))
            .map(|(_, table)| table.clone());
        having.next().filter(|_| having.next().is_none())
    };
    Ok(write_targets_by(stmt, &owner))
}

/// The base tables a write/DDL statement targets (that must satisfy its
/// privilege). An empty result means "undetermined" — the caller then requires
/// the global privilege (deny-safe).
fn stmt_targets(stmt: &Statement) -> Vec<String> {
    use sqlparser::ast::*;
    match stmt {
        Statement::Insert(ins) => object_name_last(&ins.table_name).into_iter().collect(),
        Statement::Update {
            table, from: None, ..
        } => single_base_table(table).into_iter().collect(),
        Statement::Delete(del) => {
            // Only a simple single-table DELETE has a determinable target:
            // `DELETE FROM a USING t a` names an alias.
            if !del.tables.is_empty() || del.using.is_some() {
                return vec![];
            }
            let froms = match &del.from {
                FromTable::WithFromKeyword(v) | FromTable::WithoutKeyword(v) => v,
            };
            match froms.as_slice() {
                [one] => single_base_table(one).into_iter().collect(),
                _ => vec![],
            }
        }
        Statement::CreateTable(ct) => object_name_last(&ct.name).into_iter().collect(),
        Statement::AlterTable { name, .. } => object_name_last(name).into_iter().collect(),
        Statement::CreateIndex(ci) => object_name_last(&ci.table_name).into_iter().collect(),
        Statement::Truncate { table_names, .. } => table_names
            .iter()
            .filter_map(|t| object_name_last(&t.name))
            .collect(),
        Statement::Drop {
            object_type: ObjectType::Table,
            names,
            ..
        } => names.iter().filter_map(object_name_last).collect(),
        _ => vec![],
    }
}

/// Parse `CREATE TRIGGER name {BEFORE|AFTER} {INSERT|UPDATE|DELETE} ON table
/// FOR EACH ROW [{FOLLOWS|PRECEDES} other] <body>`: the trigger, and where
/// beside the other it goes (`true`: after it).
#[allow(clippy::type_complexity)]
fn parse_create_trigger(sql: &str) -> Result<(catalog::TriggerDef, Option<(bool, String)>)> {
    let header =
        proc::trigger_header(&mut proc::Tokens::new(sql)).map_err(|fail| fail.into_error(sql))?;
    let trigger = catalog::TriggerDef {
        // The caller names it and its table.
        name: String::new(),
        table: String::new(),
        before: header.before,
        event: header.event,
        body: sql[header.body..]
            .trim()
            .trim_end_matches(';')
            .trim()
            .to_string(),
        sql_mode: None,
        definer: None,
        created: None,
        order: 0,
    };
    Ok((trigger, header.beside))
}

/// The writes that store `triggers`.
fn trigger_writes(triggers: &[catalog::TriggerDef]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut puts = Vec::with_capacity(triggers.len());
    for t in triggers {
        let value = bincode::serialize(t).map_err(|e| Error::Storage(e.to_string()))?;
        puts.push((catalog::trigger_key(&t.table, &t.name), value));
    }
    Ok(puts)
}

/// Whether the statement that starts with `head` creates, drops or alters a
/// stored procedure or function: the verb, and which.
fn routine_statement(head: &str) -> Option<(&'static str, elyra_core::users::RoutineKind)> {
    use elyra_core::users::RoutineKind::{Function, Procedure};
    [
        ("create procedure", "create", Procedure),
        ("create function", "create", Function),
        ("drop procedure", "drop", Procedure),
        ("drop function", "drop", Function),
        ("alter procedure", "alter", Procedure),
        ("alter function", "alter", Function),
    ]
    .into_iter()
    .find(|(start, _, _)| head.starts_with(start))
    .map(|(_, verb, kind)| (verb, kind))
}

/// The text of a `LOAD DATA` file, or MySQL's error for one it cannot read:
/// the file's name and the system's reason, as `File '/x.csv' not found (OS
/// errno 2 - No such file or directory)`. One that cannot be opened is 29
/// (`EE_FILENOTFOUND`) from the server; with `LOCAL` it is the client that
/// reads the file, and the mysql client answers 2 for it. One that cannot be
/// read, a directory, is 2 (`EE_READ`). Each used to be 1105.
async fn read_load_file(spec: &loadfile::LoadSpec) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let reason = |e: &std::io::Error| {
        let text = e.to_string();
        let text = match text.rfind(" (os error ") {
            Some(cut) => text[..cut].to_string(),
            None => text,
        };
        format!("OS errno {} - {text}", e.raw_os_error().unwrap_or(0))
    };
    let path = &spec.path;
    let mut file = tokio::fs::File::open(path).await.map_err(|e| {
        let code = if spec.local { 2 } else { 29 };
        Error::Raised(code, format!("File '{path}' not found ({})", reason(&e)))
    })?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .await
        .map_err(|e| Error::Raised(2, format!("Error reading file '{path}' ({})", reason(&e))))?;
    String::from_utf8(bytes)
        .map_err(|_| Error::Query(format!("LOAD DATA: '{path}' is not UTF-8 text")))
}

/// Compare row `row_number` of a `LOAD DATA` file with the `width` columns it
/// loads, as MySQL does: a missing field leaves its column to its default,
/// with warning 1261 for each, and fields past the last are dropped, with
/// warning 1262 for the row. In a strict load the first such row is the error
/// instead.
fn fit_load_row(row: &loadfile::Row, width: usize, row_number: usize, strict: bool) -> Result<()> {
    let missing = || format!("Row {row_number} doesn't contain data for all columns");
    let cut = || {
        format!(
            "Row {row_number} was truncated; it contained more data than there were input columns"
        )
    };
    if row.fields.len() < width && strict {
        return Err(Error::Raised(1261, missing()));
    }
    if row.cut && strict {
        return Err(Error::Raised(1262, cut()));
    }
    for _ in row.fields.len()..width {
        diag::warning(1261, missing);
    }
    if row.cut {
        diag::warning(1262, cut);
    }
    Ok(())
}

/// The stored name of the routine `object` names. ElyraSQL has one database,
/// so a routine of another is one that does not exist: MySQL's 1305, which
/// names it as written, rather than 1049.
/// Whether `sql` is a `CALL` statement.
pub(crate) fn is_call_text(sql: &str) -> bool {
    let sql = sql.trim_start();
    sql.get(..4).is_some_and(|w| w.eq_ignore_ascii_case("call"))
        && sql[4..].starts_with(|c: char| c.is_whitespace() || c == '`')
}

/// A user variable's name as written after its `@`: `` `a b` `` is `a b`.
fn user_var_name(written: &str) -> String {
    let written = written.trim();
    match written
        .strip_prefix('`')
        .and_then(|name| name.strip_suffix('`'))
    {
        Some(name) => name.replace("``", "`"),
        None => written.trim_matches(['\'', '"']).to_string(),
    }
}

fn routine_ident(
    sess: &Session,
    object: &sqlparser::ast::ObjectName,
    kind: &'static str,
) -> Result<String> {
    match exec::object_ident(sess, object) {
        Err(Error::UnknownDatabase(database)) => Err(Error::RoutineMissing(
            kind,
            format!(
                "{database}.{}",
                object.0.last().map_or("", |ident| ident.value.as_str())
            ),
        )),
        other => other,
    }
}

/// MySQL's checks of a `CALL`'s arguments: as many as the procedure has
/// parameters (1318), and a variable for each OUT or INOUT one (1414). In a
/// procedure a local variable is one too: it reaches here as a user variable
/// (see `procrun::Runner::out_arguments`).
fn check_call_arguments(
    sess: &Session,
    name: &str,
    def: &proc::ProcDef,
    args: &[&str],
) -> Result<()> {
    let qualified = format!("{}.{name}", sess.database());
    if args.len() != def.params.len() {
        return Err(routine_check::sp_error(
            1318,
            format!(
                "Incorrect number of arguments for PROCEDURE {qualified}; expected {}, got {}",
                def.params.len(),
                args.len()
            ),
        ));
    }
    for (i, (arg, (_, mode))) in args.iter().zip(&def.params).enumerate() {
        let arg = arg.trim();
        let variable = arg.strip_prefix('@').is_some_and(|v| {
            !v.is_empty()
                && !v.starts_with('@')
                && (v.starts_with(['`', '\'', '"'])
                    || v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'.'))
        });
        if *mode != proc::ParamMode::In && !variable {
            return Err(routine_check::sp_error(
                1414,
                format!(
                    "OUT or INOUT argument {} for routine {qualified} is not a variable or NEW pseudo-variable in BEFORE trigger",
                    i + 1
                ),
            ));
        }
    }
    Ok(())
}

/// Parse `CREATE [OR REPLACE] PROCEDURE name(params) [characteristics] <body>`
/// into the procedure name, its definition (parameter names + body), and the text after
/// the name as written.
fn parse_create_procedure(sql: &str) -> Result<CreateProcedure> {
    // A `LIMIT` in the body takes an integer or a local variable, not a
    // user variable: MySQL refuses `LIMIT @v` here (1064), not at CALL.
    sqllex::check_limit_operands(sql, true).map_err(limit_operand_error)?;
    let malformed = || Error::Parse("malformed CREATE PROCEDURE".into());
    let tokens = spanned_tokens(sql);
    let word = |i: usize, kw: &str| {
        tokens
            .get(i)
            .is_some_and(|(t, r)| *t == SpanTok::Word && sql[r.clone()].eq_ignore_ascii_case(kw))
    };
    let named = |i: usize| matches!(tokens.get(i), Some((SpanTok::Word | SpanTok::Quoted, _)));
    let unquoted = |r: &std::ops::Range<usize>| {
        let text = &sql[r.clone()];
        match text.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
            Some(inner) => inner.replace("``", "`"),
            None => text.to_string(),
        }
    };
    let procedure = (0..tokens.len())
        .find(|&i| word(i, "procedure"))
        .ok_or_else(malformed)?;
    let mut at = procedure + 1;
    // `IF NOT EXISTS`: it used to be read as a procedure named `IF`.
    let if_not_exists = word(at, "if") && word(at + 1, "not") && word(at + 2, "exists");
    if if_not_exists {
        at += 3;
    }
    if !named(at) {
        return Err(Error::Parse("CREATE PROCEDURE requires a name".into()));
    }
    // `name` or `db.name`.
    let mut name_end = at;
    if matches!(tokens.get(at + 1), Some((SpanTok::Punct(b'.'), _))) && named(at + 2) {
        name_end = at + 2;
    }
    let name = unquoted(&tokens[name_end].1);
    let after_name = tokens[name_end].1.end;
    // Up to the last token: a comment after END, or the `*/` closing a
    // `/*! ... */` around the statement, is not part of it.
    let last = tokens.last().map_or(sql.len(), |(_, range)| range.end);
    let definition = sql[after_name..last.max(after_name)]
        .trim()
        .trim_end_matches(';')
        .trim_end()
        .to_string();
    let mut t = proc::Tokens::at_byte(sql, after_name);
    let failed = |fail: proc::Fail| fail.into_error(sql);
    let params = match t.is_punct(b'(') {
        true => proc::Parameter::parse_all(&mut t).map_err(failed)?,
        false => Vec::new(),
    };
    // The characteristics, then the body: one statement, a block or any
    // other.
    let about = proc::Characteristics::parse(&mut t).map_err(failed)?;
    routineddl::sql_only(&about)?;
    let body = proc::parse_body(sql, t.at(), &params).map_err(failed)?;
    proc::Tokens::at_byte(sql, body.end)
        .end_of_statement()
        .map_err(failed)?;
    Ok(CreateProcedure {
        name,
        def: proc::ProcDef {
            params: params.into_iter().map(|p| (p.name, p.mode)).collect(),
            body: sql[body.stored].trim().to_string(),
        },
        definition,
        label: body.label.filter(|label| !label.is_empty()),
        statements: body.statements,
        if_not_exists,
    })
}

/// A `CREATE PROCEDURE` statement, read.
struct CreateProcedure {
    /// The procedure's name as written, without a database.
    #[allow(dead_code)]
    name: String,
    def: proc::ProcDef,
    /// The text after the name: what `SHOW CREATE PROCEDURE` shows of it.
    definition: String,
    /// The label of the body's block (`label: BEGIN`), which LEAVE may name.
    label: Option<String>,
    /// The body's statements: the block's, or the one that is the body.
    statements: Vec<proc::ProcStmt>,
    if_not_exists: bool,
}

/// A token of [`spanned_tokens`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SpanTok {
    /// A run of identifier characters: a keyword, a name or a number.
    Word,
    /// A `` `quoted` `` name.
    Quoted,
    /// A `'...'` or `"..."` string.
    Str,
    /// One other byte.
    Punct(u8),
}

/// The tokens of `sql` with their byte ranges, as MySQL lexes them: words,
/// quoted names, strings and single punctuation bytes. Whitespace and
/// comments (`#`, `-- `, `/* */`) are skipped; the text of a `/*! ... */`
/// comment is lexed, as MySQL runs it.
fn spanned_tokens(sql: &str) -> Vec<(SpanTok, std::ops::Range<usize>)> {
    let b = sql.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
    let mut out = Vec::new();
    let mut i = 0;
    // Inside a `/*! ... */` comment, which MySQL runs as code.
    let mut versioned = false;
    while i < b.len() {
        let c = b[i];
        let start = i;
        if c.is_ascii_whitespace() {
            i += 1;
        } else if versioned && c == b'*' && b.get(i + 1) == Some(&b'/') {
            versioned = false;
            i += 2;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') && b.get(i + 2) == Some(&b'!') {
            versioned = true;
            i += 3;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        } else if c == b'#' || (c == b'-' && sqllex::dash_comment_at(b, i)) {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else if matches!(c, b'\'' | b'"' | b'`') {
            i += 1;
            while i < b.len() {
                let escaped = b[i] == b'\\' && c != b'`';
                if escaped || (b[i] == c && b.get(i + 1) == Some(&c)) {
                    i += 2;
                } else if b[i] == c {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            let i = i.min(b.len());
            let kind = if c == b'`' {
                SpanTok::Quoted
            } else {
                SpanTok::Str
            };
            out.push((kind, start..i));
        } else if ident(c) {
            while i < b.len() && ident(b[i]) {
                i += 1;
            }
            out.push((SpanTok::Word, start..i));
        } else {
            i += 1;
            out.push((SpanTok::Punct(c), start..i));
        }
    }
    out
}

#[derive(Clone, Copy)]
enum PrivilegedAction {
    Rename,
    AlterTable,
    Backup,
    MaterializedViews,
    LoadDataInfile,
    LockTables,
    CreateTrigger,
    DropTrigger,
    PurgeBinaryLogs,
    CreateProcedure,
    DropProcedure,
    AlterProcedure,
    CreateFunction,
    DropFunction,
    AlterFunction,
    Statement(Privilege),
}

impl PrivilegedAction {
    fn required(self) -> Privilege {
        match self {
            Self::MaterializedViews | Self::LockTables => Privilege::Write,
            Self::Statement(required) => required,
            Self::Rename
            | Self::AlterTable
            | Self::Backup
            | Self::LoadDataInfile
            | Self::CreateTrigger
            | Self::DropTrigger
            | Self::PurgeBinaryLogs
            | Self::CreateProcedure
            | Self::DropProcedure
            | Self::AlterProcedure
            | Self::CreateFunction
            | Self::DropFunction
            | Self::AlterFunction => Privilege::Admin,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Rename => "RENAME",
            Self::AlterTable => "ALTER TABLE",
            Self::Backup => "BACKUP",
            Self::MaterializedViews => "materialized views",
            Self::LoadDataInfile => "LOAD DATA INFILE",
            Self::LockTables => "LOCK TABLES",
            Self::CreateTrigger => "CREATE TRIGGER",
            Self::DropTrigger => "DROP TRIGGER",
            Self::PurgeBinaryLogs => "PURGE BINARY LOGS",
            Self::CreateProcedure => "CREATE PROCEDURE",
            Self::DropProcedure => "DROP PROCEDURE",
            Self::CreateFunction => "CREATE FUNCTION",
            Self::DropFunction => "DROP FUNCTION",
            Self::AlterProcedure => "ALTER PROCEDURE",
            Self::AlterFunction => "ALTER FUNCTION",
            Self::Statement(_) => "statement",
        }
    }
}

/// What MySQL names when it refuses `stmt` a table privilege (1142): the
/// privileges the statement needs and the table, for the statements on one
/// table. `REPLACE` needs INSERT and DELETE, `TRUNCATE` DROP.
fn statement_denial(stmt: &Statement) -> Option<(&'static str, String)> {
    use sqlparser::ast::ObjectType;
    let (privileges, name) = match stmt {
        Statement::Insert(ins) => (
            if ins.replace_into {
                "INSERT, DELETE"
            } else if insert_updates(ins) {
                "INSERT, UPDATE"
            } else {
                "INSERT"
            },
            object_name_last(&ins.table_name),
        ),
        Statement::Update { .. } => ("UPDATE", write_targets(stmt).into_iter().next()),
        Statement::Delete(_) => ("DELETE", write_targets(stmt).into_iter().next()),
        Statement::CreateTable(ct) => ("CREATE", object_name_last(&ct.name)),
        Statement::CreateView { name, .. } => ("CREATE VIEW", object_name_last(name)),
        Statement::AlterTable { name, .. } => ("ALTER", object_name_last(name)),
        Statement::CreateIndex(ci) => ("INDEX", object_name_last(&ci.table_name)),
        Statement::Truncate { table_names, .. } => (
            "DROP",
            table_names.first().and_then(|t| object_name_last(&t.name)),
        ),
        Statement::Drop {
            object_type: ObjectType::Table | ObjectType::View,
            names,
            ..
        } => ("DROP", names.first().and_then(object_name_last)),
        _ => return None,
    };
    name.map(|name| (privileges, name))
}

/// Whether an INSERT updates the row it collides with: `ON DUPLICATE KEY
/// UPDATE`, or an `ON CONFLICT ... DO UPDATE`.
fn insert_updates(ins: &sqlparser::ast::Insert) -> bool {
    use sqlparser::ast::{OnConflictAction, OnInsert};
    match &ins.on {
        Some(OnInsert::DuplicateKeyUpdate(_)) => true,
        Some(OnInsert::OnConflict(conflict)) => {
            matches!(conflict.action, OnConflictAction::DoUpdate(_))
        }
        _ => false,
    }
}

/// The privileges `stmt` takes on each table whose definition it changes, or
/// `None` for a statement that is none of these.
fn definition_needs(
    sess: &Session,
    stmt: &Statement,
) -> Option<Vec<(sqlparser::ast::ObjectName, u32)>> {
    use sqlparser::ast::{AlterTableOperation, ObjectType, TableConstraint};
    // The parents of a statement's foreign keys. A column's own `REFERENCES`
    // makes none, as in MySQL.
    let parent = |constraint: &TableConstraint| match constraint {
        TableConstraint::ForeignKey { foreign_table, .. } => {
            Some((foreign_table.clone(), priv_bits::REFERENCES))
        }
        _ => None,
    };
    Some(
        match stmt {
            Statement::AlterTable {
                name, operations, ..
            } => {
                let mut needs = vec![(name.clone(), priv_bits::ALTER)];
                for operation in operations {
                    if let AlterTableOperation::AddConstraint(constraint) = operation {
                        needs.extend(parent(constraint));
                    }
                }
                needs
            }
            Statement::CreateIndex(index) => vec![(index.table_name.clone(), priv_bits::INDEX)],
            Statement::Truncate { table_names, .. } => table_names
                .iter()
                .map(|t| (t.name.clone(), priv_bits::DROP))
                .collect(),
            Statement::Drop {
                object_type: ObjectType::Table,
                names,
                temporary: false,
                ..
            } => names
                .iter()
                .map(|name| (name.clone(), priv_bits::DROP))
                .collect(),
            Statement::CreateTable(table) if !table.temporary && !table.or_replace => {
                // The rows of `CREATE TABLE ... SELECT` are inserted.
                let rows = match table.query {
                    Some(_) => priv_bits::INSERT,
                    None => 0,
                };
                let mut needs = vec![(table.name.clone(), priv_bits::CREATE | rows)];
                needs.extend(table.constraints.iter().filter_map(parent));
                // The copy shows how its source is defined.
                needs.extend(
                    table
                        .like
                        .iter()
                        .map(|like| (like.clone(), priv_bits::SELECT)),
                );
                needs
            }
            _ => return None,
        }
        .into_iter()
        // A temporary table is the session's own.
        .filter(|(name, _)| {
            !object_name_last(name).is_some_and(|name| sess.temp_table(&name).is_some())
        })
        .collect(),
    )
}

fn require_privilege(granted: Privilege, action: PrivilegedAction) -> Result<()> {
    let required = action.required();
    if granted >= required {
        return Ok(());
    }
    let required = match required {
        Privilege::Read => "READ",
        Privilege::Write => "WRITE",
        Privilege::Admin => "ADMIN",
    };
    Err(Error::Query(format!(
        "access denied: {} requires {required} privilege",
        action.label()
    )))
}

fn required_privilege(stmt: &Statement) -> Privilege {
    match stmt {
        // Session-scoped statements need no privilege in MySQL, and clients send
        // them before the caller gets a say: PyMySQL issues `SET NAMES` from
        // `connect()`, so classifying it as ADMIN locked every non-admin user
        // out of the server entirely rather than merely refusing the statement.
        Statement::Query(_)
        | Statement::SetVariable { .. }
        | Statement::SetNames { .. }
        | Statement::SetNamesDefault {}
        | Statement::Use(_) => Privilege::Read,
        Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_) => Privilege::Write,
        Statement::StartTransaction { .. }
        | Statement::Commit { .. }
        | Statement::Rollback { .. }
        | Statement::Savepoint { .. }
        | Statement::ReleaseSavepoint { .. }
        | Statement::ShowTables { .. }
        | Statement::ShowColumns { .. }
        | Statement::ShowCreate { .. }
        | Statement::ShowVariables { .. }
        | Statement::ShowStatus { .. }
        | Statement::ShowCollation { .. }
        | Statement::ShowDatabases { .. }
        | Statement::ShowVariable { .. }
        | Statement::Explain { .. }
        | Statement::ExplainTable { .. } => Privilege::Read,
        _ => Privilege::Admin, // CREATE / DROP / CREATE INDEX and anything else
    }
}

/// The *specific* privilege bits a DML statement needs, for fine-grained
/// enforcement within the write tier (so INSERT no longer implies UPDATE/DELETE).
/// Returns 0 for statements handled by the coarse tier / Admin gates (reads stay
/// allowed at the baseline; DDL remains Admin-gated).
fn required_privset(stmt: &Statement) -> u32 {
    use elyra_core::users::priv_bits::*;
    match stmt {
        // REPLACE deletes the row it replaces, and ON DUPLICATE KEY UPDATE
        // updates it: MySQL takes DELETE and UPDATE for them as well, before
        // any row is written (1142 naming the one missing, INSERT first).
        // INSERT alone used to be enough, so an account with only INSERT
        // rewrote rows it had no right to delete or update.
        Statement::Insert(ins) if ins.replace_into => INSERT | DELETE,
        Statement::Insert(ins) if insert_updates(ins) => INSERT | UPDATE,
        Statement::Insert(_) => INSERT,
        Statement::Update { .. } => UPDATE,
        Statement::Delete(_) => DELETE,
        _ => 0,
    }
}

/// Default cap on expression nesting/chain depth accepted from a client, in
/// operator-token units (a `a OP a OP a ...` chain of length N counts ~N). A flat
/// chain builds a left-deep AST of depth O(N); the recursive-descent parser is
/// bounded by its own recursion limit, but flat infix/prefix chains bypass that
/// and would recurse O(N) deep in the evaluator -- and, critically, in the AST's
/// own `Drop` -- overflowing the worker stack and aborting the entire process.
/// We reject such input *before* parsing so the pathological AST is never built.
const DEFAULT_MAX_EXPR_DEPTH: usize = 2000;

/// The configured depth ceiling: `ELYRASQL_MAX_EXPR_DEPTH` if set (clamped),
/// else the default. Cached. This is the most the guard will ever allow,
/// whatever the stack; the effective limits are the smaller of this and what the
/// current thread's stack can hold (see [`depth_limits`]).
fn configured_max_expr_depth() -> usize {
    use std::sync::OnceLock;
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("ELYRASQL_MAX_EXPR_DEPTH")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .map(|v| v.clamp(64, 5000))
            .unwrap_or(DEFAULT_MAX_EXPR_DEPTH)
    })
}

/// The two depth ceilings for the statement about to be parsed, each the smaller
/// of the configured ceiling and what the current thread's stack can hold.
///
/// The old single fixed limit was calibrated to a server worker's stack; on a
/// smaller stack (an `elyra-embed` host thread, or a unit-test harness thread) a
/// statement well inside it could still overflow and abort the whole process
/// (`panic = "abort"`). Deriving the limit from the stack that is actually
/// present turns that abort into a clean "too deeply nested" error.
///
/// Two kinds of depth cost very differently and so get separate ceilings:
///
/// - **Expression nesting** (`1+1+1...`, nested parens/functions, boolean
///   chains) is evaluated by [`crate::predicate::eval_row`], whose frame is
///   huge -- measured at ~33 KiB a level in debug, ~4.4 KiB in release (in
///   1.13.37; it was ~18 KiB and ~720 B when this guard was written). This is
///   the acute overflow: ~50 levels exhaust a 2 MiB debug stack, so this
///   ceiling is the one derived from the current thread's remaining stack.
/// - **Total AST depth**, which also counts `UNION`/`INTERSECT`/`EXCEPT` chains,
///   is kept at the configured ceiling. Set-operation execution is iterative (it
///   does not recurse per branch), so a chain is shallow to evaluate; its
///   behaviour is unchanged, and large chains are exercised against a running
///   server, where a worker's stack is generous, rather than in-process.
fn depth_limits() -> DepthLimits {
    // Per recursion level of the evaluator, over the measured frame (33,440 B
    // in debug, 4,464 B in release), with headroom. The frame grows as the
    // evaluator does: these were 24 KiB and 2 KiB, which a release build's
    // 4.4 KiB frame outgrew -- a depth the guard let through could abort a
    // small stack, or a server with ELYRASQL_MAX_EXPR_DEPTH set high.
    const EXPR_FRAME: usize = if cfg!(debug_assertions) {
        40 * 1024
    } else {
        6 * 1024
    };
    // Overhead on the stack when the evaluator runs but not here at the guard
    // (the async execution frames between the two: 385,280 B in debug,
    // 37,856 B in release), plus a safety margin.
    const RESERVE: usize = 448 * 1024;
    let configured = configured_max_expr_depth();
    let expr = match stacker::remaining_stack() {
        Some(remaining) => configured.min(remaining.saturating_sub(RESERVE) / EXPR_FRAME),
        None => configured,
    };
    DepthLimits {
        expr,
        total: configured,
        configured,
    }
}

/// How deep an expression may nest on the current thread's stack (see
/// [`depth_limits`]), for a rewrite that makes one deeper than it was written.
pub(crate) fn expression_depth_limit() -> usize {
    depth_limits().expr
}

/// Resolve what `stmt` reads of its session -- `NOW()`, `USER()`, `||` by the
/// `sql_mode`, character set introducers -- as of `now`.
///
/// `true` when it has hex or bit literals for [`hexlit::resolve`] to read.
#[must_use]
fn rewrite_session_functions(
    stmt: &mut Statement,
    sess: &Session,
    database: &str,
    now: i64,
) -> bool {
    let mut literals = false;
    let mut rewrite = |stmt: &mut Statement| {
        sessfn::rewrite(
            stmt,
            sess.last_insert_id(),
            sess.row_count(),
            sess.found_rows(),
            database,
            now,
            // The session offset: the local now-family and
            // UNIX_TIMESTAMP/FROM_UNIXTIME are resolved against it.
            sess.time_zone_offset_minutes(),
        );
        if sessfn::resolves_identity(stmt) {
            let definer = sess.definer();
            let roles = sess.current_role();
            sessfn::rewrite_identity(stmt, &sess.identity(), definer.as_deref(), &roles);
        }
        // `FROM (a JOIN b ON ...)`, as MySQL stores every view with a join.
        nestjoin::flatten(stmt);
        if runs_now(stmt) {
            sessfn::unwrap_random(stmt);
        }
        // `||` is OR or CONCAT by the session's mode, known here.
        if !sess.pipes_as_concat() {
            rewrite_pipes(stmt, false);
        } else if !runs_now(stmt) {
            rewrite_pipes(stmt, true);
        }
        literals = rewrite_introducers(stmt);
    };
    // The rewrites replace expressions; the columns of a query, a view
    // and a table created from a query keep the names it wrote, as
    // MySQL's do. No other statement names columns by its expressions.
    if matches!(
        stmt,
        Statement::Query(_)
            | Statement::CreateView { .. }
            | Statement::CreateTable(sqlparser::ast::CreateTable { query: Some(_), .. })
    ) {
        sessfn::keeping_column_names(stmt, rewrite);
    } else {
        rewrite(stmt);
    }
    literals
}

/// [`selectref::resolve`] on `stmt`, with the FROM columns it needs read
/// from the catalog first.
///
/// The future is built and boxed here, in a frame of its own: built in the
/// caller's, it took a slot of the caller's frame that stayed on the stack
/// down to execution, which a deep expression on a small stack needs.
#[inline(never)]
fn selectref_resolve<'a>(
    sess: &'a Session,
    stmt: &'a mut Statement,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        let sources = if selectref::wants_sources(stmt) {
            exec::select_sources(sess, stmt, selectref::needs_sources).await
        } else {
            selectref::Sources::new()
        };
        // MySQL raises the warnings of a prepared statement's names (1052)
        // when it is prepared, not again when it runs.
        if sess.group_checked_at_prepare() {
            return diag::quiet(|| selectref::resolve(stmt, &sources));
        }
        selectref::resolve(stmt, &sources)
    })
}

/// The depth ceilings in force for one statement (see [`depth_limits`]).
struct DepthLimits {
    /// Ceiling on expression nesting (the evaluator's recursion), derived from
    /// the current thread's stack.
    expr: usize,
    /// Ceiling on total AST depth, including set-operation chains: the configured
    /// ceiling, unchanged.
    total: usize,
    /// The configured ceiling, for phrasing the error when the stack is smaller.
    configured: usize,
}

/// The set-operation keywords, which deepen the AST for parsing/walking but,
/// unlike an expression operator, are executed iteratively rather than recursed
/// into per branch -- so they count toward the total-depth ceiling, not the
/// (much tighter) expression-nesting one.
fn is_setop_keyword(k: Keyword) -> bool {
    matches!(k, Keyword::UNION | Keyword::INTERSECT | Keyword::EXCEPT)
}

/// Is this a set-operation token (a `UNION`/`INTERSECT`/`EXCEPT` word)?
fn is_setop_token(tok: &Token) -> bool {
    matches!(tok, Token::Word(w) if is_setop_keyword(w.keyword))
}

/// Is this a keyword that acts as an infix/prefix operator (and so extends an
/// expression chain / AST depth)?
fn is_operator_keyword(k: Keyword) -> bool {
    matches!(
        k,
        Keyword::AND
            | Keyword::OR
            | Keyword::XOR
            | Keyword::NOT
            | Keyword::LIKE
            | Keyword::ILIKE
            | Keyword::RLIKE
            | Keyword::REGEXP
            | Keyword::IN
            | Keyword::IS
            | Keyword::BETWEEN
            | Keyword::DIV
            | Keyword::MOD
            // Set operations deepen the AST exactly as an infix operator does:
            // they parse left-associatively, so `A UNION B UNION C` is
            // `SetOp(SetOp(A, B), C)`. Execution no longer recurses per branch,
            // but parsing, cloning and dropping that tree still do, and this
            // guard is the only thing that runs *before* the parser sees it.
            | Keyword::UNION
            | Keyword::INTERSECT
            | Keyword::EXCEPT
    )
}

/// Reject pathologically deep expressions **before** parsing.
///
/// A single query such as `SELECT 1 + 1 + 1 ... (tens of thousands of terms)` or
/// `... WHERE id=1 OR id=1 OR ...` builds a left-deep AST whose depth is O(N).
/// Evaluating it (and even dropping it) recurses O(N) frames deep and overflows
/// the worker thread's stack, which in Rust triggers `abort()` -- killing the
/// whole server process, not just the connection. This runs on the flat token
/// stream (no recursion, safe to drop) and estimates the maximum AST depth with a
/// small bracket-aware state machine, rejecting anything over the stack-derived limits (see [`depth_limits`])
/// with a normal SQL error so the connection survives and other clients are
/// unaffected. If tokenizing fails we return `Ok(())` and let the parser produce
/// the real syntax error.
/// Arms a session's query deadline for one statement and clears it on drop, so
/// every exit path — including `?` and an unwind — leaves the session with no
/// stale deadline. Nesting-aware: only the outermost statement owns the token, so
/// a trigger or procedure body inherits the outer deadline.
struct CancelGuard<'a> {
    sess: &'a Session,
    armed_here: bool,
}

impl<'a> CancelGuard<'a> {
    fn new(sess: &'a Session) -> Self {
        let armed_here = sess.arm_cancel_if_idle();
        Self { sess, armed_here }
    }
}

impl Drop for CancelGuard<'_> {
    fn drop(&mut self) {
        if self.armed_here {
            self.sess.disarm_cancel();
        }
    }
}

pub fn guard_sql_complexity(sql: &str) -> Result<()> {
    let dialect = MySqlDialect {};
    let tokens = match Tokenizer::new(&dialect, sql).tokenize() {
        Ok(t) => t,
        Err(_) => return Ok(()),
    };
    let limits = depth_limits();
    // Two parallel bracket-depth machines over the flat token stream. `total`
    // counts every deepening token (set operations included) and bounds the
    // parser/walker recursion; `expr` excludes set operations -- a `UNION` starts
    // a fresh expression on its right, evaluated independently -- and bounds the
    // evaluator's much deeper recursion. Each level is (base, chain): depth at a
    // point is base + chain.
    let mut total: Vec<(usize, usize)> = vec![(0, 0)];
    let mut expr: Vec<(usize, usize)> = vec![(0, 0)];
    let mut max_total = 0usize;
    let mut max_expr = 0usize;
    macro_rules! check {
        () => {{
            if max_total > limits.total || max_expr > limits.expr {
                let (limit, over) = if max_expr > limits.expr {
                    (limits.expr, "expression nesting")
                } else {
                    (limits.total, "set-operation chain")
                };
                // When the stack, not the configured ceiling, is the binding
                // limit, say so: the caller is on a small stack (an embedded
                // host or a test-harness thread) and the alternative to this
                // clean error would be a process-aborting stack overflow.
                let hint = if limit < limits.configured {
                    "; this connection has a small stack, so run the engine on a \
                     larger one or simplify the query"
                } else {
                    "; simplify the query"
                };
                return Err(Error::Parse(format!(
                    "expression too deeply nested ({over} limit {limit}){hint}"
                )));
            }
        }};
    }
    for tok in &tokens {
        if is_setop_token(tok) {
            // Set operations deepen the whole AST (parser/walker) but reset the
            // expression chain: the branch on their right is a fresh expression.
            let t = total.last_mut().unwrap();
            t.1 += 1;
            max_total = max_total.max(t.0 + t.1);
            if let Some(e) = expr.last_mut() {
                e.1 = 0;
            }
            check!();
            continue;
        }
        if is_deepening_token(tok) {
            let t = total.last_mut().unwrap();
            t.1 += 1;
            max_total = max_total.max(t.0 + t.1);
            let e = expr.last_mut().unwrap();
            e.1 += 1;
            max_expr = max_expr.max(e.0 + e.1);
            check!();
            continue;
        }
        match tok {
            // Opening a group/subscript/call roots a sub-expression one level
            // deeper (catches `((((...))))`, `f(f(f(...)))`, deep subqueries).
            Token::LParen | Token::LBracket => {
                let t = *total.last().unwrap();
                let tb = t.0 + t.1 + 1;
                max_total = max_total.max(tb);
                total.push((tb, 0));
                let e = *expr.last().unwrap();
                let eb = e.0 + e.1 + 1;
                max_expr = max_expr.max(eb);
                expr.push((eb, 0));
                check!();
            }
            // Closing returns to the parent, and the group/subscript/call becomes
            // one more operand in the parent's chain. Incrementing here is what
            // catches token-balanced *postfix* chains that never accumulate an open
            // bracket depth, e.g. `x[0][0][0]...` or `f(a)(b)...`.
            Token::RParen | Token::RBracket => {
                if total.len() > 1 {
                    total.pop();
                }
                if expr.len() > 1 {
                    expr.pop();
                }
                let t = total.last_mut().unwrap();
                t.1 += 1;
                max_total = max_total.max(t.0 + t.1);
                let e = expr.last_mut().unwrap();
                e.1 += 1;
                max_expr = max_expr.max(e.0 + e.1);
                check!();
            }
            // A comma starts a fresh element (list item / argument) at this level,
            // so a long-but-shallow list (`IN (...)`, multi-row `VALUES`) doesn't
            // accumulate depth.
            Token::Comma => {
                if let Some(t) = total.last_mut() {
                    t.1 = 0;
                }
                if let Some(e) = expr.last_mut() {
                    e.1 = 0;
                }
            }
            // A statement separator resets to a fresh context, so a multi-statement
            // batch of shallow statements isn't summed into a false rejection.
            Token::SemiColon => {
                total.clear();
                total.push((0, 0));
                expr.clear();
                expr.push((0, 0));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Does this token deepen an expression chain (an operator that nests its
/// operands in the AST)? Covers every symbolic operator the tokenizer can emit
/// plus the keyword operators, so no infix/prefix/postfix operator is missed
/// (unknown-but-operator-shaped tokens are treated as deepening = conservative).
/// `,`, `.`, `;`, literals, identifiers and brackets are handled separately.
fn is_deepening_token(tok: &Token) -> bool {
    use Token::*;
    match tok {
        DoubleEq
        | Eq
        | Neq
        | Lt
        | Gt
        | LtEq
        | GtEq
        | Spaceship
        | Plus
        | Minus
        | Mul
        | Div
        | DuckIntDiv
        | Mod
        | StringConcat
        | Assignment
        | Ampersand
        | Pipe
        | Caret
        | Tilde
        | TildeAsterisk
        | ExclamationMarkTilde
        | ExclamationMarkTildeAsterisk
        | DoubleTilde
        | DoubleTildeAsterisk
        | ExclamationMarkDoubleTilde
        | ExclamationMarkDoubleTildeAsterisk
        | ShiftLeft
        | ShiftRight
        | Overlap
        | ExclamationMark
        | DoubleExclamationMark
        | AtSign
        | CaretAt
        | PGSquareRoot
        | PGCubeRoot
        | Arrow
        | LongArrow
        | HashArrow
        | HashLongArrow
        | AtArrow
        | ArrowAt
        | HashMinus
        | AtQuestion
        | AtAt
        | Question
        | QuestionAnd
        | QuestionPipe
        | CustomBinaryOperator(_) => true,
        Word(w) => is_operator_keyword(w.keyword),
        _ => false,
    }
}

fn mysql_ddl_tokens(sql: &str) -> Option<Vec<Token>> {
    let dialect = MySqlDialect {};
    Some(
        Tokenizer::new(&dialect, sql)
            .tokenize()
            .ok()?
            .into_iter()
            .filter(|token| !matches!(token, Token::Whitespace(_) | Token::SemiColon))
            .collect(),
    )
}

fn mysql_word(tokens: &[Token], position: usize) -> Option<&str> {
    match tokens.get(position) {
        Some(Token::Word(word)) => Some(word.value.as_str()),
        _ => None,
    }
}

fn mysql_keyword(tokens: &[Token], position: usize, expected: &str) -> bool {
    matches!(
        tokens.get(position),
        Some(Token::Word(word))
            if word.quote_style.is_none() && word.value.eq_ignore_ascii_case(expected)
    )
}

fn mysql_table_name(
    tokens: &[Token],
    start: usize,
    end: usize,
) -> Option<sqlparser::ast::ObjectName> {
    match tokens.get(start..end)? {
        [Token::Word(table)] => Some(sqlparser::ast::ObjectName(vec![
            sqlparser::ast::Ident::new(table.value.clone()),
        ])),
        [Token::Word(schema), Token::Period, Token::Word(table)] => {
            Some(sqlparser::ast::ObjectName(vec![
                sqlparser::ast::Ident::new(schema.value.clone()),
                sqlparser::ast::Ident::new(table.value.clone()),
            ]))
        }
        _ => None,
    }
}

/// Whether a `DROP <kind>` statement says `IF EXISTS` after its kind.
fn drop_if_exists(sql: &str) -> bool {
    let words: Vec<String> = sql
        .split_whitespace()
        .take(4)
        .map(str::to_ascii_lowercase)
        .collect();
    words.get(2).map(String::as_str) == Some("if")
        && words.get(3).map(String::as_str) == Some("exists")
}

/// The `[FROM|IN db] [LIKE 'pattern' | WHERE expr]` that may follow the first
/// `words` words of a MySQL `SHOW` statement.
fn mysql_show_tail(
    sql: &str,
    words: usize,
) -> Result<(
    Option<sqlparser::ast::ObjectName>,
    Option<sqlparser::ast::ShowStatementFilter>,
)> {
    use sqlparser::ast::ShowStatementFilter;
    let sql = crate::sqllex::keep_like_escapes(sql).map_or(Cow::Borrowed(sql), Cow::Owned);
    // A `WHERE` filter may use `DIV` / `MOD` (see `opprec`).
    let sql = opprec::rewrite(&sql).map_or(sql, Cow::Owned);
    let dialect = MySqlDialect {};
    let parse_error = |e: sqlparser::parser::ParserError| Error::Parse(e.to_string());
    let mut parser = Parser::new(&dialect)
        .try_with_sql(&sql)
        .map_err(parse_error)?;
    for _ in 0..words {
        parser.next_token();
    }
    let database = if parser.parse_keyword(Keyword::FROM) || parser.parse_keyword(Keyword::IN) {
        Some(parser.parse_object_name(false).map_err(parse_error)?)
    } else {
        None
    };
    let filter = if parser.parse_keyword(Keyword::LIKE) {
        Some(ShowStatementFilter::Like(
            parser.parse_literal_string().map_err(parse_error)?,
        ))
    } else if parser.parse_keyword(Keyword::WHERE) {
        let mut filter = parser.parse_expr().map_err(parse_error)?;
        opprec::restore(&mut filter);
        Some(ShowStatementFilter::Where(filter))
    } else {
        None
    };
    while parser.consume_token(&Token::SemiColon) {}
    let next = parser.peek_token();
    if next.token != Token::EOF {
        return Err(Error::Parse(format!(
            "unexpected {} in SHOW statement",
            next.token
        )));
    }
    Ok((database, filter))
}

/// The transaction that `AND CHAIN` starts after the one it ends, with the
/// same access mode. (The isolation level is the session's.)
fn chain_transaction(sess: &Session, access: Option<bool>) -> Result<()> {
    release_table_locks_for_transaction(sess);
    sess.begin_with_access(access)
}

/// What a `FLUSH` statement asks for, of the forms ElyraSQL takes.
enum MysqlFlush {
    Tables,
    TablesWithReadLock,
    /// `PRIVILEGES`, and the caches, counters and logs there are none of.
    Privileges,
}

/// `FLUSH [NO_WRITE_TO_BINLOG | LOCAL] {TABLES [name, ...] [WITH READ LOCK] |
/// PRIVILEGES | STATUS | USER_RESOURCES | OPTIMIZER_COSTS | {ENGINE | ERROR |
/// GENERAL | SLOW | RELAY} LOGS, ...}`; `None` for any other `FLUSH`.
fn mysql_flush(sql: &str) -> Option<Result<MysqlFlush>> {
    let tokens = mysql_ddl_tokens(sql)?;
    let mut position = 1;
    if mysql_keyword(&tokens, position, "local")
        || mysql_keyword(&tokens, position, "no_write_to_binlog")
    {
        position += 1;
    }
    let nothing_to_do = tokens.get(position..).is_some_and(|options| {
        options.split(|token| *token == Token::Comma).all(|option| {
            let is = |at, word| mysql_keyword(option, at, word);
            match option.len() {
                1 => ["privileges", "status", "user_resources", "optimizer_costs"]
                    .iter()
                    .any(|word| is(0, word)),
                2 => {
                    is(1, "logs")
                        && ["engine", "error", "general", "slow", "relay"]
                            .iter()
                            .any(|word| is(0, word))
                }
                _ => false,
            }
        })
    });
    if nothing_to_do {
        return Some(Ok(MysqlFlush::Privileges));
    }
    if !(mysql_keyword(&tokens, position, "tables") || mysql_keyword(&tokens, position, "table")) {
        return None;
    }
    let rest = &tokens[position + 1..];
    let with_read_lock = rest.len() >= 3
        && mysql_keyword(rest, rest.len() - 3, "with")
        && mysql_keyword(rest, rest.len() - 2, "read")
        && mysql_keyword(rest, rest.len() - 1, "lock");
    if with_read_lock {
        if rest.len() > 3 {
            return Some(Err(Error::Unsupported(
                "FLUSH TABLES name, ... WITH READ LOCK: use LOCK TABLES name READ".into(),
            )));
        }
        return Some(Ok(MysqlFlush::TablesWithReadLock));
    }
    Some(Ok(MysqlFlush::Tables))
}

/// `CREATE {DATABASE|SCHEMA} [IF NOT EXISTS] name option ...`: whether it said
/// `IF NOT EXISTS`, or `None` when there are no options, which the parser
/// takes as it is.
fn mysql_create_database_with_options(sql: &str) -> Result<Option<bool>> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse("invalid CREATE DATABASE statement".into()))?;
    let mut position = 2;
    let if_not_exists = mysql_keyword(&tokens, position, "if")
        && mysql_keyword(&tokens, position + 1, "not")
        && mysql_keyword(&tokens, position + 2, "exists");
    if if_not_exists {
        position += 3;
    }
    if !matches!(tokens.get(position), Some(Token::Word(_))) {
        return Err(Error::Parse("CREATE DATABASE requires a name".into()));
    }
    position += 1;
    if position == tokens.len() {
        return Ok(None);
    }
    // [DEFAULT] {CHARACTER SET | CHARSET | COLLATE | ENCRYPTION} [=] value
    while position < tokens.len() {
        if mysql_keyword(&tokens, position, "default") {
            position += 1;
        }
        if mysql_keyword(&tokens, position, "character")
            && mysql_keyword(&tokens, position + 1, "set")
        {
            position += 2;
        } else if ["charset", "collate", "encryption"]
            .iter()
            .any(|option| mysql_keyword(&tokens, position, option))
        {
            position += 1;
        } else {
            return Err(Error::Parse(format!(
                "unexpected {} in CREATE DATABASE",
                tokens
                    .get(position)
                    .map_or(String::new(), ToString::to_string)
            )));
        }
        if matches!(tokens.get(position), Some(Token::Eq)) {
            position += 1;
        }
        match tokens.get(position) {
            Some(Token::Word(_) | Token::SingleQuotedString(_) | Token::DoubleQuotedString(_)) => {
                position += 1;
            }
            _ => {
                return Err(Error::Parse(
                    "CREATE DATABASE option requires a value".into(),
                ))
            }
        }
    }
    Ok(Some(if_not_exists))
}

/// `SHOW CREATE {DATABASE|SCHEMA} [IF NOT EXISTS] name`: the name, and whether
/// `IF NOT EXISTS` was given.
fn mysql_show_create_database(sql: &str) -> Result<(sqlparser::ast::ObjectName, bool)> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse("invalid SHOW CREATE DATABASE statement".into()))?;
    let mut position = 3;
    let if_not_exists = mysql_keyword(&tokens, position, "if")
        && mysql_keyword(&tokens, position + 1, "not")
        && mysql_keyword(&tokens, position + 2, "exists");
    if if_not_exists {
        position += 3;
    }
    if position + 1 != tokens.len() {
        return Err(Error::Parse(
            "SHOW CREATE DATABASE requires one database name".into(),
        ));
    }
    let name = mysql_table_name(&tokens, position, position + 1)
        .ok_or_else(|| Error::Parse("SHOW CREATE DATABASE has an invalid name".into()))?;
    Ok((name, if_not_exists))
}

/// MySQL's `BINARY expr` operator as `CAST(expr AS BINARY)`, which is what it
/// means. The parser reads `BINARY s` as a typed string literal whose text is
/// `s`, losing the column, and `BINARY w.s` or `BINARY UPPER(s)` not at all.
///
/// Only in a query or DML statement, and only where an operand can stand: after
/// an operator, `(`, `,` or a keyword like `WHERE`. The type -- `CAST(x AS
/// BINARY)`, `CONVERT(x, BINARY)`, `CONVERT(x USING binary)`, `CHARACTER SET
/// binary`, a `BINARY(16)` in `CONVERT` -- is left alone.
fn rewrite_binary_operator(sql: &str) -> Option<String> {
    if !contains_ci(sql, "binary") {
        return None;
    }
    let head = sql.trim_start();
    if ![
        "select", "with", "insert", "replace", "update", "delete", "(", "create", "alter",
    ]
    .iter()
    .any(|w| head.len() >= w.len() && head[..w.len()].eq_ignore_ascii_case(w))
    {
        return None;
    }
    let bytes = sql.as_bytes();
    let code: Vec<usize> = crate::sqllex::code_bytes(sql).map(|c| c.index).collect();
    let is_code = |i: usize| code.binary_search(&i).is_ok();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    // End of a literal or quoted identifier starting at `i`: the next code byte.
    let quoted_end = |i: usize| {
        code.iter()
            .find(|&&c| c > i)
            .copied()
            .unwrap_or(bytes.len())
    };
    let skip_ws = |mut i: usize| {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    // End of the operand starting at `i`, or None if it is not one.
    let operand_end = |i: usize| -> Option<usize> {
        let b = *bytes.get(i)?;
        if b == b'(' {
            return crate::sqllex::matching_paren_end(sql, i);
        }
        if b == b'\'' || b == b'"' {
            return Some(quoted_end(i));
        }
        // A numbered parameter, `?1`, as a statement is read when prepared.
        if b == b'?' {
            let digits = bytes[i + 1..].iter().take_while(|c| c.is_ascii_digit());
            return match digits.count() {
                0 => None,
                n => Some(i + 1 + n),
            };
        }
        if b == b'@' && bytes.get(i + 1).is_some_and(|&c| word(c)) {
            let mut j = i + 1;
            while j < bytes.len() && word(bytes[j]) {
                j += 1;
            }
            return Some(j);
        }
        // A name, a qualified name or a function call.
        let mut j = i;
        loop {
            match bytes.get(j) {
                Some(b'`') => j = quoted_end(j),
                Some(&c) if word(c) => {
                    while j < bytes.len() && word(bytes[j]) {
                        j += 1;
                    }
                }
                _ => return None,
            }
            if bytes.get(j) == Some(&b'.') {
                j += 1;
                continue;
            }
            break;
        }
        let after = skip_ws(j);
        if bytes.get(after) == Some(&b'(') {
            return crate::sqllex::matching_paren_end(sql, after);
        }
        Some(j)
    };
    const AFTER_WORDS: &[&str] = &[
        "select", "where", "and", "or", "xor", "not", "on", "when", "then", "else", "by", "like",
        "having", "distinct", "all", "between", "is", "regexp", "rlike", "case", "return",
        "values", "in",
    ];
    let mut edits: Vec<(usize, usize, usize)> = Vec::new(); // (keyword, operand, end)
    for &at in &code {
        if !crate::sqllex::keyword_at(sql, at, "binary") {
            continue;
        }
        // What precedes it decides whether it is the operator.
        let mut p = at;
        while p > 0 && bytes[p - 1].is_ascii_whitespace() {
            p -= 1;
        }
        let operator_position = if p == 0 {
            false
        } else if word(bytes[p - 1]) {
            let mut start = p;
            while start > 0 && word(bytes[start - 1]) {
                start -= 1;
            }
            is_code(start)
                && AFTER_WORDS
                    .iter()
                    .any(|w| sql[start..p].eq_ignore_ascii_case(w))
        } else {
            b"=<>(,+-*/%!|&^~".contains(&bytes[p - 1]) && is_code(p - 1)
        };
        if !operator_position {
            continue;
        }
        let start = skip_ws(at + "binary".len());
        let Some(end) = operand_end(start) else {
            continue;
        };
        // `BINARY(16)` is the type, as in `CONVERT(x, BINARY(16))`.
        if bytes[start] == b'('
            && sql[start + 1..end - 1]
                .trim()
                .bytes()
                .all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if edits.last().is_some_and(|&(_, _, e)| at < e) {
            continue; // inside the previous rewrite's operand
        }
        edits.push((at, start, end));
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(sql.len() + edits.len() * 16);
    let mut last = 0;
    for (at, start, end) in edits {
        out.push_str(&sql[last..at]);
        out.push_str("CAST(");
        out.push_str(&sql[start..end]);
        out.push_str(" AS BINARY)");
        last = end;
    }
    out.push_str(&sql[last..]);
    Some(out)
}

/// `ANALYZE TABLE t UPDATE HISTOGRAM ON c [, ...] [WITH n BUCKETS]` as
/// `ANALYZE TABLE t`: ElyraSQL's ANALYZE collects every column's statistics,
/// histogram included, in a set number of buckets. mysqldump writes one for
/// each column that has statistics, so a restore collects them again.
fn strip_update_histogram(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    if !head
        .get(..7)
        .is_some_and(|word| word.eq_ignore_ascii_case("analyze"))
    {
        return None;
    }
    let at = crate::sqllex::find_top_level(sql, |sql, c| {
        crate::sqllex::keyword_at(sql, c.index, "update")
    })?;
    let rest = sql[at + "update".len()..].trim_start();
    crate::sqllex::keyword_at(rest, 0, "histogram").then(|| sql[..at].trim_end().to_string())
}

/// Whether `IF NOT EXISTS` follows `keyword` in a DDL statement.
fn mysql_if_not_exists(sql: &str, keyword: &str) -> bool {
    mysql_ddl_tokens(sql).is_some_and(|tokens| {
        (0..tokens.len())
            .find(|&at| mysql_keyword(&tokens, at, keyword))
            .is_some_and(|at| {
                mysql_keyword(&tokens, at + 1, "if")
                    && mysql_keyword(&tokens, at + 2, "not")
                    && mysql_keyword(&tokens, at + 3, "exists")
            })
    })
}

/// Whether `IF EXISTS` follows `keyword` in a DDL statement.
fn mysql_if_exists(sql: &str, keyword: &str) -> bool {
    mysql_ddl_tokens(sql).is_some_and(|tokens| {
        (0..tokens.len())
            .find(|&at| mysql_keyword(&tokens, at, keyword))
            .is_some_and(|at| {
                mysql_keyword(&tokens, at + 1, "if") && mysql_keyword(&tokens, at + 2, "exists")
            })
    })
}

fn mysql_named_object(sql: &str, keyword: &str) -> Result<sqlparser::ast::ObjectName> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse(format!("invalid {keyword} object name")))?;
    let keyword_position = (0..tokens.len())
        .find(|&position| mysql_keyword(&tokens, position, keyword))
        .ok_or_else(|| Error::Parse(format!("missing {keyword} object name")))?;
    let mut start = keyword_position + 1;
    if mysql_keyword(&tokens, start, "if") && mysql_keyword(&tokens, start + 1, "exists") {
        start += 2;
    } else if mysql_keyword(&tokens, start, "if")
        && mysql_keyword(&tokens, start + 1, "not")
        && mysql_keyword(&tokens, start + 2, "exists")
    {
        start += 3;
    }
    let end = if matches!(tokens.get(start + 1), Some(Token::Period)) {
        start + 3
    } else {
        start + 1
    };
    if matches!(tokens.get(end), Some(Token::Period)) {
        return Err(Error::Parse(format!(
            "invalid qualified {keyword} object name"
        )));
    }
    mysql_table_name(&tokens, start, end)
        .ok_or_else(|| Error::Parse(format!("invalid qualified {keyword} object name")))
}

/// `sql` with the quoted host of every `'user'@'host'` replaced by a plain
/// word: the SQL tokenizer refuses `@'host'`, so `GRANT ... TO 'u'@'%'` was
/// a syntax error. Only the object scope is read from what this returns.
fn without_quoted_hosts(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' | '`' => {
                // A quoted string or name, copied whole ('' and \' inside).
                out.push(c);
                while let Some(d) = chars.next() {
                    out.push(d);
                    if d == '\\' && c != '`' {
                        if let Some(e) = chars.next() {
                            out.push(e);
                        }
                    } else if d == c {
                        if chars.peek() == Some(&c) {
                            out.push(chars.next().unwrap_or(c));
                        } else {
                            break;
                        }
                    }
                }
            }
            '@' if matches!(chars.peek(), Some('\'' | '"' | '`')) => {
                let quote = chars.next().unwrap_or('\'');
                while let Some(d) = chars.next() {
                    if d == quote {
                        if chars.peek() == Some(&quote) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
                out.push_str("@host");
            }
            _ => out.push(c),
        }
    }
    out
}

pub(crate) fn mysql_grant_scope(
    sql: &str,
    db: &Session,
    separator: &str,
) -> Result<Option<String>> {
    let tokens = mysql_ddl_tokens(&without_quoted_hosts(sql))
        .ok_or_else(|| Error::Parse("invalid GRANT/REVOKE object scope".into()))?;
    let end = (0..tokens.len())
        .rfind(|&position| mysql_keyword(&tokens, position, separator))
        .ok_or_else(|| {
            Error::Parse(format!(
                "GRANT/REVOKE requires {} <principal>",
                separator.to_ascii_uppercase()
            ))
        })?;
    // Search backwards from TO/FROM so a privilege column named `on` cannot be
    // mistaken for the object-clause delimiter.
    let on = (0..end)
        .rfind(|&position| mysql_keyword(&tokens, position, "on"))
        .ok_or_else(|| Error::Parse("GRANT/REVOKE requires ON <object>".into()))?;
    // `ON TABLE t`; a table of that name is `ON table.` or alone.
    let on = match tokens.get(on + 1..end) {
        Some([_, Token::Word(_), ..]) if mysql_keyword(&tokens, on + 1, "table") => on + 1,
        _ => on,
    };
    match tokens.get(on + 1..end).unwrap_or_default() {
        [Token::Mul] | [Token::Mul, Token::Period, Token::Mul] => Ok(None),
        [Token::Word(database), Token::Period, Token::Mul] => {
            let database = sqlparser::ast::ObjectName(vec![sqlparser::ast::Ident::new(
                database.value.clone(),
            )]);
            exec::selected_database_ident(db, &database)?;
            Ok(None)
        }
        _ => {
            let table = mysql_table_name(&tokens, on + 1, end)
                .ok_or_else(|| Error::Parse("invalid GRANT/REVOKE object scope".into()))?;
            exec::stored_table_ident(db, &table).map(Some)
        }
    }
}

fn mysql_table_name_fragment(raw_name: &str) -> Result<sqlparser::ast::ObjectName> {
    let tokens = mysql_ddl_tokens(raw_name)
        .ok_or_else(|| Error::Parse(format!("invalid qualified table name: {raw_name}")))?;
    mysql_table_name(&tokens, 0, tokens.len())
        .ok_or_else(|| Error::Parse(format!("invalid qualified table name: {raw_name}")))
}

/// A `CREATE TABLE` with a `PARTITION BY`: the statement before that, and what
/// follows it.
fn split_partition_by(sql: &str) -> Option<(String, &str)> {
    if !contains_ci(sql, "partition") {
        return None;
    }
    let tokens = spanned_tokens(sql);
    let mut depth = 0usize;
    for (i, (kind, range)) in tokens.iter().enumerate() {
        let word = |i: usize, word: &str| {
            tokens.get(i).is_some_and(|(kind, range)| {
                *kind == SpanTok::Word && sql[range.clone()].eq_ignore_ascii_case(word)
            })
        };
        match kind {
            SpanTok::Punct(b'(') => depth += 1,
            SpanTok::Punct(b')') => depth = depth.saturating_sub(1),
            SpanTok::Word if depth == 0 && word(i, "partition") && word(i + 1, "by") => {
                let after = tokens[i + 1].1.end;
                // A query comes last: `PARTITION BY ... [IGNORE | REPLACE] [AS] SELECT`.
                let mut depth = 0i32;
                let query = tokens[i + 2..].iter().find(|(kind, range)| {
                    match kind {
                        SpanTok::Punct(b'(') => depth += 1,
                        SpanTok::Punct(b')') => depth -= 1,
                        _ => {}
                    }
                    let starts = [
                        "select", "as", "with", "table", "values", "ignore", "replace",
                    ];
                    let word = &sql[range.clone()];
                    depth == 0
                        && *kind == SpanTok::Word
                        && starts.iter().any(|w| word.eq_ignore_ascii_case(w))
                });
                let end = query.map_or(sql.len(), |(_, range)| range.start);
                let clause = sql[after..end].trim().trim_end_matches(';');
                let base = format!("{} {}", sql[..range.start].trim_end(), &sql[end..]);
                return Some((base.trim_end().to_string(), clause));
            }
            _ => {}
        }
    }
    None
}

/// `ALTER TABLE t {DROP | TRUNCATE} PARTITION {p [, p ...] | ALL}`, if `sql` is
/// one: DROP takes no ALL.
fn mysql_alter_partition(sql: &str) -> Option<Result<partdef::Change>> {
    let tokens = mysql_ddl_tokens(sql)?;
    let at = (2..tokens.len()).find(|&at| {
        (mysql_keyword(&tokens, at, "drop") || mysql_keyword(&tokens, at, "truncate"))
            && mysql_keyword(&tokens, at + 1, "partition")
    })?;
    // Not after another clause: `ADD COLUMN c INT, DROP PARTITION p`.
    let table = mysql_table_name(&tokens, 2, at)?;
    let drop = mysql_keyword(&tokens, at, "drop");
    let malformed = || Error::Parse("expected the names of partitions".into());
    let mut names = Vec::new();
    if !drop && at + 3 == tokens.len() && mysql_keyword(&tokens, at + 2, "all") {
        return Some(Ok(partdef::Change { table, names, drop }));
    }
    for (i, token) in tokens[at + 2..].iter().enumerate() {
        match token {
            Token::Word(name) if i % 2 == 0 => names.push(name.value.clone()),
            Token::Comma if i % 2 == 1 => {}
            _ => return Some(Err(malformed())),
        }
    }
    if (tokens.len() - at) % 2 == 0 {
        return Some(Err(malformed()));
    }
    Some(Ok(partdef::Change { table, names, drop }))
}

fn mysql_lock_tables(
    sql: &str,
) -> Result<
    Vec<(
        sqlparser::ast::ObjectName,
        Option<String>,
        lockmgr::LockMode,
    )>,
> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse("invalid LOCK TABLES statement".into()))?;
    if !mysql_keyword(&tokens, 0, "lock")
        || !(mysql_keyword(&tokens, 1, "table") || mysql_keyword(&tokens, 1, "tables"))
    {
        return Err(Error::Parse("invalid LOCK TABLES statement".into()));
    }
    let mut entries = Vec::new();
    let mut start = 2;
    while start < tokens.len() {
        let end = tokens[start..]
            .iter()
            .position(|token| matches!(token, Token::Comma))
            .map(|offset| start + offset)
            .unwrap_or(tokens.len());
        let name_end = match tokens.get(start..end) {
            Some([Token::Word(_), Token::Period, Token::Word(_), ..]) => start + 3,
            Some([Token::Word(_), ..]) => start + 1,
            _ => return Err(Error::Parse("LOCK TABLES has an invalid table name".into())),
        };
        let name = mysql_table_name(&tokens, start, name_end)
            .ok_or_else(|| Error::Parse("LOCK TABLES has an invalid table name".into()))?;
        let modifiers = &tokens[name_end..end];
        let write = modifiers.iter().any(
            |token| matches!(token, Token::Word(word) if word.value.eq_ignore_ascii_case("write")),
        );
        let read = modifiers.iter().any(
            |token| matches!(token, Token::Word(word) if word.value.eq_ignore_ascii_case("read")),
        );
        if !write && !read {
            return Err(Error::Parse(
                "LOCK TABLES requires READ or WRITE for each table".into(),
            ));
        }
        // `t [AS] alias READ`: the alias, the name the lock goes by.
        let alias = modifiers.iter().find_map(|token| match token {
            Token::Word(word)
                if !["as", "read", "write", "local", "low_priority"]
                    .iter()
                    .any(|k| word.value.eq_ignore_ascii_case(k)) =>
            {
                Some(word.value.clone())
            }
            _ => None,
        });
        entries.push((
            name,
            alias,
            if write {
                lockmgr::LockMode::Exclusive
            } else {
                lockmgr::LockMode::Shared
            },
        ));
        start = end + usize::from(end < tokens.len());
    }
    Ok(entries)
}

fn mysql_trigger_table(sql: &str) -> Result<sqlparser::ast::ObjectName> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse("invalid CREATE TRIGGER statement".into()))?;
    let on = (0..tokens.len())
        .find(|&position| mysql_keyword(&tokens, position, "on"))
        .ok_or_else(|| Error::Parse("CREATE TRIGGER requires ON <table>".into()))?;
    let for_each_row = (on + 1..tokens.len())
        .find(|&position| {
            mysql_keyword(&tokens, position, "for")
                && mysql_keyword(&tokens, position + 1, "each")
                && mysql_keyword(&tokens, position + 2, "row")
        })
        .ok_or_else(|| Error::Parse("CREATE TRIGGER requires FOR EACH ROW".into()))?;
    mysql_table_name(&tokens, on + 1, for_each_row)
        .ok_or_else(|| Error::Parse("CREATE TRIGGER has an invalid table name".into()))
}

fn mysql_show_table_status_options(
    sql: &str,
) -> Result<(Option<sqlparser::ast::ObjectName>, Option<String>)> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse("invalid SHOW TABLE STATUS statement".into()))?;
    if !(mysql_keyword(&tokens, 0, "show")
        && mysql_keyword(&tokens, 1, "table")
        && mysql_keyword(&tokens, 2, "status"))
    {
        return Err(Error::Parse("invalid SHOW TABLE STATUS statement".into()));
    }
    let mut position = 3;
    let database = if mysql_keyword(&tokens, position, "from")
        || mysql_keyword(&tokens, position, "in")
    {
        let database = mysql_table_name(&tokens, position + 1, position + 2)
            .ok_or_else(|| Error::Parse("SHOW TABLE STATUS has an invalid database name".into()))?;
        position += 2;
        Some(database)
    } else {
        None
    };
    if mysql_keyword(&tokens, position, "where") {
        return Err(Error::Unsupported(
            "SHOW TABLE STATUS WHERE is not supported".into(),
        ));
    }
    let pattern = if mysql_keyword(&tokens, position, "like") {
        let pattern = match tokens.get(position + 1) {
            Some(Token::SingleQuotedString(pattern) | Token::DoubleQuotedString(pattern)) => {
                pattern.clone()
            }
            _ => {
                return Err(Error::Parse(
                    "SHOW TABLE STATUS LIKE requires a string pattern".into(),
                ))
            }
        };
        position += 2;
        Some(pattern)
    } else {
        None
    };
    if position != tokens.len() {
        return Err(Error::Parse(
            "SHOW TABLE STATUS has unexpected trailing tokens".into(),
        ));
    }
    Ok((database, pattern))
}

fn mysql_show_index_table(sql: &str) -> Result<sqlparser::ast::ObjectName> {
    let tokens = mysql_ddl_tokens(sql)
        .ok_or_else(|| Error::Parse("SHOW INDEX requires FROM <table>".into()))?;
    let from = tokens
        .iter()
        .enumerate()
        .skip(2)
        .find_map(|(position, _)| {
            (mysql_keyword(&tokens, position, "from") || mysql_keyword(&tokens, position, "in"))
                .then_some(position)
        })
        .ok_or_else(|| Error::Parse("SHOW INDEX requires FROM <table>".into()))?;
    let table_start = from + 1;
    let suffix = (table_start..tokens.len()).find(|&position| {
        mysql_keyword(&tokens, position, "from")
            || mysql_keyword(&tokens, position, "in")
            || mysql_keyword(&tokens, position, "where")
    });
    let table_end = suffix.unwrap_or(tokens.len());
    let table = mysql_table_name(&tokens, table_start, table_end)
        .ok_or_else(|| Error::Parse("SHOW INDEX requires FROM <table>".into()))?;

    let Some(schema_marker) = suffix.filter(|&position| {
        mysql_keyword(&tokens, position, "from") || mysql_keyword(&tokens, position, "in")
    }) else {
        return Ok(table);
    };
    let schema_start = schema_marker + 1;
    let schema_end = (schema_start..tokens.len())
        .find(|&position| mysql_keyword(&tokens, position, "where"))
        .unwrap_or(tokens.len());
    let schema = mysql_table_name(&tokens, schema_start, schema_end)
        .ok_or_else(|| Error::Parse("SHOW INDEX has an invalid database qualifier".into()))?;
    let mut parts = schema.0;
    parts.extend(table.0);
    Ok(sqlparser::ast::ObjectName(parts))
}

/// Parse a MySQL form absent from sqlparser 0.53: `RENAME TABLE a TO b
/// [, c TO d]`, with quoted and schema-qualified names: the old and the new.
fn parse_mysql_rename(
    sql: &str,
) -> Option<Vec<(sqlparser::ast::ObjectName, sqlparser::ast::ObjectName)>> {
    let tokens = mysql_ddl_tokens(sql)?;

    if mysql_keyword(&tokens, 0, "rename")
        && (mysql_keyword(&tokens, 1, "table") || mysql_keyword(&tokens, 1, "tables"))
    {
        let pairs = tokens[2..].split(|token| *token == Token::Comma);
        return pairs
            .map(|pair| {
                // A table may be called `to`, and is then quoted.
                let to = (1..pair.len()).find(|&i| mysql_keyword(pair, i, "to"))?;
                Some((
                    mysql_table_name(pair, 0, to)?,
                    mysql_table_name(pair, to + 1, pair.len())?,
                ))
            })
            .collect();
    }

    None
}

#[derive(Clone, Copy)]
enum MysqlDropKind {
    Index,
    ForeignKey,
}

struct MysqlDrop {
    table: sqlparser::ast::ObjectName,
    name: String,
    kind: MysqlDropKind,
}

/// Parse the MySQL-only index/key removal forms rejected by sqlparser 0.53:
/// `ALTER TABLE t DROP INDEX i`, `ALTER TABLE t DROP FOREIGN KEY fk`, and
/// `DROP INDEX i ON t`. Quoted and schema-qualified table names are accepted.
fn parse_mysql_drop(sql: &str) -> Result<Option<MysqlDrop>> {
    let Some(mut tokens) = mysql_ddl_tokens(sql) else {
        return Ok(None);
    };
    if mysql_keyword(&tokens, 0, "drop") && mysql_keyword(&tokens, 1, "index") {
        let words: Vec<Option<&str>> = (0..tokens.len()).map(|i| mysql_word(&tokens, i)).collect();
        let end = ddlclause::drop_index_options(&words)?;
        tokens.truncate(end);
    }
    Ok(mysql_drop(&tokens))
}

fn mysql_drop(tokens: &[Token]) -> Option<MysqlDrop> {
    if tokens.len() >= 6 && mysql_keyword(tokens, 0, "alter") && mysql_keyword(tokens, 1, "table") {
        let drop_position = tokens.iter().position(
            |token| matches!(token, Token::Word(word) if word.value.eq_ignore_ascii_case("drop")),
        )?;
        let table = mysql_table_name(tokens, 2, drop_position)?;
        if drop_position + 3 == tokens.len()
            && (mysql_keyword(tokens, drop_position + 1, "index")
                || mysql_keyword(tokens, drop_position + 1, "key"))
        {
            return Some(MysqlDrop {
                table,
                name: mysql_word(tokens, drop_position + 2)?.to_string(),
                kind: MysqlDropKind::Index,
            });
        }
        if drop_position + 4 == tokens.len()
            && mysql_keyword(tokens, drop_position + 1, "foreign")
            && mysql_keyword(tokens, drop_position + 2, "key")
        {
            return Some(MysqlDrop {
                table,
                name: mysql_word(tokens, drop_position + 3)?.to_string(),
                kind: MysqlDropKind::ForeignKey,
            });
        }
    }

    if tokens.len() >= 5
        && mysql_keyword(tokens, 0, "drop")
        && mysql_keyword(tokens, 1, "index")
        && mysql_keyword(tokens, 3, "on")
    {
        return Some(MysqlDrop {
            table: mysql_table_name(tokens, 4, tokens.len())?,
            name: mysql_word(tokens, 2)?.to_string(),
            kind: MysqlDropKind::Index,
        });
    }

    None
}

/// Make ALTER TABLE CHANGE/MODIFY collation clauses visible to sqlparser 0.53.
/// Its column-option parser retains `CHARACTER SET <name>` but, unlike the
/// CREATE/ADD column path, does not consume `COLLATE <name>`. The executor maps
/// both spellings onto ElyraSQL's stored text collation.
fn rewrite_alter_column_collations(sql: &str) -> Option<String> {
    let statement = sql.trim_start();
    if !keyword_at(statement.as_bytes(), 0, b"alter") {
        return None;
    }
    let table_position = find_top_level_keyword(statement, b"table")?;
    if !statement[..table_position]
        .trim()
        .eq_ignore_ascii_case("alter")
    {
        return None;
    }
    if find_top_level_keyword(statement, b"change").is_none()
        && find_top_level_keyword(statement, b"modify").is_none()
    {
        return None;
    }

    let mut positions = Vec::new();
    let mut search_from = 0;
    while let Some(relative) = find_top_level_keyword(&sql[search_from..], b"collate") {
        let position = search_from + relative;
        positions.push(position);
        search_from = position + b"collate".len();
    }
    if positions.is_empty() {
        return None;
    }

    let mut rewritten = String::with_capacity(sql.len() + positions.len() * 6);
    let mut copied_through = 0;
    for position in positions {
        rewritten.push_str(&sql[copied_through..position]);
        rewritten.push_str("CHARACTER SET");
        copied_through = position + b"collate".len();
    }
    rewritten.push_str(&sql[copied_through..]);
    Some(rewritten)
}

/// Extract MySQL's single-table `UPDATE ... ORDER BY ... [LIMIT ...]` tail.
/// The UPDATE itself remains on sqlparser 0.53; the tail is parsed by wrapping
/// it in a SELECT, whose ORDER BY / LIMIT AST is already supported.
fn parse_update_modifiers(sql: &str) -> Result<Option<UpdateModifiers>> {
    let trimmed = sql.trim().trim_end_matches(';').trim_end();
    if !keyword_at(trimmed.as_bytes(), 0, b"update") {
        return Ok(None);
    }
    let Some((order_start, order_expr_start)) = find_top_level_order_by(trimmed) else {
        return Ok(None);
    };

    let tail = &trimmed[order_expr_start..];
    let limit_start = find_top_level_keyword(tail, b"limit");
    let order_sql = match limit_start {
        Some(position) => tail[..position].trim(),
        None => tail.trim(),
    };
    if order_sql.is_empty() {
        return Ok(None);
    }
    let limit_sql = limit_start.map(|position| tail[position..].trim());
    let wrapper = match limit_sql {
        Some(limit) => {
            format!("SELECT * FROM __elyra_update_order ORDER BY {order_sql} {limit}")
        }
        None => format!("SELECT * FROM __elyra_update_order ORDER BY {order_sql}"),
    };
    let mut statements = opprec::parse_sql(&MySqlDialect {}, &wrapper)
        .map_err(|error| Error::Parse(error.to_string()))?;
    let Statement::Query(mut query) = statements
        .pop()
        .filter(|_| statements.is_empty())
        .ok_or_else(|| Error::Parse("invalid UPDATE ORDER BY clause".into()))?
    else {
        return Err(Error::Parse("invalid UPDATE ORDER BY clause".into()));
    };
    let order_by = query
        .order_by
        .take()
        .map(|order| order.exprs)
        .unwrap_or_default();
    if query.offset.is_some() {
        return Err(Error::Parse(
            "UPDATE LIMIT does not support an offset".into(),
        ));
    }

    Ok(Some(UpdateModifiers {
        base_sql: trimmed[..order_start].trim_end().to_string(),
        order_by,
        limit: query
            .limit
            .take()
            .map(|limit| exec::eval_usize(&limit))
            .transpose()?,
    }))
}

fn find_top_level_order_by(sql: &str) -> Option<(usize, usize)> {
    let bytes = sql.as_bytes();
    let mut search_from = 0;
    while let Some(order_start) = find_top_level_keyword(&sql[search_from..], b"order") {
        let order_start = search_from + order_start;
        let mut by_start = order_start + b"order".len();
        while bytes.get(by_start).is_some_and(u8::is_ascii_whitespace) {
            by_start += 1;
        }
        if keyword_at(bytes, by_start, b"by") {
            return Some((order_start, by_start + b"by".len()));
        }
        search_from = order_start + b"order".len();
    }
    None
}

/// Byte offset of an ASCII keyword outside quotes and parentheses.
fn find_top_level_keyword(sql: &str, keyword: &[u8]) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut quote = None;
    let mut depth = 0usize;
    let mut position = 0usize;
    while position < bytes.len() {
        let byte = bytes[position];
        if let Some(delimiter) = quote {
            if byte == b'\\' {
                position = position.saturating_add(2);
                continue;
            }
            if byte == delimiter {
                if bytes.get(position + 1) == Some(&delimiter) {
                    position += 2;
                    continue;
                }
                quote = None;
            }
        } else {
            match byte {
                b'\'' | b'"' | b'`' => quote = Some(byte),
                b'#' => {
                    position += 1;
                    while position < bytes.len() && bytes[position] != b'\n' {
                        position += 1;
                    }
                    continue;
                }
                b'-' if crate::sqllex::dash_comment_at(bytes, position) => {
                    position += 2;
                    while position < bytes.len() && bytes[position] != b'\n' {
                        position += 1;
                    }
                    continue;
                }
                b'/' if bytes.get(position + 1) == Some(&b'*') => {
                    position += 2;
                    while position + 1 < bytes.len()
                        && (bytes[position] != b'*' || bytes[position + 1] != b'/')
                    {
                        position += 1;
                    }
                    position = (position + 2).min(bytes.len());
                    continue;
                }
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth == 0 && keyword_at(bytes, position, keyword) => return Some(position),
                _ => {}
            }
        }
        position += 1;
    }
    None
}

fn keyword_at(sql: &[u8], position: usize, keyword: &[u8]) -> bool {
    let Some(candidate) = sql.get(position..position.saturating_add(keyword.len())) else {
        return false;
    };
    if !candidate.eq_ignore_ascii_case(keyword) {
        return false;
    }
    let is_identifier = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
    !position
        .checked_sub(1)
        .and_then(|previous| sql.get(previous))
        .is_some_and(|byte| is_identifier(*byte))
        && !sql
            .get(position + keyword.len())
            .is_some_and(|byte| is_identifier(*byte))
}

/// Remove trailing table options from a `CREATE TABLE (...) <options>` statement
/// that the SQL parser cannot accept in every MySQL spelling (`ENGINE=`,
/// `DEFAULT CHARSET`/`CHARACTER SET`, `COLLATE '...'`, `AUTO_INCREMENT=`,
/// `ROW_FORMAT=`, `COMMENT='...'`, ...). Returns `Some(new_sql)` only when it
/// safely truncated options after the column-definition list. Leaves anything
/// with `PARTITION`/`AS SELECT`/`LIKE` after the columns untouched.
fn strip_create_table_options(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    let mut up = head
        .chars()
        .take(40)
        .collect::<String>()
        .to_ascii_uppercase();
    up.retain(|c| !c.is_whitespace() || c == ' ');
    if !up.starts_with("CREATE") || !up.contains("TABLE") {
        return None;
    }
    // Find the column-list opening paren, tracking string/backtick literals.
    let bytes = sql.as_bytes();
    let mut i = 0usize;
    let open = loop {
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'\'' | b'"' | b'`' => {
                let q = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
            }
            b'(' => break i,
            _ => {}
        }
        i += 1;
    };
    // The first paren only *starts a column list* when nothing before it turned the
    // statement into `CREATE TABLE ... AS <query>` or `... LIKE t`. In a CTAS the
    // first paren usually belongs to the query instead -- `COUNT(*)`, a derived
    // table, a function call -- and treating it as the column list truncated the
    // statement at that paren's partner, silently dropping the rest of the query
    // (`... AS SELECT g, COUNT(*) AS c FROM u GROUP BY g` became
    // `... AS SELECT g, COUNT(*)`, which then failed on an unresolvable column).
    let before_paren = &sql[..open];
    if [b"AS".as_slice(), b"SELECT".as_slice(), b"LIKE".as_slice()]
        .iter()
        .any(|kw| (0..before_paren.len()).any(|p| keyword_at(before_paren.as_bytes(), p, kw)))
    {
        return None;
    }
    // Match the closing paren of the column list.
    let mut depth = 0i32;
    let mut j = open;
    let close = loop {
        if j >= bytes.len() {
            return None;
        }
        match bytes[j] {
            b'\'' | b'"' | b'`' => {
                let q = bytes[j];
                j += 1;
                while j < bytes.len() && bytes[j] != q {
                    j += 1;
                }
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    break j;
                }
            }
            _ => {}
        }
        j += 1;
    };
    let tail = sql[close + 1..].trim().trim_end_matches(';').trim();
    if tail.is_empty() {
        return None;
    }
    let tail_up = tail.to_ascii_uppercase();
    // Preserve clauses the parser genuinely handles / that carry semantics.
    if tail_up.contains("PARTITION") || tail_up.contains("SELECT") || tail_up.starts_with("LIKE") {
        return None;
    }
    // `CREATE TABLE t (...) VALUES ROW(...)` and `... TABLE u` have a query.
    let queries = crate::sqllex::find_top_level(tail, |s, c| {
        ["values", "table"]
            .iter()
            .any(|word| crate::sqllex::keyword_at(s, c.index, word))
    });
    if queries.is_some() {
        return None;
    }
    // Everything after the column list is table options -> drop it, but for
    // the table's collation when it is not the default: written back in the one
    // spelling the parser reads, it reaches the columns (see `create_table`).
    let collation = tableopts::parse(tail)
        .and_then(|options| options.collation)
        .unwrap_or_default();
    let list = &sql[..=close];
    Some(match collation {
        elyra_core::Collation::Ci => list.to_string(),
        other => format!("{list}{TABLE_COLLATION}{}", other.name()),
    })
}

/// The table option `strip_create_table_options` keeps for a table whose
/// collation is not the default, before its name.
const TABLE_COLLATION: &str = " COLLATE=";

/// `TEXT(n)` in a column definition, as the TEXT type MySQL makes of it:
/// the smallest that holds `n` characters of the column's character set --
/// four bytes each in utf8mb4, so `TEXT(63)` is a `TINYTEXT` (252 bytes),
/// `TEXT(64)` a `TEXT` and `TEXT(16384)` a `MEDIUMTEXT`. A `CHARACTER SET`
/// after it counts too: `TEXT(255) CHARACTER SET latin1` is a `TINYTEXT`.
/// `sqlparser` 0.53 has no length on `TEXT`, and refused it.
///
/// Only a `TEXT` right after a name is one, in `CREATE` and `ALTER`: a key
/// part `KEY (text(10))` follows a parenthesis or a comma, and is left alone.
/// A length past 4294967295 is left too, for the parser to refuse.
fn rewrite_text_lengths(sql: &str) -> Option<String> {
    let statement = sql.trim_start().as_bytes();
    if !(keyword_at(statement, 0, b"create") || keyword_at(statement, 0, b"alter"))
        || !contains_ci(sql, "text")
    {
        return None;
    }
    let bytes = sql.as_bytes();
    let skip_space = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let mut out = String::new();
    let mut copied = 0;
    for code in crate::sqllex::code_bytes(sql) {
        let at = code.index;
        if !code.byte.eq_ignore_ascii_case(&b't')
            || at < copied
            || !crate::sqllex::keyword_at(sql, at, "text")
        {
            continue;
        }
        let follows_name = sql[..at]
            .trim_end()
            .bytes()
            .last()
            .is_some_and(|b| b == b'`' || b == b'"' || b == b'_' || b.is_ascii_alphanumeric());
        let open = skip_space(at + 4);
        if !follows_name || bytes.get(open) != Some(&b'(') {
            continue;
        }
        let digits_start = skip_space(open + 1);
        let mut digits_end = digits_start;
        while bytes.get(digits_end).is_some_and(u8::is_ascii_digit) {
            digits_end += 1;
        }
        let close = skip_space(digits_end);
        if digits_end == digits_start || bytes.get(close) != Some(&b')') {
            continue;
        }
        let Some(length) = sql[digits_start..digits_end]
            .parse::<u64>()
            .ok()
            .filter(|&length| length <= u64::from(u32::MAX))
        else {
            continue;
        };
        let octets = length.saturating_mul(text_charset_bytes(&sql[close + 1..]));
        let keyword = match octets {
            0..=255 => "TINYTEXT",
            256..=65_535 => "TEXT",
            65_536..=16_777_215 => "MEDIUMTEXT",
            _ => "LONGTEXT",
        };
        out.push_str(&sql[copied..at]);
        out.push_str(keyword);
        copied = close + 1;
    }
    (copied > 0).then(|| {
        out.push_str(&sql[copied..]);
        out
    })
}

/// The most bytes a character takes in the character set a column
/// definition's rest names first (`CHARACTER SET latin1`, `CHARSET ascii`),
/// before the next column: 4 for utf8mb4 and when none is named.
fn text_charset_bytes(rest: &str) -> u64 {
    let words: Vec<&str> = rest
        .split(|c: char| c.is_whitespace() || c == ',' || c == ')' || c == '(' || c == '=')
        .filter(|word| !word.is_empty())
        .take(3)
        .collect();
    let name = match words.as_slice() {
        [character, set, name, ..]
            if character.eq_ignore_ascii_case("character") && set.eq_ignore_ascii_case("set") =>
        {
            *name
        }
        [charset, name, ..] if charset.eq_ignore_ascii_case("charset") => *name,
        _ => return 4,
    };
    match name
        .trim_matches(|c| c == '\'' || c == '"' || c == '`')
        .to_ascii_lowercase()
        .as_str()
    {
        "latin1" | "ascii" | "binary" | "latin2" | "cp1250" | "cp1251" | "cp1252" => 1,
        "ucs2" => 2,
        "utf8" | "utf8mb3" => 3,
        _ => 4,
    }
}

/// Strip MySQL key-part prefix lengths from inline `CREATE TABLE` indexes.
///
/// `sqlparser` 0.53 parses an inline key column as an [`Ident`] and therefore
/// rejects `KEY key_name (column_name(191))`. ElyraSQL currently stores only
/// full-column index definitions, so this accepts the MySQL syntax without
/// changing the existing catalog or index-maintenance representation. The
/// rewrite is deliberately limited to table-level PRIMARY, UNIQUE, KEY, and
/// INDEX constraints; type widths and expressions elsewhere are left intact.
fn strip_index_prefix_lengths(sql: &str) -> Option<String> {
    let statement = sql.trim_start();
    if !keyword_at(statement.as_bytes(), 0, b"create") {
        return None;
    }

    let open = first_unquoted_lparen(sql)?;
    let before = &sql[..open];
    if find_top_level_keyword(before, b"table").is_none()
        || find_top_level_keyword(before, b"as").is_some()
        || find_top_level_keyword(before, b"select").is_some()
        || find_top_level_keyword(before, b"like").is_some()
    {
        return None;
    }
    let close = matching_paren_end(sql, open)? - 1;

    let body = &sql[open + 1..close];
    let mut changed = false;
    let body = split_top_level(body, ',')
        .into_iter()
        .map(|constraint| {
            let rewritten = strip_index_prefix_lengths_from_constraint(&constraint);
            changed |= rewritten.is_some();
            rewritten.unwrap_or(constraint)
        })
        .collect::<Vec<_>>()
        .join(",");
    changed.then(|| format!("{}{}{}", &sql[..=open], body, &sql[close..]))
}

/// The first opening parenthesis outside quoted SQL text/identifiers.
fn first_unquoted_lparen(sql: &str) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut position = 0;
    while position < bytes.len() {
        match bytes[position] {
            b'\'' | b'"' | b'`' => position = quoted_end(bytes, position)?,
            b'(' => return Some(position),
            _ => position += 1,
        }
    }
    None
}

/// Remove `(digits)` directly following top-level key-column identifiers.
fn strip_index_prefix_lengths_from_constraint(constraint: &str) -> Option<String> {
    if !is_inline_index_constraint(constraint) {
        return None;
    }
    let open = first_unquoted_lparen(constraint)?;
    let close = matching_paren_end(constraint, open)? - 1;
    let columns = &constraint[open + 1..close];
    let bytes = columns.as_bytes();
    let mut depth = 0usize;
    let mut position = 0;
    let mut copied_through = 0;
    let mut rewritten = String::with_capacity(constraint.len());

    while position < bytes.len() {
        match bytes[position] {
            b'\'' | b'"' => position = quoted_end(bytes, position)?,
            b'`' if depth == 0 => {
                let ident_end = quoted_end(bytes, position)?;
                let prefix_end = index_prefix_length_end(bytes, ident_end);
                if prefix_end > ident_end {
                    rewritten.push_str(&columns[copied_through..ident_end]);
                    copied_through = prefix_end;
                    position = prefix_end;
                } else {
                    position = ident_end;
                }
            }
            b'`' => position = quoted_end(bytes, position)?,
            b'(' => {
                depth += 1;
                position += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                position += 1;
            }
            byte if depth == 0 && is_identifier_start(byte) => {
                let ident_end = bare_identifier_end(bytes, position);
                let prefix_end = index_prefix_length_end(bytes, ident_end);
                if prefix_end > ident_end {
                    rewritten.push_str(&columns[copied_through..ident_end]);
                    copied_through = prefix_end;
                    position = prefix_end;
                } else {
                    position = ident_end;
                }
            }
            _ => position += 1,
        }
    }

    if copied_through == 0 {
        return None;
    }
    rewritten.push_str(&columns[copied_through..]);
    Some(format!(
        "{}{}{}",
        &constraint[..=open],
        rewritten,
        &constraint[close..]
    ))
}

fn is_inline_index_constraint(constraint: &str) -> bool {
    let Some(tokens) = mysql_ddl_tokens(constraint) else {
        return false;
    };
    let mut position = 0;
    if mysql_keyword(&tokens, position, "constraint") {
        position += 1;
        if !matches!(tokens.get(position), Some(Token::Word(_))) {
            return false;
        }
        position += 1;
    }
    if mysql_keyword(&tokens, position, "primary") {
        return mysql_keyword(&tokens, position + 1, "key");
    }
    mysql_keyword(&tokens, position, "unique")
        || mysql_keyword(&tokens, position, "key")
        || mysql_keyword(&tokens, position, "index")
}

fn is_identifier_start(byte: u8) -> bool {
    !byte.is_ascii() || byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$')
}

fn bare_identifier_end(bytes: &[u8], mut position: usize) -> usize {
    while bytes.get(position).is_some_and(|byte| {
        !byte.is_ascii() || byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'$')
    }) {
        position += 1;
    }
    position
}

/// Return the byte after a well-formed key-part suffix, or `ident_end` when
/// the following text is not a `(digits)` prefix length.
fn index_prefix_length_end(bytes: &[u8], ident_end: usize) -> usize {
    let mut position = ident_end;
    while bytes
        .get(position)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        position += 1;
    }
    if bytes.get(position) != Some(&b'(') {
        return ident_end;
    }
    position += 1;
    while bytes
        .get(position)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        position += 1;
    }
    let digits_start = position;
    while bytes.get(position).is_some_and(u8::is_ascii_digit) {
        position += 1;
    }
    if position == digits_start {
        return ident_end;
    }
    while bytes
        .get(position)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        position += 1;
    }
    if bytes.get(position) == Some(&b')') {
        position + 1
    } else {
        ident_end
    }
}

/// Return the byte after a quoted SQL literal or identifier.
fn quoted_end(bytes: &[u8], start: usize) -> Option<usize> {
    let quote = *bytes.get(start)?;
    let mut position = start + 1;
    while position < bytes.len() {
        if bytes[position] == b'\\' {
            position = (position + 2).min(bytes.len());
            continue;
        }
        if bytes[position] == quote {
            if bytes.get(position + 1) == Some(&quote) {
                position += 2;
                continue;
            }
            return Some(position + 1);
        }
        position += 1;
    }
    None
}

/// Extract a trailing `LIMIT <n>` from an `UPDATE`/`DELETE` statement when the
/// parser does not accept that MySQL form.
fn parse_dml_limit(sql: &str) -> Option<DmlLimit> {
    let head = sql.trim_start();
    let up = head.get(..7).unwrap_or(head).to_ascii_uppercase();
    if !(up.starts_with("UPDATE ") || up.starts_with("DELETE ")) {
        return None;
    }
    let trimmed = sql.trim_end().trim_end_matches(';').trim_end();
    // Match a trailing `LIMIT <digits>` (case-insensitive).
    let bytes = trimmed.as_bytes();
    let mut i = bytes.len();
    while i > 0 && bytes[i - 1].is_ascii_digit() {
        i -= 1;
    }
    if i == bytes.len() {
        return None; // no trailing number
    }
    let before_num = trimmed[..i].trim_end();
    // Compare the last five *bytes* (LIMIT is ASCII); byte-indexing avoids a
    // panic when `len - 5` would fall inside a multi-byte UTF-8 char. When they
    // do match, `len - 5` is an ASCII (char) boundary, so the split below is safe.
    let bb = before_num.as_bytes();
    if bb.len() >= 5 && bb[bb.len() - 5..].eq_ignore_ascii_case(b"limit") {
        let kept = before_num[..before_num.len() - 5].trim_end();
        return Some(DmlLimit {
            base_sql: kept.to_string(),
            limit: trimmed[i..].parse().ok()?,
        });
    }
    None
}

/// End (exclusive) of a balanced parenthesised group starting at `start` (`(`),
/// quote-aware. None if unbalanced.
fn matching_paren_end(s: &str, start: usize) -> Option<usize> {
    crate::sqllex::matching_paren_end(s, start)
}

/// Fuzz / property entry point: run the full SQL string-preprocessing chain and
/// the parser over arbitrary input. It must **never panic** (only produce
/// `Some`/`None`/`Ok`/`Err`), regardless of how malformed, non-UTF-8-boundary,
/// or adversarial the input is. Driven by both the `cargo-fuzz` target
/// (`fuzz/fuzz_targets/preprocess.rs`) and a stable proptest, so the invariant is
/// checked in normal CI too.
pub fn fuzz_preprocess_parse(sql: &str) {
    // Mirror the real pipeline: reject over-deep expressions before parsing, so
    // neither the parser, the evaluator, nor the AST's Drop can recurse
    // unboundedly on adversarial flat chains.
    if guard_sql_complexity(sql).is_err() {
        return;
    }
    let mut s = sql.to_string();
    if contains_ci(&s, "lock in share mode") {
        s = replace_ci(&s, "lock in share mode", "for share");
    }
    if let Some(x) = rewrite_odd_0x_literals(&s) {
        s = x;
    }
    if let Some(x) = strip_create_table_options(&s) {
        s = x;
    }
    if let Some(x) = printedexpr::rewrite(&s) {
        s = x;
    }
    if let Some(x) = indexddl::normalize(&s) {
        s = x;
    }
    if let Some(x) = strip_index_prefix_lengths(&s) {
        s = x;
    }
    if let Some(x) = rewrite_text_lengths(&s) {
        s = x;
    }
    if let Some(x) = numtype::rewrite(&s) {
        s = x;
    }
    let _ = parse_update_modifiers(&s);
    if let Some(x) = parse_dml_limit(&s) {
        s = x.base_sql;
    }
    if let Some(x) = rewrite_insert_set(&s) {
        s = x;
    }
    if let Some((x, _)) = strip_delete_modifiers(&s) {
        s = x;
    }
    if let Some(x) = rewrite_update_ignore(&s) {
        s = x;
    }
    if let Some(x) = rewrite_comma_update(&s) {
        s = x;
    }
    if let Some(x) = strip_update_histogram(&s) {
        s = x;
    }
    if let Some(x) = rewrite_binary_operator(&s) {
        s = x;
    }
    let _ = mysql_show_tail(&s, 2);
    let _ = mysql_flush(&s);
    let _ = mysql_create_database_with_options(&s);
    let _ = crate::sqllex::binary_literals_as_hex(s.as_bytes());
    let _ = split_top_level(&s, ',');
    let _ = split_top_level(&s, '=');
    // Parse both dialects (the generic one is the ROLLUP / shift fallback).
    let _ = opprec::parse_sql(&MySqlDialect {}, &s);
    if s.to_ascii_lowercase().contains("rollup") || s.contains("<<") || s.contains(">>") {
        let _ = opprec::parse_sql(&crate::dialect::GenericDialect {}, &s);
    }
}

/// Return true if the ASCII keyword `kw` sits at byte offset `i` in `bytes`
/// with word boundaries on both sides (case-insensitive).
/// Split `s` on top-level occurrences of `sep` (paren depth 0, outside
/// single/double-quote and backtick strings). Handles doubled-quote escapes.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    crate::sqllex::split_top_level(s, sep)
}

/// Whether the table of `insert`, the text before an INSERT's `SET`, is what
/// `qualifier` names.
fn ends_with_name(insert: &str, qualifier: &str) -> bool {
    let names = |text: &str| -> Vec<String> {
        let tokens = spanned_tokens(text);
        tokens
            .iter()
            .filter(|(kind, _)| matches!(kind, SpanTok::Word | SpanTok::Quoted))
            .map(|(_, at)| text[at.clone()].trim_matches('`').to_string())
            .take_while(|name| !name.eq_ignore_ascii_case("partition"))
            .collect()
    };
    match (names(insert).last(), names(qualifier).last()) {
        (Some(table), Some(named)) => table == named,
        _ => false,
    }
}

/// Rewrite MySQL's `{INSERT | REPLACE} [options] INTO t SET a = 1, b = 2
/// [ON DUPLICATE KEY UPDATE ...]` into the standard
/// `INSERT [options] INTO t (a, b) VALUES (1, 2) [ON DUPLICATE KEY UPDATE ...]`,
/// which the parser accepts. Returns None if the statement is not an
/// `INSERT ... SET` (e.g. a normal `INSERT ... VALUES`), so callers fall through
/// unchanged. Quote- and paren-aware, so commas/`=` inside string literals or
/// function calls are respected.
fn rewrite_insert_set(sql: &str) -> Option<String> {
    use crate::sqllex::{find_top_level, keyword_at};
    let head = sql.trim_start();
    let replaces = crate::sqllex::keyword_at(head, 0, "REPLACE");
    if !replaces && !crate::sqllex::keyword_at(head, 0, "INSERT") {
        return None;
    }
    let mut set_pos: Option<usize> = None;
    for c in crate::sqllex::code_bytes(sql) {
        if c.depth != 0 {
            continue;
        }
        // A top-level VALUES/SELECT before SET means this is a normal insert;
        // leave it alone.
        if crate::sqllex::keyword_at(sql, c.index, "VALUES")
            || crate::sqllex::keyword_at(sql, c.index, "SELECT")
        {
            return None;
        }
        if crate::sqllex::keyword_at(sql, c.index, "SET") {
            set_pos = Some(c.index);
            break;
        }
    }
    let set_pos = set_pos?;
    let prefix = sql[..set_pos].trim_end();
    let after = &sql[set_pos + 3..];
    let after = after.trim_end().trim_end_matches(';').trim_end();

    // Split off a trailing ON DUPLICATE KEY UPDATE clause (kept verbatim).
    let mut odku: Option<usize> = None;
    for c in crate::sqllex::code_bytes(after) {
        if replaces || c.depth != 0 || !crate::sqllex::keyword_at(after, c.index, "ON") {
            continue;
        }
        // Require "ON DUPLICATE" to avoid false positives.
        if after[c.index..]
            .trim_start()
            .as_bytes()
            .get(..12)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"ON DUPLICATE"))
        {
            odku = Some(c.index);
            break;
        }
    }
    let (assigns, suffix) = match odku {
        Some(k) => (after[..k].trim_end(), Some(after[k..].trim())),
        None => (after, None),
    };
    // A row alias, `SET a = 1 AS new [(x)]`, follows the assignments; it
    // goes after the VALUES list. A top-level AS cannot be part of an
    // assignment's value (a CAST's AS is inside its parentheses).
    let (assigns, row_alias) = match crate::sqllex::code_bytes(assigns)
        .find(|c| c.depth == 0 && crate::sqllex::keyword_at(assigns, c.index, "AS"))
    {
        Some(c) => (
            assigns[..c.index].trim_end(),
            Some(assigns[c.index..].trim()),
        ),
        None => (assigns, None),
    };

    let mut cols = Vec::new();
    let mut vals = Vec::new();
    for part in split_top_level(assigns, ',') {
        let eqs = split_top_level(&part, '=');
        if eqs.len() < 2 {
            return None; // not a clean `col = expr`
        }
        // `t.a = 1`, of the table inserted into, is `a = 1`.
        let col = match eqs[0].trim().rsplit_once('.') {
            Some((qualifier, col)) if ends_with_name(prefix, qualifier) => col.trim(),
            _ => eqs[0].trim(),
        };
        if col.is_empty() {
            return None;
        }
        let val = part[eqs[0].len() + 1..].trim(); // everything after the first '='
        if val.is_empty() {
            return None;
        }
        cols.push(col.to_string());
        vals.push(val.to_string());
    }
    if cols.is_empty() {
        return None;
    }

    // The parser reads the columns before a `PARTITION (...)`.
    let (table, partitions) =
        match find_top_level(prefix, |s, c| keyword_at(s, c.index, "PARTITION")) {
            Some(at) => (&prefix[..at], format!("{} ", &prefix[at..])),
            None => (prefix, String::new()),
        };
    let mut out = format!(
        "{table} ({}) {partitions}VALUES ({})",
        cols.join(", "),
        vals.join(", ")
    );
    if let Some(alias) = row_alias {
        out.push(' ');
        out.push_str(alias);
    }
    if let Some(sfx) = suffix {
        out.push(' ');
        out.push_str(sfx);
    }
    Some(out)
}

/// Rewrite MySQL's `UPDATE [LOW_PRIORITY] [IGNORE] ...` into the `UPDATE [OR
/// IGNORE] ...` sqlparser 0.53 accepts. Without it the parser took `IGNORE` (or
/// `LOW_PRIORITY`) for the table and the real table name for its alias, so
/// every `UPDATE IGNORE t` failed with "no such table: IGNORE". `LOW_PRIORITY`
/// only matters to table-locking engines and is dropped.
fn rewrite_update_ignore(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    if !head
        .as_bytes()
        .get(..6)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"UPDATE"))
    {
        return None;
    }
    let start = sql.len() - head.len();
    let skip_space = |at: usize| at + sql[at..].len() - sql[at..].trim_start().len();
    let mut at = skip_space(start + 6);
    if at == start + 6 {
        return None; // `UPDATEx`, not the keyword
    }
    let mut changed = false;
    if crate::sqllex::keyword_at(sql, at, "LOW_PRIORITY") {
        at = skip_space(at + "LOW_PRIORITY".len());
        changed = true;
    }
    let ignore = crate::sqllex::keyword_at(sql, at, "IGNORE");
    if ignore {
        at = skip_space(at + "IGNORE".len());
    } else if !changed {
        return None;
    }
    let mut out = String::with_capacity(sql.len() + 4);
    out.push_str(&sql[..start]);
    out.push_str(if ignore {
        "UPDATE OR IGNORE "
    } else {
        "UPDATE "
    });
    out.push_str(&sql[at..]);
    Some(out)
}

/// A `DELETE` without its modifiers `LOW_PRIORITY`, `QUICK` and `IGNORE`, and
/// whether the last was one of them. The parser read them as the names of
/// tables to delete from (1109). The first two only matter to engines that
/// lock tables or merge index leaves.
fn strip_delete_modifiers(sql: &str) -> Option<(String, bool)> {
    let start = sql.len() - sql.trim_start().len();
    if !crate::sqllex::keyword_at(sql, start, "DELETE") {
        return None;
    }
    let skip_space = |at: usize| at + sql[at..].len() - sql[at..].trim_start().len();
    let first = skip_space(start + "DELETE".len());
    let (mut at, mut ignore) = (first, false);
    while let Some(word) = ["LOW_PRIORITY", "QUICK", "IGNORE"]
        .into_iter()
        .find(|word| crate::sqllex::keyword_at(sql, at, word))
    {
        ignore |= word == "IGNORE";
        at = skip_space(at + word.len());
    }
    (at > first).then(|| (format!("{}DELETE {}", &sql[..start], &sql[at..]), ignore))
}

/// Rewrite MySQL's comma-style multi-table `UPDATE t1, t2 SET ... WHERE ...`
/// into `UPDATE t1 CROSS JOIN t2 SET ... WHERE ...`, which the parser and the
/// join-UPDATE executor accept (the WHERE supplies the join condition, exactly
/// as in the comma form). Returns None for single-table updates (no top-level
/// comma before SET). Quote/paren/backtick-aware.
fn rewrite_comma_update(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    if !head
        .as_bytes()
        .get(..6)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"UPDATE"))
    {
        return None;
    }
    let update_end = sql.len() - head.len() + 6; // byte just after "UPDATE"
                                                 // Collect the top-level commas of the table list, stopping at SET. Only
                                                 // commas before SET join tables; the ones after it separate assignments.
    let mut list_commas: Vec<usize> = Vec::new();
    let mut saw_set = false;
    for c in crate::sqllex::code_bytes(sql) {
        if c.index < update_end || c.depth != 0 {
            continue;
        }
        if crate::sqllex::keyword_at(sql, c.index, "SET") {
            saw_set = true;
            break;
        }
        if c.byte == b',' {
            list_commas.push(c.index);
        }
    }
    if !saw_set {
        return None;
    }
    if list_commas.is_empty() {
        return None; // single-table UPDATE
    }
    let mut out = String::with_capacity(sql.len() + list_commas.len() * 11);
    let mut prev = 0usize;
    let sb = sql.as_bytes();
    for p in list_commas {
        out.push_str(sql[prev..p].trim_end());
        out.push_str(" CROSS JOIN ");
        // Skip the comma and any whitespace that followed it.
        prev = p + 1;
        while prev < sb.len() && (sb[prev] == b' ' || sb[prev] == b'\t') {
            prev += 1;
        }
    }
    out.push_str(&sql[prev..]);
    Some(out)
}

fn query_has_from(q: &sqlparser::ast::Query) -> bool {
    // Route anything the full engine must handle: SELECTs with a FROM, set
    // operations (UNION/INTERSECT/EXCEPT), CTEs, and nested queries. Only bare
    // literal selects (`SELECT 1`) fall through to the lightweight evaluator.
    if q.with.is_some() {
        return true;
    }
    match q.body.as_ref() {
        sqlparser::ast::SetExpr::Select(s) => {
            // A FROM-less SELECT still needs the full engine when its projection
            // or WHERE contains a subquery (scalar / EXISTS / IN), or when it
            // has row-filtering (WHERE, HAVING), grouping, ordering or paging
            // clauses, which the lightweight literal evaluator does not
            // apply, or an aggregate.
            !s.from.is_empty()
                || s.selection.is_some()
                || s.having.is_some()
                // The names they read are checked, and sort or group nothing.
                || q.order_by.is_some()
                || !matches!(&s.group_by, sqlparser::ast::GroupByExpr::Expressions(by, _) if by.is_empty())
                || q.limit.is_some()
                || q.offset.is_some()
                || select_has_subquery(s)
                // `SELECT AVG(10)`, `SELECT COUNT(*)`: an aggregate over the
                // one row a FROM-less SELECT has, or a window over it.
                || crate::aggregate::projection_has_aggregate(&s.projection)
                || has_window(q, s)
        }
        _ => true,
    }
}

/// Whether SELECT `s`, the body of `q`, computes a window function.
fn has_window(q: &sqlparser::ast::Query, s: &sqlparser::ast::Select) -> bool {
    use sqlparser::ast::SelectItem;
    s.projection.iter().any(|item| match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
            windowspec::has_window(e)
        }
        _ => false,
    }) || q
        .order_by
        .as_ref()
        .is_some_and(|o| o.exprs.iter().any(|o| windowspec::has_window(&o.expr)))
}

/// Whether a SELECT's projection or WHERE contains a subquery expression.
///
/// Asked of `crate::exec`, which walks the whole expression. This used to have
/// its own hand-written walker that stopped at a `CASE` arm and at a function's
/// arguments, so `SELECT ABS((SELECT -1))` was routed to the literal evaluator
/// and refused while `SELECT (SELECT 1) + 1` ran.
fn select_has_subquery(s: &sqlparser::ast::Select) -> bool {
    use sqlparser::ast::SelectItem;
    let has = crate::exec::expr_has_subquery;
    let proj = s.projection.iter().any(|it| match it {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => has(e),
        _ => false,
    });
    proj || s.selection.as_ref().is_some_and(has)
}

#[cfg(test)]
mod insert_set_tests {
    use super::rewrite_insert_set;

    #[test]
    fn basic() {
        assert_eq!(
            rewrite_insert_set("INSERT INTO t SET a = 1, b = 2").unwrap(),
            "INSERT INTO t (a, b) VALUES (1, 2)"
        );
    }

    #[test]
    fn row_alias_follows_the_values() {
        assert_eq!(
            rewrite_insert_set(
                "INSERT INTO t SET a = CAST(1 AS CHAR), b = 2 AS new (x, y) \
                 ON DUPLICATE KEY UPDATE b = new.y"
            )
            .unwrap(),
            "INSERT INTO t (a, b) VALUES (CAST(1 AS CHAR), 2) AS new (x, y) \
             ON DUPLICATE KEY UPDATE b = new.y"
        );
    }

    #[test]
    fn normal_insert_is_left_alone() {
        assert!(rewrite_insert_set("INSERT INTO t (a, b) VALUES (1, 2)").is_none());
        assert!(rewrite_insert_set("INSERT INTO t VALUES (1, 2)").is_none());
        assert!(rewrite_insert_set("INSERT INTO t SELECT * FROM u").is_none());
        assert!(rewrite_insert_set("SELECT 1").is_none());
    }

    #[test]
    fn commas_inside_strings_and_calls() {
        // comma inside a string literal must not split the assignment list
        assert_eq!(
            rewrite_insert_set("INSERT INTO t SET a = 'x,y', b = CONCAT('p','q')").unwrap(),
            "INSERT INTO t (a, b) VALUES ('x,y', CONCAT('p','q'))"
        );
    }

    #[test]
    fn ignore_and_backticks() {
        assert_eq!(
            rewrite_insert_set("INSERT IGNORE INTO `tbl` SET `col` = 5").unwrap(),
            "INSERT IGNORE INTO `tbl` (`col`) VALUES (5)"
        );
    }

    #[test]
    fn on_duplicate_key_update_is_preserved() {
        assert_eq!(
            rewrite_insert_set("INSERT INTO t SET a = 1, b = 2 ON DUPLICATE KEY UPDATE b = b + 1")
                .unwrap(),
            "INSERT INTO t (a, b) VALUES (1, 2) ON DUPLICATE KEY UPDATE b = b + 1"
        );
    }

    #[test]
    fn subquery_value() {
        // a top-level SELECT lives inside parens, so it is not mistaken for
        // `INSERT ... SELECT`, and its inner comma does not split assignments
        assert_eq!(
            rewrite_insert_set("INSERT INTO t SET a = (SELECT MAX(id) FROM u), b = 1").unwrap(),
            "INSERT INTO t (a, b) VALUES ((SELECT MAX(id) FROM u), 1)"
        );
    }
}

#[cfg(test)]
mod deep_statement_small_stack_tests {
    //! A deep statement on a small caller stack must fail with a clean error,
    //! never a process-aborting stack overflow (#116). The depth ceilings are
    //! derived from the thread's actual remaining stack, so the guard refuses a
    //! statement the stack could not evaluate. These run the real engine on a
    //! small thread; if the calibration were too loose, they would SIGABRT the
    //! test binary instead of failing an assertion.
    use super::{Engine, Privilege};

    fn on_small_stack<R: Send + 'static>(kib: usize, f: impl FnOnce() -> R + Send + 'static) -> R {
        std::thread::Builder::new()
            .stack_size(kib * 1024)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap()
    }

    fn block_on<R>(fut: impl std::future::Future<Output = R>) -> R {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(fut)
    }

    /// A shallow query runs; a deep expression is refused. Neither aborts the
    /// 1 MiB thread, and the refusal is monotonic in depth (one crossover).
    #[test]
    fn a_deep_expression_is_refused_not_aborted_on_a_small_stack() {
        let outcomes = on_small_stack(1024, || {
            block_on(async {
                let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
                let session = engine.session();
                let mut out = Vec::new();
                for depth in [1usize, 5, 10, 25, 50, 100, 200, 400, 800, 1600] {
                    let sql = format!("SELECT 1{}", "+1".repeat(depth));
                    let ok = engine
                        .execute(&sql, Privilege::Admin, &session)
                        .await
                        .is_ok();
                    out.push((depth, ok));
                }
                out
            })
        });
        assert!(outcomes[0].1, "depth 1 should run: {outcomes:?}");
        assert!(
            !outcomes.last().unwrap().1,
            "depth 1600 should be refused: {outcomes:?}"
        );
        let first_refused = outcomes.iter().position(|(_, ok)| !ok).unwrap();
        assert!(
            outcomes[first_refused..].iter().all(|(_, ok)| !*ok),
            "refusal must be monotonic in depth: {outcomes:?}"
        );
    }

    /// Every depth the guard lets through runs, up to the first it refuses:
    /// its per-level estimate covers the evaluator's real frame. The fixed
    /// depths above skipped the band where a release build's frame, grown past
    /// the estimate, overflowed a depth the guard allowed.
    #[test]
    fn every_depth_the_guard_allows_runs_on_a_small_stack() {
        let (allowed, refused) = on_small_stack(1024, || {
            block_on(async {
                let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
                let session = engine.session();
                let mut allowed = 0;
                for depth in 1usize..=2000 {
                    let sql = format!("SELECT 1{}", "+1".repeat(depth));
                    if engine
                        .execute(&sql, Privilege::Admin, &session)
                        .await
                        .is_err()
                    {
                        return (allowed, Some(depth));
                    }
                    allowed = depth;
                }
                (allowed, None)
            })
        });
        assert!(allowed >= 1, "depth 1 should run");
        assert!(
            refused.is_some(),
            "a 1 MiB stack refuses some depth up to 2000"
        );
    }

    /// The refusal is the guard's clean error, not a panic, and names the cause.
    #[test]
    fn the_refusal_is_a_clean_error() {
        let msg = on_small_stack(1024, || {
            block_on(async {
                let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
                let session = engine.session();
                let sql = format!("SELECT 1{}", "+1".repeat(1600));
                match engine.execute(&sql, Privilege::Admin, &session).await {
                    Ok(_) => None,
                    Err(e) => Some(e.to_string()),
                }
            })
        });
        let msg = msg.expect("depth 1600 should be refused on a 1 MiB stack");
        assert!(msg.contains("too deeply nested"), "{msg}");
    }

    /// A long `UNION ALL` chain -- deep in total AST but shallow to evaluate --
    /// runs on a stack where a much shallower expression is refused: set-operation
    /// depth is bounded far more loosely than expression nesting, matching how it
    /// executes (iteratively, not recursed per branch). Both on the same 2 MiB
    /// thread, so the contrast is real.
    #[test]
    fn a_union_chain_outlives_a_shallower_expression_on_the_same_stack() {
        let (union_ok, expr_ok) = on_small_stack(2048, || {
            block_on(async {
                let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
                let session = engine.session();
                // 100-branch UNION ALL: total depth 99, but each branch is a
                // trivial expression (bounded by the configured ceiling, not the
                // stack, and well inside what the stack holds).
                let mut union = String::from("SELECT 0");
                for i in 1..100 {
                    union.push_str(&format!(" UNION ALL SELECT {i}"));
                }
                let union_ok = engine
                    .execute(&union, Privilege::Admin, &session)
                    .await
                    .is_ok();
                // A 400-deep arithmetic expression is far shallower in the AST
                // but recurses the evaluator 400 frames deep -- refused here,
                // in a debug build and a release one (whose ~4.4 KiB frame
                // runs 200 levels on 2 MiB).
                let expr = format!("SELECT 1{}", "+1".repeat(400));
                let expr_ok = engine
                    .execute(&expr, Privilege::Admin, &session)
                    .await
                    .is_ok();
                (union_ok, expr_ok)
            })
        });
        assert!(union_ok, "a 100-branch UNION should run on a 2 MiB stack");
        assert!(!expr_ok, "a 400-deep expression should be refused there");
    }

    /// The limit follows the stack: a deep expression refused on a small stack
    /// runs on a generous one.
    #[test]
    fn a_generous_stack_runs_what_a_small_one_refuses() {
        let ok = on_small_stack(32 * 1024, || {
            block_on(async {
                let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
                let session = engine.session();
                let sql = format!("SELECT 1{}", "+1".repeat(400));
                engine
                    .execute(&sql, Privilege::Admin, &session)
                    .await
                    .is_ok()
            })
        });
        assert!(ok, "a 400-deep expression should run on a 32 MiB stack");
    }
}

#[cfg(test)]
mod complexity_guard_tests {
    use super::guard_sql_complexity;

    #[test]
    fn rejects_deep_flat_chains() {
        // Every shape that builds an O(N)-deep AST must be rejected before parse,
        // whichever way it deepens: infix chains, boolean chains, unary chains,
        // JSON `->`/`->>` chains, token-balanced postfix subscript/call chains,
        // and grouping/function nesting.
        let cases = [
            format!("SELECT 1{}", "+1".repeat(40000)), // arithmetic
            format!("SELECT * FROM t WHERE {}", vec!["id=1"; 40000].join(" OR ")), // OR
            format!("SELECT {}1", "NOT ".repeat(40000)), // unary
            format!("SELECT 1 {}", "| 1 ".repeat(40000)), // bitwise
            format!("SELECT '{{}}' {}", "-> '$' ".repeat(40000)), // JSON arrow
            format!("SELECT '{{}}' {}", "->> '$' ".repeat(40000)), // JSON longarrow
            format!("SELECT x{}", "[0]".repeat(40000)), // subscript chain
            format!("SELECT f{}", "()".repeat(40000)), // call chain
            format!("SELECT {}1{}", "(".repeat(40000), ")".repeat(40000)), // parens
            format!("SELECT {}1{}", "ABS(".repeat(40000), ")".repeat(40000)), // func nest
        ];
        for c in &cases {
            assert!(
                guard_sql_complexity(c).is_err(),
                "expected rejection for a deep chain: {}...",
                &c[..30.min(c.len())]
            );
        }
    }

    #[test]
    fn accepts_legit_wide_but_shallow_queries() {
        // A long IN list is a flat Vec (shallow), not a nested chain.
        let in_list = format!(
            "SELECT * FROM t WHERE id IN ({})",
            (0..6000)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        guard_sql_complexity(&in_list).unwrap();
        // A big multi-row INSERT with arithmetic in each value stays shallow
        // because commas and parens reset the per-level chain.
        let rows = (0..5000)
            .map(|i| format!("({i},{i}+{i})"))
            .collect::<Vec<_>>()
            .join(",");
        guard_sql_complexity(&format!("INSERT INTO t VALUES {rows}")).unwrap();
        // A moderate expression chain is fine. (The ceiling is now derived from
        // the current thread's stack -- a small test-harness thread allows far
        // less than a server worker -- so this stays well clear of it; the
        // stack-calibrated refusal is covered in deep_statement_small_stack_tests.)
        guard_sql_complexity(&format!("SELECT 1{}", "+1".repeat(30))).unwrap();
        // A batch of many shallow statements must not be summed into a rejection.
        let batch = "SELECT 1+1; ".repeat(3000);
        guard_sql_complexity(&batch).unwrap();
        // A few JSON arrows / subscripts are fine.
        guard_sql_complexity("SELECT a->'$.x'->'$.y', b[0][1] FROM t").unwrap();
    }
}

#[cfg(test)]
mod comma_update_tests {
    use super::rewrite_comma_update;

    #[test]
    fn two_tables() {
        assert_eq!(
            rewrite_comma_update("UPDATE a, b SET a.v = b.w WHERE a.id = b.id").unwrap(),
            "UPDATE a CROSS JOIN b SET a.v = b.w WHERE a.id = b.id"
        );
    }

    #[test]
    fn single_table_untouched() {
        assert!(rewrite_comma_update("UPDATE t SET v = 1 WHERE id = 2").is_none());
        // comma is in the SET list, not the table list
        assert!(rewrite_comma_update("UPDATE t SET a = 1, b = 2").is_none());
    }

    #[test]
    fn aliases_and_three_tables() {
        assert_eq!(
            rewrite_comma_update("UPDATE a x, b y, c z SET x.v = y.w WHERE x.id = z.id").unwrap(),
            "UPDATE a x CROSS JOIN b y CROSS JOIN c z SET x.v = y.w WHERE x.id = z.id"
        );
    }
}

#[cfg(test)]
mod mysql_ddl_compat_tests {
    use super::{
        mysql_show_index_table, parse_mysql_rename, require_privilege,
        rewrite_alter_column_collations, rewrite_text_lengths, strip_create_table_options,
        strip_index_prefix_lengths, Engine, PrivilegedAction,
    };
    use crate::catalog;
    use crate::dialect::MySqlDialect;
    use elyra_core::Privilege;
    use elyra_storage::Db;
    use sqlparser::ast::{Statement, TableConstraint};
    use sqlparser::parser::Parser;

    #[test]
    fn table_option_stripping_never_touches_a_ctas() {
        // The first paren of a CTAS belongs to the query, not to a column list.
        for sql in [
            "CREATE TABLE c AS SELECT g, COUNT(*) AS c FROM u GROUP BY g",
            "CREATE TABLE c AS SELECT COUNT(*) FROM u",
            "CREATE TABLE c AS SELECT * FROM (SELECT 1) x",
            "CREATE TABLE c AS SELECT CONCAT(a, b) FROM u ORDER BY 1",
            "CREATE TABLE c LIKE other",
        ] {
            assert_eq!(strip_create_table_options(sql), None, "{sql}");
        }
    }

    #[test]
    fn table_option_stripping_still_trims_real_options() {
        assert_eq!(
            strip_create_table_options(
                "CREATE TABLE t (id INT) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
            )
            .as_deref(),
            Some("CREATE TABLE t (id INT)")
        );
        assert_eq!(
            strip_create_table_options("CREATE TABLE `as_of` (id INT) ROW_FORMAT=DYNAMIC")
                .as_deref(),
            Some("CREATE TABLE `as_of` (id INT)")
        );
    }

    /// `TEXT(n)` after a column's name is the TEXT type that holds it; a key
    /// part, a literal, a quoted name and other statements are left alone.
    #[test]
    fn text_lengths_become_the_type_that_holds_them() {
        assert_eq!(
            rewrite_text_lengths(
                "CREATE TABLE t (a TEXT(63), `b` text ( 64 ), c TEXT(255) CHARSET latin1, \
                 d VARCHAR(5) DEFAULT 'TEXT(9)', KEY k (text(5)), KEY j (a, text(4)))"
            )
            .as_deref(),
            Some(
                "CREATE TABLE t (a TINYTEXT, `b` TEXT, c TINYTEXT CHARSET latin1, \
                 d VARCHAR(5) DEFAULT 'TEXT(9)', KEY k (text(5)), KEY j (a, text(4)))"
            )
        );
        assert_eq!(
            rewrite_text_lengths("ALTER TABLE t MODIFY a TEXT(16384)").as_deref(),
            Some("ALTER TABLE t MODIFY a MEDIUMTEXT")
        );
        for unchanged in [
            "SELECT 'a TEXT(5)'",
            "CREATE TABLE t (a TEXT)",
            "CREATE TABLE t (a TEXT(4294967296))",
            "CREATE TABLE t (`a TEXT(5)` INT)",
        ] {
            assert_eq!(rewrite_text_lengths(unchanged), None, "{unchanged}");
        }
    }

    #[test]
    fn strips_only_inline_index_prefix_lengths() {
        let sql = "CREATE TABLE `prefixes` (\
            `id` INT,\
            `select` VARCHAR(255),\
            `body` VARCHAR(255),\
            PRIMARY KEY (`id`(8)),\
            UNIQUE KEY `uniq_select` (`select` (191)),\
            KEY `body prefix` (`body`(16), `select`( 12 ))\
        )";
        let rewritten = strip_index_prefix_lengths(sql).unwrap();
        let statements = Parser::parse_sql(&MySqlDialect {}, &rewritten).unwrap();
        let [Statement::CreateTable(table)] = statements.as_slice() else {
            panic!("expected CREATE TABLE");
        };

        assert!(matches!(
            &table.constraints[0],
            TableConstraint::PrimaryKey { columns, .. }
                if columns.iter().map(|column| column.value.as_str()).eq(["id"])
        ));
        assert!(matches!(
            &table.constraints[1],
            TableConstraint::Unique {
                index_name: Some(name),
                columns,
                ..
            } if name.value == "uniq_select"
                && columns.iter().map(|column| column.value.as_str()).eq(["select"])
        ));
        assert!(matches!(
            &table.constraints[2],
            TableConstraint::Index {
                name: Some(name),
                columns,
                ..
            } if name.value == "body prefix"
                && columns.iter().map(|column| column.value.as_str()).eq(["body", "select"])
        ));

        assert!(strip_index_prefix_lengths(
            "CREATE TABLE widths (name VARCHAR(191), CHECK (length(name) > 1))"
        )
        .is_none());
        assert!(
            strip_index_prefix_lengths("CREATE TABLE copy AS SELECT name(191) FROM widths")
                .is_none()
        );
    }

    #[tokio::test]
    async fn creates_catalog_indexes_from_prefixed_key_parts() {
        let engine = Engine::new(Db::in_memory().unwrap());
        let session = engine.session();
        engine
            .execute(
                "CREATE TABLE `prefixes` (\
                    `id` VARCHAR(20),\
                    `select` VARCHAR(255),\
                    `body` VARCHAR(255),\
                    PRIMARY KEY (`id`(8)),\
                    UNIQUE KEY `uniq_select` (`select`(191)),\
                    KEY `body prefix` (`body`(16), `select`(12))\
                ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
                Privilege::Admin,
                &session,
            )
            .await
            .unwrap();

        let definition = catalog::load(&session, "prefixes").await.unwrap();
        assert_eq!(definition.pk_cols, vec![0]);
        assert_eq!(
            definition
                .indexes
                .iter()
                .map(|index| (index.name.as_str(), index.cols.as_slice(), index.unique))
                .collect::<Vec<_>>(),
            [
                ("uniq_select", &[1][..], true),
                ("body prefix", &[2, 1][..], false),
            ]
        );
    }

    #[test]
    fn rewrites_only_alter_change_and_modify_collations() {
        assert_eq!(
            rewrite_alter_column_collations(
                "ALTER TABLE t CHANGE a b TEXT COLLATE 'utf8mb4_0900_ai_ci'"
            )
            .as_deref(),
            Some("ALTER TABLE t CHANGE a b TEXT CHARACTER SET 'utf8mb4_0900_ai_ci'")
        );
        assert_eq!(
            rewrite_alter_column_collations(
                "ALTER TABLE t MODIFY a TEXT COLLATE utf8mb4_bin, \
                 CHANGE b c TEXT COLLATE utf8mb4_0900_ai_ci"
            )
            .as_deref(),
            Some(
                "ALTER TABLE t MODIFY a TEXT CHARACTER SET utf8mb4_bin, \
                 CHANGE b c TEXT CHARACTER SET utf8mb4_0900_ai_ci"
            )
        );
        assert!(
            rewrite_alter_column_collations("CREATE TABLE t (a TEXT COLLATE utf8mb4_bin)")
                .is_none()
        );
    }

    #[test]
    fn parses_mysql_rename_forms() {
        match parse_mysql_rename("RENAME TABLE `old_table` TO `new_table`") {
            Some(pairs) => {
                let [(old, new)] = pairs.as_slice() else {
                    panic!("expected one pair");
                };
                assert_eq!(old.to_string(), "old_table");
                assert_eq!(new.to_string(), "new_table");
            }
            _ => panic!("expected a table rename"),
        }
    }

    #[test]
    fn parses_mysql_show_index_qualifiers() {
        assert_eq!(
            mysql_show_index_table("SHOW INDEX FROM `tenant`.`victim` WHERE Key_name = 'idx'")
                .unwrap()
                .to_string(),
            "tenant.victim"
        );
        assert_eq!(
            mysql_show_index_table("SHOW KEYS FROM `victim` IN `tenant`")
                .unwrap()
                .to_string(),
            "tenant.victim"
        );
        assert_eq!(
            mysql_show_index_table("SHOW INDEX FROM `where`")
                .unwrap()
                .to_string(),
            "where"
        );
    }

    #[test]
    fn shared_privilege_gate_enforces_the_required_tier() {
        assert!(require_privilege(Privilege::Admin, PrivilegedAction::AlterTable).is_ok());
        assert!(require_privilege(Privilege::Write, PrivilegedAction::AlterTable).is_err());
        assert!(require_privilege(Privilege::Read, PrivilegedAction::LockTables).is_err());
        assert!(require_privilege(
            Privilege::Write,
            PrivilegedAction::Statement(Privilege::Write)
        )
        .is_ok());
    }
}

#[cfg(test)]
mod case_insensitive_search_tests {
    use super::{contains_ci, replace_ci, rewrite_odd_0x_literals};

    #[test]
    fn finds_ascii_needles_without_copying_unicode_haystacks() {
        assert!(contains_ci(
            "SELECT 'å🚗' LOCK In ShArE MoDe",
            "lock in share mode"
        ));
        assert!(!contains_ci("SELECT 'lock 🚗 mode'", "lock in share mode"));
    }

    #[test]
    fn replaces_all_ascii_case_variants_without_damaging_unicode() {
        assert_eq!(
            replace_ci(
                "SELECT 'å🚗' LOCK IN SHARE MODE lock in share mode",
                "lock in share mode",
                "for share"
            ),
            "SELECT 'å🚗' for share for share"
        );
        assert_eq!(
            replace_ci(
                "INSERT INTO t VALUES ('lock in share mode', \"LOCK IN SHARE MODE\") /* lock in share mode */",
                "lock in share mode",
                "for share"
            ),
            "INSERT INTO t VALUES ('lock in share mode', \"LOCK IN SHARE MODE\") /* lock in share mode */"
        );
    }

    #[test]
    fn pads_only_unquoted_odd_length_0x_literals() {
        assert_eq!(
            rewrite_odd_0x_literals(
                r#"SELECT 0xF, 0Xabc, 0xAB, X'F', '0xF', "0xF", `0xF`, value0xF"#
            )
            .as_deref(),
            Some(r#"SELECT 0x0F, 0X0abc, 0xAB, X'F', '0xF', "0xF", `0xF`, value0xF"#)
        );
    }
}

#[cfg(test)]
mod session_set_tests {
    use super::{Engine, Privilege, QueryResult, Session};
    use elyra_core::Value;

    async fn execute(engine: &Engine, session: &Session, sql: &str) {
        engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap();
    }

    async fn rows(engine: &Engine, session: &Session, sql: &str) -> Vec<Vec<Value>> {
        let mut results = engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap();
        assert_eq!(results.len(), 1, "expected one result for {sql}");
        let QueryResult::Rows(mut stream) = results.remove(0) else {
            panic!("expected rows for {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(1024).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch);
        }
    }

    #[tokio::test]
    async fn session_set_applies_and_reports_the_supported_variables() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();

        execute(
            &engine,
            &session,
            "SET @@session.sql_mode = 'ANSI_QUOTES,NO_AUTO_VALUE_ON_ZERO'",
        )
        .await;
        assert_eq!(
            rows(&engine, &session, "SELECT @@session.sql_mode, @@sql_mode",).await,
            vec![vec![
                Value::Text("ANSI_QUOTES,NO_AUTO_VALUE_ON_ZERO".into()),
                Value::Text("ANSI_QUOTES,NO_AUTO_VALUE_ON_ZERO".into()),
            ]]
        );

        execute(
            &engine,
            &session,
            "CREATE TABLE session_set_auto (id INT AUTO_INCREMENT PRIMARY KEY)",
        )
        .await;
        execute(&engine, &session, "INSERT INTO session_set_auto VALUES (0)").await;
        assert_eq!(
            rows(&engine, &session, "SELECT \"id\" FROM \"session_set_auto\"",).await,
            vec![vec![Value::Int(0)]]
        );

        execute(
            &engine,
            &session,
            "CREATE TABLE session_set_parent (id INT PRIMARY KEY)",
        )
        .await;
        execute(
            &engine,
            &session,
            "CREATE TABLE session_set_child (id INT PRIMARY KEY, parent_id INT, \
             FOREIGN KEY (parent_id) REFERENCES session_set_parent(id))",
        )
        .await;
        execute(&engine, &session, "SET FOREIGN_KEY_CHECKS = 0").await;
        execute(
            &engine,
            &session,
            "INSERT INTO session_set_child VALUES (1, 99)",
        )
        .await;
        assert_eq!(
            rows(&engine, &session, "SELECT @@foreign_key_checks").await,
            vec![vec![Value::Int(0)]]
        );

        execute(
            &engine,
            &session,
            "CREATE TABLE session_set_concat (id INT PRIMARY KEY, value VARCHAR(4))",
        )
        .await;
        execute(
            &engine,
            &session,
            "INSERT INTO session_set_concat VALUES (1, 'ab'), (2, 'cd'), (3, 'ef')",
        )
        .await;
        execute(&engine, &session, "SET group_concat_max_len = 5").await;
        assert_eq!(
            rows(
                &engine,
                &session,
                "SELECT GROUP_CONCAT(value) FROM session_set_concat",
            )
            .await,
            vec![vec![Value::Text("ab,cd".into())]]
        );
        assert_eq!(
            rows(&engine, &session, "SELECT @@group_concat_max_len").await,
            vec![vec![Value::Int(5)]]
        );

        execute(
            &engine,
            &session,
            "SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        )
        .await;
        assert_eq!(
            rows(&engine, &session, "SELECT @@transaction_isolation").await,
            vec![vec![Value::Text("SERIALIZABLE".into())]]
        );
        execute(
            &engine,
            &session,
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        )
        .await;
        assert_eq!(
            rows(&engine, &session, "SELECT @@transaction_isolation").await,
            vec![vec![Value::Text("READ-COMMITTED".into())]]
        );
        assert_eq!(
            rows(&engine, &session, "SHOW VARIABLES LIKE 'sql_mode'").await,
            vec![vec![
                Value::Text("sql_mode".into()),
                Value::Text("ANSI_QUOTES,NO_AUTO_VALUE_ON_ZERO".into()),
            ]]
        );
    }

    #[tokio::test]
    async fn autocommit_zero_buffers_writes_until_commit_or_disconnect() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let setup = engine.session();
        execute(
            &engine,
            &setup,
            "CREATE TABLE session_set_txn (id INT PRIMARY KEY)",
        )
        .await;

        let writer = engine.session();
        let reader = engine.session();
        execute(&engine, &writer, "SET @@session.autocommit = 0").await;
        assert_eq!(
            rows(&engine, &writer, "SELECT @@autocommit").await,
            vec![vec![Value::Int(0)]]
        );
        assert_eq!(
            rows(&engine, &writer, "SELECT @@global.autocommit").await,
            vec![vec![Value::Int(1)]]
        );
        execute(&engine, &writer, "INSERT INTO session_set_txn VALUES (1)").await;
        assert_eq!(
            rows(&engine, &reader, "SELECT COUNT(*) FROM session_set_txn").await,
            vec![vec![Value::Int(0)]]
        );
        execute(&engine, &writer, "COMMIT").await;
        assert_eq!(
            rows(&engine, &reader, "SELECT COUNT(*) FROM session_set_txn").await,
            vec![vec![Value::Int(1)]]
        );

        execute(&engine, &writer, "INSERT INTO session_set_txn VALUES (2)").await;
        assert_eq!(
            rows(&engine, &reader, "SELECT COUNT(*) FROM session_set_txn").await,
            vec![vec![Value::Int(1)]]
        );
        execute(&engine, &writer, "SET autocommit = 1").await;
        assert_eq!(
            rows(&engine, &reader, "SELECT COUNT(*) FROM session_set_txn").await,
            vec![vec![Value::Int(2)]]
        );

        let abandoned = engine.session();
        execute(&engine, &abandoned, "SET autocommit = 0").await;
        execute(
            &engine,
            &abandoned,
            "INSERT INTO session_set_txn VALUES (3)",
        )
        .await;
        drop(abandoned);
        assert_eq!(
            rows(&engine, &reader, "SELECT COUNT(*) FROM session_set_txn").await,
            vec![vec![Value::Int(2)]]
        );
    }
}

#[cfg(test)]
mod fuzz_props {
    use super::{
        parse_dml_limit, parse_mysql_rename, parse_update_modifiers,
        rewrite_alter_column_collations, rewrite_comma_update, rewrite_insert_set,
        rewrite_odd_0x_literals, split_top_level, strip_create_table_options,
        strip_index_prefix_lengths,
    };
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4000))]

        /// The SQL preprocessing rewriters and splitters must never panic on any
        /// input -- including multi-byte UTF-8, unbalanced quotes/parens, and
        /// arbitrary control characters. (Byte-offset slicing is the classic
        /// hazard here.)
        #[test]
        fn preprocess_never_panics(s in "(?s).{0,120}") {
            let _ = rewrite_insert_set(&s);
            let _ = rewrite_comma_update(&s);
            let _ = strip_create_table_options(&s);
            let _ = strip_index_prefix_lengths(&s);
            let _ = parse_dml_limit(&s);
            let _ = parse_update_modifiers(&s);
            let _ = parse_mysql_rename(&s);
            let _ = rewrite_alter_column_collations(&s);
            let _ = rewrite_odd_0x_literals(&s);
            let _ = split_top_level(&s, ',');
            let _ = split_top_level(&s, '=');
        }

        /// The stored-procedure body parser is hand-written over raw text and
        /// runs on whatever an admin typed. Under `panic = "abort"` a panic in it
        /// is not a failed statement but a dead server, so it must return an
        /// error for every input, including ones with multi-byte characters
        /// where the ASCII keyword offsets would otherwise slice mid-char.
        #[test]
        fn proc_parse_never_panics(s in "(?s).{0,160}") {
            let _ = super::proc::parse(&s);
        }

        /// Bias toward the statement forms the body parser dispatches on, so the
        /// branches past each keyword check are exercised with hostile tails.
        #[test]
        fn proc_parse_targeted_shapes_never_panic(a in "(?s).{0,50}") {
            for head in [
                "DECLARE ", "DECLARE  cursor ", "DECLARE x CURSOR ", "DECLARE CONTINUE HANDLER FOR ",
                "DECLARE EXIT HANDLER FOR SQLSTATE ", "OPEN ", "CLOSE ", "FETCH ", "SET ",
                "IF ", "WHILE ", "LOOP ", "REPEAT ", "LEAVE ", "ITERATE ", "RETURN ",
                "SELECT ", "INSERT INTO t VALUES (",
            ] {
                let _ = super::proc::parse(&format!("{head}{a};"));
                let _ = super::proc::parse(&format!("{head}{a} cursor {a};"));
                let _ = super::proc::parse(&format!("BEGIN {head}{a}; END"));
            }
        }

        /// Bias toward the shapes the rewriters actually rewrite so the code
        /// paths past the prefix check are exercised; still must not panic, and
        /// any produced string must be valid (char-boundary safe by construction).
        #[test]
        fn targeted_shapes_never_panic(a in "(?s).{0,60}") {
            let _ = rewrite_insert_set(&format!("INSERT INTO t SET {a}"));
            let _ = rewrite_insert_set(&format!("INSERT IGNORE INTO `t` SET {a}"));
            let _ = rewrite_comma_update(&format!("UPDATE {a} SET x = 1 WHERE y = 2"));
            let _ = strip_create_table_options(&format!("CREATE TABLE t (id INT) {a}"));
            let _ = strip_index_prefix_lengths(&format!("CREATE TABLE t (KEY i (a(191))) {a}"));
            let _ = rewrite_alter_column_collations(&format!(
                "ALTER TABLE t CHANGE a b TEXT {a}"
            ));
        }

        /// split_top_level round-trips: joining the parts with the separator
        /// reproduces the input exactly (no bytes lost or added).
        #[test]
        fn split_top_level_roundtrips(s in "(?s).{0,80}") {
            let parts = split_top_level(&s, ',');
            prop_assert_eq!(parts.join(","), s);
        }

        /// The full preprocessing + parse entry point (also driven by cargo-fuzz)
        /// never panics on arbitrary input.
        #[test]
        fn fuzz_entry_never_panics(s in "(?s).{0,120}") {
            crate::fuzz_preprocess_parse(&s);
        }

        /// Biased toward the shapes the rewriters/fallbacks target.
        #[test]
        fn fuzz_entry_targeted(a in "(?s).{0,60}") {
            crate::fuzz_preprocess_parse(&format!("INSERT INTO t SET {a}"));
            crate::fuzz_preprocess_parse(&format!("UPDATE {a} SET x=1 WHERE y=2"));
            crate::fuzz_preprocess_parse(&format!("SELECT a FROM t GROUP BY a {a} WITH ROLLUP"));
            crate::fuzz_preprocess_parse(&format!("SELECT {a} << {a}"));
        }
    }
}

#[cfg(test)]
mod parse_dml_limit_utf8 {
    use super::parse_dml_limit;
    #[test]
    fn multibyte_before_limit_does_not_panic() {
        // 'é' is 2 bytes; various offsets before a trailing number must not panic.
        for s in [
            "UPDATE t SET x=é 5",
            "DELETE FROM té 9",
            "UPDATE é limité 3",
            "UPDATE tμλ 12",
        ] {
            let _ = parse_dml_limit(s);
        }
        // Sanity: a real LIMIT retains both the base statement and row bound.
        assert_eq!(
            parse_dml_limit("UPDATE t SET x=1 LIMIT 5")
                .map(|parsed| (parsed.base_sql, parsed.limit)),
            Some(("UPDATE t SET x=1".into(), 5))
        );
    }
}

#[cfg(test)]
mod stored_procedure_user_var_tests {
    //! `SET @var` inside a procedure body reaches the session's user variables
    //! (#120). Every expected value here is one MySQL 8.4 produced.
    use super::{Engine, Privilege, QueryResult, Session};
    use elyra_core::Value;

    async fn engine() -> (Engine, Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        (engine, session)
    }

    async fn execute(engine: &Engine, session: &Session, sql: &str) {
        engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap_or_else(|e| panic!("{sql}\n  -> {e}"));
    }

    async fn scalar(engine: &Engine, session: &Session, sql: &str) -> Value {
        let mut results = engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap();
        let QueryResult::Rows(mut stream) = results.remove(0) else {
            panic!("expected rows for {sql}");
        };
        stream.next_batch(1).await.unwrap().remove(0).remove(0)
    }

    /// The issue's repro: a `@var` set in the body is visible to the caller
    /// afterwards. MySQL returns 6.
    #[tokio::test]
    async fn a_user_var_set_in_the_body_reaches_the_session() {
        let (engine, s) = engine().await;
        execute(
            &engine,
            &s,
            "CREATE PROCEDURE p() BEGIN SET @total = 6; END",
        )
        .await;
        execute(&engine, &s, "CALL p()").await;
        assert_eq!(scalar(&engine, &s, "SELECT @total").await, Value::Int(6));
    }

    /// A loop that reads and writes the same `@var` accumulates across
    /// iterations -- the body must *see* the session value it just wrote.
    /// MySQL: 0+1+2+3+4 = 10.
    #[tokio::test]
    async fn a_body_reads_back_the_user_var_it_writes() {
        let (engine, s) = engine().await;
        execute(
            &engine,
            &s,
            "CREATE PROCEDURE p_acc() BEGIN \
               DECLARE i INT DEFAULT 0; \
               SET @total = 0; \
               WHILE i < 5 DO SET @total = @total + i; SET i = i + 1; END WHILE; \
             END",
        )
        .await;
        execute(&engine, &s, "CALL p_acc()").await;
        assert_eq!(scalar(&engine, &s, "SELECT @total").await, Value::Int(10));
    }

    /// A body reads a `@var` the caller set before the CALL. MySQL: 4*10 = 40.
    #[tokio::test]
    async fn a_body_reads_a_user_var_the_caller_set() {
        let (engine, s) = engine().await;
        execute(
            &engine,
            &s,
            "CREATE PROCEDURE p_rc() BEGIN SET @out = @base * 10; END",
        )
        .await;
        execute(&engine, &s, "SET @base = 4").await;
        execute(&engine, &s, "CALL p_rc()").await;
        assert_eq!(scalar(&engine, &s, "SELECT @out").await, Value::Int(40));
    }

    /// A local `total` and a session `@total` are distinct: assigning one does
    /// not touch the other. MySQL: `@total` = 7, `@localseen` = 100 (the local's
    /// value), proving `SET total = ...` and `SET @total = ...` hit different
    /// homes.
    #[tokio::test]
    async fn a_local_and_a_user_var_of_the_same_name_do_not_collide() {
        let (engine, s) = engine().await;
        execute(
            &engine,
            &s,
            "CREATE PROCEDURE p_local() BEGIN \
               DECLARE total INT DEFAULT 99; \
               SET @total = 7; \
               SET total = total + 1; \
               SET @localseen = total; \
             END",
        )
        .await;
        execute(&engine, &s, "CALL p_local()").await;
        assert_eq!(scalar(&engine, &s, "SELECT @total").await, Value::Int(7));
        assert_eq!(
            scalar(&engine, &s, "SELECT @localseen").await,
            Value::Int(100)
        );
    }
}

#[cfg(test)]
mod set_operation_chain_tests {
    use super::{guard_sql_complexity, Engine, Privilege, QueryResult};
    use elyra_core::Value;

    async fn rows(sql: &str) -> Vec<Vec<Value>> {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        let mut results = engine
            .execute(sql, Privilege::Admin, &session)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        match results.remove(0) {
            QueryResult::Rows(mut stream) => {
                let mut out = Vec::new();
                loop {
                    let batch = stream.next_batch(4096).await.unwrap();
                    if batch.is_empty() {
                        break;
                    }
                    out.extend(batch);
                }
                out
            }
            _ => panic!("expected rows"),
        }
    }

    fn chain(n: usize, op: &str) -> String {
        (0..n)
            .map(|i| format!("SELECT {i}"))
            .collect::<Vec<_>>()
            .join(op)
    }

    /// The reported bug: a flat chain died at 65 branches because each one cost
    /// a level of execution recursion. Branches are independent, so the count is
    /// not a real limit on the work.
    #[tokio::test]
    async fn a_long_flat_union_chain_runs() {
        // Kept to 200. The depth limit allows far more -- a server runs 2,000 --
        // but every deep construct is heavier on a debug test thread's stack
        // than on a server worker's, and that is not specific to set operations:
        // a 500-deep `1+1+1...` expression, well inside the same limit, behaves
        // the same way. The large-chain ceiling is verified against a running
        // server instead, where it belongs.
        for n in [65usize, 150, 200] {
            let out = rows(&chain(n, " UNION ALL ")).await;
            assert_eq!(out.len(), n, "{n} branches");
            assert_eq!(out[0][0], Value::Int(0));
            assert_eq!(out[n - 1][0], Value::Int((n - 1) as i64));
        }
    }

    /// Flattening dedups once across the whole chain instead of pairwise. Set
    /// union is associative, so the answer must be identical.
    #[tokio::test]
    async fn a_long_distinct_chain_dedups_across_every_branch() {
        let sql = std::iter::repeat_n("SELECT 7", 200)
            .collect::<Vec<_>>()
            .join(" UNION ");
        let out = rows(&sql).await;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][0], Value::Int(7));
    }

    /// A chain is only flattened while the quantifier is identical all the way
    /// down. `(A UNION B) UNION ALL C` keeps A's duplicates out but not C's,
    /// which is neither a three-way ALL nor a three-way DISTINCT. Values checked
    /// against MySQL 8.4.
    #[tokio::test]
    async fn mixed_quantifiers_keep_their_pairwise_meaning() {
        // (1 UNION 1) -> {1}, then UNION ALL 1 -> [1, 1].
        let out = rows("SELECT 1 UNION SELECT 1 UNION ALL SELECT 1").await;
        assert_eq!(out.len(), 2);

        // (1 UNION ALL 1) -> [1, 1], then UNION 2 dedups the lot -> {1, 2}.
        let out = rows("SELECT 1 UNION ALL SELECT 1 UNION SELECT 2").await;
        assert_eq!(out.len(), 2);
    }

    /// INTERSECT and EXCEPT are not associative the way UNION is, so they keep
    /// the pairwise path. Values checked against MySQL 8.4.
    #[tokio::test]
    async fn mixed_operators_are_unaffected() {
        // `(1 UNION 2) EXCEPT 1` -> {2}: same precedence, left to right.
        assert_eq!(
            rows("SELECT 1 UNION SELECT 2 EXCEPT SELECT 1").await.len(),
            1
        );
        // `1 UNION ALL (2 INTERSECT 2)` -> [1, 2]: INTERSECT binds tighter.
        assert_eq!(
            rows("SELECT 1 UNION ALL SELECT 2 INTERSECT SELECT 2")
                .await
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn the_outer_clauses_still_apply_to_the_whole_chain() {
        let out =
            rows("SELECT 3 UNION ALL SELECT 1 UNION ALL SELECT 2 ORDER BY 1 DESC LIMIT 2").await;
        assert_eq!(out.len(), 2);
        assert_eq!(out[0][0], Value::Int(3));
        assert_eq!(out[1][0], Value::Int(2));
    }

    /// Execution no longer recurses per branch, but parsing, cloning and
    /// dropping the tree still do, and only this guard runs before the parser
    /// sees it. Without it a long enough chain aborts the process rather than
    /// answering — measured: parsing survives about 10,000 branches and the
    /// limit here is 2,000.
    #[test]
    fn a_chain_past_the_depth_limit_is_refused_before_parsing() {
        assert!(guard_sql_complexity(&chain(2_001, " UNION ALL ")).is_ok());
        let refused = guard_sql_complexity(&chain(50_000, " UNION ALL "));
        assert!(refused.is_err(), "a 50,000-branch chain must be refused");
        assert!(
            format!("{}", refused.unwrap_err()).contains("deeply nested"),
            "and say why"
        );
        // The same protection for the other two set operators.
        assert!(guard_sql_complexity(&chain(50_000, " INTERSECT ")).is_err());
        assert!(guard_sql_complexity(&chain(50_000, " EXCEPT ")).is_err());
    }
}

#[cfg(test)]
mod update_ignore_tests {
    use super::rewrite_update_ignore;

    #[test]
    fn the_modifiers_become_the_parser_spelling() {
        for (sql, want) in [
            (
                "UPDATE IGNORE t SET x = 1",
                Some("UPDATE OR IGNORE t SET x = 1"),
            ),
            (
                "  update  ignore\n`t` SET x = 1",
                Some("  UPDATE OR IGNORE `t` SET x = 1"),
            ),
            (
                "UPDATE LOW_PRIORITY IGNORE t, u SET t.x = u.x",
                Some("UPDATE OR IGNORE t, u SET t.x = u.x"),
            ),
            (
                "UPDATE LOW_PRIORITY t SET x = 1",
                Some("UPDATE t SET x = 1"),
            ),
            ("UPDATE t SET x = 1", None),
            ("UPDATE ignored SET x = 1", None),
            ("UPDATE `ignore` SET x = 1", None),
            ("SELECT 1 FROM t WHERE s = 'UPDATE IGNORE'", None),
        ] {
            assert_eq!(rewrite_update_ignore(sql).as_deref(), want, "{sql}");
        }
    }
}

#[cfg(test)]
mod binary_operator_tests {
    use super::rewrite_binary_operator;

    #[test]
    fn the_operator_becomes_a_cast() {
        for (sql, want) in [
            (
                "SELECT id FROM w WHERE BINARY s = 'x'",
                "SELECT id FROM w WHERE CAST(s AS BINARY) = 'x'",
            ),
            (
                "SELECT 1 FROM w WHERE BINARY w.s = 'x' AND binary `a b`.c = 'y'",
                "SELECT 1 FROM w WHERE CAST(w.s AS BINARY) = 'x' AND CAST(`a b`.c AS BINARY) = 'y'",
            ),
            (
                "SELECT BINARY UPPER(s), BINARY 'a' = 'A' FROM w",
                "SELECT CAST(UPPER(s) AS BINARY), CAST('a' AS BINARY) = 'A' FROM w",
            ),
            (
                "UPDATE w SET n = 1 WHERE s LIKE BINARY 'a%'",
                "UPDATE w SET n = 1 WHERE s LIKE CAST('a%' AS BINARY)",
            ),
            (
                "SELECT 1 FROM w WHERE BINARY (s) = @v",
                "SELECT 1 FROM w WHERE CAST((s) AS BINARY) = @v",
            ),
        ] {
            assert_eq!(rewrite_binary_operator(sql).as_deref(), Some(want), "{sql}");
        }
    }

    #[test]
    fn the_type_is_left_alone() {
        for sql in [
            "SELECT CAST(s AS BINARY) FROM w",
            "SELECT CONVERT(s, BINARY) FROM w",
            "SELECT CONVERT(s, BINARY(16)) FROM w",
            "SELECT CONVERT(s USING binary) FROM w",
            "SELECT CAST(s AS CHAR CHARACTER SET binary) FROM w",
            "SELECT 'BINARY s' FROM w",
            "SELECT `binary` FROM w",
            "CREATE TABLE t (b BINARY(16), c VARCHAR(5) CHARACTER SET binary)",
            "ALTER TABLE t MODIFY b BINARY(16)",
            "SELECT 1 FROM w -- BINARY s",
        ] {
            assert_eq!(rewrite_binary_operator(sql), None, "{sql}");
        }
    }
}

#[cfg(test)]
mod mysqldump_statement_tests {
    use super::*;

    #[test]
    fn update_histogram_is_an_analyze() {
        assert_eq!(
            strip_update_histogram("ANALYZE TABLE `t` UPDATE HISTOGRAM ON `c` WITH 32 BUCKETS")
                .as_deref(),
            Some("ANALYZE TABLE `t`")
        );
        assert_eq!(strip_update_histogram("ANALYZE TABLE t"), None);
        assert_eq!(
            strip_update_histogram("ANALYZE TABLE t DROP HISTOGRAM ON c"),
            None
        );
        assert_eq!(strip_update_histogram("UPDATE t SET histogram = 1"), None);
    }

    #[test]
    fn flush_forms() {
        let kind = |sql: &str| match mysql_flush(sql) {
            None => "other",
            Some(Err(_)) => "refused",
            Some(Ok(MysqlFlush::Tables)) => "tables",
            Some(Ok(MysqlFlush::TablesWithReadLock)) => "read lock",
            Some(Ok(MysqlFlush::Privileges)) => "privileges",
        };
        for (sql, want) in [
            ("FLUSH TABLES", "tables"),
            ("FLUSH   LOCAL   TABLES", "tables"),
            ("FLUSH NO_WRITE_TO_BINLOG TABLES t1, t2", "tables"),
            ("FLUSH TABLES WITH READ LOCK", "read lock"),
            ("FLUSH TABLES t WITH READ LOCK", "refused"),
            ("FLUSH PRIVILEGES", "privileges"),
            ("FLUSH LOCAL PRIVILEGES, STATUS", "privileges"),
            ("FLUSH SLOW LOGS", "privileges"),
            ("FLUSH LOGS", "other"),
        ] {
            assert_eq!(kind(sql), want, "{sql}");
        }
    }

    #[test]
    fn create_database_options_are_read() {
        for (sql, want) in [
            (
                "CREATE DATABASE IF NOT EXISTS `d` DEFAULT CHARACTER SET utf8mb4 \
                 COLLATE utf8mb4_0900_ai_ci DEFAULT ENCRYPTION='N'",
                Some(true),
            ),
            ("CREATE SCHEMA d CHARSET = utf8mb4", Some(false)),
            ("CREATE DATABASE IF NOT EXISTS d", None),
        ] {
            assert_eq!(
                mysql_create_database_with_options(sql).unwrap(),
                want,
                "{sql}"
            );
        }
        assert!(mysql_create_database_with_options("CREATE DATABASE d WHATEVER x").is_err());
    }

    async fn text(engine: &Engine, session: &Session, sql: &str, column: usize) -> String {
        let mut results = engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap_or_else(|e| panic!("{sql}\n  -> {e}"));
        let QueryResult::Rows(mut stream) = results.remove(0) else {
            panic!("expected rows for {sql}");
        };
        match stream.next_batch(1).await.unwrap().remove(0).remove(column) {
            Value::Text(s) => s,
            other => panic!("{sql}: {other:?}"),
        }
    }

    /// A procedure from before its source was recorded is given back from what
    /// was kept, without its parameter types, in a form ElyraSQL reads back.
    #[tokio::test]
    async fn a_procedure_without_its_recorded_source_is_rebuilt() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        for sql in [
            "CREATE TABLE pc (id INT PRIMARY KEY)",
            "CREATE PROCEDURE `Old_Proc`(IN a INT, OUT n INT, INOUT m DECIMAL(10,2)) \
             BEGIN SELECT COUNT(*) INTO n FROM pc; SET m = m + a; END",
        ] {
            engine.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        let recorded = text(&engine, &s, "SHOW CREATE PROCEDURE old_proc", 2).await;
        assert_eq!(
            recorded,
            "CREATE DEFINER=`root`@`%` PROCEDURE `Old_Proc`(IN a INT, OUT n INT, \
             INOUT m DECIMAL(10,2))\nBEGIN SELECT COUNT(*) INTO n FROM pc; SET m = m + a; END"
        );
        s.commit_write(vec![], vec![catalog::procsrc_key("Old_Proc")])
            .await
            .unwrap();
        let rebuilt = text(&engine, &s, "SHOW CREATE PROCEDURE old_proc", 2).await;
        assert_eq!(
            rebuilt,
            "CREATE DEFINER=`root`@`%` PROCEDURE `old_proc`(a, OUT n, INOUT m)\n    \
             SQL SECURITY INVOKER\nBEGIN\n\
             SELECT COUNT(*) INTO n FROM pc; SET m = m + a;\nEND"
        );
        // ... which recreates a procedure that does the same.
        engine
            .execute("DROP PROCEDURE old_proc", Privilege::Admin, &s)
            .await
            .unwrap();
        engine
            .execute(&rebuilt, Privilege::Admin, &s)
            .await
            .unwrap();
        for sql in ["SET @m = 1.5", "CALL old_proc(2, @n, @m)"] {
            engine.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        assert_eq!(
            text(&engine, &s, "SELECT CONCAT(@n, ' ', @m)", 0).await,
            "0 3.5"
        );
    }
}

#[cfg(test)]
mod sqlx_session_setup_tests {
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Value;

    /// Exactly what sqlx-mysql 0.9 runs on every new connection, before the
    /// application's first statement.
    const SQLX_CONNECT: &str = "SET sql_mode=(SELECT CONCAT(@@sql_mode, \
        ',PIPES_AS_CONCAT,NO_ENGINE_SUBSTITUTION')),time_zone='+00:00'";

    async fn engine() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        (engine, session)
    }

    async fn run(engine: &Engine, session: &crate::Session, sql: &str) -> elyra_core::Result<()> {
        engine
            .execute(sql, Privilege::Admin, session)
            .await
            .map(|_| ())
    }

    async fn row(engine: &Engine, session: &crate::Session, sql: &str) -> Vec<Value> {
        let mut results = engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap();
        match results.remove(0) {
            QueryResult::Rows(mut stream) => stream.next_batch(2).await.unwrap().remove(0),
            _ => panic!("expected rows"),
        }
    }

    fn text(v: &Value) -> String {
        v.to_wire_string().unwrap_or_default()
    }

    /// The whole sqlx handshake, as one statement, must succeed and take effect.
    #[tokio::test]
    async fn the_sqlx_connect_statement_succeeds() {
        let (engine, session) = engine().await;
        run(&engine, &session, SQLX_CONNECT).await.unwrap();

        let r = row(
            &engine,
            &session,
            "SELECT @@sql_mode, @@time_zone, @@session.time_zone, @@global.time_zone",
        )
        .await;
        let mode = text(&r[0]);
        assert!(mode.contains("PIPES_AS_CONCAT"), "{mode}");
        assert!(mode.contains("NO_ENGINE_SUBSTITUTION"), "{mode}");
        assert!(
            mode.contains("STRICT_TRANS_TABLES"),
            "the prior mode is kept: {mode}"
        );
        // sqlx appends NO_ENGINE_SUBSTITUTION to a mode that already has it;
        // the result is a set, not a list with a duplicate.
        assert_eq!(mode.matches("NO_ENGINE_SUBSTITUTION").count(), 1, "{mode}");
        assert_eq!(text(&r[1]), "+00:00");
        assert_eq!(text(&r[2]), "+00:00");
        // Session-scoped, exactly as MySQL reports it.
        assert_eq!(text(&r[3]), "SYSTEM");
    }

    #[tokio::test]
    async fn a_scalar_subquery_is_a_valid_set_value() {
        let (engine, session) = engine().await;
        run(&engine, &session, "SET sql_mode = (SELECT 'ANSI_QUOTES')")
            .await
            .unwrap();
        assert_eq!(
            text(&row(&engine, &session, "SELECT @@sql_mode").await[0]),
            "ANSI_QUOTES"
        );
        // Any expression, not just a literal.
        run(
            &engine,
            &session,
            "SET group_concat_max_len = (SELECT 1000 + 24)",
        )
        .await
        .unwrap();
        assert_eq!(
            row(&engine, &session, "SELECT @@group_concat_max_len").await[0],
            Value::Int(1024)
        );
    }

    /// MySQL requires exactly one row and one column; both violations must be
    /// errors, never a panic or a silent NULL assignment.
    #[tokio::test]
    async fn a_subquery_that_is_not_scalar_is_refused() {
        let (engine, session) = engine().await;
        run(&engine, &session, "CREATE TABLE modes (m TEXT)")
            .await
            .unwrap();
        run(&engine, &session, "INSERT INTO modes VALUES ('A'), ('B')")
            .await
            .unwrap();

        let many = run(&engine, &session, "SET sql_mode = (SELECT m FROM modes)").await;
        assert!(many.unwrap_err().to_string().contains("exactly one row"));

        let none = run(
            &engine,
            &session,
            "SET sql_mode = (SELECT m FROM modes WHERE m = 'zz')",
        )
        .await;
        assert!(none.unwrap_err().to_string().contains("exactly one row"));

        let wide = run(&engine, &session, "SET sql_mode = (SELECT 'A', 'B')").await;
        assert_eq!(wide.unwrap_err().mysql_code(), 1241);

        // And the variable is untouched by any of them.
        assert_eq!(
            text(&row(&engine, &session, "SELECT @@sql_mode").await[0]),
            crate::session::DEFAULT_SQL_MODE
        );
    }

    /// Every spelling of "UTC" is accepted and echoed as written; the engine
    /// already evaluates temporal functions in UTC, so these are all honest.
    #[tokio::test]
    async fn utc_time_zones_are_accepted_and_echoed_verbatim() {
        let (engine, session) = engine().await;
        for zone in ["+00:00", "-00:00", "+0:00", "UTC", "utc", "SYSTEM", "GMT"] {
            run(&engine, &session, &format!("SET time_zone = '{zone}'"))
                .await
                .unwrap_or_else(|e| panic!("{zone}: {e}"));
            assert_eq!(
                text(&row(&engine, &session, "SELECT @@time_zone").await[0]),
                zone
            );
        }
        // The @@session. and SESSION spellings reach the same variable.
        run(&engine, &session, "SET @@session.time_zone = '+00:00'")
            .await
            .unwrap();
        run(&engine, &session, "SET SESSION time_zone = 'SYSTEM'")
            .await
            .unwrap();
        assert_eq!(
            text(&row(&engine, &session, "SELECT @@session.time_zone").await[0]),
            "SYSTEM"
        );
    }

    /// A numeric offset is accepted, stored and echoed verbatim: the now-family
    /// and UNIX_TIMESTAMP/FROM_UNIXTIME honour it (see the sessfn pre-pass).
    #[tokio::test]
    async fn numeric_offsets_are_accepted_and_echoed_verbatim() {
        let (engine, session) = engine().await;
        for zone in ["+02:00", "-05:30", "+14:00", "+0:00"] {
            run(&engine, &session, &format!("SET time_zone = '{zone}'"))
                .await
                .unwrap_or_else(|e| panic!("{zone}: {e}"));
            assert_eq!(
                text(&row(&engine, &session, "SELECT @@time_zone").await[0]),
                zone
            );
        }
    }

    /// A named zone is still refused: resolving it needs a zone table with DST
    /// rules a fixed offset cannot express. An out-of-range offset is not an
    /// offset either. Refused means the variable is unchanged.
    #[tokio::test]
    async fn named_zones_and_out_of_range_offsets_are_refused() {
        let (engine, session) = engine().await;
        for bad in ["Europe/Oslo", "+15:00", "PST", "banana"] {
            let err = run(&engine, &session, &format!("SET time_zone = '{bad}'"))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("incorrect time zone"), "{bad}: {err}");
        }
        // Refused means unchanged.
        assert_eq!(
            text(&row(&engine, &session, "SELECT @@time_zone").await[0]),
            "SYSTEM"
        );
    }

    /// Sessions do not leak into each other.
    #[tokio::test]
    async fn time_zone_is_per_session() {
        let (engine, a) = engine().await;
        let b = engine.session();
        run(&engine, &a, "SET time_zone = '+00:00'").await.unwrap();
        assert_eq!(
            text(&row(&engine, &a, "SELECT @@time_zone").await[0]),
            "+00:00"
        );
        assert_eq!(
            text(&row(&engine, &b, "SELECT @@time_zone").await[0]),
            "SYSTEM"
        );
    }

    /// The local now-family follows the session offset while the `UTC_*` forms
    /// stay in UTC. Both are frozen to the same instant within one statement, so
    /// the timestamp difference is exact. MySQL 8.4 with `time_zone='+02:00'`
    /// gives `TIMESTAMPDIFF(HOUR, UTC_TIMESTAMP(), NOW())` = 2, and
    /// `TIMESTAMPDIFF(MINUTE, UTC_TIME(), CURTIME())` = 120 -- except from 22:00
    /// to 24:00 UTC, when local time has passed midnight: both TIMEs are widened
    /// with today's date, so it is -1320, and the local date is a day ahead.
    /// That window made this test fail two hours a day.
    #[tokio::test]
    async fn the_local_now_family_follows_the_session_offset() {
        let (engine, session) = engine().await;
        run(&engine, &session, "SET time_zone = '+02:00'")
            .await
            .unwrap();
        let r = row(
            &engine,
            &session,
            "SELECT TIMESTAMPDIFF(HOUR, UTC_TIMESTAMP(), NOW()),                     TIMESTAMPDIFF(MINUTE, UTC_TIME(), CURTIME()),                     DATEDIFF(CURDATE(), UTC_DATE())",
        )
        .await;
        assert_eq!(text(&r[0]), "2");
        // Before local midnight: 120 minutes, same date. After it: the TIME of
        // day wraps and the local date is one ahead. Always consistent.
        match (text(&r[1]).as_str(), text(&r[2]).as_str()) {
            ("120", "0") | ("-1320", "1") => {}
            other => panic!("inconsistent local/UTC time and date: {other:?}"),
        }

        // A negative offset shifts the other way.
        run(&engine, &session, "SET time_zone = '-05:30'")
            .await
            .unwrap();
        let r = row(
            &engine,
            &session,
            "SELECT TIMESTAMPDIFF(MINUTE, UTC_TIMESTAMP(), NOW())",
        )
        .await;
        assert_eq!(text(&r[0]), "-330");
    }

    /// FROM_UNIXTIME renders epoch seconds in the session zone, and
    /// UNIX_TIMESTAMP reads its argument as a session-zone datetime. These are
    /// deterministic (no wall clock), matching the MySQL 8.4 oracle:
    /// `FROM_UNIXTIME(0)` = `1970-01-01 02:00:00` and
    /// `UNIX_TIMESTAMP('1970-01-01 02:00:00')` = 0 at `+02:00`.
    #[tokio::test]
    async fn unix_time_functions_honour_the_session_offset() {
        let (engine, session) = engine().await;

        run(&engine, &session, "SET time_zone = '+02:00'")
            .await
            .unwrap();
        let r = row(
            &engine,
            &session,
            "SELECT FROM_UNIXTIME(0), UNIX_TIMESTAMP('1970-01-01 02:00:00'),                     FROM_UNIXTIME(0, '%Y-%m-%d %H:%i:%s')",
        )
        .await;
        assert_eq!(text(&r[0]), "1970-01-01 02:00:00");
        assert_eq!(text(&r[1]), "0");
        assert_eq!(text(&r[2]), "1970-01-01 02:00:00");

        // A round-trip holds: UNIX_TIMESTAMP(FROM_UNIXTIME(n)) == n.
        let r = row(
            &engine,
            &session,
            "SELECT UNIX_TIMESTAMP(FROM_UNIXTIME(1700000000))",
        )
        .await;
        assert_eq!(text(&r[0]), "1700000000");

        run(&engine, &session, "SET time_zone = '-05:30'")
            .await
            .unwrap();
        let r = row(
            &engine,
            &session,
            "SELECT FROM_UNIXTIME(0), UNIX_TIMESTAMP('1969-12-31 18:30:00')",
        )
        .await;
        assert_eq!(text(&r[0]), "1969-12-31 18:30:00");
        assert_eq!(text(&r[1]), "0");

        // Back at UTC, no wrapping: the classic epoch reads straight through.
        run(&engine, &session, "SET time_zone = '+00:00'")
            .await
            .unwrap();
        let r = row(&engine, &session, "SELECT FROM_UNIXTIME(0)").await;
        assert_eq!(text(&r[0]), "1970-01-01 00:00:00");
    }
}

#[cfg(test)]
mod rollup_grouping_and_explain_tests {
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::{Error, Value};

    /// The same four rows the MySQL 8.4 oracle was fed, so every expected value
    /// below is one it produced.
    async fn fixture() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        for sql in [
            "CREATE TABLE s (id INT PRIMARY KEY, region TEXT, prod TEXT, amt INT)",
            "INSERT INTO s VALUES (1,'north','a',10),(2,'north','b',20),(3,NULL,'a',5),(4,'south','a',7)",
        ] {
            engine.execute(sql, Privilege::Admin, &session).await.unwrap();
        }
        (engine, session)
    }

    /// Rows as the wire would render them: `None` is SQL NULL. Type-agnostic on
    /// purpose -- `SUM` over INT is a DECIMAL here, as in MySQL.
    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<Vec<Option<String>>> {
        let (_, rows) = rows_and_names(e, s, sql).await;
        rows
    }

    async fn rows_and_names(
        e: &Engine,
        s: &crate::Session,
        sql: &str,
    ) -> (Vec<String>, Vec<Vec<Option<String>>>) {
        let mut results = e
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
        match results.remove(0) {
            QueryResult::Rows(mut stream) => {
                let names = stream
                    .schema
                    .columns
                    .iter()
                    .map(|c| c.name.clone())
                    .collect();
                let mut out = Vec::new();
                loop {
                    let batch = stream.next_batch(256).await.unwrap();
                    if batch.is_empty() {
                        break;
                    }
                    out.extend(
                        batch
                            .into_iter()
                            .map(|r| r.iter().map(Value::to_wire_string).collect()),
                    );
                }
                (names, out)
            }
            _ => panic!("expected rows: {sql}"),
        }
    }

    async fn err(e: &Engine, s: &crate::Session, sql: &str) -> Error {
        e.execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"))
    }

    fn r(cells: &[Option<&str>]) -> Vec<Option<String>> {
        cells.iter().map(|c| c.map(str::to_string)).collect()
    }
    const N: Option<&str> = None;

    // ---- GROUPING() --------------------------------------------------------

    /// One bit per argument, leftmost most significant. Every row here is one
    /// MySQL 8.4 returned for the same statement.
    #[tokio::test]
    async fn grouping_bits_match_mysql() {
        let (e, s) = fixture().await;
        let got = rows(
            &e,
            &s,
            "SELECT region, prod, SUM(amt), GROUPING(region), GROUPING(prod), GROUPING(region, prod) \
             FROM s GROUP BY region, prod WITH ROLLUP \
             ORDER BY GROUPING(region), GROUPING(prod), region, prod",
        )
        .await;
        let want = vec![
            r(&[N, Some("a"), Some("5"), Some("0"), Some("0"), Some("0")]),
            r(&[
                Some("north"),
                Some("a"),
                Some("10"),
                Some("0"),
                Some("0"),
                Some("0"),
            ]),
            r(&[
                Some("north"),
                Some("b"),
                Some("20"),
                Some("0"),
                Some("0"),
                Some("0"),
            ]),
            r(&[
                Some("south"),
                Some("a"),
                Some("7"),
                Some("0"),
                Some("0"),
                Some("0"),
            ]),
            r(&[N, N, Some("5"), Some("0"), Some("1"), Some("1")]),
            r(&[
                Some("north"),
                N,
                Some("30"),
                Some("0"),
                Some("1"),
                Some("1"),
            ]),
            r(&[Some("south"), N, Some("7"), Some("0"), Some("1"), Some("1")]),
            r(&[N, N, Some("42"), Some("1"), Some("1"), Some("3")]),
        ];
        assert_eq!(got, want);
    }

    /// The reason the function exists: the second and fifth rows above both
    /// show `region = NULL`, and only GROUPING tells the real group from the
    /// subtotal. This is the pivot-margin shape, in both spellings.
    #[tokio::test]
    async fn grouping_inside_if_and_case_labels_the_total_row() {
        let (e, s) = fixture().await;
        for label in [
            "IF(GROUPING(region), 'Total', region)",
            "CASE WHEN GROUPING(region) = 1 THEN 'Total' ELSE region END",
        ] {
            let got = rows(
                &e,
                &s,
                &format!(
                    "SELECT {label} AS r, SUM(amt) FROM s GROUP BY region WITH ROLLUP \
                     ORDER BY GROUPING(region), region"
                ),
            )
            .await;
            assert_eq!(
                got,
                vec![
                    r(&[N, Some("5")]), // the real NULL group stays NULL
                    r(&[Some("north"), Some("30")]),
                    r(&[Some("south"), Some("7")]),
                    r(&[Some("Total"), Some("42")]),
                ],
                "{label}"
            );
        }
    }

    #[tokio::test]
    async fn grouping_in_having_selects_only_the_super_aggregate() {
        let (e, s) = fixture().await;
        let got = rows(
            &e,
            &s,
            "SELECT region, SUM(amt) FROM s GROUP BY region WITH ROLLUP HAVING GROUPING(region) = 1",
        )
        .await;
        assert_eq!(got, vec![r(&[N, Some("42")])]);
    }

    /// Unaliased GROUPING columns are named by the expression as written, not by
    /// the literal it is rewritten to; aliases are kept. Matches MySQL's naming.
    #[tokio::test]
    async fn grouping_column_names_and_type() {
        let (e, s) = fixture().await;
        let (names, got) = rows_and_names(
            &e,
            &s,
            "SELECT GROUPING(region), GROUPING(region) AS g, IF(GROUPING(region), 'T', region) \
             FROM s GROUP BY region WITH ROLLUP ORDER BY GROUPING(region), region LIMIT 1",
        )
        .await;
        assert_eq!(names[0], "GROUPING(region)");
        assert_eq!(names[1], "g");
        assert!(names[2].starts_with("IF(GROUPING(region)"), "{}", names[2]);
        assert_eq!(got[0][0].as_deref(), Some("0"));
    }

    /// A rolled-away column reads as NULL *everywhere* in the projection, not
    /// only as a bare item: `CONCAT(NULL, '!')` is NULL on the subtotal row, as
    /// MySQL's is. Previously only a bare `region` was substituted.
    #[tokio::test]
    async fn rolled_up_columns_are_null_inside_expressions_too() {
        let (e, s) = fixture().await;
        let got = rows(
            &e,
            &s,
            "SELECT CONCAT(region, '!'), SUM(amt) FROM s GROUP BY region WITH ROLLUP \
             ORDER BY GROUPING(region), region",
        )
        .await;
        assert_eq!(
            got,
            vec![
                r(&[N, Some("5")]),
                r(&[Some("north!"), Some("30")]),
                r(&[Some("south!"), Some("7")]),
                r(&[N, Some("42")]),
            ]
        );
    }

    #[tokio::test]
    async fn grouping_misuse_is_reported_as_mysql_does() {
        let (e, s) = fixture().await;
        // Without ROLLUP: MySQL 1111, whether or not there is a GROUP BY.
        for sql in [
            "SELECT region, SUM(amt), GROUPING(region) FROM s GROUP BY region",
            "SELECT GROUPING(region) FROM s",
            "SELECT region FROM s GROUP BY region ORDER BY GROUPING(region)",
        ] {
            let error = err(&e, &s, sql).await;
            assert!(
                matches!(error, Error::InvalidGroupFunction(_)),
                "{sql}: {error}"
            );
            assert_eq!(error.mysql_code(), 1111, "{sql}");
        }
        // Not a group column: MySQL's wording, so a client sees the same text.
        let error = err(
            &e,
            &s,
            "SELECT region, GROUPING(prod) FROM s GROUP BY region WITH ROLLUP",
        )
        .await;
        assert!(
            error
                .to_string()
                .contains("Argument #1 of GROUPING function is not in GROUP BY"),
            "{error}"
        );
        let error = err(
            &e,
            &s,
            "SELECT GROUPING(1) FROM s GROUP BY region WITH ROLLUP",
        )
        .await;
        assert!(
            error
                .to_string()
                .contains("Incorrect arguments to GROUPING"),
            "{error}"
        );
    }

    // ---- ORDER BY an aliased aggregate --------------------------------------

    /// `COUNT(*) AS c ... ORDER BY COUNT(*)` failed with "unknown output
    /// column" because the sort resolved by output *name*, and the name was `c`.
    /// The unaliased and `ORDER BY c` spellings worked, which is why it hid.
    /// Every expected row is the oracle's.
    #[tokio::test]
    async fn order_by_matches_an_aliased_projection_expression() {
        let (e, s) = fixture().await;
        let cases: [(&str, Vec<Vec<Option<String>>>); 4] = [
            (
                "SELECT region, COUNT(*) AS c FROM s GROUP BY region ORDER BY COUNT(*) DESC, region",
                vec![r(&[Some("north"), Some("2")]), r(&[N, Some("1")]), r(&[Some("south"), Some("1")])],
            ),
            (
                "SELECT region, SUM(amt) AS total FROM s GROUP BY region ORDER BY SUM(amt) DESC, region",
                vec![r(&[Some("north"), Some("30")]), r(&[Some("south"), Some("7")]), r(&[N, Some("5")])],
            ),
            (
                "SELECT region, COUNT(*) AS c, SUM(amt) AS t FROM s GROUP BY region \
                 ORDER BY c DESC, SUM(amt), region",
                vec![
                    r(&[Some("north"), Some("2"), Some("30")]),
                    r(&[N, Some("1"), Some("5")]),
                    r(&[Some("south"), Some("1"), Some("7")]),
                ],
            ),
            (
                "SELECT region AS r, COUNT(*) AS c FROM s GROUP BY region ORDER BY region",
                vec![r(&[N, Some("1")]), r(&[Some("north"), Some("2")]), r(&[Some("south"), Some("1")])],
            ),
        ];
        for (sql, want) in cases {
            assert_eq!(rows(&e, &s, sql).await, want, "{sql}");
        }
    }

    /// The same fix in the rollup path, plus an ORDER BY aggregate that is not
    /// projected at all -- carried as a hidden column across levels.
    #[tokio::test]
    async fn rollup_orders_by_aliased_and_unprojected_aggregates() {
        let (e, s) = fixture().await;
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT region, COUNT(*) AS c FROM s GROUP BY region WITH ROLLUP \
                 ORDER BY COUNT(*) DESC, region",
            )
            .await,
            vec![
                r(&[N, Some("4")]),
                r(&[Some("north"), Some("2")]),
                r(&[N, Some("1")]),
                r(&[Some("south"), Some("1")]),
            ]
        );
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT region, GROUPING(region) AS g FROM s GROUP BY region WITH ROLLUP \
                 ORDER BY COUNT(*) DESC, region",
            )
            .await,
            vec![
                r(&[N, Some("1")]),
                r(&[Some("north"), Some("0")]),
                r(&[N, Some("0")]),
                r(&[Some("south"), Some("0")]),
            ]
        );
    }

    // ---- ORDER BY a qualified column that is not projected ----------------------

    /// `SELECT x.name, y.id ... ORDER BY x.id, y.id` sorted by `y.id` twice:
    /// the join schema names its columns `x.id`, so `x.id` was looked up by its
    /// bare name and found the projected `y.id`. The rows were right and their
    /// order was not -- the NULL-padded `nobody` came first, and a `LIMIT` kept
    /// the wrong rows. Every expected row is MySQL 8.4's.
    #[tokio::test]
    async fn order_by_an_unprojected_qualified_column_keeps_its_table() {
        let (e, s) = fixture().await;
        for sql in [
            "CREATE TABLE c (id INT PRIMARY KEY, name TEXT)",
            "CREATE TABLE o (id INT PRIMARY KEY, cid INT)",
            "INSERT INTO c VALUES (1,'a'),(2,'b'),(3,'nobody')",
            "INSERT INTO o VALUES (1,1),(2,1),(3,2),(4,9)",
        ] {
            e.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        let joined = vec![
            r(&[Some("a"), Some("1")]),
            r(&[Some("a"), Some("2")]),
            r(&[Some("b"), Some("3")]),
            r(&[Some("nobody"), N]),
        ];
        let desc = vec![
            r(&[Some("b"), Some("3")]),
            r(&[Some("a"), Some("1")]),
            r(&[Some("a"), Some("2")]),
        ];
        let cases: [(&str, Vec<Vec<Option<String>>>); 7] = [
            (
                "SELECT x.name, y.id FROM c x LEFT JOIN o y ON y.cid = x.id ORDER BY x.id, y.id",
                joined.clone(),
            ),
            (
                "SELECT x.name, y.id FROM c x LEFT JOIN o y ON y.cid = x.id \
                 ORDER BY x.id, y.id LIMIT 2",
                joined[..2].to_vec(),
            ),
            (
                "SELECT x.name AS n, y.id FROM c x LEFT JOIN o y ON y.cid = x.id ORDER BY x.id, y.id",
                joined,
            ),
            (
                "SELECT x.name, y.id FROM c x JOIN o y ON y.cid = x.id ORDER BY x.id DESC, y.id",
                desc.clone(),
            ),
            (
                "SELECT x.name, y.id FROM c x, o y WHERE y.cid = x.id ORDER BY x.id DESC, y.id",
                desc,
            ),
            (
                "SELECT y.id, COUNT(*) FROM c x LEFT JOIN o y ON y.cid = x.id \
                 GROUP BY x.id, y.id ORDER BY x.id DESC, y.id",
                vec![
                    r(&[N, Some("1")]),
                    r(&[Some("3"), Some("1")]),
                    r(&[Some("1"), Some("1")]),
                    r(&[Some("2"), Some("1")]),
                ],
            ),
            (
                "SELECT y.id, MAX(x.name) FROM c x JOIN o y ON y.cid = x.id \
                 GROUP BY y.id ORDER BY MAX(x.id) DESC, y.id",
                vec![
                    r(&[Some("3"), Some("b")]),
                    r(&[Some("1"), Some("a")]),
                    r(&[Some("2"), Some("a")]),
                ],
            ),
        ];
        for (sql, want) in cases {
            assert_eq!(rows(&e, &s, sql).await, want, "{sql}");
        }
    }

    // ---- EXPLAIN names the aggregation strategy ---------------------------------

    async fn extra(e: &Engine, s: &crate::Session, sql: &str) -> String {
        let got = rows(e, s, &format!("EXPLAIN {sql}")).await;
        got[0][11].clone().unwrap_or_default()
    }

    #[tokio::test]
    async fn explain_reports_which_aggregation_path_runs() {
        let (e, s) = fixture().await;
        e.execute(
            "CREATE TABLE t2 (id INT PRIMARY KEY, k INT)",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();

        let cases = [
            (
                "SELECT SUM(amt), AVG(amt) FROM s",
                "Aggregate: columnar scalar",
            ),
            (
                "SELECT amt, COUNT(*) FROM s GROUP BY amt",
                "Aggregate: columnar group",
            ),
            (
                "SELECT region, COUNT(*) FROM s GROUP BY region",
                "Aggregate: parallel streaming",
            ),
            (
                "SELECT region, prod, COUNT(*) FROM s GROUP BY region, prod WITH ROLLUP",
                "Rollup: 3 aggregation passes",
            ),
            (
                "SELECT s.region, COUNT(*) FROM s JOIN t2 ON t2.id = s.id GROUP BY s.region",
                "Aggregate: materialised over join",
            ),
        ];
        for (sql, want) in cases {
            let got = extra(&e, &s, sql).await;
            assert!(
                got.contains(want),
                "{sql}\n  Extra: {got:?}\n  want:  {want:?}"
            );
        }
        // A query that does not aggregate says nothing about aggregation.
        let plain = extra(&e, &s, "SELECT * FROM s WHERE amt > 5").await;
        assert!(!plain.contains("Aggregate"), "{plain:?}");
    }
}

#[cfg(test)]
mod pipes_as_concat_tests {
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Value;

    async fn engine() -> (Engine, crate::Session) {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        (e, s)
    }

    async fn scalar(e: &Engine, s: &crate::Session, sql: &str) -> Value {
        let mut r = e
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
        match r.remove(0) {
            QueryResult::Rows(mut st) => st.next_batch(1).await.unwrap().remove(0).remove(0),
            _ => panic!("expected rows: {sql}"),
        }
    }
    fn txt(v: Value) -> String {
        v.to_wire_string().unwrap_or_else(|| "NULL".into())
    }

    /// Every expected value is what MySQL 8.4 returned for the same statement.
    #[tokio::test]
    async fn pipe_is_or_by_default() {
        let (e, s) = engine().await;
        assert_eq!(txt(scalar(&e, &s, "SELECT 1 || 0").await), "1");
        assert_eq!(txt(scalar(&e, &s, "SELECT 1 || 1").await), "1");
        assert_eq!(txt(scalar(&e, &s, "SELECT 'a' || 'b'").await), "0"); // non-numeric strings -> OR of 0,0
        assert_eq!(txt(scalar(&e, &s, "SELECT NULL || 1").await), "1"); // NULL OR 1 = 1
        assert_eq!(txt(scalar(&e, &s, "SELECT 5 || 0").await), "1");
    }

    #[tokio::test]
    async fn pipe_is_concat_under_pipes_as_concat() {
        let (e, s) = engine().await;
        e.execute("SET sql_mode='PIPES_AS_CONCAT'", Privilege::Admin, &s)
            .await
            .unwrap();
        assert_eq!(txt(scalar(&e, &s, "SELECT 1 || 0").await), "10");
        assert_eq!(txt(scalar(&e, &s, "SELECT 'a' || 'b'").await), "ab");
        assert_eq!(txt(scalar(&e, &s, "SELECT NULL || 'x'").await), "NULL"); // CONCAT propagates NULL
        assert_eq!(txt(scalar(&e, &s, "SELECT 1 || 2 || 3").await), "123");
    }

    /// The mode is read per statement, so toggling it back restores OR without a
    /// reconnect -- and it is per session.
    #[tokio::test]
    async fn the_mode_is_live_and_per_session() {
        let (e, a) = engine().await;
        let b = e.session();
        e.execute("SET sql_mode='PIPES_AS_CONCAT'", Privilege::Admin, &a)
            .await
            .unwrap();
        assert_eq!(txt(scalar(&e, &a, "SELECT 'x' || 'y'").await), "xy");
        assert_eq!(
            txt(scalar(&e, &b, "SELECT 'x' || 'y'").await),
            "0",
            "other session unaffected"
        );
        e.execute("SET sql_mode='STRICT_TRANS_TABLES'", Privilege::Admin, &a)
            .await
            .unwrap();
        assert_eq!(
            txt(scalar(&e, &a, "SELECT 'x' || 'y'").await),
            "0",
            "toggled back to OR"
        );
    }

    /// Concat reaches column expressions in projection and WHERE, not just
    /// literals, so a real query works end to end.
    #[tokio::test]
    async fn concat_over_columns_in_projection_and_where() {
        let (e, s) = engine().await;
        for sql in [
            "CREATE TABLE t (id INT PRIMARY KEY, a TEXT, b TEXT)",
            "INSERT INTO t VALUES (1,'x','y'),(2,'p','q')",
            "SET sql_mode='PIPES_AS_CONCAT'",
        ] {
            e.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        assert_eq!(
            txt(scalar(&e, &s, "SELECT a || b FROM t ORDER BY id").await),
            "xy"
        );
        assert_eq!(
            txt(scalar(&e, &s, "SELECT id FROM t WHERE a || b = 'xy'").await),
            "1"
        );
    }
}

#[cfg(test)]
mod load_data_engine_tests {
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Value;

    async fn exec(engine: &Engine, session: &crate::Session, sql: &str) -> Vec<QueryResult> {
        engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap()
    }

    async fn rows(engine: &Engine, session: &crate::Session, sql: &str) -> Vec<Vec<String>> {
        match exec(engine, session, sql).await.remove(0) {
            QueryResult::Rows(mut stream) => stream
                .next_batch(100)
                .await
                .unwrap()
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|v| match v {
                            Value::Null => "NULL".to_string(),
                            v => v.to_wire_string().unwrap_or_default(),
                        })
                        .collect()
                })
                .collect(),
            _ => panic!("expected rows"),
        }
    }

    fn file(name: &str, content: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("elyra-load-{}-{name}.csv", std::process::id()));
        std::fs::write(&path, content).unwrap();
        path
    }

    /// `LOAD DATA` builds its INSERTs as syntax rather than SQL text; what the
    /// insert does with them must not change: the column list, skipped header,
    /// enclosing quotes, `\N` as NULL, quotes inside a field, defaults and
    /// AUTO_INCREMENT, triggers, the affected count, and a duplicate key.
    #[tokio::test]
    async fn load_data_inserts_as_the_equivalent_insert_would() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        for sql in [
            "CREATE TABLE ld (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(40), \
             score DOUBLE, note VARCHAR(40) DEFAULT 'none')",
            "CREATE TABLE ld_audit (n VARCHAR(40))",
            "CREATE TRIGGER ld_t AFTER INSERT ON ld FOR EACH ROW \
             INSERT INTO ld_audit VALUES (NEW.name)",
        ] {
            exec(&engine, &s, sql).await;
        }
        let path = file("ok", "name,score\n\"it's\",1.5\n\"q\",\\N\n\"x\",\"2\"\n");
        let res = exec(
            &engine,
            &s,
            &format!(
                "LOAD DATA INFILE '{}' INTO TABLE ld FIELDS TERMINATED BY ',' \
                 ENCLOSED BY '\"' LINES TERMINATED BY '\\n' IGNORE 1 LINES (name, score)",
                path.display()
            ),
        )
        .await;
        std::fs::remove_file(&path).unwrap();
        match &res[..] {
            [QueryResult::AffectedInfo {
                affected_rows,
                info,
            }] => {
                assert_eq!(*affected_rows, 3);
                assert_eq!(info, "Records: 3  Deleted: 0  Skipped: 0  Warnings: 0");
            }
            _ => panic!("LOAD DATA should answer with its row count and info"),
        }
        assert_eq!(
            rows(
                &engine,
                &s,
                "SELECT id, name, score, note FROM ld ORDER BY id"
            )
            .await,
            [
                ["1", "it's", "1.5", "none"],
                ["2", "q", "NULL", "none"],
                ["3", "x", "2", "none"],
            ]
        );
        assert_eq!(
            rows(&engine, &s, "SELECT COUNT(*) FROM ld_audit").await,
            [["3"]]
        );

        let path = file("dup", "2,again\n");
        let err = engine
            .execute(
                &format!(
                    "LOAD DATA INFILE '{}' INTO TABLE ld FIELDS TERMINATED BY ',' (id, name)",
                    path.display()
                ),
                Privilege::Admin,
                &s,
            )
            .await
            .err()
            .expect("a duplicate key must fail the load");
        std::fs::remove_file(&path).unwrap();
        assert!(err.to_string().contains("Duplicate entry"), "{err}");
    }
}

#[cfg(test)]
mod schema_cache_tests {
    use super::{Engine, Privilege, QueryResult};

    async fn columns(engine: &Engine, s: &crate::Session, sql: &str) -> usize {
        match engine
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap()
            .remove(0)
        {
            QueryResult::Rows(stream) => stream.schema.columns.len(),
            _ => panic!("expected rows"),
        }
    }

    /// A replica applies the primary's DDL straight to storage, below the
    /// session. The cached table definition must not outlive it.
    #[tokio::test]
    async fn ddl_written_below_the_session_replaces_the_cached_definition() {
        // The table with a second column, as the primary would have it. Built
        // first: its CREATE bumps the engine's own epoch, which would hide the
        // bug this test is for.
        let other = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let o = other.session();
        other
            .execute(
                "CREATE TABLE rt (a INT PRIMARY KEY, b INT)",
                Privilege::Admin,
                &o,
            )
            .await
            .unwrap();
        let key = crate::catalog::catalog_key("rt");
        let def = o.raw_db().get(key.clone()).await.unwrap().unwrap();

        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        engine
            .execute("CREATE TABLE rt (a INT PRIMARY KEY)", Privilege::Admin, &s)
            .await
            .unwrap();
        assert_eq!(columns(&engine, &s, "SELECT * FROM rt").await, 1);

        s.raw_db().commit(vec![(key, def)], vec![]).await.unwrap();
        assert_eq!(columns(&engine, &s, "SELECT * FROM rt").await, 2);
    }

    /// Copy `keys` from `from`'s storage into `to`'s the way a replica applies
    /// its primary's writes: straight to storage, below every session.
    async fn replicate(from: &crate::Session, to: &crate::Session, prefix: &[u8]) {
        let pairs = from
            .raw_db()
            .scan_batch(prefix.to_vec(), None, 4096)
            .await
            .unwrap();
        assert!(!pairs.is_empty(), "nothing under {prefix:?}");
        to.raw_db().commit(pairs, vec![]).await.unwrap();
    }

    async fn setup(engine: &Engine, s: &crate::Session, sqls: &[&str]) {
        for sql in sqls {
            engine.execute(sql, Privilege::Admin, s).await.unwrap();
        }
    }

    /// A column grant that arrives below the session must be enforced: this
    /// was a replica reading every column for a column-restricted user, when
    /// the replica had already looked and found no column grants.
    #[tokio::test]
    async fn a_column_grant_written_below_the_session_is_enforced() {
        let schema = [
            "CREATE TABLE vault (id INT PRIMARY KEY, public TEXT, secret TEXT)",
            "CREATE USER lim IDENTIFIED BY 'passw0rd'",
            // Everything readable, until the column grant restricts `vault`.
            "GRANT SELECT ON *.* TO lim",
        ];
        let primary = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let p = primary.session();
        setup(&primary, &p, &schema).await;
        setup(&primary, &p, &["GRANT SELECT(public) ON vault TO lim"]).await;

        let replica = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let r = replica.session();
        setup(&replica, &r, &schema).await;
        setup(
            &replica,
            &r,
            &["INSERT INTO vault VALUES (1, 'hello', 'classified')"],
        )
        .await;
        let as_lim = |sql: &'static str| {
            let replica = &replica;
            let r = &r;
            async move { replica.execute_as(sql, Privilege::Read, "lim", r).await }
        };
        // The replica looks, and there is no column grant yet.
        as_lim("SELECT secret FROM vault").await.unwrap();

        replicate(&p, &r, b"sys::colgrant::").await;
        as_lim("SELECT public FROM vault").await.unwrap();
        assert!(
            as_lim("SELECT secret FROM vault").await.is_err(),
            "a replicated column grant was not enforced"
        );
    }

    /// Schema reads are cached; each of these changes must still apply to the
    /// next statement: a foreign key added after an UPDATE cached "no child
    /// tables", a view created after a lookup cached "not a view", and a column
    /// widened after an INSERT cached its width.
    #[tokio::test]
    async fn cached_schema_reads_follow_ddl() {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        let ok = |sql: &'static str| {
            let (engine, s) = (&engine, &s);
            async move {
                engine
                    .execute(sql, Privilege::Admin, s)
                    .await
                    .unwrap_or_else(|e| panic!("{sql}: {e}"));
            }
        };
        let fails = |sql: &'static str| {
            let (engine, s) = (&engine, &s);
            async move {
                assert!(
                    engine.execute(sql, Privilege::Admin, s).await.is_err(),
                    "{sql} should fail"
                );
            }
        };

        ok("CREATE TABLE fp (id INT PRIMARY KEY, n INT)").await;
        ok("INSERT INTO fp VALUES (1, 0), (2, 0)").await;
        ok("UPDATE fp SET n = 1 WHERE id = 1").await;
        ok("DELETE FROM fp WHERE id = 2").await;
        ok("CREATE TABLE fc (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES fp(id))")
            .await;
        ok("INSERT INTO fc VALUES (1, 1)").await;
        fails("DELETE FROM fp WHERE id = 1").await;

        fails("SELECT * FROM later_view").await;
        ok("CREATE VIEW later_view AS SELECT 1 AS x").await;
        ok("SELECT x FROM later_view").await;

        ok("CREATE TABLE fw (id INT PRIMARY KEY, s VARCHAR(3))").await;
        ok("INSERT INTO fw VALUES (1, 'abc')").await;
        fails("INSERT INTO fw VALUES (2, 'abcdef')").await;
        ok("ALTER TABLE fw MODIFY s VARCHAR(10)").await;
        ok("INSERT INTO fw VALUES (2, 'abcdef')").await;
    }

    /// A stored function that arrives below the session is called.
    #[tokio::test]
    async fn a_function_written_below_the_session_is_called() {
        let primary = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let p = primary.session();
        let create = "CREATE FUNCTION inc(a INT) RETURNS INT RETURN a + 1";
        setup(&primary, &p, &[create]).await;
        let follower = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let f = follower.session();
        let call = "SELECT inc(1)";
        let missing = follower.execute(call, Privilege::Admin, &f).await;
        assert_eq!(missing.err().map(|e| e.mysql_code()), Some(1305));
        replicate(&p, &f, crate::catalog::FUNCTION_PREFIX).await;
        setup(&follower, &f, &[call]).await;
    }

    /// A trigger that arrives below the session fires: a cluster follower that
    /// becomes the leader must write with its primary's triggers, not the set it
    /// had cached before.
    #[tokio::test]
    async fn a_trigger_written_below_the_session_fires() {
        let schema = [
            "CREATE TABLE tt (id INT PRIMARY KEY)",
            "CREATE TABLE tt_audit (id INT)",
        ];
        let primary = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let p = primary.session();
        setup(&primary, &p, &schema).await;
        setup(
            &primary,
            &p,
            &["CREATE TRIGGER tt_t AFTER INSERT ON tt FOR EACH ROW INSERT INTO tt_audit VALUES (NEW.id)"],
        )
        .await;

        let follower = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let f = follower.session();
        setup(&follower, &f, &schema).await;
        setup(&follower, &f, &["INSERT INTO tt VALUES (1)"]).await; // caches "no triggers"
        replicate(&p, &f, b"sys::trigger::").await;
        setup(&follower, &f, &["INSERT INTO tt VALUES (2)"]).await;
        match follower
            .execute("SELECT COUNT(*) FROM tt_audit", Privilege::Admin, &f)
            .await
            .unwrap()
            .remove(0)
        {
            QueryResult::Rows(mut stream) => {
                let row = stream.next_batch(1).await.unwrap().remove(0);
                assert_eq!(row[0].to_wire_string().unwrap(), "1");
            }
            _ => panic!("expected rows"),
        }
    }
}

#[cfg(test)]
mod read_only_transaction_tests {
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Error;

    async fn setup() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        for sql in [
            "CREATE TABLE rot (id INT PRIMARY KEY, v INT)",
            "INSERT INTO rot VALUES (1, 1)",
        ] {
            engine.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        (engine, s)
    }

    async fn ok(engine: &Engine, s: &crate::Session, sql: &str) {
        engine
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    /// The statement fails with MySQL's error, code and SQLSTATE included.
    async fn refused(engine: &Engine, s: &crate::Session, sql: &str) {
        match engine.execute(sql, Privilege::Admin, s).await {
            Err(Error::ReadOnlyTransaction) => {}
            Err(e) => panic!("{sql}: expected 1792, got {e}"),
            Ok(_) => panic!("{sql}: a write in a read-only transaction ran"),
        }
    }

    async fn count(engine: &Engine, s: &crate::Session) -> String {
        match engine
            .execute("SELECT COUNT(*), SUM(v) FROM rot", Privilege::Admin, s)
            .await
            .unwrap()
            .remove(0)
        {
            QueryResult::Rows(mut rows) => {
                let row = rows.next_batch(1).await.unwrap().remove(0);
                format!(
                    "{} {}",
                    row[0].to_wire_string().unwrap(),
                    row[1].to_wire_string().unwrap()
                )
            }
            _ => panic!("expected rows"),
        }
    }

    async fn var(engine: &Engine, s: &crate::Session, sql: &str) -> String {
        match engine
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap()
            .remove(0)
        {
            QueryResult::Rows(mut rows) => rows.next_batch(1).await.unwrap().remove(0)[0]
                .to_wire_string()
                .unwrap_or_default(),
            _ => panic!("expected rows"),
        }
    }

    /// `START TRANSACTION READ ONLY` refuses every write before it runs, as
    /// MySQL does (1792). It used to accept them; only a ROLLBACK undid them.
    #[tokio::test]
    async fn a_read_only_transaction_refuses_writes() {
        let (e, s) = setup().await;
        let err = Error::ReadOnlyTransaction;
        assert_eq!((err.mysql_code(), err.sqlstate()), (1792, b"25006"));
        assert_eq!(
            err.to_string(),
            "Cannot execute statement in a READ ONLY transaction."
        );

        for start in [
            "START TRANSACTION READ ONLY",
            "START TRANSACTION READ ONLY, WITH CONSISTENT SNAPSHOT",
            "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY",
        ] {
            ok(&e, &s, start).await;
            for write in [
                "INSERT INTO rot VALUES (2, 2)",
                "REPLACE INTO rot VALUES (1, 5)",
                "INSERT INTO rot VALUES (1, 1) ON DUPLICATE KEY UPDATE v = 6",
                "UPDATE rot SET v = 9",
                "UPDATE rot SET v = 9 WHERE id = 404",
                "DELETE FROM rot",
                "SELECT * FROM rot FOR UPDATE",
                "CREATE TEMPORARY TABLE tmp1 (id INT)",
            ] {
                refused(&e, &s, write).await;
            }
            // Reads, shared locks and session statements still work.
            ok(&e, &s, "SELECT * FROM rot").await;
            ok(&e, &s, "SELECT * FROM rot FOR SHARE").await;
            ok(&e, &s, "SET @x = 5").await;
            ok(&e, &s, "COMMIT").await;
            assert_eq!(count(&e, &s).await, "1 1");
        }
        // DDL commits the read-only transaction first, as in MySQL, and then
        // runs: the transaction is over, so the INSERT after it is allowed.
        ok(&e, &s, "START TRANSACTION READ ONLY").await;
        ok(&e, &s, "CREATE TABLE rot2 (id INT)").await;
        ok(&e, &s, "INSERT INTO rot2 VALUES (1)").await;
        ok(&e, &s, "DROP TABLE rot2").await;
        // After it, writes work again.
        ok(&e, &s, "INSERT INTO rot VALUES (2, 2)").await;
        ok(&e, &s, "START TRANSACTION READ WRITE").await;
        ok(&e, &s, "UPDATE rot SET v = 3 WHERE id = 2").await;
        ok(&e, &s, "COMMIT").await;
        assert_eq!(count(&e, &s).await, "2 4");
    }

    /// `SET TRANSACTION READ ONLY` (no scope) is for the next transaction only:
    /// a START TRANSACTION, a COMMIT or an autocommit statement that runs uses
    /// it up; a write it refused did not start one and leaves it set. Inside
    /// an open transaction it is refused (1568). All as in MySQL 8.4.
    #[tokio::test]
    async fn set_transaction_read_only_is_for_the_next_transaction() {
        let (e, s) = setup().await;
        ok(&e, &s, "SET TRANSACTION READ ONLY").await;
        // Like MySQL, the variable shows the session's mode, and a statement
        // that touches no table does not use the pending one up.
        assert_eq!(var(&e, &s, "SELECT @@transaction_read_only").await, "0");
        ok(&e, &s, "SELECT 1").await;
        ok(&e, &s, "START TRANSACTION").await;
        refused(&e, &s, "INSERT INTO rot VALUES (4, 4)").await;
        ok(&e, &s, "COMMIT").await;
        ok(&e, &s, "START TRANSACTION").await;
        ok(&e, &s, "INSERT INTO rot VALUES (4, 4)").await;
        ok(&e, &s, "ROLLBACK").await;

        // Autocommit: a refused write leaves it set; a SELECT uses it up.
        ok(&e, &s, "SET TRANSACTION READ ONLY").await;
        refused(&e, &s, "INSERT INTO rot VALUES (5, 5)").await;
        refused(&e, &s, "DELETE FROM rot").await;
        ok(&e, &s, "SELECT 1 FROM rot").await;
        ok(&e, &s, "INSERT INTO rot VALUES (5, 5)").await;

        // A COMMIT uses it up too.
        ok(&e, &s, "SET TRANSACTION READ ONLY").await;
        ok(&e, &s, "COMMIT").await;
        ok(&e, &s, "DELETE FROM rot WHERE id = 5").await;

        // Refused inside a transaction, which is left as it was.
        ok(&e, &s, "START TRANSACTION READ ONLY").await;
        match e
            .execute("SET TRANSACTION READ WRITE", Privilege::Admin, &s)
            .await
        {
            Err(err @ Error::TransactionInProgress) => {
                assert_eq!((err.mysql_code(), err.sqlstate()), (1568, b"25001"))
            }
            other => panic!("expected 1568, got {:?}", other.err()),
        }
        refused(&e, &s, "INSERT INTO rot VALUES (6, 6)").await;
        ok(&e, &s, "ROLLBACK").await;
        assert_eq!(count(&e, &s).await, "1 1");
    }

    /// The session access mode applies to every transaction and to autocommit
    /// statements, DDL included, until set back; `START TRANSACTION READ
    /// WRITE` overrides it for one transaction.
    #[tokio::test]
    async fn the_session_access_mode_applies_until_reset() {
        let (e, s) = setup().await;
        for set_ro in [
            "SET SESSION TRANSACTION READ ONLY",
            "SET @@transaction_read_only = 1",
            "SET SESSION transaction_read_only = ON",
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED, READ ONLY",
        ] {
            ok(&e, &s, set_ro).await;
            assert_eq!(var(&e, &s, "SELECT @@transaction_read_only").await, "1");
            refused(&e, &s, "INSERT INTO rot VALUES (7, 7)").await;
            refused(&e, &s, "CREATE TABLE rot3 (id INT)").await;
            ok(&e, &s, "BEGIN").await;
            refused(&e, &s, "UPDATE rot SET v = 2").await;
            ok(&e, &s, "ROLLBACK").await;
            ok(&e, &s, "START TRANSACTION READ WRITE").await;
            ok(&e, &s, "INSERT INTO rot VALUES (7, 7)").await;
            ok(&e, &s, "ROLLBACK").await;
            // With autocommit off, the implicit transaction is read-only too.
            ok(&e, &s, "SET autocommit = 0").await;
            ok(&e, &s, "SELECT 1 FROM rot").await;
            refused(&e, &s, "INSERT INTO rot VALUES (7, 7)").await;
            ok(&e, &s, "ROLLBACK").await;
            ok(&e, &s, "SET autocommit = 1").await;
            ok(&e, &s, "SET SESSION TRANSACTION READ WRITE").await;
            assert_eq!(var(&e, &s, "SELECT @@transaction_read_only").await, "0");
            ok(&e, &s, "INSERT INTO rot VALUES (7, 7)").await;
            ok(&e, &s, "DELETE FROM rot WHERE id = 7").await;
        }
        assert_eq!(
            var(&e, &s, "SELECT @@transaction_isolation").await,
            "READ-COMMITTED"
        );
        assert_eq!(count(&e, &s).await, "1 1");
    }
}

#[cfg(test)]
mod select_into_tests {
    use super::{split_select_into, Engine, IntoTarget, Privilege, QueryResult};
    use elyra_core::Error;

    async fn setup() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        for sql in [
            "CREATE TABLE it (id INT PRIMARY KEY, v INT, s VARCHAR(10))",
            "INSERT INTO it VALUES (1, 10, 'a'), (2, 20, 'b')",
        ] {
            engine.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        (engine, s)
    }

    async fn run(e: &Engine, s: &crate::Session, sql: &str) -> Vec<QueryResult> {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"))
    }

    async fn row(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        match run(e, s, sql).await.remove(0) {
            QueryResult::Rows(mut rows) => rows
                .next_batch(1)
                .await
                .unwrap()
                .remove(0)
                .iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect(),
            _ => panic!("{sql}: expected rows"),
        }
    }

    #[test]
    fn the_into_clause_is_found_where_mysql_accepts_it() {
        let split = |sql| split_select_into(sql).map(|r| r.unwrap());
        let user = |n: &str| IntoTarget::User(n.into());
        assert_eq!(
            split("SELECT v INTO @y FROM it WHERE id = 1"),
            Some(("SELECT v FROM it WHERE id = 1".into(), vec![user("y")]))
        );
        assert_eq!(
            split("SELECT v, s FROM it LIMIT 1 INTO @a, @b;"),
            Some((
                "SELECT v, s FROM it LIMIT 1".into(),
                vec![user("a"), user("b")]
            ))
        );
        assert_eq!(
            split("SELECT COUNT(*) INTO n FROM it"),
            Some((
                "SELECT COUNT(*) FROM it".into(),
                vec![IntoTarget::Local("n".into())]
            ))
        );
        // Not a top-level INTO, or not into variables.
        for sql in [
            "SELECT 'x INTO @y' FROM it",
            "SELECT (SELECT 1) FROM it",
            "SELECT v FROM it /* INTO @y */",
            "SELECT v FROM it INTO OUTFILE '/tmp/x'",
            "INSERT INTO it VALUES (3, 30, 'c')",
        ] {
            assert_eq!(split(sql), None, "{sql}");
        }
    }

    /// `SELECT ... INTO @var` assigns instead of returning the row. It used to
    /// be ignored -- the row came back and `@var` stayed NULL -- or, once the
    /// variable had a value, to fail as a syntax error (`INTO 5`). Rules as in
    /// MySQL 8.4.
    #[tokio::test]
    async fn select_into_assigns_user_variables() {
        let (e, s) = setup().await;
        let res = run(&e, &s, "SELECT v INTO @y FROM it WHERE id = 1").await;
        assert!(
            matches!(res[..], [QueryResult::Affected(_)]),
            "no result set"
        );
        assert_eq!(row(&e, &s, "SELECT @y").await, ["10"]);
        // At the end, several variables, and an existing value (once `INTO 10`).
        run(&e, &s, "SELECT v, s FROM it WHERE id = 2 INTO @y, @t").await;
        assert_eq!(row(&e, &s, "SELECT @y, @t").await, ["20", "b"]);
        // An aggregate; the variable is usable afterwards.
        run(&e, &s, "SELECT MAX(v) INTO @m FROM it").await;
        assert_eq!(row(&e, &s, "SELECT id FROM it WHERE v = @m").await, ["2"]);
        // No row: unchanged.
        run(&e, &s, "SET @y = 5").await;
        run(&e, &s, "SELECT v INTO @y FROM it WHERE id = 99").await;
        assert_eq!(row(&e, &s, "SELECT @y").await, ["5"]);
        // Two rows: 1172, after the first was assigned.
        let err = e
            .execute("SELECT v INTO @y FROM it ORDER BY id", Privilege::Admin, &s)
            .await
            .err()
            .expect("two rows into one variable");
        assert!(matches!(err, Error::TooManyRows));
        assert_eq!((err.mysql_code(), err.sqlstate()), (1172, b"42000"));
        assert_eq!(row(&e, &s, "SELECT @y").await, ["10"]);
        // Column count: 1222, before any row is read.
        let err = e
            .execute(
                "SELECT v, s INTO @a FROM it WHERE id = 99",
                Privilege::Admin,
                &s,
            )
            .await
            .err()
            .expect("two columns into one variable");
        assert_eq!(err.mysql_code(), 1222);
        // A bare name outside a procedure.
        let err = e
            .execute("SELECT v INTO x FROM it WHERE id = 1", Privilege::Admin, &s)
            .await
            .err()
            .expect("no local outside a procedure");
        assert_eq!(err.mysql_code(), 1327);
    }

    /// In a procedure, INTO assigns locals and @variables; no row raises NOT
    /// FOUND for a handler; a local used to be substituted by its value first
    /// (`INTO n` read `INTO 0`, a syntax error).
    #[tokio::test]
    async fn select_into_works_in_procedures() {
        let (e, s) = setup().await;
        for sql in [
            "CREATE PROCEDURE p_into() BEGIN \
               DECLARE a INT DEFAULT 0; DECLARE b INT DEFAULT 0; \
               SELECT id, v INTO a, b FROM it WHERE id = 2; \
               SELECT id INTO a FROM it WHERE v = b - 10; \
               SET @out = a + b; END",
            "CREATE PROCEDURE p_none() BEGIN \
               DECLARE done INT DEFAULT 0; DECLARE x INT DEFAULT -1; \
               DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1; \
               SELECT v INTO x FROM it WHERE id = 99; \
               SET @done = done; SET @x = x; END",
            "CREATE PROCEDURE p_sum() BEGIN SELECT SUM(v) INTO @total FROM it; END",
        ] {
            run(&e, &s, sql).await;
        }
        run(&e, &s, "CALL p_into()").await;
        assert_eq!(row(&e, &s, "SELECT @out").await, ["21"]);
        run(&e, &s, "CALL p_none()").await;
        assert_eq!(row(&e, &s, "SELECT @done, @x").await, ["1", "-1"]);
        run(&e, &s, "CALL p_sum()").await;
        assert_eq!(row(&e, &s, "SELECT @total").await, ["30"]);
    }
}

#[cfg(test)]
mod implicit_commit_tests {
    use super::{Engine, Privilege, QueryResult};

    async fn setup() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = engine.session();
        engine
            .execute("CREATE TABLE ic (id INT PRIMARY KEY)", Privilege::Admin, &s)
            .await
            .unwrap();
        (engine, s)
    }

    async fn run(
        e: &Engine,
        s: &crate::Session,
        sql: &str,
    ) -> elyra_core::Result<Vec<QueryResult>> {
        e.execute(sql, Privilege::Admin, s).await
    }

    async fn rows_in(e: &Engine, s: &crate::Session, table: &str) -> i64 {
        match run(e, s, &format!("SELECT COUNT(*) FROM {table}"))
            .await
            .unwrap()
            .remove(0)
        {
            QueryResult::Rows(mut r) => match &r.next_batch(1).await.unwrap()[0][0] {
                elyra_core::Value::Int(n) => *n,
                other => panic!("{other:?}"),
            },
            _ => panic!("expected rows"),
        }
    }

    /// As in MySQL 8.4 (the same sequences were run against it): these commit
    /// the open transaction before they run, so the INSERT survives the
    /// ROLLBACK. They used to run inside it and be rolled back with it -- and a
    /// second BEGIN silently discarded the first transaction's writes.
    #[tokio::test]
    async fn ddl_and_begin_commit_the_open_transaction() {
        for (setup_sql, stmt) in [
            ("", "CREATE TABLE ic2 (id INT)"),
            ("", "ALTER TABLE ic ADD COLUMN x INT"),
            ("CREATE TABLE ic3 (id INT)", "DROP TABLE ic3"),
            ("CREATE TABLE ic3 (id INT)", "TRUNCATE TABLE ic3"),
            ("CREATE TABLE ic3 (id INT)", "RENAME TABLE ic3 TO ic4"),
            ("", "CREATE INDEX ix ON ic (id)"),
            ("", "CREATE VIEW icv AS SELECT 1 AS one"),
            ("", "CREATE USER ic_u IDENTIFIED BY 'passw0rd'"),
            ("", "ANALYZE TABLE ic"),
            ("", "LOCK TABLES ic WRITE"),
            ("", "BEGIN"),
            ("", "START TRANSACTION"),
            // A DDL statement that then fails has committed all the same.
            ("", "CREATE TABLE ic (id INT)"),
        ] {
            let (e, s) = setup().await;
            if !setup_sql.is_empty() {
                run(&e, &s, setup_sql).await.unwrap();
            }
            run(&e, &s, "START TRANSACTION").await.unwrap();
            run(&e, &s, "INSERT INTO ic VALUES (1)").await.unwrap();
            let _ = run(&e, &s, stmt).await;
            let _ = run(&e, &s, "UNLOCK TABLES").await;
            run(&e, &s, "ROLLBACK").await.unwrap();
            assert_eq!(rows_in(&e, &s, "ic").await, 1, "{stmt} did not commit");
        }
    }

    #[tokio::test]
    async fn the_transaction_after_ddl_is_a_new_one() {
        // Autocommit off: the implicit transaction is committed too.
        let (e, s) = setup().await;
        run(&e, &s, "SET autocommit = 0").await.unwrap();
        run(&e, &s, "INSERT INTO ic VALUES (1)").await.unwrap();
        run(&e, &s, "CREATE TABLE ic2 (id INT)").await.unwrap();
        run(&e, &s, "INSERT INTO ic VALUES (2)").await.unwrap();
        run(&e, &s, "ROLLBACK").await.unwrap();
        run(&e, &s, "SET autocommit = 1").await.unwrap();
        assert_eq!(rows_in(&e, &s, "ic").await, 1);

        // A temporary table does not commit, as in MySQL.
        let (e, s) = setup().await;
        run(&e, &s, "START TRANSACTION").await.unwrap();
        run(&e, &s, "INSERT INTO ic VALUES (1)").await.unwrap();
        run(&e, &s, "CREATE TEMPORARY TABLE tt (id INT)")
            .await
            .unwrap();
        run(&e, &s, "ROLLBACK").await.unwrap();
        assert_eq!(rows_in(&e, &s, "ic").await, 0);
    }

    /// A stale materialized view read inside a transaction is refreshed with
    /// a DROP and a CREATE the engine runs itself. Those must not commit the
    /// user's transaction the way the user's own DDL would.
    #[tokio::test]
    async fn an_automatic_refresh_does_not_commit_the_users_transaction() {
        let (e, s) = setup().await;
        run(&e, &s, "CREATE TABLE src (id INT PRIMARY KEY)")
            .await
            .unwrap();
        run(&e, &s, "CREATE MATERIALIZED VIEW mv AS SELECT id FROM src")
            .await
            .unwrap();
        run(&e, &s, "INSERT INTO src VALUES (1)").await.unwrap(); // mv is stale now
        run(&e, &s, "START TRANSACTION").await.unwrap();
        run(&e, &s, "INSERT INTO ic VALUES (1)").await.unwrap();
        assert_eq!(rows_in(&e, &s, "mv").await, 1, "refreshed on read");
        run(&e, &s, "ROLLBACK").await.unwrap();
        assert_eq!(
            rows_in(&e, &s, "ic").await,
            0,
            "the refresh committed the transaction"
        );

        // REFRESH MATERIALIZED VIEW, ElyraSQL's own statement, stays inside it.
        run(&e, &s, "START TRANSACTION").await.unwrap();
        run(&e, &s, "INSERT INTO ic VALUES (2)").await.unwrap();
        run(&e, &s, "REFRESH MATERIALIZED VIEW mv").await.unwrap();
        run(&e, &s, "ROLLBACK").await.unwrap();
        assert_eq!(rows_in(&e, &s, "ic").await, 0);
    }
}

#[cfg(test)]
mod like_escape_engine_tests {
    use super::{Engine, Privilege, QueryResult};

    async fn row(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        match e.execute(sql, Privilege::Admin, s).await.unwrap().remove(0) {
            QueryResult::Rows(mut r) => r
                .next_batch(1)
                .await
                .unwrap()
                .remove(0)
                .iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect(),
            _ => panic!("expected rows"),
        }
    }

    /// `\_` and `\%` are a literal underscore and percent sign in a LIKE
    /// pattern, as in MySQL (whose default escape character is the
    /// backslash). The backslash used to vanish from the literal, leaving a
    /// wildcard: `'axb' LIKE 'a\_b'` was true, and a search that escaped its
    /// input matched rows it should not have.
    #[tokio::test]
    async fn escaped_wildcards_match_literally() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        assert_eq!(
            row(&e, &s, r"SELECT 'a_b' LIKE 'a\_b', 'axb' LIKE 'a\_b'").await,
            ["1", "0"]
        );
        assert_eq!(
            row(&e, &s, r"SELECT '50%' LIKE '50\%', '500' LIKE '50\%'").await,
            ["1", "0"]
        );
        assert_eq!(
            row(&e, &s, r"SELECT LENGTH('\_'), '\_' = '_'").await,
            ["2", "0"]
        );
        // A custom escape character, and none.
        assert_eq!(
            row(
                &e,
                &s,
                r"SELECT 'a_b' LIKE 'a|_b' ESCAPE '|', 'axb' LIKE 'a|_b' ESCAPE '|'"
            )
            .await,
            ["1", "0"]
        );
        // Over a table, as a search does.
        for sql in [
            "CREATE TABLE names (n VARCHAR(20))",
            "INSERT INTO names VALUES ('snake_case'), ('snakeXcase'), ('100%'), ('1000')",
        ] {
            e.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        assert_eq!(
            row(&e, &s, r"SELECT COUNT(*) FROM names WHERE n LIKE '%e\_c%'").await,
            ["1"]
        );
        assert_eq!(
            row(&e, &s, r"SELECT COUNT(*) FROM names WHERE n LIKE '%0\%'").await,
            ["1"]
        );
        // A user variable keeps its backslashes on the way back into SQL.
        e.execute(r"SET @v = 'a\\b'", Privilege::Admin, &s)
            .await
            .unwrap();
        assert_eq!(row(&e, &s, "SELECT @v, LENGTH(@v)").await, [r"a\b", "3"]);
    }
}

#[cfg(test)]
mod subquery_inside_an_expression_tests {
    //! A subquery nested inside another expression -- a `CASE` arm, a function
    //! argument -- is a subquery, and the engine has to see it as one.
    //!
    //! Two faults met here. The router that decides which engine answers a
    //! `FROM`-less `SELECT` walked the expression by hand and never descended
    //! into `CASE` or a function's arguments, so those queries went to the
    //! literal evaluator, which has no notion of a query; and the refusal that
    //! followed was raised per row, so the same statement was accepted on an
    //! empty table and refused on the first row that reached it.
    use super::{Engine, Privilege, QueryResult, Session};

    async fn scalar(e: &Engine, s: &Session, sql: &str) -> Result<String, String> {
        match e.execute(sql, Privilege::Admin, s).await {
            Err(error) => Err(error.to_string()),
            Ok(mut results) => match results.remove(0) {
                QueryResult::Rows(mut rows) => Ok(rows
                    .next_batch(1)
                    .await
                    .unwrap()
                    .remove(0)
                    .remove(0)
                    .to_wire_string()
                    .unwrap_or_else(|| "NULL".into())),
                _ => Err("expected rows".into()),
            },
        }
    }

    /// `(SELECT 1) + 1` always worked, because the hand-written walker knew
    /// about `BinaryOp`. The same subquery one level deeper did not.
    #[tokio::test]
    async fn a_subquery_is_found_inside_case_and_function_arguments() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();

        for (sql, want) in [
            ("SELECT (SELECT 1) + 1", "2"),
            ("SELECT CASE WHEN 1 IN (SELECT 1) THEN 1 ELSE 0 END", "1"),
            ("SELECT CASE WHEN 2 IN (SELECT 1) THEN 1 ELSE 0 END", "0"),
            ("SELECT CASE WHEN EXISTS (SELECT 1) THEN 1 ELSE 0 END", "1"),
            ("SELECT ABS((SELECT -1))", "1"),
            ("SELECT COALESCE((SELECT NULL), 7)", "7"),
        ] {
            assert_eq!(scalar(&e, &s, sql).await.as_deref(), Ok(want), "{sql}");
        }
    }

    async fn workload_table(e: &Engine, s: &Session, rows: usize) {
        for sql in [
            "CREATE TABLE issues (id BIGINT, status VARCHAR(50), workspace_id BIGINT)",
            "CREATE TABLE states (id BIGINT, `key` VARCHAR(50), workspace_id BIGINT, \
             category VARCHAR(50), is_paused TINYINT)",
            "INSERT INTO states VALUES (1, 'in_progress', 1, 'started', 0)",
        ] {
            e.execute(sql, Privilege::Admin, s).await.unwrap();
        }
        for n in 1..=rows {
            e.execute(
                &format!("INSERT INTO issues VALUES ({n}, 'in_progress', 1)"),
                Privilege::Admin,
                s,
            )
            .await
            .unwrap();
        }
    }

    /// The shape that took a production report down: a correlated subquery
    /// inside an aggregate's `CASE`. Whatever the engine decides about it, it
    /// has to decide the same thing with no rows and with one -- a limitation
    /// that only appears once a row arrives cannot be caught by any test.
    #[tokio::test]
    async fn an_aggregate_projection_answers_the_same_way_empty_or_not() {
        const SQL: &str = "SELECT SUM(CASE WHEN issues.status IN \
             (SELECT `key` FROM states WHERE states.workspace_id = issues.workspace_id \
             AND states.category = 'started' AND states.is_paused = 0) \
             THEN 1 ELSE 0 END) AS moving FROM issues WHERE issues.workspace_id = 1";

        let empty = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let empty_session = empty.session();
        workload_table(&empty, &empty_session, 0).await;
        let on_empty = scalar(&empty, &empty_session, SQL).await;

        let filled = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let filled_session = filled.session();
        workload_table(&filled, &filled_session, 3).await;
        let on_filled = scalar(&filled, &filled_session, SQL).await;

        assert_eq!(
            on_empty.is_ok(),
            on_filled.is_ok(),
            "accepted on an empty table and refused on a populated one:\n  \
             empty  -> {on_empty:?}\n  filled -> {on_filled:?}"
        );
    }

    /// If it is refused, the refusal must not send the reader to the WHERE
    /// clause when the expression is in the projection.
    #[tokio::test]
    async fn a_refusal_does_not_name_the_wrong_clause() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        workload_table(&e, &s, 3).await;

        if let Err(message) = scalar(
            &e,
            &s,
            "SELECT SUM(CASE WHEN issues.status IN (SELECT `key` FROM states \
             WHERE states.workspace_id = issues.workspace_id) THEN 1 ELSE 0 END) FROM issues",
        )
        .await
        {
            assert!(
                !message.contains("in WHERE"),
                "the expression is in the projection: {message}"
            );
        }
    }
}

#[cfg(test)]
mod fence_tests {
    use super::*;

    /// A Raft node installing a snapshot holds part old, part new data: no
    /// statement runs until it is done.
    #[tokio::test]
    async fn a_fenced_database_refuses_every_statement() {
        let db = Db::in_memory().unwrap();
        let engine = Engine::new(db.clone());
        let sess = engine.session();
        engine
            .execute(
                "CREATE TABLE t (id INT PRIMARY KEY)",
                Privilege::Admin,
                &sess,
            )
            .await
            .unwrap();
        db.set_fence(Some("installing a snapshot".into()));
        match engine
            .execute("SELECT * FROM t", Privilege::Admin, &sess)
            .await
        {
            Err(err) => assert!(err.to_string().contains("installing a snapshot"), "{err}"),
            Ok(_) => panic!("a fenced database ran a statement"),
        }
        db.set_fence(None);
        engine
            .execute("SELECT * FROM t", Privilege::Admin, &sess)
            .await
            .unwrap();
    }
}

#[cfg(test)]
mod transaction_scan_after_write_tests {
    //! A table scan inside a transaction must see every row the transaction
    //! can see. Scans read the table in batches and stop at the first short
    //! one; a batch that came back short because the transaction had deleted
    //! rows from it ended the scan early, so `COUNT(*)` after deleting one row
    //! of 10 000 was 8191 and an `UPDATE` of every row changed 4095. A row the
    //! transaction wrote past the batch also hid the committed rows before it.
    //! Expected values are what MySQL 8.4 answers.
    use super::{Engine, Privilege, QueryResult, Session};

    const ROWS: i64 = 10_000;

    async fn engine() -> (Engine, Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        run(
            &engine,
            &session,
            "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
        )
        .await;
        let values = (1..=ROWS)
            .map(|i| format!("({i},{i})"))
            .collect::<Vec<_>>()
            .join(",");
        run(&engine, &session, &format!("INSERT INTO t VALUES {values}")).await;
        (engine, session)
    }

    async fn run(engine: &Engine, session: &Session, sql: &str) -> Vec<QueryResult> {
        engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap_or_else(|e| panic!("{sql}\n  -> {e}"))
    }

    async fn scalar(engine: &Engine, session: &Session, sql: &str) -> String {
        let QueryResult::Rows(mut rows) = run(engine, session, sql).await.remove(0) else {
            panic!("expected rows for {sql}");
        };
        rows.next_batch(1)
            .await
            .unwrap()
            .remove(0)
            .remove(0)
            .to_wire_string()
            .unwrap_or_else(|| "NULL".into())
    }

    async fn affected(engine: &Engine, session: &Session, sql: &str) -> u64 {
        run(engine, session, sql)
            .await
            .remove(0)
            .affected_rows()
            .unwrap_or_else(|| panic!("expected an affected-row count for {sql}"))
    }

    #[tokio::test]
    async fn reads_after_a_delete_see_the_whole_table() {
        let (e, s) = engine().await;
        run(&e, &s, "BEGIN").await;
        assert_eq!(affected(&e, &s, "DELETE FROM t WHERE id = 1").await, 1);
        assert_eq!(scalar(&e, &s, "SELECT COUNT(*) FROM t").await, "9999");
        assert_eq!(
            scalar(&e, &s, "SELECT COUNT(*) FROM t WHERE v > 0").await,
            "9999"
        );
        assert_eq!(scalar(&e, &s, "SELECT MAX(id) FROM t").await, "10000");
        assert_eq!(scalar(&e, &s, "SELECT SUM(v) FROM t").await, "50004999");
        run(&e, &s, "ROLLBACK").await;
        assert_eq!(scalar(&e, &s, "SELECT COUNT(*) FROM t").await, "10000");
    }

    #[tokio::test]
    async fn writes_after_a_delete_reach_every_row() {
        let (e, s) = engine().await;
        run(&e, &s, "BEGIN").await;
        // Spread deletes over several batches, not only the first.
        assert_eq!(
            affected(&e, &s, "DELETE FROM t WHERE id % 1000 = 7").await,
            10
        );
        assert_eq!(affected(&e, &s, "UPDATE t SET v = -1").await, 9990);
        assert_eq!(affected(&e, &s, "DELETE FROM t WHERE v = -1").await, 9990);
        assert_eq!(scalar(&e, &s, "SELECT COUNT(*) FROM t").await, "0");
        run(&e, &s, "COMMIT").await;
        assert_eq!(scalar(&e, &s, "SELECT COUNT(*) FROM t").await, "0");
    }

    #[tokio::test]
    async fn a_row_written_past_the_batch_does_not_hide_rows_before_it() {
        let (e, s) = engine().await;
        run(&e, &s, "BEGIN").await;
        run(&e, &s, "DELETE FROM t WHERE id = 1").await;
        run(&e, &s, "INSERT INTO t VALUES (20000, 20000)").await;
        assert_eq!(scalar(&e, &s, "SELECT COUNT(*) FROM t").await, "10000");
        assert_eq!(scalar(&e, &s, "SELECT SUM(v) FROM t").await, "50024999");
        run(&e, &s, "ROLLBACK").await;
    }
}

#[cfg(test)]
mod autocommit_lost_update_tests {
    //! Concurrent autocommit statements that read a row and write it back must
    //! not overwrite each other. Each read the row on its own, outside any
    //! transaction, and committed without checking it was still what it read,
    //! so with eight sessions adding 1 to the same row 200 times each, the
    //! row ended near 200 instead of 1600, with no error. MySQL serializes
    //! them on the row lock; every expected value here is what it gives.
    use super::{Engine, Privilege, QueryResult};

    const SESSIONS: usize = 8;
    const EACH: usize = 50;

    async fn run(engine: &Engine, session: &crate::Session, sql: &str) -> Vec<QueryResult> {
        engine
            .execute(sql, Privilege::Admin, session)
            .await
            .unwrap_or_else(|e| panic!("{sql}\n  -> {e}"))
    }

    async fn scalar(engine: &Engine, sql: &str) -> String {
        let session = engine.session();
        let QueryResult::Rows(mut rows) = run(engine, &session, sql).await.remove(0) else {
            panic!("expected rows for {sql}");
        };
        rows.next_batch(1)
            .await
            .unwrap()
            .remove(0)
            .remove(0)
            .to_wire_string()
            .unwrap_or_else(|| "NULL".into())
    }

    /// Run `sql` `EACH` times from each of `SESSIONS` concurrent sessions.
    async fn hammer(engine: &Engine, sql: &'static str) {
        let tasks: Vec<_> = (0..SESSIONS)
            .map(|_| {
                let engine = engine.clone();
                tokio::spawn(async move {
                    let session = engine.session();
                    for _ in 0..EACH {
                        run(&engine, &session, sql).await;
                    }
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
    }

    fn engine() -> Engine {
        Engine::new(elyra_storage::Db::in_memory().unwrap())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_increments_of_one_row_all_count() {
        let engine = engine();
        let s = engine.session();
        run(
            &engine,
            &s,
            "CREATE TABLE konto (id INT PRIMARY KEY, saldo INT)",
        )
        .await;
        run(&engine, &s, "INSERT INTO konto VALUES (1, 0), (2, 0)").await;
        hammer(&engine, "UPDATE konto SET saldo = saldo + 1 WHERE id = 1").await;
        assert_eq!(
            scalar(&engine, "SELECT saldo FROM konto WHERE id = 1").await,
            (SESSIONS * EACH).to_string()
        );
        assert_eq!(
            scalar(&engine, "SELECT saldo FROM konto WHERE id = 2").await,
            "0"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_upserts_of_one_key_all_count() {
        let engine = engine();
        let s = engine.session();
        run(
            &engine,
            &s,
            "CREATE TABLE hits (k VARCHAR(10) PRIMARY KEY, n INT)",
        )
        .await;
        // The first statements race to insert the row; the rest update it.
        hammer(
            &engine,
            "INSERT INTO hits VALUES ('a', 1) ON DUPLICATE KEY UPDATE n = n + 1",
        )
        .await;
        assert_eq!(
            scalar(&engine, "SELECT n FROM hits WHERE k = 'a'").await,
            (SESSIONS * EACH).to_string()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_conditional_update_sees_the_other_sessions_writes() {
        // Each session takes one unit of stock while any is left. Reading a
        // stale row let two sessions take the last unit.
        let engine = engine();
        let s = engine.session();
        run(
            &engine,
            &s,
            "CREATE TABLE lager (id INT PRIMARY KEY, antall INT)",
        )
        .await;
        run(&engine, &s, "INSERT INTO lager VALUES (1, 100)").await;
        hammer(
            &engine,
            "UPDATE lager SET antall = antall - 1 WHERE id = 1 AND antall > 0",
        )
        .await;
        assert_eq!(scalar(&engine, "SELECT antall FROM lager").await, "0");
    }

    #[tokio::test]
    async fn a_failing_autocommit_statement_leaves_no_transaction_open() {
        let engine = engine();
        let s = engine.session();
        run(
            &engine,
            &s,
            "CREATE TABLE t (id INT PRIMARY KEY, v TINYINT)",
        )
        .await;
        run(&engine, &s, "INSERT INTO t VALUES (1, 1)").await;
        assert!(engine
            .execute("UPDATE t SET v = 1000", Privilege::Admin, &s)
            .await
            .is_err());
        assert!(!s.in_txn());
        run(&engine, &s, "UPDATE t SET v = 2").await;
        assert_eq!(scalar(&engine, "SELECT v FROM t").await, "2");
    }
}

#[cfg(test)]
mod float_and_binary_index_tests {
    //! Indexes over FLOAT/DOUBLE and BINARY/VARBINARY/BLOB columns. Their values
    //! had no key encoding and every row was silently left out of the index, so
    //! a query the planner answered from it found nothing (`ORDER BY price
    //! LIMIT 10` returned no rows) and a UNIQUE index accepted any duplicate.
    //!
    //! Every query runs against the same rows twice, once in an indexed table
    //! and once in an unindexed one, and must answer the same; the unindexed
    //! table is always scanned, so it is the reference.
    use super::{Engine, Privilege, QueryResult, Session};

    async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<QueryResult>> {
        e.execute(sql, Privilege::Admin, s).await
    }

    async fn rows(e: &Engine, s: &Session, sql: &str) -> Vec<Vec<String>> {
        let mut results = run(e, s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
        let QueryResult::Rows(mut stream) = results.remove(0) else {
            panic!("expected rows for {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(1024).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch.into_iter().map(|row| {
                row.into_iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect()
            }));
        }
    }

    async fn setup(column: &str, values: &[&str]) -> (Engine, Session) {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        for table in ["ix", "plain"] {
            run(
                &e,
                &s,
                &format!("CREATE TABLE {table} (id INT PRIMARY KEY, c {column})"),
            )
            .await
            .unwrap();
            let rows = values
                .iter()
                .enumerate()
                .map(|(i, v)| format!("({}, {v})", i + 1))
                .collect::<Vec<_>>()
                .join(",");
            run(&e, &s, &format!("INSERT INTO {table} VALUES {rows}"))
                .await
                .unwrap();
        }
        run(&e, &s, "CREATE INDEX ix_c ON ix (c)").await.unwrap();
        (e, s)
    }

    async fn same_answers(e: &Engine, s: &Session, queries: &[&str]) {
        for q in queries {
            let indexed = rows(e, s, &q.replace("{t}", "ix")).await;
            let reference = rows(e, s, &q.replace("{t}", "plain")).await;
            assert_eq!(indexed, reference, "{q}");
        }
    }

    #[tokio::test]
    async fn a_double_index_answers_like_a_scan() {
        let (e, s) = setup(
            "DOUBLE",
            &[
                "1.5", "-2.25", "0", "-0.0", "1e300", "-1e-300", "NULL", "2", "1.5", "-7",
            ],
        )
        .await;
        same_answers(
            &e,
            &s,
            &[
                "SELECT id FROM {t} ORDER BY c, id LIMIT 10",
                "SELECT id FROM {t} ORDER BY c DESC, id LIMIT 10",
                "SELECT id, c FROM {t} ORDER BY c LIMIT 3",
                "SELECT id FROM {t} WHERE c = 1.5 ORDER BY id",
                "SELECT id FROM {t} WHERE c = 2 ORDER BY id",
                "SELECT id FROM {t} WHERE c = '2' ORDER BY id",
                "SELECT id FROM {t} WHERE c = 0 ORDER BY id",
                "SELECT id FROM {t} WHERE c > 0 ORDER BY id",
                "SELECT id FROM {t} WHERE c < 0 ORDER BY id",
                "SELECT id FROM {t} WHERE c BETWEEN -3 AND 1.5 ORDER BY id",
                "SELECT id FROM {t} WHERE c >= -2.25 AND c < 2 ORDER BY id",
                "SELECT id FROM {t} WHERE c IN (2, -7, 3) ORDER BY id",
                "SELECT id FROM {t} WHERE c IS NULL",
                "SELECT MIN(c), MAX(c), COUNT(c) FROM {t}",
                "SELECT c, COUNT(*) FROM {t} GROUP BY c ORDER BY c",
            ],
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT id FROM ix ORDER BY c LIMIT 10")
                .await
                .len(),
            10
        );
    }

    #[tokio::test]
    async fn a_varbinary_index_answers_like_a_scan() {
        let (e, s) = setup(
            "VARBINARY(16)",
            &[
                "'b'", "'a'", "'A'", "X'00'", "X'0001'", "''", "NULL", "'ab'", "X'FF'", "'a'",
            ],
        )
        .await;
        same_answers(
            &e,
            &s,
            &[
                "SELECT id FROM {t} ORDER BY c, id",
                "SELECT id FROM {t} ORDER BY c DESC, id LIMIT 5",
                "SELECT id FROM {t} WHERE c = 'a' ORDER BY id",
                "SELECT id FROM {t} WHERE c = X'00' ORDER BY id",
                "SELECT id FROM {t} WHERE c = '' ORDER BY id",
                "SELECT id FROM {t} WHERE c > 'a' ORDER BY id",
                "SELECT id FROM {t} WHERE c >= 'a' AND c < 'b' ORDER BY id",
                "SELECT id FROM {t} WHERE c IN ('a', 'b') ORDER BY id",
                "SELECT HEX(MIN(c)), HEX(MAX(c)) FROM {t}",
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn a_unique_index_rejects_duplicates() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        for (column, a, b) in [
            ("DOUBLE", "1.5", "1.5"),
            ("DOUBLE", "0.0", "-0.0"),
            ("FLOAT", "2", "2.0"),
            ("VARBINARY(8)", "'z'", "'z'"),
            ("BLOB", "X'0102'", "X'0102'"),
        ] {
            run(&e, &s, "DROP TABLE IF EXISTS u").await.unwrap();
            run(
                &e,
                &s,
                &format!("CREATE TABLE u (id INT PRIMARY KEY, c {column} UNIQUE)"),
            )
            .await
            .unwrap();
            run(&e, &s, &format!("INSERT INTO u VALUES (1, {a})"))
                .await
                .unwrap();
            let Err(err) = run(&e, &s, &format!("INSERT INTO u VALUES (2, {b})")).await else {
                panic!("{column}: {b} duplicates {a}");
            };
            assert_eq!(err.mysql_code(), 1062, "{column}: {err}");
            // A different value is still accepted, and case matters in binary.
            let other = if column.contains("BINARY") || column == "BLOB" {
                "'Z'"
            } else {
                "3"
            };
            run(&e, &s, &format!("INSERT INTO u VALUES (3, {other})"))
                .await
                .unwrap();
        }
        // An index created over existing duplicates is refused.
        run(&e, &s, "CREATE TABLE d (id INT PRIMARY KEY, c DOUBLE)")
            .await
            .unwrap();
        run(&e, &s, "INSERT INTO d VALUES (1, 4.5), (2, 4.5)")
            .await
            .unwrap();
        let Err(err) = run(&e, &s, "CREATE UNIQUE INDEX ud ON d (c)").await else {
            panic!("a unique index over duplicates must be refused");
        };
        assert_eq!(err.mysql_code(), 1062, "{err}");
    }

    #[tokio::test]
    async fn an_index_built_by_an_earlier_version_is_filled_in_at_open() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        run(
            &e,
            &s,
            "CREATE TABLE p (id INT PRIMARY KEY, price DOUBLE, b BLOB)",
        )
        .await
        .unwrap();
        run(
            &e,
            &s,
            "INSERT INTO p VALUES (1, 1.5, 'x'), (2, 2.5, 'y'), (3, 0.5, 'x'), (4, NULL, 'z')",
        )
        .await
        .unwrap();
        run(&e, &s, "CREATE INDEX ix_price ON p (price)")
            .await
            .unwrap();
        run(&e, &s, "CREATE INDEX ix_b ON p (b)").await.unwrap();
        // Leave the database as 1.12.16 did: no entries for non-NULL values
        // (the NULL row's `indexnull::` entry was written), no version marker.
        let def = crate::catalog::load(&s, "p").await.unwrap();
        let prefix = crate::catalog::index_table_prefix_generation("p", def.storage_generation);
        let entries: Vec<Vec<u8>> = s
            .scan_batch(prefix, None, 1000)
            .await
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(entries.len(), 7);
        s.commit_write(vec![], entries).await.unwrap();
        s.commit_write(vec![], vec![b"meta::index_key_version".to_vec()])
            .await
            .unwrap();
        assert_eq!(
            rows(&e, &s, "SELECT id FROM p ORDER BY price LIMIT 10").await,
            [["4"]]
        );

        e.migrate_collation().await.unwrap();
        assert_eq!(
            rows(&e, &s, "SELECT id FROM p ORDER BY price LIMIT 10").await,
            [["4"], ["3"], ["1"], ["2"]]
        );
        assert_eq!(
            rows(&e, &s, "SELECT id FROM p WHERE b = 'x' ORDER BY id").await,
            [["1"], ["3"]]
        );
    }

    #[tokio::test]
    async fn a_double_or_binary_primary_key_works() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        run(&e, &s, "CREATE TABLE p (k DOUBLE PRIMARY KEY, v INT)")
            .await
            .unwrap();
        run(&e, &s, "INSERT INTO p VALUES (2.5, 1), (-1, 2), (0, 3)")
            .await
            .unwrap();
        assert_eq!(
            rows(&e, &s, "SELECT v FROM p ORDER BY k").await,
            [["2"], ["3"], ["1"]]
        );
        assert_eq!(rows(&e, &s, "SELECT v FROM p WHERE k = 2.5").await, [["1"]]);
        run(&e, &s, "CREATE TABLE b (k VARBINARY(8) PRIMARY KEY, v INT)")
            .await
            .unwrap();
        run(&e, &s, "INSERT INTO b VALUES ('b', 1), ('a', 2), ('B', 3)")
            .await
            .unwrap();
        assert_eq!(
            rows(&e, &s, "SELECT v FROM b ORDER BY k").await,
            [["3"], ["2"], ["1"]]
        );
    }
}

#[cfg(test)]
mod replicated_counter_reset_tests {
    //! A TRUNCATE (or DROP) resets a table's AUTO_INCREMENT. On a node that
    //! applies it for another -- a Raft follower, a replica -- the write
    //! arrives through storage, not through a statement here, and the
    //! in-memory allocator did not hear of it: once that node led, it went on
    //! from the old values.
    use super::{Engine, Privilege, QueryResult};
    use elyra_storage::Db;

    async fn ids(e: &Engine, sql: &str) -> Vec<String> {
        let s = e.session();
        let QueryResult::Rows(mut rows) = e
            .execute(sql, Privilege::Admin, &s)
            .await
            .unwrap()
            .remove(0)
        else {
            panic!("expected rows for {sql}");
        };
        rows.next_batch(1000)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r[0].to_wire_string().unwrap_or_default())
            .collect()
    }

    async fn exec(e: &Engine, sql: &str) {
        let s = e.session();
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
    }

    /// What a replicated `TRUNCATE TABLE <table>` writes: its rows and its
    /// counter deleted, applied straight to storage.
    async fn truncate_from_elsewhere(db: &Db, table: &str) {
        let prefix = format!("data::{table}::").into_bytes();
        let mut end = prefix.clone();
        *end.last_mut().unwrap() += 1;
        let mut deletes: Vec<Vec<u8>> = db
            .snapshot()
            .unwrap()
            .scan_range(&prefix, Some(&end), 10_000)
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        deletes.push(format!("meta::autoinc::{table}").into_bytes());
        db.commit(vec![], deletes).await.unwrap();
    }

    #[tokio::test]
    async fn a_reset_applied_for_another_node_restarts_the_allocator() {
        let db = Db::in_memory().unwrap();
        let e = Engine::new(db.clone());
        exec(
            &e,
            "CREATE TABLE a (id INT AUTO_INCREMENT PRIMARY KEY, v INT)",
        )
        .await;
        exec(
            &e,
            "CREATE TABLE b (id INT AUTO_INCREMENT PRIMARY KEY, v INT)",
        )
        .await;
        exec(&e, "INSERT INTO a (v) VALUES (1), (2), (3)").await;
        exec(&e, "INSERT INTO b (v) VALUES (1), (2), (3)").await;
        truncate_from_elsewhere(&db, "a").await;
        exec(&e, "INSERT INTO a (v) VALUES (9)").await;
        exec(&e, "INSERT INTO b (v) VALUES (9)").await;
        assert_eq!(
            ids(&e, "SELECT id FROM a").await,
            ["1"],
            "a's counter was not reset"
        );
        // Another table's reset leaves this one alone.
        assert_eq!(
            ids(&e, "SELECT id FROM b ORDER BY id").await,
            ["1", "2", "3", "4"]
        );
    }
}

#[cfg(test)]
mod schema_cache_in_transaction_tests {
    //! Transactions use the schema caches when those hold what the
    //! transaction's own reads would: no schema change committed since it
    //! began, and none of its own. Everything else reads past them.
    use super::{Engine, Privilege, QueryResult, Session};
    use elyra_storage::Db;

    async fn run(e: &Engine, s: &Session, sql: &str) -> Vec<QueryResult> {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
    }

    async fn columns(e: &Engine, s: &Session, sql: &str) -> usize {
        let QueryResult::Rows(rows) = run(e, s, sql).await.remove(0) else {
            panic!("expected rows for {sql}");
        };
        rows.schema.columns.len()
    }

    #[tokio::test]
    async fn a_transaction_reads_the_schema_of_its_snapshot() {
        let e = Engine::new(Db::in_memory().unwrap());
        let (a, b) = (e.session(), e.session());
        run(&e, &a, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
        run(&e, &a, "INSERT INTO t VALUES (1, 1)").await;
        // The definition is cached outside any transaction.
        assert_eq!(columns(&e, &a, "SELECT * FROM t").await, 2);
        run(&e, &a, "START TRANSACTION").await;
        assert!(a.schema_cache_ok());
        assert_eq!(columns(&e, &a, "SELECT * FROM t").await, 2);
        // A schema change committed after it began: the caches now hold the
        // new definition, which this transaction must not see.
        run(&e, &b, "ALTER TABLE t ADD COLUMN w INT").await;
        assert!(!a.schema_cache_ok());
        assert_eq!(columns(&e, &a, "SELECT * FROM t").await, 2);
        run(&e, &a, "COMMIT").await;
        assert_eq!(columns(&e, &a, "SELECT * FROM t").await, 3);
    }

    #[tokio::test]
    async fn a_transaction_that_writes_schema_reads_past_the_caches() {
        let e = Engine::new(Db::in_memory().unwrap());
        let s = e.session();
        run(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY)").await;
        s.begin().unwrap();
        assert!(s.schema_cache_ok());
        // A write to a schema key, as DDL inside a transaction makes.
        s.commit_write(vec![(b"sys::probe".to_vec(), b"x".to_vec())], vec![])
            .await
            .unwrap();
        assert!(!s.schema_cache_ok());
        s.rollback();
        assert!(s.schema_cache_ok());
    }

    #[tokio::test]
    async fn a_serializable_transaction_reads_past_the_caches() {
        let e = Engine::new(Db::in_memory().unwrap());
        let s = e.session();
        run(&e, &s, "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").await;
        run(&e, &s, "START TRANSACTION").await;
        assert!(!s.schema_cache_ok());
        run(&e, &s, "COMMIT").await;
    }

    /// An autocommit DELETE runs as a transaction of its own: it takes the
    /// foreign keys that reference its table from the cache, and still
    /// enforces them.
    #[tokio::test]
    async fn an_autocommit_delete_still_enforces_foreign_keys() {
        let e = Engine::new(Db::in_memory().unwrap());
        let s = e.session();
        run(&e, &s, "CREATE TABLE p (id INT PRIMARY KEY)").await;
        run(
            &e,
            &s,
            "CREATE TABLE c (id INT PRIMARY KEY, p INT, FOREIGN KEY (p) REFERENCES p (id))",
        )
        .await;
        run(&e, &s, "INSERT INTO p VALUES (1)").await;
        run(&e, &s, "INSERT INTO c VALUES (1, 1)").await;
        for _ in 0..2 {
            // The first fills the cache, the second is answered from it.
            let refused = e
                .execute("DELETE FROM p WHERE id = 1", Privilege::Admin, &s)
                .await
                .is_err();
            assert!(refused, "a referenced parent row was deleted");
        }
    }
}

#[cfg(test)]
mod n6_tests {
    use super::{Engine, Privilege, QueryResult, Session};
    use elyra_storage::Db;

    async fn run(e: &Engine, s: &Session, sql: &str) -> Vec<QueryResult> {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
    }

    async fn rows(e: &Engine, s: &Session, sql: &str) -> Vec<Vec<String>> {
        let QueryResult::Rows(mut rows) = run(e, s, sql).await.remove(0) else {
            panic!("expected rows for {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = rows.next_batch(4096).await.unwrap();
            if batch.is_empty() {
                break;
            }
            out.extend(batch.into_iter().map(|r| {
                r.into_iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect()
            }));
        }
        out
    }

    /// A streamed SELECT reads one state of the table, whatever commits land
    /// while its rows are sent.
    #[tokio::test]
    async fn a_streamed_scan_reads_one_snapshot() {
        let e = Engine::new(Db::in_memory().unwrap());
        let s = e.session();
        run(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY, bal INT)").await;
        let values: Vec<String> = (1..=5000).map(|i| format!("({i}, 1)")).collect();
        run(
            &e,
            &s,
            &format!("INSERT INTO t VALUES {}", values.join(", ")),
        )
        .await;
        let QueryResult::Rows(mut stream) = run(&e, &s, "SELECT id, bal FROM t").await.remove(0)
        else {
            panic!("expected rows");
        };
        let mut total = 0i64;
        let first = stream.next_batch(100).await.unwrap();
        total += first
            .iter()
            .map(|r| r[1].to_wire_string().unwrap().parse::<i64>().unwrap())
            .sum::<i64>();
        // A transfer from the first row, already sent, to the last, not yet.
        let other = e.session();
        run(&e, &other, "START TRANSACTION").await;
        run(&e, &other, "UPDATE t SET bal = bal - 1 WHERE id = 1").await;
        run(&e, &other, "UPDATE t SET bal = bal + 1 WHERE id = 5000").await;
        run(&e, &other, "COMMIT").await;
        loop {
            let batch = stream.next_batch(4096).await.unwrap();
            if batch.is_empty() {
                break;
            }
            total += batch
                .iter()
                .map(|r| r[1].to_wire_string().unwrap().parse::<i64>().unwrap())
                .sum::<i64>();
        }
        assert_eq!(total, 5000, "the scan saw part of a transfer");
    }

    /// DROP TABLE takes the table's partitioning and statistics with it: a
    /// table created under the same name used to inherit them.
    #[tokio::test]
    async fn a_dropped_table_leaves_no_partitioning_or_statistics_behind() {
        let e = Engine::new(Db::in_memory().unwrap());
        let s = e.session();
        run(
            &e,
            &s,
            "CREATE TABLE p (id INT PRIMARY KEY) PARTITION BY RANGE (id) \
             (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN MAXVALUE)",
        )
        .await;
        run(&e, &s, "INSERT INTO p VALUES (1), (20)").await;
        run(&e, &s, "ANALYZE TABLE p").await;
        run(&e, &s, "DROP TABLE p").await;
        run(&e, &s, "CREATE TABLE p (id INT PRIMARY KEY)").await;
        let create = rows(&e, &s, "SHOW CREATE TABLE p").await[0][1].clone();
        assert!(!create.contains("PARTITION"), "{create}");
        let db = s.raw_db();
        for key in ["partmeta::p", "stats::p"] {
            assert_eq!(
                db.get(key.as_bytes().to_vec()).await.unwrap(),
                None,
                "{key}"
            );
        }
    }
}

#[cfg(test)]
mod concurrent_insert_id_tests {
    //! Concurrent INSERTs must get distinct AUTO_INCREMENT values and row ids.
    //! Each statement read the stored counter and counted up from it on its
    //! own, so sessions inserting at once took the same values: into an
    //! AUTO_INCREMENT table 1386 of 1600 inserts failed with a false
    //! duplicate-key error, and into a table without a primary key, whose
    //! hidden row id is the key, one row silently replaced another.
    use super::{Engine, Privilege, QueryResult, Session};

    const SESSIONS: usize = 8;
    const EACH: usize = 40;

    async fn run(e: &Engine, s: &Session, sql: &str) -> Vec<QueryResult> {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
    }

    async fn scalar(e: &Engine, sql: &str) -> String {
        let s = e.session();
        let QueryResult::Rows(mut rows) = run(e, &s, sql).await.remove(0) else {
            panic!("expected rows for {sql}");
        };
        rows.next_batch(1)
            .await
            .unwrap()
            .remove(0)
            .remove(0)
            .to_wire_string()
            .unwrap_or_else(|| "NULL".into())
    }

    /// Insert from `SESSIONS` concurrent sessions, `EACH` statements each.
    async fn insert_concurrently(e: &Engine, sql: &'static str) {
        let tasks: Vec<_> = (0..SESSIONS)
            .map(|_| {
                let e = e.clone();
                tokio::spawn(async move {
                    let s = e.session();
                    for _ in 0..EACH {
                        run(&e, &s, sql).await;
                    }
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
    }

    fn engine() -> Engine {
        Engine::new(elyra_storage::Db::in_memory().unwrap())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn auto_increment_values_are_distinct() {
        let e = engine();
        let s = e.session();
        run(
            &e,
            &s,
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v INT)",
        )
        .await;
        insert_concurrently(&e, "INSERT INTO t (v) VALUES (1), (2)").await;
        let n = SESSIONS * EACH * 2;
        assert_eq!(scalar(&e, "SELECT COUNT(*) FROM t").await, n.to_string());
        assert_eq!(
            scalar(&e, "SELECT COUNT(DISTINCT id) FROM t").await,
            n.to_string()
        );
        // Every id handed out was used, and the next continues after them.
        assert_eq!(scalar(&e, "SELECT MAX(id) FROM t").await, n.to_string());
        run(&e, &s, "INSERT INTO t (v) VALUES (3)").await;
        assert_eq!(
            scalar(&e, "SELECT MAX(id) FROM t").await,
            (n + 1).to_string()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rows_without_a_primary_key_are_all_kept() {
        let e = engine();
        let s = e.session();
        run(&e, &s, "CREATE TABLE logg (melding VARCHAR(20))").await;
        insert_concurrently(&e, "INSERT INTO logg VALUES ('a')").await;
        assert_eq!(
            scalar(&e, "SELECT COUNT(*) FROM logg").await,
            (SESSIONS * EACH).to_string()
        );
    }

    #[tokio::test]
    async fn an_explicit_id_moves_the_counter_on_and_truncate_resets_it() {
        let e = engine();
        let s = e.session();
        run(
            &e,
            &s,
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v INT)",
        )
        .await;
        run(&e, &s, "INSERT INTO t (v) VALUES (1)").await;
        run(&e, &s, "INSERT INTO t VALUES (100, 2)").await;
        run(&e, &s, "INSERT INTO t (v) VALUES (3)").await;
        assert_eq!(scalar(&e, "SELECT MAX(id) FROM t").await, "101");
        run(&e, &s, "TRUNCATE TABLE t").await;
        run(&e, &s, "INSERT INTO t (v) VALUES (4)").await;
        assert_eq!(scalar(&e, "SELECT id FROM t").await, "1");
        run(&e, &s, "DROP TABLE t").await;
        run(
            &e,
            &s,
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v INT)",
        )
        .await;
        run(&e, &s, "INSERT INTO t (v) VALUES (5)").await;
        assert_eq!(scalar(&e, "SELECT id FROM t").await, "1");
    }

    #[tokio::test]
    async fn a_rolled_back_insert_leaves_a_gap_not_a_reuse() {
        // As in MySQL: the id is consumed even though the row is not kept.
        let e = engine();
        let s = e.session();
        run(
            &e,
            &s,
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v INT)",
        )
        .await;
        run(&e, &s, "BEGIN").await;
        run(&e, &s, "INSERT INTO t (v) VALUES (1)").await;
        run(&e, &s, "ROLLBACK").await;
        run(&e, &s, "INSERT INTO t (v) VALUES (2)").await;
        assert_eq!(scalar(&e, "SELECT id FROM t").await, "2");
    }

    #[test]
    fn a_stored_counter_never_moves_backwards_unless_deleted() {
        let db = elyra_storage::Db::in_memory().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let key = b"meta::autoinc::t".to_vec();
            let value = |n: i64| n.to_le_bytes().to_vec();
            db.commit(vec![(key.clone(), value(20))], vec![])
                .await
                .unwrap();
            // A slower statement commits its smaller view of the counter.
            db.commit(vec![(key.clone(), value(10))], vec![])
                .await
                .unwrap();
            assert_eq!(db.get(key.clone()).await.unwrap(), Some(value(20)));
            // A reset deletes it, and may set it in the same write.
            db.commit(vec![(key.clone(), value(3))], vec![key.clone()])
                .await
                .unwrap();
            assert_eq!(db.get(key.clone()).await.unwrap(), Some(value(3)));
            // Other keys are written as given.
            db.commit(vec![(b"data::t::x".to_vec(), value(9))], vec![])
                .await
                .unwrap();
            db.commit(vec![(b"data::t::x".to_vec(), value(1))], vec![])
                .await
                .unwrap();
            assert_eq!(
                db.get(b"data::t::x".to_vec()).await.unwrap(),
                Some(value(1))
            );
        });
    }
}

#[cfg(test)]
mod write_counter_tests {
    //! A table's write counter (`meta::wcount::<table>`) tells caches built
    //! from the table -- a vector index, a materialized view's freshness --
    //! whether it was written since. Each statement read it and wrote it back
    //! plus one, outside conflict validation, so concurrent writes read the
    //! same value and wrote the same next one: 320 inserts from eight sessions
    //! moved it on 41 times. Storage now makes the increment, in the write
    //! transaction.
    use super::{Engine, Privilege};

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_writes_each_move_the_write_counter_on() {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        e.execute(
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v INT)",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
        let before = crate::vindex::read_wcount(&s, "t").await.unwrap();
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let e = e.clone();
                tokio::spawn(async move {
                    let s = e.session();
                    for _ in 0..40 {
                        e.execute("INSERT INTO t (v) VALUES (1)", Privilege::Admin, &s)
                            .await
                            .unwrap();
                    }
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        let after = crate::vindex::read_wcount(&s, "t").await.unwrap();
        assert_eq!(
            after - before,
            320,
            "320 writes moved the counter on {}",
            after - before
        );
    }
}

#[cfg(test)]
mod recursive_cte_local_tests {
    use super::{Engine, Privilege, QueryResult};

    /// A recursive CTE's working table lives on this node only: nothing of it
    /// reaches the replication stream (and so neither a replica nor the
    /// binlog), and the result is the same.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_recursive_cte_writes_nothing_replicated() {
        let db = elyra_storage::Db::in_memory().unwrap();
        let e = Engine::new(db.clone());
        let s = e.session();
        e.execute("CREATE TABLE t (id INT PRIMARY KEY)", Privilege::Admin, &s)
            .await
            .unwrap();
        let mut stream = db.repl_subscribe();
        let mut r = e
            .execute(
                "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 200) \
                 SELECT COUNT(*), SUM(n) FROM seq",
                Privilege::Admin,
                &s,
            )
            .await
            .unwrap();
        let QueryResult::Rows(mut rows) = r.remove(0) else {
            panic!("expected rows")
        };
        let row = rows.next_batch(1).await.unwrap().remove(0);
        assert_eq!(row[0].to_wire_string().as_deref(), Some("200"));
        assert_eq!(row[1].to_wire_string().as_deref(), Some("20100"));
        assert!(
            stream.try_recv().is_err(),
            "the working table went to the replication stream"
        );
    }

    /// Its working table no longer touches the catalog: running one used to
    /// move the schema generation and the catalog epoch on twice, emptying
    /// every session's cached schema.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_recursive_cte_leaves_the_cached_schema_alone() {
        let db = elyra_storage::Db::in_memory().unwrap();
        let e = Engine::new(db.clone());
        let s = e.session();
        e.execute("CREATE TABLE t (id INT PRIMARY KEY)", Privilege::Admin, &s)
            .await
            .unwrap();
        let mut stream = db.repl_subscribe();
        let epoch = crate::catalog::cache_tag().0;
        let writes = db.write_epoch().unwrap();
        e.execute(
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 20) \
             SELECT COUNT(*) FROM seq",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
        // Process-wide, so other tests may move them; this database's write
        // sequence and replication stream are its own.
        let _ = epoch;
        assert_eq!(
            db.write_epoch().unwrap(),
            writes,
            "the CTE wrote to storage"
        );
        assert!(stream.try_recv().is_err());
    }
}

#[cfg(test)]
mod schema_cache_race_tests {
    use super::{Engine, Privilege};

    /// A transaction that checked it may use the schema cache, then read a
    /// schema key while another session committed a schema change, cached
    /// its own older read under the new generation: every session then saw
    /// the old schema until the next change.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_transaction_never_caches_a_read_under_a_later_generation() {
        // The schema generation is the process's: a schema change by a test
        // running alongside can make the transaction skip the cache, and the
        // hook (which runs only on the cached path) with it. Try again then.
        for _ in 0..50 {
            if let Some(served) = transaction_read_beside_a_schema_change().await {
                assert!(served, "the cache served the transaction's old read");
                return;
            }
        }
        panic!("the transaction never took the cached path");
    }

    /// `None` if the transaction did not take the cached path; otherwise
    /// whether a session after it is served the schema change.
    async fn transaction_read_beside_a_schema_change() -> Option<bool> {
        let db = elyra_storage::Db::in_memory().unwrap();
        let e = Engine::new(db.clone());
        let a = e.session();
        e.execute("START TRANSACTION", Privilege::Admin, &a)
            .await
            .unwrap();
        // Begin the snapshot before the view exists.
        e.execute("SELECT 1", Privilege::Admin, &a).await.unwrap();
        let key = crate::catalog::view_key("v");
        let other = e.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        *crate::schemacache::AFTER_CHECK.lock().unwrap() = Some((
            db.id(),
            Box::new(move || {
                Box::pin(async move {
                    let b = other.session();
                    other
                        .execute("CREATE VIEW v AS SELECT 1 AS x", Privilege::Admin, &b)
                        .await
                        .unwrap();
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                })
            }),
        ));
        // The transaction's own read: no view in its snapshot.
        let seen = crate::schemacache::get(&a, key.clone()).await.unwrap();
        assert!(seen.is_none());
        e.execute("COMMIT", Privilege::Admin, &a).await.unwrap();
        if !ran.load(std::sync::atomic::Ordering::SeqCst) {
            let mut slot = crate::schemacache::AFTER_CHECK.lock().unwrap();
            if slot.as_ref().is_some_and(|(id, _)| *id == db.id()) {
                *slot = None;
            }
            return None;
        }
        // Any session now: the view exists.
        let c = e.session();
        let served = crate::schemacache::get(&c, key).await.unwrap().is_some();
        if served {
            let mut r = e
                .execute("SELECT x FROM v", Privilege::Admin, &c)
                .await
                .unwrap();
            let super::QueryResult::Rows(mut rows) = r.remove(0) else {
                panic!("expected rows")
            };
            assert_eq!(rows.next_batch(1).await.unwrap().len(), 1);
        }
        Some(served)
    }
}

#[cfg(test)]
mod prepared_plan_tests;

#[cfg(test)]
mod accent_collation_tests;
#[cfg(test)]
mod conversion_warnings_tests;
#[cfg(test)]
mod expression_collation_tests;
#[cfg(test)]
mod group_by_subquery_tests;
#[cfg(test)]
mod insert_column_count_tests;
#[cfg(test)]
mod join_comparison_tests;
#[cfg(test)]
mod key_collation_tests;
#[cfg(test)]
mod name_alias_tests;
#[cfg(test)]
mod number_type_tests;
#[cfg(test)]
mod quantified_tests;
#[cfg(test)]
mod row_comparison_tests;
#[cfg(test)]
mod text_limit_tests;
#[cfg(test)]
mod truncation_tests;
#[cfg(test)]
mod unicode_collation_tests;
#[cfg(test)]
mod updatable_view_tests;
#[cfg(test)]
mod warnings_tests;

#[cfg(test)]
mod upsert_tests {
    //! `INSERT ... ON DUPLICATE KEY UPDATE` updates the row it collides with
    //! as an UPDATE would. Every expected value is one MySQL 8.4 returned for
    //! the same statements.
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Error;

    async fn engine() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        (engine, session)
    }

    async fn run(e: &Engine, s: &crate::Session, sql: &str) -> QueryResult {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
            .remove(0)
    }

    /// The rows of `sql`, each as its values joined by spaces.
    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let QueryResult::Rows(mut stream) = run(e, s, sql).await else {
            panic!("expected rows: {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(256).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(" ")
            }));
        }
    }

    async fn err(e: &Engine, s: &crate::Session, sql: &str) -> Error {
        e.execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"))
    }

    /// The insert id an INSERT's OK reports.
    async fn insert_id(e: &Engine, s: &crate::Session, sql: &str) -> u64 {
        match run(e, s, sql).await {
            QueryResult::Insert { last_insert_id, .. } => last_insert_id,
            _ => panic!("expected an insert: {sql}"),
        }
    }

    /// A new primary key moves the row, and its new keys must be free. The row
    /// used to stay under its old key: `WHERE id = 3` found nothing, and the
    /// unique key it took from another row was not checked.
    #[tokio::test]
    async fn an_update_that_changes_a_key_moves_the_row_and_checks_its_keys() {
        let (e, s) = engine().await;
        run(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY, u INT UNIQUE)").await;
        run(&e, &s, "INSERT INTO t VALUES (1, 10), (2, 20)").await;
        let dup = "INSERT INTO t VALUES (1, 99) ON DUPLICATE KEY UPDATE id = 3, u = 20";
        assert_eq!(err(&e, &s, dup).await.mysql_code(), 1062);
        assert_eq!(
            rows(&e, &s, "SELECT * FROM t ORDER BY id").await,
            ["1 10", "2 20"]
        );

        run(
            &e,
            &s,
            "INSERT INTO t VALUES (1, 99) ON DUPLICATE KEY UPDATE id = 3",
        )
        .await;
        assert_eq!(rows(&e, &s, "SELECT * FROM t WHERE id = 3").await, ["3 10"]);
        assert!(rows(&e, &s, "SELECT * FROM t WHERE id = 1")
            .await
            .is_empty());
        assert_eq!(rows(&e, &s, "SELECT id FROM t WHERE u = 10").await, ["3"]);
        let dup = "INSERT INTO t VALUES (3, 0) ON DUPLICATE KEY UPDATE id = 2";
        assert_eq!(err(&e, &s, dup).await.mysql_code(), 1062);
        assert_eq!(
            rows(&e, &s, "SELECT * FROM t ORDER BY id").await,
            ["2 20", "3 10"]
        );
    }

    /// The updated row has its generated columns recomputed and must satisfy
    /// NOT NULL and its CHECK constraints; a generated column is not assigned.
    #[tokio::test]
    async fn an_updated_row_is_validated_as_an_update_is() {
        let (e, s) = engine().await;
        run(
            &e,
            &s,
            "CREATE TABLE g (id INT PRIMARY KEY, a INT NOT NULL, \
             x INT AS (a * 2) STORED, CHECK (a < 100))",
        )
        .await;
        run(&e, &s, "INSERT INTO g (id, a) VALUES (1, 1)").await;
        run(
            &e,
            &s,
            "INSERT INTO g (id, a) VALUES (1, 5) ON DUPLICATE KEY UPDATE a = VALUES(a) + 1",
        )
        .await;
        assert_eq!(rows(&e, &s, "SELECT * FROM g").await, ["1 6 12"]);
        for (update, code) in [("x = 7", 3105), ("a = NULL", 1048), ("a = 500", 3819)] {
            let sql =
                format!("INSERT INTO g (id, a) VALUES (1, 5) ON DUPLICATE KEY UPDATE {update}");
            assert_eq!(err(&e, &s, &sql).await.mysql_code(), code, "{update}");
        }
        assert_eq!(
            err(
                &e,
                &s,
                "INSERT INTO g (id, a) VALUES (1, 5) ON DUPLICATE KEY UPDATE x = 7"
            )
            .await
            .to_string(),
            "The value specified for generated column 'x' in table 'g' is not allowed."
        );
        assert_eq!(rows(&e, &s, "SELECT * FROM g").await, ["1 6 12"]);
    }

    /// A new row fires AFTER INSERT; a row that collided fires the UPDATE
    /// triggers, also when it is left as it was. It used to fire AFTER INSERT.
    #[tokio::test]
    async fn an_updated_row_fires_the_update_triggers() {
        let (e, s) = engine().await;
        for sql in [
            "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
            "CREATE TABLE log (n INT AUTO_INCREMENT PRIMARY KEY, ev VARCHAR(40))",
            "CREATE TRIGGER ai AFTER INSERT ON t FOR EACH ROW \
             INSERT INTO log (ev) VALUES (CONCAT('AI ', NEW.id, ' ', NEW.v))",
            "CREATE TRIGGER bu BEFORE UPDATE ON t FOR EACH ROW \
             SET NEW.v = NEW.v + 1000 * (NEW.v <> OLD.v)",
            "CREATE TRIGGER au AFTER UPDATE ON t FOR EACH ROW \
             INSERT INTO log (ev) VALUES (CONCAT('AU ', OLD.id, ' ', OLD.v, '->', NEW.id, ' ', NEW.v))",
            "INSERT INTO t VALUES (1, 1)",
            "INSERT INTO t VALUES (1, 2) ON DUPLICATE KEY UPDATE v = VALUES(v)",
            "INSERT INTO t VALUES (1, 2) ON DUPLICATE KEY UPDATE v = v",
            "INSERT INTO t VALUES (5, 1), (5, 2), (6, 1) ON DUPLICATE KEY UPDATE v = VALUES(v)",
        ] {
            run(&e, &s, sql).await;
        }
        assert_eq!(
            rows(&e, &s, "SELECT * FROM t ORDER BY id").await,
            ["1 1002", "5 1002", "6 1"]
        );
        assert_eq!(
            rows(&e, &s, "SELECT ev FROM log ORDER BY n").await,
            [
                "AI 1 1",
                "AU 1 1->1 1002",
                "AU 1 1002->1 1002",
                "AI 5 1",
                "AU 5 1->5 1002",
                "AI 6 1",
            ]
        );
    }

    /// Each row sees the rows before it as the statement left them: a key one
    /// row gave up is free for the next, and a unique value one row took is
    /// where the next collides.
    #[tokio::test]
    async fn each_row_sees_the_rows_before_it() {
        let (e, s) = engine().await;
        run(&e, &s, "CREATE TABLE m (id INT PRIMARY KEY, v INT)").await;
        run(&e, &s, "INSERT INTO m VALUES (1, 1)").await;
        run(
            &e,
            &s,
            "INSERT INTO m VALUES (1, 0), (1, 7) ON DUPLICATE KEY UPDATE id = id + 2, v = VALUES(v)",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT * FROM m ORDER BY id").await,
            ["1 7", "3 0"]
        );

        run(
            &e,
            &s,
            "CREATE TABLE u (id INT PRIMARY KEY, k INT UNIQUE, v INT)",
        )
        .await;
        run(&e, &s, "INSERT INTO u VALUES (1, 10, 0), (2, 20, 0)").await;
        run(
            &e,
            &s,
            "INSERT INTO u VALUES (1, 0, 0) ON DUPLICATE KEY UPDATE k = 30",
        )
        .await;
        run(
            &e,
            &s,
            "INSERT INTO u VALUES (3, 30, 0) ON DUPLICATE KEY UPDATE v = v + 1",
        )
        .await;
        run(
            &e,
            &s,
            "INSERT INTO u VALUES (9, 10, 0) ON DUPLICATE KEY UPDATE k = k + 1",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT * FROM u ORDER BY id").await,
            ["1 30 1", "2 20 0", "9 10 0"]
        );

        // Colliding with two rows, the primary key's is updated, else the
        // first unique key's.
        run(
            &e,
            &s,
            "CREATE TABLE two (id INT PRIMARY KEY, a INT UNIQUE, b INT UNIQUE, c INT)",
        )
        .await;
        run(&e, &s, "INSERT INTO two VALUES (1, 1, 1, 0), (2, 2, 2, 0)").await;
        run(
            &e,
            &s,
            "INSERT INTO two VALUES (3, 1, 2, 0) ON DUPLICATE KEY UPDATE c = c + 1",
        )
        .await;
        run(
            &e,
            &s,
            "INSERT INTO two VALUES (2, 1, 9, 0) ON DUPLICATE KEY UPDATE c = c + 10",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT * FROM two ORDER BY id").await,
            ["1 1 1 1", "2 2 2 10"]
        );
    }

    /// A changed key applies the ON UPDATE actions of the foreign keys that
    /// reference it.
    #[tokio::test]
    async fn a_changed_key_applies_on_update_actions() {
        let (e, s) = engine().await;
        for sql in [
            "CREATE TABLE p (id INT PRIMARY KEY, v INT)",
            "CREATE TABLE c (id INT PRIMARY KEY, pid INT, \
             FOREIGN KEY (pid) REFERENCES p (id) ON UPDATE CASCADE)",
            "CREATE TABLE c2 (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES p (id))",
            "INSERT INTO p VALUES (1, 0), (2, 0)",
            "INSERT INTO c VALUES (1, 1)",
            "INSERT INTO c2 VALUES (1, 2)",
            "INSERT INTO p VALUES (1, 0) ON DUPLICATE KEY UPDATE id = 5",
        ] {
            run(&e, &s, sql).await;
        }
        assert_eq!(rows(&e, &s, "SELECT * FROM c").await, ["1 5"]);
        let restricted = "INSERT INTO p VALUES (2, 0) ON DUPLICATE KEY UPDATE id = 6";
        assert_eq!(err(&e, &s, restricted).await.mysql_code(), 1451);
        assert_eq!(
            rows(&e, &s, "SELECT * FROM p ORDER BY id").await,
            ["2 0", "5 0"]
        );
    }

    /// LAST_INSERT_ID() is the first id given to a row that was inserted; a row
    /// that updated another leaves it, and `LAST_INSERT_ID(expr)` sets it.
    /// The OK reports the updated row's id. `id = LAST_INSERT_ID(id)` used to
    /// set the id to 0.
    #[tokio::test]
    async fn last_insert_id_follows_mysql() {
        let (e, s) = engine().await;
        let (e, s) = (&e, &s);
        run(
            e,
            s,
            "CREATE TABLE a (id INT AUTO_INCREMENT PRIMARY KEY, k INT UNIQUE, n INT)",
        )
        .await;
        assert_eq!(
            insert_id(e, s, "INSERT INTO a (k, n) VALUES (1, 1), (2, 1)").await,
            1
        );
        let upd = "INSERT INTO a (k, n) VALUES (2, 0) ON DUPLICATE KEY UPDATE n = n + 1";
        assert_eq!(insert_id(e, s, upd).await, 2);
        assert_eq!(rows(e, s, "SELECT LAST_INSERT_ID()").await[0], "1");
        let upd = "INSERT INTO a (k, n) VALUES (2, 0) \
                   ON DUPLICATE KEY UPDATE id = LAST_INSERT_ID(id), n = n + 1";
        assert_eq!(insert_id(e, s, upd).await, 2);
        assert_eq!(rows(e, s, "SELECT LAST_INSERT_ID()").await[0], "2");
        let both = "INSERT INTO a (k, n) VALUES (9, 0), (1, 0) ON DUPLICATE KEY UPDATE n = n + 1";
        assert_eq!(insert_id(e, s, both).await, 5);
        assert_eq!(rows(e, s, "SELECT LAST_INSERT_ID()").await[0], "5");
        let set =
            "INSERT INTO a (k, n) VALUES (1, 0) ON DUPLICATE KEY UPDATE n = LAST_INSERT_ID(n + 40)";
        assert_eq!(insert_id(e, s, set).await, 42);
        assert_eq!(rows(e, s, "SELECT LAST_INSERT_ID()").await[0], "42");
        assert_eq!(
            rows(e, s, "SELECT * FROM a ORDER BY id").await,
            ["1 1 42", "2 2 3", "5 9 0"]
        );
        assert_eq!(rows(e, s, "SELECT LAST_INSERT_ID(77)").await, ["77"]);
    }
}

#[cfg(test)]
mod json_key_tests {
    //! A SQL value against JSON compares as JSON, in every join path, and a
    //! key on a JSON column is refused (3152). Every expected value is one
    //! MySQL 8.4 returned for the same statements.
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Error;

    async fn engine() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        (engine, session)
    }

    async fn run(e: &Engine, s: &crate::Session, sql: &str) -> QueryResult {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
            .remove(0)
    }

    /// The rows of `sql`, each as its values joined by spaces.
    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let QueryResult::Rows(mut stream) = run(e, s, sql).await else {
            panic!("expected rows: {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(256).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(" ")
            }));
        }
    }

    async fn err(e: &Engine, s: &crate::Session, sql: &str) -> Error {
        e.execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"))
    }

    async fn tables(e: &Engine, s: &crate::Session) {
        for sql in [
            "CREATE TABLE m1 (id INT PRIMARY KEY, s VARCHAR(10), d DECIMAL(6,2), dt DATE, j JSON)",
            "CREATE TABLE m2 (id INT PRIMARY KEY, n INT, s VARCHAR(10), dtt DATETIME, f DOUBLE, j JSON)",
            "INSERT INTO m1 VALUES (1,'1',1.00,'2020-01-01','\"x\"'),(2,'2x',2.50,'2020-01-02','1'),\
             (3,' 3',3.00,'2020-01-03','\"X\"')",
            "INSERT INTO m2 VALUES (1,1,'X','2020-01-01 00:00:00',1.0,'\"1\"'),\
             (2,2,'1','2020-01-02 10:00:00',2.5,'1.0'),(3,3,'x','2020-01-03 00:00:00',3,'\"x\"')",
        ] {
            run(e, s, sql).await;
        }
    }

    /// TEXT against JSON: the string is a JSON string, compared exactly, so
    /// `'x'` meets `"x"` but not `"X"`, and `'1'` is not the number `1`. The
    /// hash join keyed the two apart and returned no rows; the per-pair and
    /// correlated paths compared the document's text instead.
    #[tokio::test]
    async fn text_against_json_joins_as_json_in_every_path() {
        let (e, s) = engine().await;
        tables(&e, &s).await;
        let pairs = ["1 3", "3 1"];
        for sql in [
            "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.j = m2.s ORDER BY 1, 2",
            "SELECT m1.id, m2.id FROM m2 JOIN m1 ON m2.s = m1.j ORDER BY 1, 2",
            "SELECT a.id, b.id FROM m1 a, m2 b WHERE a.j = b.s ORDER BY 1, 2",
            "SELECT a.id, b.id FROM (SELECT id, j FROM m1) a \
             JOIN (SELECT id, s FROM m2) b ON a.j = b.s ORDER BY 1, 2",
        ] {
            assert_eq!(rows(&e, &s, sql).await, pairs, "{sql}");
        }
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT m1.id, m2.id FROM m1 LEFT JOIN m2 ON m1.j = m2.s ORDER BY 1, 2"
            )
            .await,
            ["1 3", "2 NULL", "3 1"]
        );
        assert_eq!(
            rows(&e, &s, "SELECT COUNT(*) FROM m1 JOIN m2 ON m1.j = m2.s").await,
            ["2"]
        );
        for sql in [
            "SELECT id FROM m1 WHERE EXISTS (SELECT 1 FROM m2 WHERE m2.s = m1.j) ORDER BY 1",
            "SELECT id FROM m1 WHERE j IN (SELECT s FROM m2) ORDER BY 1",
        ] {
            assert_eq!(rows(&e, &s, sql).await, ["1", "3"], "{sql}");
        }
        // A residual comparison after another key, and the reverse direction.
        assert!(rows(
            &e,
            &s,
            "SELECT a.id FROM m1 a JOIN m2 b ON a.id = b.id WHERE a.j = b.s"
        )
        .await
        .is_empty());
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.s = m2.j ORDER BY 1, 2"
            )
            .await,
            ["1 1"]
        );
        // JSON against JSON and against numbers compares values: 1 = 1.0.
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.j = m2.j ORDER BY 1, 2"
            )
            .await,
            ["1 3", "2 2"]
        );
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.j = m2.n ORDER BY 1, 2"
            )
            .await,
            ["2 1"]
        );
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.j = m2.f ORDER BY 1, 2"
            )
            .await,
            ["2 1"]
        );
    }

    /// Columns of different types join with SQL's coercions. The streamed
    /// join hashed them on keys that never meet, and returned no rows.
    #[tokio::test]
    async fn columns_of_different_types_join_with_sql_coercions() {
        let (e, s) = engine().await;
        tables(&e, &s).await;
        for (sql, want) in [
            // '2x' and ' 3' read as 2 and 3, as in MySQL.
            (
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.s = m2.n ORDER BY 1, 2",
                &["1 1", "2 2", "3 3"][..],
            ),
            (
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.d = m2.f ORDER BY 1, 2",
                &["1 1", "2 2", "3 3"],
            ),
            (
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.d = m2.n ORDER BY 1, 2",
                &["1 1", "3 3"],
            ),
            // A date is midnight: 2020-01-02 is not 2020-01-02 10:00:00.
            (
                "SELECT m1.id, m2.id FROM m1 JOIN m2 ON m1.dt = m2.dtt ORDER BY 1, 2",
                &["1 1", "3 3"],
            ),
            (
                "SELECT a.id, b.id FROM m1 a, m2 b WHERE a.s = b.n ORDER BY 1, 2",
                &["1 1", "2 2", "3 3"],
            ),
        ] {
            assert_eq!(rows(&e, &s, sql).await, want, "{sql}");
        }
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT DATE'2020-01-02' = TIMESTAMP'2020-01-02 10:00:00', \
                 DATE'2020-01-02' = TIMESTAMP'2020-01-02 00:00:00', \
                 DATE'2020-01-02' < TIMESTAMP'2020-01-02 10:00:00'"
            )
            .await,
            ["0 1 1"]
        );
    }

    /// A key on a JSON column is refused with 3152, however it is declared.
    #[tokio::test]
    async fn a_key_on_a_json_column_is_refused() {
        let (e, s) = engine().await;
        run(
            &e,
            &s,
            "CREATE TABLE base (id INT PRIMARY KEY, j JSON, v VARCHAR(10), INDEX (v))",
        )
        .await;
        for (sql, column) in [
            ("CREATE TABLE t1 (j JSON, INDEX (j))", "j"),
            ("CREATE TABLE t2 (j JSON, UNIQUE (j))", "j"),
            ("CREATE TABLE t3 (j JSON, PRIMARY KEY (j))", "j"),
            ("CREATE TABLE t4 (j JSON PRIMARY KEY)", "j"),
            ("CREATE TABLE t5 (id INT, j JSON UNIQUE)", "j"),
            (
                "CREATE TABLE t6 (id INT PRIMARY KEY, s VARCHAR(5), j JSON, KEY (s, j))",
                "j",
            ),
            ("CREATE INDEX ix ON base (j)", "j"),
            ("CREATE UNIQUE INDEX ix ON base (v, j)", "j"),
            ("ALTER TABLE base ADD INDEX (j)", "j"),
            ("ALTER TABLE base ADD UNIQUE (j)", "j"),
            ("ALTER TABLE base ADD COLUMN k JSON UNIQUE", "k"),
            ("ALTER TABLE base ADD COLUMN k JSON, ADD INDEX (k)", "k"),
            ("ALTER TABLE base MODIFY v JSON", "v"),
            ("ALTER TABLE base CHANGE v w JSON", "w"),
        ] {
            match err(&e, &s, sql).await {
                Error::JsonKey(c) => assert_eq!(c, column, "{sql}"),
                other => panic!("{sql}\n  -> {other}"),
            }
        }
        for table in ["t1", "t2", "t3", "t4", "t5", "t6"] {
            assert!(
                e.execute(&format!("SELECT * FROM {table}"), Privilege::Admin, &s)
                    .await
                    .is_err(),
                "{table} was created"
            );
        }
        // Nothing of the refused ALTERs stayed behind.
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT COLUMN_NAME, DATA_TYPE FROM information_schema.columns \
                          WHERE table_name = 'base' ORDER BY ORDINAL_POSITION"
            )
            .await,
            ["id int", "j json", "v varchar"]
        );
        assert_eq!(
            Error::JsonKey("j".into()).to_string(),
            "JSON column 'j' supports indexing only via generated columns on a specified JSON path."
        );
        assert_eq!(Error::JsonKey("j".into()).mysql_code(), 3152);
        assert_eq!(Error::JsonKey("j".into()).sqlstate(), b"42000");
    }

    /// An index on JSON that an older ElyraSQL built is not read: its keys
    /// are the document's text, so `1.0` missed `1`. The table still answers,
    /// takes writes and ALTERs, and the index can be dropped.
    #[tokio::test]
    async fn an_older_index_on_json_is_not_read() {
        let (e, s) = engine().await;
        run(
            &e,
            &s,
            "CREATE TABLE lj (id INT PRIMARY KEY, j JSON, s VARCHAR(10))",
        )
        .await;
        run(
            &e,
            &s,
            "INSERT INTO lj VALUES (1,'1','a'),(2,'1.0','b'),(3,'\"x\"','c'),(4,'\"X\"','d'),(5,'2','e')",
        )
        .await;
        // The index as an older release stored it, with no entries at all:
        // any answer read from it would be missing rows.
        let mut def = crate::catalog::load(&s, "lj").await.unwrap();
        for (name, cols, unique) in [("ij", vec![1], false), ("uj", vec![2, 1], true)] {
            def.indexes.push(crate::catalog::IndexDef {
                name: name.into(),
                col_collations: vec![elyra_core::Collation::Ci; cols.len()],
                indexes_nulls: cols.len() == 1,
                cols,
                unique,
                vector: false,
                fulltext: false,
            });
        }
        s.raw_db()
            .commit(
                vec![(crate::catalog::catalog_key("lj"), def.encode().unwrap())],
                vec![],
            )
            .await
            .unwrap();

        for (sql, want) in [
            (
                "SELECT id FROM lj WHERE j = CAST('1.0' AS JSON) ORDER BY id",
                &["1", "2"][..],
            ),
            ("SELECT id FROM lj WHERE j = 1 ORDER BY id", &["1", "2"]),
            ("SELECT COUNT(*) FROM lj WHERE j = 1", &["2"]),
            (
                "SELECT id FROM lj WHERE j > 1 ORDER BY id",
                &["3", "4", "5"],
            ),
            (
                "SELECT id FROM lj WHERE j IN (1, 2) ORDER BY id",
                &["1", "2", "5"],
            ),
            ("SELECT id FROM lj WHERE s = 'b' AND j = 1", &["2"]),
            ("SELECT id FROM lj WHERE s = 'b' AND j > 0", &["2"]),
            (
                "SELECT id FROM lj ORDER BY j DESC, id LIMIT 3",
                &["3", "4", "5"],
            ),
            ("SELECT id FROM lj ORDER BY j, id LIMIT 3", &["1", "2", "5"]),
        ] {
            assert_eq!(rows(&e, &s, sql).await, want, "{sql}");
        }
        run(&e, &s, "UPDATE lj SET j = '3' WHERE id = 5").await;
        run(&e, &s, "ALTER TABLE lj ADD COLUMN extra INT").await;
        assert_eq!(rows(&e, &s, "SELECT id FROM lj WHERE j = 3").await, ["5"]);
        assert!(matches!(
            err(&e, &s, "CREATE INDEX ij2 ON lj (j)").await,
            Error::JsonKey(_)
        ));
        run(&e, &s, "DROP INDEX ij ON lj").await;
        run(&e, &s, "ALTER TABLE lj DROP INDEX uj").await;
        assert!(crate::catalog::load(&s, "lj")
            .await
            .unwrap()
            .indexes
            .is_empty());
    }
}

#[cfg(test)]
mod inline_key_tests {
    //! `UNIQUE` on a column in `ALTER TABLE`, the names of keys declared
    //! without one, and a second primary key. Every expected value is one
    //! MySQL 8.4 returned for the same statements.
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Error;

    async fn engine() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        (engine, session)
    }

    async fn run(e: &Engine, s: &crate::Session, sql: &str) -> QueryResult {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
            .remove(0)
    }

    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let QueryResult::Rows(mut stream) = run(e, s, sql).await else {
            panic!("expected rows: {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(256).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(" ")
            }));
        }
    }

    async fn err(e: &Engine, s: &crate::Session, sql: &str) -> Error {
        e.execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"))
    }

    /// `name columns non_unique` per key of `table`, by name.
    async fn keys(e: &Engine, s: &crate::Session, table: &str) -> Vec<String> {
        rows(
            e,
            s,
            &format!(
                "SELECT index_name, GROUP_CONCAT(column_name ORDER BY seq_in_index), non_unique \
                 FROM information_schema.statistics WHERE table_name = '{table}' \
                 GROUP BY index_name, non_unique ORDER BY index_name"
            ),
        )
        .await
    }

    fn duplicate(error: Error, key: &str) {
        let text = error.to_string();
        assert_eq!(error.mysql_code(), 1062, "{text}");
        assert!(text.contains(&format!("for key '{key}'")), "{text}");
    }

    /// `ADD COLUMN u INT UNIQUE` builds the unique index; the UNIQUE was
    /// dropped without a word and the column took duplicates.
    #[tokio::test]
    async fn unique_on_an_added_or_changed_column_builds_the_index() {
        let (e, s) = engine().await;
        run(&e, &s, "CREATE TABLE acu (id INT PRIMARY KEY, c INT)").await;
        run(&e, &s, "INSERT INTO acu VALUES (1, 1), (2, 2)").await;
        run(&e, &s, "ALTER TABLE acu ADD COLUMN u INT UNIQUE").await;
        assert_eq!(keys(&e, &s, "acu").await, ["PRIMARY id 0", "u u 0"]);
        duplicate(err(&e, &s, "UPDATE acu SET u = 5").await, "acu.u");

        // Existing rows that would repeat a value refuse the whole ALTER.
        duplicate(
            err(
                &e,
                &s,
                "ALTER TABLE acu ADD COLUMN z INT NOT NULL DEFAULT 0 UNIQUE",
            )
            .await,
            "acu.z",
        );
        run(
            &e,
            &s,
            "ALTER TABLE acu ADD COLUMN v VARCHAR(10) UNIQUE KEY, ADD COLUMN w INT UNIQUE",
        )
        .await;
        run(&e, &s, "ALTER TABLE acu ADD INDEX c (c)").await;
        run(&e, &s, "ALTER TABLE acu ADD COLUMN c2 INT UNIQUE").await;
        run(&e, &s, "ALTER TABLE acu ADD UNIQUE c3 (c)").await;
        run(&e, &s, "ALTER TABLE acu ADD COLUMN c3 INT UNIQUE").await;
        run(&e, &s, "ALTER TABLE acu MODIFY c INT UNIQUE").await;
        assert_eq!(
            keys(&e, &s, "acu").await,
            [
                "c c 1",
                "c2 c2 0",
                "c3 c 0",
                "c3_2 c3 0",
                "c_2 c 0",
                "PRIMARY id 0",
                "u u 0",
                "v v 0",
                "w w 0",
            ]
        );
        assert!(rows(&e, &s, "SHOW COLUMNS FROM acu")
            .await
            .iter()
            .all(|column| !column.starts_with("z ")));
        run(
            &e,
            &s,
            "INSERT INTO acu (id, c, u, v, w) VALUES (3, 3, 7, 'a', 1)",
        )
        .await;
        duplicate(
            err(
                &e,
                &s,
                "INSERT INTO acu (id, c, u, v, w) VALUES (4, 4, 7, 'b', 2)",
            )
            .await,
            "acu.u",
        );
        // The default collation is case-insensitive, as in MySQL.
        duplicate(
            err(
                &e,
                &s,
                "INSERT INTO acu (id, c, u, v, w) VALUES (5, 5, 8, 'A', 3)",
            )
            .await,
            "acu.v",
        );

        run(&e, &s, "CREATE TABLE ct4 (id INT PRIMARY KEY, v INT)").await;
        run(&e, &s, "INSERT INTO ct4 VALUES (1, 5), (2, 5)").await;
        duplicate(
            err(&e, &s, "ALTER TABLE ct4 MODIFY v INT UNIQUE").await,
            "ct4.v",
        );
        duplicate(
            err(&e, &s, "ALTER TABLE ct4 CHANGE v w BIGINT UNIQUE KEY").await,
            "ct4.w",
        );
        // Nothing of either refused ALTER stayed.
        assert_eq!(keys(&e, &s, "ct4").await, ["PRIMARY id 0"]);
        assert_eq!(
            rows(&e, &s, "SELECT id, v FROM ct4 ORDER BY id").await,
            ["1 5", "2 5"]
        );
        run(&e, &s, "UPDATE ct4 SET v = id").await;
        run(&e, &s, "ALTER TABLE ct4 CHANGE v w BIGINT UNIQUE KEY").await;
        assert_eq!(keys(&e, &s, "ct4").await, ["PRIMARY id 0", "w w 0"]);
        duplicate(err(&e, &s, "INSERT INTO ct4 VALUES (3, 1)").await, "ct4.w");
    }

    /// Keys declared without a name are named as MySQL names them. Two used
    /// to share a generated name (`a INT UNIQUE, UNIQUE (a)`).
    #[tokio::test]
    async fn keys_without_a_name_are_named_as_mysql_names_them() {
        let (e, s) = engine().await;
        run(
            &e,
            &s,
            "CREATE TABLE nm (id INT PRIMARY KEY, a INT UNIQUE, b INT, c INT, d INT, \
             UNIQUE (a), UNIQUE (b, c), KEY (c), KEY (c, d), INDEX (a))",
        )
        .await;
        assert_eq!(
            keys(&e, &s, "nm").await,
            [
                "a a 0",
                "a_2 a 0",
                "a_3 a 1",
                "b b,c 0",
                "c c 1",
                "c_2 c,d 1",
                "PRIMARY id 0",
            ]
        );
        run(&e, &s, "INSERT INTO nm VALUES (1, 1, 1, 1, 1)").await;
        duplicate(
            err(&e, &s, "INSERT INTO nm VALUES (2, 1, 2, 2, 2)").await,
            "nm.a",
        );
        duplicate(
            err(&e, &s, "INSERT INTO nm VALUES (3, 3, 1, 1, 3)").await,
            "nm.b",
        );
        assert_eq!(rows(&e, &s, "SELECT id FROM nm WHERE a = 1").await, ["1"]);

        for sql in [
            "CREATE TABLE nm2 (a INT UNIQUE, c INT, UNIQUE KEY a (c))",
            "CREATE TABLE nm2 (a INT, KEY k (a), UNIQUE k (a))",
        ] {
            assert_eq!(err(&e, &s, sql).await.mysql_code(), 1061, "{sql}");
        }

        run(
            &e,
            &s,
            "CREATE TABLE nm3 (id INT PRIMARY KEY, a INT, b INT)",
        )
        .await;
        run(&e, &s, "ALTER TABLE nm3 ADD UNIQUE (a)").await;
        run(&e, &s, "ALTER TABLE nm3 ADD INDEX (a, b)").await;
        run(&e, &s, "ALTER TABLE nm3 ADD KEY (b)").await;
        run(&e, &s, "ALTER TABLE nm3 ADD COLUMN a_2 INT UNIQUE").await;
        assert_eq!(
            keys(&e, &s, "nm3").await,
            ["a a 0", "a_2 a,b 1", "a_2_2 a_2 0", "b b 1", "PRIMARY id 0"]
        );
        run(&e, &s, "ALTER TABLE nm3 DROP INDEX a").await;
        assert_eq!(
            keys(&e, &s, "nm3").await,
            ["a_2 a,b 1", "a_2_2 a_2 0", "b b 1", "PRIMARY id 0"]
        );
    }

    /// A second primary key is 1068. In CREATE TABLE two inline ones made a
    /// composite key and a table-level one replaced an inline one.
    #[tokio::test]
    async fn a_second_primary_key_is_refused() {
        let (e, s) = engine().await;
        for sql in [
            "CREATE TABLE mp (a INT PRIMARY KEY, b INT, PRIMARY KEY (b))",
            "CREATE TABLE mp (a INT PRIMARY KEY, b INT PRIMARY KEY)",
            "CREATE TABLE mp (a INT, PRIMARY KEY (a), PRIMARY KEY (a))",
        ] {
            assert!(
                matches!(err(&e, &s, sql).await, Error::MultiplePrimaryKey),
                "{sql}"
            );
        }
        run(&e, &s, "CREATE TABLE mp (id INT PRIMARY KEY, k INT)").await;
        for sql in [
            "ALTER TABLE mp ADD COLUMN j INT PRIMARY KEY",
            "ALTER TABLE mp ADD PRIMARY KEY (k)",
        ] {
            let error = err(&e, &s, sql).await;
            assert_eq!(error.mysql_code(), 1068, "{sql}");
            assert_eq!(error.to_string(), "Multiple primary key defined");
            assert_eq!(error.sqlstate(), b"42000");
        }
    }
}

#[cfg(test)]
mod temp_table_tests {
    //! `CREATE TEMPORARY TABLE`: a table of one session, hiding a table of the
    //! same name, gone with the session. Every expected value is one MySQL
    //! 8.4 returned for the same statements, unless a test says otherwise.
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Error;

    fn engine() -> Engine {
        Engine::new(elyra_storage::Db::in_memory().unwrap())
    }

    async fn run(e: &Engine, s: &crate::Session, sql: &str) -> QueryResult {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
            .remove(0)
    }

    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let QueryResult::Rows(mut stream) = run(e, s, sql).await else {
            panic!("expected rows: {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(256).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(" ")
            }));
        }
    }

    async fn code(e: &Engine, s: &crate::Session, sql: &str) -> u16 {
        let error: Error = e
            .execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"));
        error.mysql_code()
    }

    /// The stored names of every temporary table in the database.
    async fn stored_temp_tables(s: &crate::Session) -> Vec<String> {
        let prefix = format!("catalog::{}", crate::session::TEMP_TABLE_PREFIX);
        s.scan_batch(prefix.clone().into_bytes(), None, 1024)
            .await
            .unwrap()
            .into_iter()
            .map(|(key, _)| String::from_utf8_lossy(&key).into_owned())
            .collect()
    }

    #[tokio::test]
    async fn a_temporary_table_is_its_sessions_only() {
        let e = engine();
        let (a, b) = (e.session(), e.session());
        run(&e, &a, "CREATE TEMPORARY TABLE t (id INT)").await;
        run(&e, &a, "INSERT INTO t VALUES (1), (2)").await;
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM t").await, ["2"]);
        assert_eq!(code(&e, &b, "SELECT * FROM t").await, 1146);
        // The other session has one of its own under the same name.
        run(&e, &b, "CREATE TEMPORARY TABLE t (x VARCHAR(5), y INT)").await;
        run(&e, &b, "INSERT INTO t VALUES ('b', 9)").await;
        assert_eq!(rows(&e, &b, "SELECT x, y FROM t").await, ["b 9"]);
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM t").await, ["2"]);
        // No listing shows one.
        assert!(rows(&e, &a, "SHOW TABLES").await.is_empty());
        assert_eq!(
            rows(
                &e,
                &a,
                "SELECT COUNT(*) FROM information_schema.tables WHERE table_name = 't'"
            )
            .await,
            ["0"]
        );
        assert_eq!(
            code(&e, &a, "CREATE TEMPORARY TABLE t (id INT)").await,
            1050
        );
        run(&e, &a, "CREATE TEMPORARY TABLE IF NOT EXISTS t (id INT)").await;
    }

    #[tokio::test]
    async fn a_temporary_table_hides_a_table_of_the_same_name() {
        let e = engine();
        let (a, b) = (e.session(), e.session());
        run(&e, &a, "CREATE TABLE p (id INT PRIMARY KEY, v VARCHAR(10))").await;
        run(&e, &a, "INSERT INTO p VALUES (1, 'perm')").await;
        run(&e, &a, "CREATE TEMPORARY TABLE p (id INT, v VARCHAR(10))").await;
        assert!(rows(&e, &a, "SELECT v FROM p").await.is_empty());
        run(&e, &a, "INSERT INTO p VALUES (9, 'tmp')").await;
        assert_eq!(rows(&e, &a, "SELECT v FROM p").await, ["tmp"]);
        assert_eq!(rows(&e, &b, "SELECT v FROM p").await, ["perm"]);
        let create = rows(&e, &a, "SHOW CREATE TABLE p").await;
        assert!(
            create[0].starts_with("p CREATE TEMPORARY TABLE `p` ("),
            "{create:?}"
        );
        // DROP TABLE drops the temporary one; the table is there again.
        run(&e, &a, "DROP TABLE p").await;
        assert_eq!(rows(&e, &a, "SELECT v FROM p").await, ["perm"]);
        // DROP TEMPORARY TABLE drops only temporary tables.
        assert_eq!(code(&e, &a, "DROP TEMPORARY TABLE p").await, 1051);
        assert_eq!(rows(&e, &a, "SELECT v FROM p").await, ["perm"]);
        run(&e, &a, "DROP TEMPORARY TABLE IF EXISTS p").await;
        assert_eq!(rows(&e, &a, "SELECT v FROM p").await, ["perm"]);
    }

    #[tokio::test]
    async fn a_temporary_table_goes_with_its_session() {
        let e = engine();
        let a = e.session();
        run(
            &e,
            &a,
            "CREATE TEMPORARY TABLE t (id INT PRIMARY KEY, k INT, KEY (k))",
        )
        .await;
        run(&e, &a, "INSERT INTO t VALUES (1, 1), (2, 2)").await;
        run(&e, &a, "CREATE TEMPORARY TABLE u (id INT)").await;
        let watcher = e.session();
        assert_eq!(stored_temp_tables(&watcher).await.len(), 2);
        drop(a);
        for _ in 0..200 {
            if stored_temp_tables(&watcher).await.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(stored_temp_tables(&watcher).await.is_empty());
        // Nor any of its rows or index entries.
        let left = watcher
            .scan_batch(Vec::new(), None, 4096)
            .await
            .unwrap()
            .into_iter()
            .filter(|(key, _)| {
                String::from_utf8_lossy(key).contains(crate::session::TEMP_TABLE_PREFIX)
            })
            .count();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn a_start_drops_the_temporary_tables_a_crash_left() {
        let e = engine();
        let a = e.session();
        run(&e, &a, "CREATE TABLE keep (id INT)").await;
        run(&e, &a, "CREATE TEMPORARY TABLE t (id INT)").await;
        run(&e, &a, "INSERT INTO t VALUES (1)").await;
        // A session that never ends, as one of a run that crashed.
        std::mem::forget(a);
        assert_eq!(e.drop_orphan_temp_tables().await.unwrap(), 1);
        let s = e.session();
        assert!(stored_temp_tables(&s).await.is_empty());
        assert_eq!(rows(&e, &s, "SHOW TABLES").await, ["keep"]);
        assert_eq!(e.drop_orphan_temp_tables().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_temporary_table_does_not_commit_and_a_rollback_takes_its_creation() {
        let e = engine();
        let a = e.session();
        run(&e, &a, "CREATE TABLE p (id INT)").await;
        run(&e, &a, "START TRANSACTION").await;
        run(&e, &a, "INSERT INTO p VALUES (1)").await;
        run(&e, &a, "CREATE TEMPORARY TABLE t (id INT)").await;
        run(&e, &a, "INSERT INTO t VALUES (1)").await;
        run(&e, &a, "ROLLBACK").await;
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM p").await, ["0"]);
        // MySQL keeps the (empty) table; here the rollback took it, and the
        // name is free again.
        assert_eq!(code(&e, &a, "SELECT * FROM t").await, 1146);
        run(&e, &a, "CREATE TEMPORARY TABLE t (id INT)").await;
        // Rows written to a temporary table in a transaction roll back.
        run(&e, &a, "INSERT INTO t VALUES (1)").await;
        run(&e, &a, "START TRANSACTION").await;
        run(&e, &a, "INSERT INTO t VALUES (2)").await;
        run(&e, &a, "ROLLBACK").await;
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM t").await, ["1"]);
    }

    #[tokio::test]
    async fn what_a_temporary_table_cannot_be_part_of() {
        let e = engine();
        let a = e.session();
        run(&e, &a, "CREATE TABLE p (id INT PRIMARY KEY)").await;
        run(&e, &a, "CREATE TEMPORARY TABLE t (id INT PRIMARY KEY)").await;
        assert_eq!(code(&e, &a, "CREATE VIEW v AS SELECT * FROM t").await, 1352);
        assert_eq!(
            code(
                &e,
                &a,
                "CREATE TRIGGER trg BEFORE INSERT ON t FOR EACH ROW SET NEW.id = 1"
            )
            .await,
            1361
        );
        assert_eq!(
            code(
                &e,
                &a,
                "CREATE TEMPORARY TABLE c (id INT, p INT, FOREIGN KEY (p) REFERENCES p (id))"
            )
            .await,
            1215
        );
        assert_eq!(
            code(
                &e,
                &a,
                "CREATE TABLE c (id INT, p INT, FOREIGN KEY (p) REFERENCES t (id))"
            )
            .await,
            1824
        );
        // RENAME TABLE names tables in the database only; ALTER renames.
        assert_eq!(code(&e, &a, "RENAME TABLE t TO t2").await, 1146);
        run(&e, &a, "INSERT INTO t VALUES (1)").await;
        run(&e, &a, "ALTER TABLE t RENAME TO t2").await;
        assert_eq!(rows(&e, &a, "SELECT id FROM t2").await, ["1"]);
        assert_eq!(code(&e, &a, "SELECT * FROM t").await, 1146);
        // The stored names are ElyraSQL's own (MySQL would create this one).
        assert_eq!(
            code(&e, &a, "CREATE TABLE `elyra$tmp$x` (a INT)").await,
            1103
        );
    }

    #[tokio::test]
    async fn statements_on_a_temporary_table() {
        let e = engine();
        let a = e.session();
        run(&e, &a, "CREATE TABLE p (id INT PRIMARY KEY, v VARCHAR(10))").await;
        run(
            &e,
            &a,
            "INSERT INTO p VALUES (1, 'p1'), (2, 'p2'), (3, 'p3')",
        )
        .await;
        run(
            &e,
            &a,
            "CREATE TEMPORARY TABLE t (id INT AUTO_INCREMENT PRIMARY KEY, k INT, \
             v VARCHAR(10), UNIQUE KEY uk (k)) AUTO_INCREMENT = 100",
        )
        .await;
        run(
            &e,
            &a,
            "INSERT INTO t (k, v) VALUES (1, 'a'), (2, 'b'), (3, 'c')",
        )
        .await;
        assert_eq!(rows(&e, &a, "SELECT MAX(id) FROM t").await, ["102"]);
        run(
            &e,
            &a,
            "INSERT INTO t (k, v) VALUES (1, 'dup') ON DUPLICATE KEY UPDATE v = 'upd'",
        )
        .await;
        run(&e, &a, "REPLACE INTO t (id, k, v) VALUES (101, 2, 'rep')").await;
        run(&e, &a, "UPDATE t SET v = CONCAT(v, '!') WHERE k >= 2").await;
        run(&e, &a, "DELETE FROM t WHERE k = 3").await;
        assert_eq!(
            rows(&e, &a, "SELECT id, k, v FROM t ORDER BY id").await,
            ["100 1 upd", "101 2 rep!"]
        );
        run(&e, &a, "UPDATE t JOIN p ON p.id = t.k SET t.v = p.v").await;
        run(
            &e,
            &a,
            "DELETE t FROM t JOIN p ON p.id = t.k WHERE p.v = 'p2'",
        )
        .await;
        assert_eq!(rows(&e, &a, "SELECT k, v FROM t").await, ["1 p1"]);
        run(&e, &a, "INSERT INTO p SELECT 10 + k, v FROM t").await;
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM p").await, ["4"]);
        run(&e, &a, "CREATE INDEX ix_v ON t (v)").await;
        assert_eq!(
            rows(&e, &a, "SHOW INDEX FROM t").await[0].split(' ').next(),
            Some("t")
        );
        run(&e, &a, "ALTER TABLE t ADD COLUMN w INT DEFAULT 5").await;
        assert_eq!(rows(&e, &a, "SELECT k, w FROM t").await, ["1 5"]);
        run(&e, &a, "CREATE TEMPORARY TABLE c AS SELECT k, v FROM t").await;
        run(&e, &a, "CREATE TEMPORARY TABLE l LIKE t").await;
        assert_eq!(rows(&e, &a, "SELECT k, v FROM c").await, ["1 p1"]);
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM l").await, ["0"]);
        run(&e, &a, "TRUNCATE TABLE t").await;
        assert_eq!(rows(&e, &a, "SELECT COUNT(*) FROM t").await, ["0"]);
        assert_eq!(rows(&e, &a, "SHOW TABLES").await, ["p"]);
    }

    #[test]
    fn an_error_names_a_temporary_table_as_the_client_does() {
        let text = "Duplicate entry '1' for key 'elyra$tmp$18f2_a$t.PRIMARY'";
        assert_eq!(
            crate::session::client_table_names(text),
            "Duplicate entry '1' for key 't.PRIMARY'"
        );
        assert_eq!(
            crate::session::temp_table_client_name("elyra$tmp$18f2_a$my$table"),
            "my$table"
        );
        assert_eq!(
            crate::session::client_table_names("no such table: t"),
            "no such table: t"
        );
    }
}

#[cfg(test)]
mod recursive_cte_tests {
    //! A recursive CTE's `LIMIT` / `OFFSET`, `ORDER BY`, depth and memory.
    //! Every expected value is one MySQL 8.4 returned for the same statement,
    //! unless a test says otherwise.
    use super::{Engine, Privilege, QueryResult};

    fn engine() -> (Engine, crate::Session) {
        let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let session = engine.session();
        (engine, session)
    }

    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let result = e
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
            .remove(0);
        let QueryResult::Rows(mut stream) = result else {
            panic!("expected rows: {sql}");
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(256).await.unwrap();
            if batch.is_empty() {
                return out;
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(" ")
            }));
        }
    }

    async fn error(e: &Engine, s: &crate::Session, sql: &str) -> elyra_core::Error {
        e.execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"))
    }

    #[tokio::test]
    async fn limit_and_offset_apply_to_the_whole_cte_and_end_the_recursion() {
        let (e, s) = engine();
        let cases: &[(&str, &[&str])] = &[
            (
                "SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 5 OFFSET 1",
                &["2", "3", "4", "5", "6"],
            ),
            (
                "SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 4",
                &["1", "2", "3", "4"],
            ),
            (
                "SELECT 1 UNION SELECT n + 1 FROM c LIMIT 3",
                &["1", "2", "3"],
            ),
            (
                "SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 2, 3",
                &["3", "4", "5"],
            ),
            (
                "SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT n + 2 FROM c LIMIT 5",
                &["1", "2", "3", "4", "5"],
            ),
            (
                "SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3 LIMIT 10 OFFSET 1",
                &["2", "3"],
            ),
            ("SELECT 1 UNION ALL SELECT n + 1 FROM c LIMIT 0", &[]),
        ];
        for (body, want) in cases {
            let sql = format!("WITH RECURSIVE c(n) AS ({body}) SELECT n FROM c");
            assert_eq!(rows(&e, &s, &sql).await, *want, "{sql}");
        }
        // The outer query's own LIMIT is the outer query's.
        assert_eq!(
            rows(
                &e,
                &s,
                "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3) \
                 SELECT n FROM c ORDER BY n DESC LIMIT 2"
            )
            .await,
            ["3", "2"]
        );
        let order = error(
            &e,
            &s,
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 10 \
             ORDER BY n DESC LIMIT 3) SELECT * FROM c",
        )
        .await;
        assert_eq!(order.mysql_code(), 1235, "{order}");
    }

    #[tokio::test]
    async fn the_recursion_depth_is_cte_max_recursion_depth() {
        let (e, s) = engine();
        let deep = "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 10) \
                    SELECT COUNT(*) FROM c";
        assert_eq!(rows(&e, &s, deep).await, ["10"]);
        e.execute(
            "SET SESSION cte_max_recursion_depth = 5",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
        assert_eq!(
            rows(&e, &s, "SELECT @@cte_max_recursion_depth").await,
            ["5"]
        );
        let too_deep = error(&e, &s, deep).await;
        assert_eq!(too_deep.mysql_code(), 3636);
        assert_eq!(
            too_deep.to_string(),
            "Recursive query aborted after 6 iterations. Try increasing \
             @@cte_max_recursion_depth to a larger value."
        );
        // The default, 1000: a CTE that needs 1001 iterations is refused.
        let (e, s) = engine();
        let error = error(
            &e,
            &s,
            "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 1001) \
             SELECT COUNT(*) FROM c",
        )
        .await;
        assert_eq!(error.mysql_code(), 3636);
        assert!(
            error.to_string().contains("after 1001 iterations"),
            "{error}"
        );
    }

    /// Not MySQL's: it spills to disk. Here the rows are held in memory, and
    /// a CTE that would hold more than its budget is refused instead of
    /// taking the server's memory.
    #[tokio::test]
    async fn a_cte_that_outgrows_its_memory_is_refused() {
        let (e, s) = engine();
        crate::exec::CTE_MAX_BYTES_FOR_TEST.with(|bytes| bytes.set(Some(1 << 20)));
        let boom = "WITH RECURSIVE boom(n) AS (SELECT 1 UNION ALL SELECT b.n + 1 FROM boom b, \
                    (SELECT 1 UNION ALL SELECT 2) t WHERE b.n < 31) SELECT COUNT(*) FROM boom";
        let error = error(&e, &s, boom).await;
        crate::exec::CTE_MAX_BYTES_FOR_TEST.with(|bytes| bytes.set(None));
        assert!(
            error.to_string().contains("ELYRASQL_CTE_MAX_BYTES"),
            "{error}"
        );
        // Within the budget, the same shape runs.
        let small = boom.replace("b.n < 31", "b.n < 12");
        assert_eq!(rows(&e, &s, &small).await, ["4095"]);
    }
}

#[cfg(test)]
mod sql_semantics_tests {
    //! HAVING after `*`, `_bin` in set operations and windows, session
    //! functions everywhere in a statement, row aliases, binary values and
    //! BIGINT UNSIGNED. Every expected value is one MySQL 8.4 returned for the
    //! same statements.
    use super::{Engine, Privilege, QueryResult};

    async fn run(
        e: &Engine,
        s: &crate::Session,
        sql: &str,
    ) -> Result<Vec<String>, elyra_core::Error> {
        let mut out = Vec::new();
        let result = e.execute(sql, Privilege::Admin, s).await?.remove(0);
        let QueryResult::Rows(mut stream) = result else {
            return Ok(out);
        };
        loop {
            let batch = stream.next_batch(256).await?;
            if batch.is_empty() {
                return Ok(out);
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(" ")
            }));
        }
    }

    async fn setup(sql: &[&str]) -> (Engine, crate::Session) {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        for statement in sql {
            run(&e, &s, statement).await.unwrap();
        }
        (e, s)
    }

    #[tokio::test]
    async fn having_after_a_star_tests_its_own_expression() {
        let (e, s) = setup(&[
            "CREATE TABLE th (a INT, b INT)",
            "INSERT INTO th VALUES (1,1),(1,1),(2,5),(2,6)",
        ])
        .await;
        let rows = run(
            &e,
            &s,
            "SELECT th.*, COUNT(*) FROM th GROUP BY a, b HAVING COUNT(*) > 1",
        )
        .await
        .unwrap();
        assert_eq!(rows, ["1 1 2"]);
    }

    #[tokio::test]
    async fn a_bin_column_keeps_case_in_sets_windows_and_group_concat() {
        let (e, s) = setup(&[
            "CREATE TABLE cb (s VARCHAR(10) COLLATE utf8mb4_bin)",
            "CREATE TABLE cc (s VARCHAR(10))",
            "INSERT INTO cb VALUES ('a'), ('A'), ('b'), ('B')",
            "INSERT INTO cc VALUES ('a')",
        ])
        .await;
        let one = |sql: &'static str| {
            let (e, s) = (&e, &s);
            async move { run(e, s, sql).await.unwrap() }
        };
        assert_eq!(
            one("SELECT COUNT(*) FROM (SELECT s FROM cb UNION SELECT s FROM cb) d").await,
            ["4"]
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM (SELECT s FROM cc UNION SELECT s FROM cb) d").await,
            ["4"]
        );
        assert_eq!(
            one("SELECT COUNT(*) FROM (SELECT s FROM cb INTERSECT SELECT 'a') d").await,
            ["1"]
        );
        assert_eq!(
            one("SELECT s, COUNT(*) OVER (PARTITION BY s) FROM cb ORDER BY 1").await,
            ["A 1", "B 1", "a 1", "b 1"]
        );
        assert_eq!(
            one("SELECT GROUP_CONCAT(s ORDER BY s) FROM cb").await,
            ["A,B,a,b"]
        );
        assert_eq!(
            one("SELECT s, ROW_NUMBER() OVER (ORDER BY s) FROM cb ORDER BY 2").await,
            ["A 1", "B 2", "a 3", "b 4"]
        );
    }

    #[tokio::test]
    async fn session_functions_are_read_everywhere_in_a_statement() {
        let (e, s) = setup(&["CREATE TABLE sf (id INT AUTO_INCREMENT PRIMARY KEY, v INT)"]).await;
        run(&e, &s, "INSERT INTO sf (v) VALUES (1)").await.unwrap();
        run(&e, &s, "INSERT INTO sf (v) VALUES (2)").await.unwrap();
        run(&e, &s, "DELETE FROM sf WHERE id = LAST_INSERT_ID()")
            .await
            .unwrap();
        assert_eq!(run(&e, &s, "SELECT id FROM sf").await.unwrap(), ["1"]);
        let database = run(&e, &s, "SELECT DATABASE()").await.unwrap();
        for sql in [
            "WITH c AS (SELECT DATABASE() AS d) SELECT d FROM c",
            "SELECT d FROM (SELECT DATABASE() AS d) x",
            "SELECT 'x' UNION ALL SELECT DATABASE() LIMIT 1 OFFSET 1",
        ] {
            assert_eq!(run(&e, &s, sql).await.unwrap(), database, "{sql}");
        }
        // NOW() in a DELETE is the session's local time: two hours ahead of
        // UTC here, so a row stamped an hour ago in local time is not older
        // than ninety minutes.
        run(&e, &s, "SET time_zone = '+02:00'").await.unwrap();
        run(&e, &s, "CREATE TABLE st (at DATETIME)").await.unwrap();
        run(&e, &s, "INSERT INTO st VALUES (NOW() - INTERVAL 1 HOUR)")
            .await
            .unwrap();
        run(
            &e,
            &s,
            "DELETE FROM st WHERE at < NOW() - INTERVAL 90 MINUTE",
        )
        .await
        .unwrap();
        assert_eq!(run(&e, &s, "SELECT COUNT(*) FROM st").await.unwrap(), ["1"]);
        run(
            &e,
            &s,
            "DELETE FROM st WHERE at > NOW() - INTERVAL 61 MINUTE",
        )
        .await
        .unwrap();
        assert_eq!(run(&e, &s, "SELECT COUNT(*) FROM st").await.unwrap(), ["0"]);
    }

    #[tokio::test]
    async fn a_row_alias_is_ambiguous_only_where_mysql_says() {
        let (e, s) = setup(&[
            "CREATE TABLE ro (id INT PRIMARY KEY, a INT, b INT DEFAULT 0, v VARBINARY(4))",
            "INSERT INTO ro (id, a) VALUES (1, 5)",
        ])
        .await;
        run(
            &e,
            &s,
            "INSERT INTO ro (id, a) VALUES (1, 7) AS new ON DUPLICATE KEY UPDATE b = b + new.a",
        )
        .await
        .unwrap();
        assert_eq!(run(&e, &s, "SELECT a, b FROM ro").await.unwrap(), ["5 7"]);
        for sql in [
            "INSERT INTO ro (id, a) VALUES (1, 7) AS new ON DUPLICATE KEY UPDATE b = a",
            "INSERT INTO ro (id, a) VALUES (1, 7) AS new(x, b) ON DUPLICATE KEY UPDATE a = b",
            "INSERT INTO ro (id, a) VALUES (1, 9) AS new(id, a) ON DUPLICATE KEY UPDATE b = a",
        ] {
            let err = run(&e, &s, sql).await.unwrap_err();
            assert_eq!(err.mysql_code(), 1052, "{sql}");
        }
        run(
            &e,
            &s,
            "INSERT INTO ro (id, a) VALUES (1, 7) AS new(x, y) ON DUPLICATE KEY UPDATE b = y + b",
        )
        .await
        .unwrap();
        assert_eq!(run(&e, &s, "SELECT b FROM ro").await.unwrap(), ["14"]);
        // Binary values stay whole through the row alias and VALUES().
        run(&e, &s, "INSERT INTO ro (id, a, v) VALUES (1, 7, X'FF00FE01') AS new ON DUPLICATE KEY UPDATE v = new.v")
            .await
            .unwrap();
        assert_eq!(
            run(&e, &s, "SELECT HEX(v) FROM ro").await.unwrap(),
            ["FF00FE01"]
        );
        run(&e, &s, "INSERT INTO ro (id, a, v) VALUES (1, 7, X'C3FFC328') ON DUPLICATE KEY UPDATE v = VALUES(v)")
            .await
            .unwrap();
        assert_eq!(
            run(&e, &s, "SELECT HEX(v) FROM ro").await.unwrap(),
            ["C3FFC328"]
        );
    }

    #[tokio::test]
    async fn bigint_unsigned_keeps_all_64_bits() {
        let (e, s) = setup(&[
            "CREATE TABLE rb (u BIGINT UNSIGNED)",
            "INSERT INTO rb VALUES (18446744073709551615), (9223372036854775808)",
        ])
        .await;
        assert_eq!(
            run(&e, &s, "SELECT CAST('18446744073709551615' AS UNSIGNED), CAST('9223372036854775809' AS UNSIGNED) - 1, CAST('-1' AS UNSIGNED)")
                .await
                .unwrap(),
            ["18446744073709551615 9223372036854775808 18446744073709551615"]
        );
        assert_eq!(
            run(&e, &s, "SELECT BIT_OR(u), BIT_AND(u), BIT_XOR(u) FROM rb")
                .await
                .unwrap(),
            ["18446744073709551615 9223372036854775808 9223372036854775807"]
        );
    }
}

#[cfg(test)]
mod sql_edge_case_tests {
    //! Edge cases of an external audit (P2-3). Every expected value is one
    //! MySQL 8.4 returned for the same statement.
    use super::{Engine, Privilege, QueryResult};
    use elyra_core::Error;

    fn engine() -> Engine {
        Engine::new(elyra_storage::Db::in_memory().unwrap())
    }

    /// Every row of every result `sql` gives, a row's values joined by spaces.
    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let results = e
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
        let mut out = Vec::new();
        for result in results {
            let QueryResult::Rows(mut stream) = result else {
                continue;
            };
            loop {
                let batch = stream.next_batch(256).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" ")
                }));
            }
        }
        out
    }

    async fn code(e: &Engine, s: &crate::Session, sql: &str) -> u16 {
        let error: Error = e
            .execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("expected an error: {sql}"));
        error.mysql_code()
    }

    /// A negated literal beyond BIGINT is a DECIMAL, so the interpreter
    /// (`SELECT *`) answers as the compiled predicate (`SELECT COUNT(*)`)
    /// does; it refused with 1690.
    #[tokio::test]
    async fn a_negated_literal_beyond_bigint_is_a_decimal() {
        let e = engine();
        let s = e.session();
        rows(&e, &s, "CREATE TABLE t (a BIGINT, b INT)").await;
        rows(&e, &s, "INSERT INTO t VALUES (1, 1), (2, 2)").await;
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT -9223372036854775809, -(18446744073709551615)"
            )
            .await,
            ["-9223372036854775809 -18446744073709551615"]
        );
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT -9223372036854775808, -(-9223372036854775809)"
            )
            .await,
            ["-9223372036854775808 9223372036854775809"]
        );
        for sql in [
            "SELECT a FROM t WHERE a > -18446744073709551615",
            "SELECT a FROM t WHERE b > -9223372036854775809",
            "SELECT a FROM t WHERE -a > -9223372036854775809",
        ] {
            assert_eq!(rows(&e, &s, sql).await, ["1", "2"], "{sql}");
            let count = sql.replacen("SELECT a", "SELECT COUNT(*)", 1);
            assert_eq!(rows(&e, &s, &count).await, ["2"], "{count}");
        }
        // A column's value negated is still out of range.
        rows(&e, &s, "CREATE TABLE u (x BIGINT UNSIGNED)").await;
        rows(&e, &s, "INSERT INTO u VALUES (9223372036854775809)").await;
        assert_eq!(code(&e, &s, "SELECT -x FROM u").await, 1690);
    }

    /// Rows compare three-valued in IN and NOT IN, and a subquery's rows are
    /// whole rows.
    #[tokio::test]
    async fn a_row_in_a_list_is_three_valued() {
        let e = engine();
        let s = e.session();
        for (sql, want) in [
            ("SELECT (1, 9) NOT IN ((1, NULL))", "NULL"),
            ("SELECT (1, 9) IN ((1, NULL))", "NULL"),
            ("SELECT (1, 9) IN ((2, NULL))", "0"),
            ("SELECT (1, 9) NOT IN ((2, NULL))", "1"),
            ("SELECT (1, 9) IN ((1, NULL), (1, 9))", "1"),
            ("SELECT (1, 9) NOT IN ((1, NULL), (2, 3))", "NULL"),
            ("SELECT (1, NULL) IN ((1, 9))", "NULL"),
            ("SELECT (NULL, NULL) IN ((1, 9))", "NULL"),
            ("SELECT (1, 9) IN (SELECT 1, 9)", "1"),
            ("SELECT (1, 9) IN (SELECT 1, NULL)", "NULL"),
            ("SELECT (1, 9) NOT IN (SELECT 2, NULL)", "1"),
        ] {
            assert_eq!(rows(&e, &s, sql).await, [want], "{sql}");
        }
        rows(&e, &s, "CREATE TABLE t (a INT, b INT, c VARCHAR(5))").await;
        rows(&e, &s, "INSERT INTO t VALUES (1, 1, 'x'), (2, 2, 'y')").await;
        for (sql, want) in [
            ("SELECT a FROM t WHERE (a, b) NOT IN ((1, NULL))", vec!["2"]),
            (
                "SELECT COUNT(*) FROM t WHERE (a, b) NOT IN ((1, NULL))",
                vec!["1"],
            ),
            (
                "SELECT a FROM t WHERE (a, b) IN (SELECT a, b FROM t)",
                vec!["1", "2"],
            ),
            ("SELECT a FROM t WHERE (a, c) IN (SELECT 2, 'y')", vec!["2"]),
        ] {
            assert_eq!(rows(&e, &s, sql).await, want, "{sql}");
        }
        assert_eq!(code(&e, &s, "SELECT (1, 9) IN ((1, 9, 3))").await, 1241);
        assert_eq!(code(&e, &s, "SELECT (1, 9) IN ((1, 9), 3)").await, 1241);
    }

    /// A UNION sorts by an expression of its output columns.
    #[tokio::test]
    async fn a_union_orders_by_an_expression() {
        let e = engine();
        let s = e.session();
        assert_eq!(
            rows(&e, &s, "SELECT 1 AS a UNION SELECT 2 AS a ORDER BY -a").await,
            ["2", "1"]
        );
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT 1 AS a UNION ALL SELECT 2 ORDER BY a DESC, -a"
            )
            .await,
            ["2", "1"]
        );
        assert_eq!(
            rows(&e, &s, "SELECT 3 AS a UNION SELECT 2 ORDER BY ABS(a - 2.6)").await,
            ["3", "2"]
        );
        assert_eq!(
            code(&e, &s, "SELECT 1 AS a UNION SELECT 2 ORDER BY -b").await,
            1054
        );
    }

    /// Intervals and counts at the ends of `i64` overflowed and panicked;
    /// MySQL answers NULL (warning 1441) for a date past year 9999 or before
    /// year 0, and SUBSTRING_INDEX takes any count.
    #[tokio::test]
    async fn huge_intervals_and_counts_do_not_overflow() {
        let e = engine();
        let s = e.session();
        for unit in [
            "MICROSECOND",
            "SECOND",
            "MINUTE",
            "HOUR",
            "DAY",
            "WEEK",
            "MONTH",
            "QUARTER",
            "YEAR",
        ] {
            for n in ["9223372036854775807", "-9223372036854775808"] {
                for sql in [
                    format!("SELECT DATE_ADD('2020-01-01', INTERVAL {n} {unit})"),
                    format!("SELECT DATE_SUB('2020-01-01', INTERVAL {n} {unit})"),
                    format!("SELECT '2020-01-01' - INTERVAL {n} {unit}"),
                    format!("SELECT TIMESTAMPADD({unit}, {n}, '2020-01-01')"),
                ] {
                    assert_eq!(rows(&e, &s, &sql).await, ["NULL"], "{sql}");
                }
            }
        }
        for (sql, want) in [
            ("SELECT ADDDATE('2020-01-01', 9223372036854775807)", "NULL"),
            ("SELECT DATE_ADD('9999-12-31', INTERVAL 1 DAY)", "NULL"),
            (
                "SELECT DATE_ADD('9999-12-31 23:59:59', INTERVAL 1 SECOND)",
                "NULL",
            ),
            ("SELECT DATE_ADD('9999-12-01', INTERVAL 1 MONTH)", "NULL"),
            (
                "SELECT DATE_ADD('2020-01-01', INTERVAL 3000000 DAY)",
                "NULL",
            ),
            ("SELECT DATE_SUB('2020-01-01', INTERVAL 2021 YEAR)", "NULL"),
            (
                "SELECT DATE_SUB('2020-01-01', INTERVAL 2020 YEAR)",
                "0000-01-01",
            ),
            (
                "SELECT DATE_ADD('9999-12-31 23:59:59', INTERVAL 0 SECOND)",
                "9999-12-31 23:59:59",
            ),
            (
                "SELECT SUBSTRING_INDEX('a,b', ',', -9223372036854775808)",
                "a,b",
            ),
            (
                "SELECT SUBSTRING_INDEX('a,b', ',', -9223372036854775807)",
                "a,b",
            ),
            (
                "SELECT SUBSTRING_INDEX('a,b,c', ',', -9223372036854775809)",
                "a,b,c",
            ),
            (
                "SELECT SUBSTRING_INDEX('a,b', ',', 18446744073709551615)",
                "a,b",
            ),
            ("SELECT SUBSTRING_INDEX('a,b,c', ',', -2)", "b,c"),
        ] {
            assert_eq!(rows(&e, &s, sql).await, [want], "{sql}");
        }
    }

    /// An unclosed path is no path (3143), and a number JSON's grammar does
    /// not have is no JSON (3141, or 0 from JSON_VALID).
    #[tokio::test]
    async fn json_paths_and_numbers_follow_the_grammar() {
        let e = engine();
        let s = e.session();
        for sql in [
            r#"SELECT JSON_EXTRACT('{"abc":1}', '$."abc')"#,
            r#"SELECT JSON_EXTRACT('{"a":1}', '$."')"#,
            "SELECT JSON_EXTRACT('[1,2]', '$[0')",
            "SELECT JSON_SET('[1,2]', '$[0', 5)",
            r#"SELECT JSON_CONTAINS_PATH('{"abc":1}', 'one', '$."abc')"#,
        ] {
            assert_eq!(code(&e, &s, sql).await, 3143, "{sql}");
        }
        assert_eq!(
            rows(
                &e,
                &s,
                r#"SELECT JSON_EXTRACT('{"abc":1}', '$."abc"'), JSON_EXTRACT('[1,2]', '$[1]')"#
            )
            .await,
            ["1 2"]
        );
        for bad in [
            "1e500",
            "-1e500",
            "1e309",
            "+1",
            ".5",
            "01",
            "-01",
            "1.",
            "1.e5",
            "[01]",
            r#"{"a":+1}"#,
        ] {
            let sql = format!("SELECT JSON_VALID('{bad}')");
            assert_eq!(rows(&e, &s, &sql).await, ["0"], "{sql}");
        }
        for good in [
            "1E+5",
            "-0",
            "0.0e-0",
            "1e-500",
            "1.7976931348623157e308",
            "[0, -1.5e3]",
        ] {
            let sql = format!("SELECT JSON_VALID('{good}')");
            assert_eq!(rows(&e, &s, &sql).await, ["1"], "{sql}");
        }
        for sql in [
            "SELECT CAST('1e500' AS JSON)",
            "SELECT CAST('+1' AS JSON)",
            "SELECT CAST('.5' AS JSON)",
            "SELECT CAST('01' AS JSON)",
            "SELECT JSON_TYPE('01')",
        ] {
            assert_eq!(code(&e, &s, sql).await, 3141, "{sql}");
        }
    }

    /// A `;` in a `\'`-escaped string, a double-quoted string, a quoted name
    /// or a comment does not end a procedure's statement, and a keyword in
    /// one does not start a block.
    #[tokio::test]
    async fn a_procedure_body_splits_outside_quotes_and_comments() {
        let e = engine();
        let s = e.session();
        for (body, want) in [
            (r"SELECT 'a\';b' AS x; SELECT 2;", vec!["a';b", "2"]),
            (r#"SELECT "a;b" AS x; SELECT 2;"#, vec!["a;b", "2"]),
            ("SELECT 1 AS `a;b`; SELECT 2;", vec!["1", "2"]),
            ("SELECT 1; -- c;d\nSELECT 2;", vec!["1", "2"]),
            ("SELECT 1 /* x;y */; SELECT 2;", vec!["1", "2"]),
            ("SELECT 1; # e;f\nSELECT 2;", vec!["1", "2"]),
            (
                "DECLARE x INT DEFAULT 1; -- end if; then\n\
                 IF x = 1 THEN SELECT \"then; end\"; /* end loop; */ ELSE SELECT 'no'; END IF;",
                vec!["then; end"],
            ),
        ] {
            rows(&e, &s, "DROP PROCEDURE IF EXISTS p").await;
            rows(&e, &s, &format!("CREATE PROCEDURE p() BEGIN {body} END")).await;
            assert_eq!(rows(&e, &s, "CALL p()").await, want, "{body}");
        }
    }
}

#[cfg(test)]
mod granted_role_tests {
    use super::*;

    async fn admin(e: &Engine, s: &Session, sql: &str) {
        e.execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
    }

    /// The first column of every row, as text.
    async fn column(e: &Engine, s: &Session, user: &str, sql: &str) -> Vec<String> {
        let mut out = Vec::new();
        for result in e
            .execute_as(sql, Privilege::Read, user, s)
            .await
            .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"))
        {
            if let QueryResult::Rows(mut rows) = result {
                loop {
                    let batch = rows.next_batch(64).await.unwrap();
                    if batch.is_empty() {
                        break;
                    }
                    out.extend(
                        batch
                            .iter()
                            .map(|row| row[0].to_wire_string().unwrap_or_default()),
                    );
                }
            }
        }
        out
    }

    /// `bob` has no privilege of his own and everything through the role
    /// `adm`; `rd` may read every table.
    async fn accounts() -> (Engine, Session) {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        for sql in [
            "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
            "INSERT INTO t VALUES (1, 1)",
            "CREATE USER bob IDENTIFIED BY 'bob-secret1'",
            "CREATE ROLE adm",
            "GRANT ALL PRIVILEGES ON *.* TO adm",
            "GRANT adm TO bob",
            "CREATE USER rd IDENTIFIED BY 'rd-secret1'",
            "GRANT SELECT ON *.* TO rd",
        ] {
            admin(&e, &s, sql).await;
        }
        (e, s)
    }

    /// Statements the engine handles as text were checked against the
    /// connection's own tier alone, so a user who is an administrator through
    /// a role could CREATE TABLE (parsed, roles counted) but not CREATE
    /// PROCEDURE, CREATE TRIGGER, RENAME TABLE, GRANT, table options or LOCK
    /// TABLES. Revoking the role takes them away again.
    #[tokio::test]
    async fn text_statements_count_the_roles_granted() {
        let (e, s) = accounts().await;
        let bob = e.session();
        let statements = [
            "CREATE PROCEDURE p_role() BEGIN SELECT 1; END",
            "CREATE TRIGGER t_role BEFORE INSERT ON t FOR EACH ROW SET NEW.v = NEW.v",
            "CREATE TABLE r1 (id INT PRIMARY KEY)",
            "RENAME TABLE r1 TO r2",
            "ALTER TABLE r2 COMMENT = 'renamed'",
            "GRANT SELECT ON r2 TO rd",
            "LOCK TABLES r2 WRITE",
            "UNLOCK TABLES",
            "DROP TRIGGER t_role",
            "DROP PROCEDURE p_role",
        ];
        for sql in statements {
            e.execute_as(sql, Privilege::Read, "bob", &bob)
                .await
                .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
        }

        admin(&e, &s, "REVOKE adm FROM bob").await;
        for sql in [
            "CREATE PROCEDURE p_role() BEGIN SELECT 1; END",
            "RENAME TABLE r2 TO r3",
            "GRANT SELECT ON t TO rd",
            "LOCK TABLES r2 WRITE",
        ] {
            let error = e
                .execute_as(sql, Privilege::Read, "bob", &bob)
                .await
                .err()
                .expect(sql);
            // MySQL's 1142 where MySQL names a table, its 1044 for a
            // routine, ElyraSQL's own refusal for the rest.
            assert!(
                matches!(error.mysql_code(), 1044 | 1142)
                    || error.to_string().contains("access denied"),
                "{sql}: {error}"
            );
        }
    }

    /// A replica or a cluster follower caps every connection at `Read`, and
    /// nothing the account was granted -- its own privileges or a role's --
    /// lifts it past that: a stored account with INSERT wrote to a replica
    /// what its primary never had.
    #[tokio::test]
    async fn a_read_only_node_raises_no_connection_past_read() {
        let (e, s) = accounts().await;
        admin(&e, &s, "CREATE USER wr IDENTIFIED BY 'wr-secret1'").await;
        admin(&e, &s, "GRANT SELECT, INSERT ON *.* TO wr").await;
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let e = e.with_node_read_only(flag.clone());
        let c = e.session();
        for (user, sql) in [
            ("wr", "INSERT INTO t VALUES (2, 2)"),
            ("bob", "INSERT INTO t VALUES (2, 2)"),
            ("bob", "CREATE TABLE r1 (id INT PRIMARY KEY)"),
            ("bob", "CREATE PROCEDURE p_ro() BEGIN SELECT 1; END"),
            ("bob", "GRANT SELECT ON t TO wr"),
        ] {
            let error = e
                .execute_as(sql, Privilege::Read, user, &c)
                .await
                .err()
                .expect(sql);
            assert!(
                error.to_string().contains("access denied"),
                "{sql}: {error}"
            );
        }
        assert_eq!(column(&e, &c, "wr", "SELECT COUNT(*) FROM t").await, ["1"]);

        // The leader again: the same statement is allowed.
        flag.store(false, std::sync::atomic::Ordering::Relaxed);
        e.execute_as("INSERT INTO t VALUES (2, 2)", Privilege::Read, "wr", &c)
            .await
            .unwrap();
    }

    /// Reading a stale materialized view refreshed it with the reader's own
    /// privilege, and its DROP TABLE needs ADMIN: every SELECT on it by anyone
    /// else failed. The refresh is internal now; a read-only node, which may
    /// not write, reads the view as last refreshed.
    #[tokio::test]
    async fn any_reader_of_a_stale_materialized_view_gets_rows() {
        let (e, s) = accounts().await;
        admin(
            &e,
            &s,
            "CREATE MATERIALIZED VIEW mv AS SELECT COUNT(*) AS n FROM t",
        )
        .await;
        admin(&e, &s, "INSERT INTO t VALUES (2, 2)").await;

        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let e = e.with_node_read_only(flag.clone());
        let reader = e.session();
        // A read-only node: the last refresh, and the view stays stale.
        assert_eq!(column(&e, &reader, "rd", "SELECT n FROM mv").await, ["1"]);
        assert_eq!(column(&e, &reader, "rd", "SELECT n FROM mv").await, ["1"]);

        flag.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(column(&e, &reader, "rd", "SELECT n FROM mv").await, ["2"]);
        // So does a session with no account (`elyrasql mcp`, read-only).
        admin(&e, &s, "INSERT INTO t VALUES (3, 3)").await;
        let anonymous = e.session();
        assert_eq!(column(&e, &anonymous, "", "SELECT n FROM mv").await, ["3"]);

        // The refresh reads nothing the reader may not: one who may not read
        // the view is refused before it is refreshed.
        admin(&e, &s, "CREATE USER nobody IDENTIFIED BY 'nobody-secret1'").await;
        admin(&e, &s, "INSERT INTO t VALUES (4, 4)").await;
        let error = e
            .execute_as("SELECT n FROM mv", Privilege::Read, "nobody", &reader)
            .await
            .err()
            .expect("no SELECT on mv");
        assert!(error.to_string().contains("denied"), "{error}");
        // A read-only transaction reads the view as it is stored.
        let look = e.session();
        admin(&e, &look, "START TRANSACTION READ ONLY").await;
        assert_eq!(column(&e, &look, "", "SELECT n FROM mv").await, ["3"]);
        admin(&e, &look, "ROLLBACK").await;
    }
}

#[cfg(test)]
mod binary_padding_tests {
    //! `BINARY(n)` holds n bytes, padded with `0x00`. Every expected value is
    //! one MySQL 8.4 returned for the same statements.
    use super::{Engine, Privilege, QueryResult};

    fn engine() -> Engine {
        Engine::new(elyra_storage::Db::in_memory().unwrap())
    }

    /// The rows of the last result `sql` gives, a row's values joined by
    /// spaces.
    async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
        let results = e
            .execute(sql, Privilege::Admin, s)
            .await
            .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
        let mut out = Vec::new();
        for result in results {
            let QueryResult::Rows(mut stream) = result else {
                continue;
            };
            out.clear();
            loop {
                let batch = stream.next_batch(256).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" ")
                }));
            }
        }
        out
    }

    async fn error(e: &Engine, s: &crate::Session, sql: &str) -> (u16, String) {
        let err = e
            .execute(sql, Privilege::Admin, s)
            .await
            .err()
            .unwrap_or_else(|| panic!("{sql} should fail"));
        (err.mysql_code(), err.to_string())
    }

    /// Values are padded on INSERT, UPDATE and upsert, and a comparison, a
    /// key and a function see the padded value. They were stored as given.
    #[tokio::test]
    async fn a_binary_n_value_is_n_bytes() {
        let e = engine();
        let s = e.session();
        rows(
            &e,
            &s,
            "CREATE TABLE tb (id INT PRIMARY KEY, b BINARY(4), vb VARBINARY(4), b1 BINARY)",
        )
        .await;
        rows(
            &e,
            &s,
            "INSERT INTO tb VALUES (1, X'61', X'61', 'a'), (2, 'ab', 'ab', NULL), (3, '', '', '')",
        )
        .await;
        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT id, HEX(b), LENGTH(b), HEX(vb), HEX(b1) FROM tb ORDER BY id"
            )
            .await,
            [
                "1 61000000 4 61 61",
                "2 61620000 4 6162 NULL",
                "3 00000000 4  00"
            ]
        );
        assert!(rows(&e, &s, "SELECT id FROM tb WHERE b = 'a'")
            .await
            .is_empty());
        assert_eq!(
            rows(&e, &s, "SELECT id FROM tb WHERE b = X'61000000'").await,
            ["1"]
        );
        assert_eq!(
            rows(&e, &s, "SELECT HEX(CONCAT(b, 'x')) FROM tb WHERE id = 1").await,
            ["6100000078"]
        );
        rows(&e, &s, "UPDATE tb SET b = 'q' WHERE id = 3").await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(b) FROM tb WHERE id = 3").await,
            ["71000000"]
        );
        rows(
            &e,
            &s,
            "INSERT INTO tb VALUES (3, 'x', 'x', 'x') ON DUPLICATE KEY UPDATE b = 'r'",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(b) FROM tb WHERE id = 3").await,
            ["72000000"]
        );
        // A default is padded too.
        rows(&e, &s, "CREATE TABLE td (id INT, b BINARY(3) DEFAULT 'x')").await;
        rows(&e, &s, "INSERT INTO td (id) VALUES (1)").await;
        assert_eq!(rows(&e, &s, "SELECT HEX(b) FROM td").await, ["780000"]);
    }

    /// `'a'` and `X'610000'` are one key in a `BINARY(3)`, as they are one
    /// value; a 1062 shows the value as MySQL does.
    #[tokio::test]
    async fn padded_values_are_one_key() {
        let e = engine();
        let s = e.session();
        rows(
            &e,
            &s,
            "CREATE TABLE tk (b BINARY(4) PRIMARY KEY, v VARBINARY(4) UNIQUE)",
        )
        .await;
        rows(
            &e,
            &s,
            "INSERT INTO tk VALUES (X'00610000', X'00FF'), ('a', X'01')",
        )
        .await;
        assert_eq!(
            error(&e, &s, "INSERT INTO tk VALUES (X'0061', X'02')").await,
            (1062, "Duplicate entry '\\x00a' for key 'tk.PRIMARY'".into())
        );
        assert_eq!(
            error(&e, &s, "INSERT INTO tk VALUES (X'61000000', X'03')").await,
            (1062, "Duplicate entry 'a' for key 'tk.PRIMARY'".into())
        );
        assert_eq!(
            error(&e, &s, "INSERT INTO tk VALUES (X'02', X'00FF')").await,
            (1062, "Duplicate entry '\\x00\\xFF' for key 'tk.v'".into())
        );
    }

    /// A binary string longer than its column is 1406 in strict mode, trailing
    /// space and all; `INSERT IGNORE` cuts it. Both were stored whole.
    #[tokio::test]
    async fn a_binary_string_holds_its_length() {
        let e = engine();
        let s = e.session();
        rows(
            &e,
            &s,
            "CREATE TABLE tl (id INT PRIMARY KEY, b BINARY(4), v VARBINARY(4))",
        )
        .await;
        for sql in [
            "INSERT INTO tl (id, b) VALUES (1, 'abcde')",
            "INSERT INTO tl (id, b) VALUES (1, 'abcd ')",
            "INSERT INTO tl (id, v) VALUES (1, 'abcde')",
        ] {
            let column = if sql.contains("(id, b)") { 'b' } else { 'v' };
            assert_eq!(
                error(&e, &s, sql).await,
                (
                    1406,
                    format!("Data too long for column '{column}' at row 1")
                )
            );
        }
        rows(
            &e,
            &s,
            "INSERT IGNORE INTO tl VALUES (2, X'0102030405', X'0102030405')",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(b), HEX(v) FROM tl").await,
            ["01020304 01020304"]
        );
    }

    /// `ALTER ... MODIFY` to a `BINARY(n)` pads what the column holds, and a
    /// key that padding makes equal to another is 1062; `CAST(x AS
    /// BINARY(n))` is n bytes.
    #[tokio::test]
    async fn alter_and_cast_give_n_bytes() {
        let e = engine();
        let s = e.session();
        rows(
            &e,
            &s,
            "CREATE TABLE tm (id INT PRIMARY KEY, b VARBINARY(4))",
        )
        .await;
        rows(&e, &s, "INSERT INTO tm VALUES (1, X'61'), (2, X'6162')").await;
        rows(&e, &s, "ALTER TABLE tm MODIFY b BINARY(4)").await;
        assert_eq!(
            rows(&e, &s, "SELECT id, HEX(b) FROM tm ORDER BY id").await,
            ["1 61000000", "2 61620000"]
        );
        rows(&e, &s, "ALTER TABLE tm MODIFY b BINARY(5)").await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(b) FROM tm WHERE id = 1").await,
            ["6100000000"]
        );
        rows(
            &e,
            &s,
            "ALTER TABLE tm ADD COLUMN c BINARY(2) DEFAULT X'01'",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(c) FROM tm WHERE id = 1").await,
            ["0100"]
        );

        rows(&e, &s, "CREATE TABLE tp (b VARBINARY(3) PRIMARY KEY)").await;
        rows(&e, &s, "INSERT INTO tp VALUES (X'61'), (X'610000')").await;
        assert_eq!(
            error(&e, &s, "ALTER TABLE tp MODIFY b BINARY(3)").await,
            (1062, "Duplicate entry 'a' for key 'tp.PRIMARY'".into())
        );
        rows(&e, &s, "CREATE TABLE tq (b VARBINARY(3) PRIMARY KEY)").await;
        rows(&e, &s, "INSERT INTO tq VALUES (X'61'), (X'62')").await;
        rows(&e, &s, "ALTER TABLE tq MODIFY b BINARY(3)").await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(b) FROM tq WHERE b = X'610000'").await,
            ["610000"]
        );

        assert_eq!(
            rows(
                &e,
                &s,
                "SELECT HEX(CAST('a' AS BINARY(4))), HEX(CAST('abcdef' AS BINARY(4))), HEX(CAST('a' AS BINARY))"
            )
            .await,
            ["61000000 61626364 61"]
        );
        rows(
            &e,
            &s,
            "CREATE TABLE tc AS SELECT CAST('a' AS BINARY(3)) AS b",
        )
        .await;
        assert_eq!(
            rows(&e, &s, "SELECT HEX(b), LENGTH(b) FROM tc").await,
            ["610000 3"]
        );
    }
}

/// The error of a `LIMIT` operand MySQL's grammar does not take.
pub(crate) fn limit_operand_error(error: sqllex::LimitOperandError) -> Error {
    match error {
        sqllex::LimitOperandError::Syntax(message) => Error::Parse(message),
        sqllex::LimitOperandError::Undeclared(name) => Error::UndeclaredVariable(name),
    }
}

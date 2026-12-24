//! User management DDL: `CREATE USER`, `DROP USER`, `ALTER USER` /
//! `SET PASSWORD`, `GRANT`, `REVOKE`, `SHOW GRANTS` and `SHOW CREATE USER`
//! (`RENAME USER` is `renameuser`'s).
//!
//! MySQL's user grammar isn't parsed by the SQL frontend, and privileges in
//! ElyraSQL are coarse (global Read / Write / Admin), so we parse these
//! statements here with a small tokenizer and store accounts in the database
//! under `sys::user::` — the same records the authenticator reads.

use elyra_core::users::{
    account_id, decode_privilege, decode_user, default_role_key, default_role_prefix,
    encode_privilege, encode_user, id_name, password_digest, privilege_from_actions, role_flag_key,
    role_member_key, role_member_prefix, table_grant_key, table_grant_prefix, user_key,
    valid_account_part, UserRecord, USER_PREFIX,
};
use elyra_core::{Error, Privilege, Result, Schema, Value};

use crate::predicate;
use crate::session::{RoleSelection, Session};
use crate::sqllex::{tokenize, Tok};
use crate::stream::RowStream;
use crate::QueryResult;

/// Read `name` or `'name'@'host'` at `i`: the name, the host (`%` when none
/// is given, lower-cased as MySQL stores it) and the index after it.
///
/// A name or host with a character account ids are built with (a NUL or
/// `\x01`, see [`account_id`]) is none: it could name another account's id.
pub(crate) fn parse_account(toks: &[Tok], mut i: usize) -> Option<(String, String, usize)> {
    let name = match toks.get(i)? {
        Tok::Word(s) | Tok::Str(s) => s.clone(),
        _ => return None,
    };
    i += 1;
    let mut host = "%".to_string();
    if matches!(toks.get(i), Some(Tok::Sym('@'))) {
        i += 1;
        if let Some(Tok::Word(h) | Tok::Str(h)) = toks.get(i) {
            host = h.to_lowercase();
            i += 1;
        }
    }
    if !valid_account_part(&name) || !valid_account_part(&host) {
        return None;
    }
    Some((name, host, i))
}

/// The host in the role marker of `id`, or `None` if `id` is no role. Read
/// fresh, for the account statements.
pub(crate) async fn stored_role_host(sess: &Session, id: &str) -> Result<Option<String>> {
    Ok(sess
        .get(role_flag_key(id))
        .await?
        .map(|v| elyra_core::users::decode_role_host(&v)))
}

/// The host of the stored account `id`: a role's is in its marker (a role
/// from 1.13.35 is stored under its bare name with any host), a user's in
/// its id.
pub(crate) async fn stored_host(sess: &Session, id: &str) -> Result<String> {
    Ok(stored_role_host(sess, id)
        .await?
        .unwrap_or_else(|| elyra_core::users::id_host(id)))
}

/// The stored account `name`@`host`: its id, or `None` if there is none.
/// `'u'@'localhost'` and `'u'@'%'` are two accounts, as in MySQL, and one
/// never stands in for the other.
pub(crate) async fn resolve_account(
    sess: &Session,
    name: &str,
    host: &str,
) -> Result<Option<String>> {
    let id = account_id(name, host);
    if sess.get(user_key(&id)).await?.is_some() && stored_host(sess, &id).await? == host {
        return Ok(Some(id));
    }
    // A role from 1.13.35, stored under its bare name with its host in its
    // marker.
    if host != "%"
        && sess.get(user_key(name)).await?.is_some()
        && stored_role_host(sess, name).await?.as_deref() == Some(host)
    {
        return Ok(Some(name.to_string()));
    }
    Ok(None)
}

/// `CREATE USER ''@...`: ElyraSQL has no anonymous accounts. MySQL would
/// create one, and log in any user name it matches as it; ElyraSQL never
/// logs in as one (the server's `Auth` refuses such a login).
fn anonymous_refused() -> Error {
    Error::Query("anonymous accounts (an empty user name) are not supported".into())
}

/// A name a new account cannot have. An account's grants are stored under
/// keys that join its name and a table or role name with `::`, so a name
/// with `::` in it, or one that ends in `:`, would make another account's
/// keys its own (`'k::b'`'s grant on `secret` read as `'k'`'s on
/// `b::secret`). MySQL allows such names; ElyraSQL refuses to create them.
pub(crate) fn name_refused(name: &str) -> Option<Error> {
    if name.is_empty() {
        return Some(anonymous_refused());
    }
    (name.contains("::") || name.ends_with(':')).then(|| {
        Error::Unsupported(format!(
            "an account name with '::' in it or ending in ':' ('{name}')"
        ))
    })
}

/// How an account statement sets an account's password.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Credential {
    /// A password in the clear (`IDENTIFIED BY 'pw'`), held to the policy.
    Password(String),
    /// `SHA1(SHA1(password))`, as `IDENTIFIED WITH mysql_native_password AS
    /// '*...'` gives it: the digest ElyraSQL stores, so it is kept as it is.
    Digest([u8; 20]),
}

impl Credential {
    /// The digest to store, the password policy applied to a password.
    fn digest(&self) -> Result<[u8; 20]> {
        match self {
            Credential::Password(pw) => {
                check_password_policy(pw)?;
                Ok(password_digest(pw.as_bytes()))
            }
            // No password, which the policy is there to refuse. A hash
            // cannot be checked further: a weak password's passes.
            Credential::Digest(d) if *d == password_digest(b"") => {
                check_password_policy("")?;
                Ok(*d)
            }
            Credential::Digest(d) => Ok(*d),
        }
    }
}

/// An account clause ElyraSQL does not carry out: refused (1235) rather than
/// accepted without its effect.
fn not_supported(what: &str) -> Error {
    Error::Unsupported(format!("{what} is not supported"))
}

/// MySQL's 1064 at token `i`.
pub(crate) fn syntax_near(toks: &[Tok], i: usize) -> Error {
    Error::Parse(format!(
        "near '{}'",
        toks.get(i).map(|t| t.text()).unwrap_or_default()
    ))
}

/// `mysql_native_password`'s stored form, `*` and 40 hex digits of
/// `SHA1(SHA1(password))`, or `''` for no password; anything else is
/// MySQL's 1827.
fn native_hash(hash: &str) -> Result<Credential> {
    if hash.is_empty() {
        return Ok(Credential::Digest(password_digest(b"")));
    }
    let hex = hash
        .strip_prefix('*')
        .filter(|h| h.len() == 40)
        .ok_or(Error::PasswordHashFormat)?;
    let mut digest = [0u8; 20];
    for (k, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(2 * k..2 * k + 2).unwrap_or("x"), 16)
            .map_err(|_| Error::PasswordHashFormat)?;
    }
    Ok(Credential::Digest(digest))
}

/// `IDENTIFIED ...` at `i`, after an account in `CREATE USER` or `ALTER
/// USER`: what it sets (`None` without one) and the index after it.
///
/// `BY 'pw'`; `WITH mysql_native_password | caching_sha2_password [BY 'pw'
/// | AS 'hash']`, the hash only `mysql_native_password`'s (mysqldump writes
/// it), whose digest ElyraSQL stores as it is. `BY RANDOM PASSWORD`,
/// `REPLACE`, `RETAIN CURRENT PASSWORD`, other plugins and a
/// `caching_sha2_password` hash are refused (1235); `BY` alone and MySQL
/// 5.7's `BY PASSWORD 'hash'` are syntax errors, as in MySQL 8.4. They all
/// used to be accepted with the wrong password: `''`, `RANDOM`, `PASSWORD`.
fn parse_identified(toks: &[Tok], i: usize) -> Result<(Option<Credential>, usize)> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    if !word(i, "identified") {
        return Ok((None, i));
    }
    let mut j = i + 1;
    let mut native = false;
    if word(j, "with") {
        let plugin = match toks.get(j + 1) {
            Some(Tok::Word(p) | Tok::Str(p)) => p.to_ascii_lowercase(),
            _ => return Err(syntax_near(toks, j + 1)),
        };
        match plugin.as_str() {
            "mysql_native_password" => native = true,
            "caching_sha2_password" => {}
            _ => return Err(not_supported(&format!("the plugin '{plugin}'"))),
        }
        j += 2;
        if !word(j, "by") && !word(j, "as") {
            // `IDENTIFIED WITH plugin` alone: no password, as in MySQL.
            return Ok((Some(Credential::Password(String::new())), j));
        }
        if word(j, "as") {
            let Some(Tok::Str(hash)) = toks.get(j + 1) else {
                return Err(syntax_near(toks, j + 1));
            };
            if !native {
                return Err(not_supported("a caching_sha2_password hash (AS '...')"));
            }
            return Ok((Some(native_hash(hash)?), j + 2));
        }
    }
    if !word(j, "by") {
        return Err(syntax_near(toks, j));
    }
    match toks.get(j + 1) {
        Some(Tok::Str(pw)) => {
            if word(j + 2, "replace") || word(j + 2, "retain") {
                return Err(not_supported("REPLACE or RETAIN CURRENT PASSWORD"));
            }
            Ok((Some(Credential::Password(pw.clone())), j + 2))
        }
        Some(t) if t.is_word("random") => Err(not_supported("IDENTIFIED BY RANDOM PASSWORD")),
        _ => Err(syntax_near(toks, j + 1)),
    }
}

/// The options after the accounts of `CREATE USER` / `ALTER USER`, from
/// `i` to the end: `ACCOUNT LOCK` (`Some(true)`) or `ACCOUNT UNLOCK`
/// (`Some(false)`), else `None`.
///
/// An option whose value is what ElyraSQL does anyway is accepted -- the
/// defaults `SHOW CREATE USER` writes (`REQUIRE NONE`, `PASSWORD EXPIRE
/// DEFAULT`, `PASSWORD HISTORY DEFAULT`, ...), `PASSWORD EXPIRE NEVER`, a
/// zero limit. Any other is refused (1235): `PASSWORD EXPIRE` and
/// `ACCOUNT LOCK` used to be accepted and ignored, so the account still
/// logged in.
fn parse_account_options(toks: &[Tok], mut i: usize) -> Result<Option<bool>> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    let zero = |i: usize| word(i, "0");
    let mut lock = None;
    while i < toks.len() {
        if word(i, "account") && word(i + 1, "lock") {
            lock = Some(true);
            i += 2;
        } else if word(i, "account") && word(i + 1, "unlock") {
            lock = Some(false);
            i += 2;
        } else if word(i, "require") {
            if !word(i + 1, "none") {
                return Err(not_supported("REQUIRE"));
            }
            i += 2;
        } else if word(i, "password") && word(i + 1, "expire") {
            if !word(i + 2, "default") && !word(i + 2, "never") {
                return Err(not_supported("PASSWORD EXPIRE"));
            }
            i += 3;
        } else if word(i, "password") && word(i + 1, "history") {
            if !word(i + 2, "default") {
                return Err(not_supported("PASSWORD HISTORY"));
            }
            i += 3;
        } else if word(i, "password") && word(i + 1, "reuse") && word(i + 2, "interval") {
            if !word(i + 3, "default") {
                return Err(not_supported("PASSWORD REUSE INTERVAL"));
            }
            i += 4;
        } else if word(i, "password") && word(i + 1, "require") && word(i + 2, "current") {
            if !word(i + 3, "default") && !word(i + 3, "optional") {
                return Err(not_supported("PASSWORD REQUIRE CURRENT"));
            }
            i += 4;
        } else if word(i, "failed_login_attempts") || word(i, "password_lock_time") {
            if !zero(i + 1) {
                return Err(not_supported(
                    "FAILED_LOGIN_ATTEMPTS and PASSWORD_LOCK_TIME",
                ));
            }
            i += 2;
        } else if word(i, "with") {
            i += 1;
            let limits = [
                "max_queries_per_hour",
                "max_updates_per_hour",
                "max_connections_per_hour",
                "max_user_connections",
            ];
            if !limits.iter().any(|k| word(i, k)) {
                return Err(syntax_near(toks, i));
            }
            while limits.iter().any(|k| word(i, k)) {
                if !zero(i + 1) {
                    return Err(not_supported("a resource limit"));
                }
                i += 2;
            }
        } else if word(i, "default") && word(i + 1, "role") {
            return Err(not_supported("DEFAULT ROLE in CREATE USER and ALTER USER"));
        } else if word(i, "comment") || word(i, "attribute") {
            return Err(not_supported("COMMENT and ATTRIBUTE"));
        } else {
            return Err(syntax_near(toks, i));
        }
    }
    Ok(lock)
}

/// Whether `name`@`host` can be created: neither that account nor anything
/// else is stored under its id. `'r'@'%'` cannot be while a role from
/// 1.13.35 with another host holds the bare name `r`.
async fn account_free(sess: &Session, name: &str, host: &str) -> Result<bool> {
    Ok(sess.get(user_key(&account_id(name, host))).await?.is_none()
        && resolve_account(sess, name, host).await?.is_none())
}

/// `CREATE USER` or `CREATE ROLE` (`what`) of the name of an account
/// configured at startup, refused at any host: every login by that name uses
/// the startup account, so a stored user would never log in, and its grants
/// and lock -- or a role's grants -- would be the startup account's.
/// ElyraSQL's own; MySQL has no such accounts.
fn startup_name_refused(what: &str, name: &str, startup: &crate::StartupAccounts) -> Option<Error> {
    (startup.configured)(name).then(|| {
        Error::Unsupported(format!(
            "{what} '{name}': an account by that name is configured at startup \
             (--user or --auth), and every login as '{name}' uses it"
        ))
    })
}

/// A new account's instance ([`elyra_core::users::account_instance_key`]):
/// unique to it, never [`elyra_core::users::LEGACY_INSTANCE`].
pub(crate) fn new_instance() -> Vec<u8> {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    let instance = hasher.finish().max(1);
    instance.to_le_bytes().to_vec()
}

/// Whether `id` is the account of a session that logged in as it and whose
/// account has since been dropped -- and perhaps created again: another
/// instance, of which the session holds nothing
/// ([`Session::account_gone`]). Every privilege read by id answers as for
/// an account that does not exist.
fn gone(sess: &Session, id: &str) -> bool {
    sess.account_gone(id)
}

/// The instance of the stored account `id`: `None` if there is none,
/// [`elyra_core::users::LEGACY_INSTANCE`] if it was stored with none.
pub(crate) async fn stored_instance(sess: &Session, id: &str) -> Result<Option<u64>> {
    if let Some(v) =
        crate::schemacache::get(sess, elyra_core::users::account_instance_key(id)).await?
    {
        return Ok(Some(elyra_core::users::decode_instance(&v)));
    }
    Ok(crate::schemacache::get(sess, user_key(id))
        .await?
        .map(|_| elyra_core::users::LEGACY_INSTANCE))
}

/// The name of [`crate::sessfn::DEFINER`], `root`.
pub(crate) const ROOT_DEFINER: &str = "root";

/// Whom a view's definer, `name@host`, names.
pub(crate) enum Definer {
    /// The stored account it matches, by its id.
    Account(String),
    /// An account configured at startup by that name (see
    /// `Engine::set_startup_accounts`): it reads everything, as it always
    /// has.
    Startup,
    /// No account matches it: MySQL's 1449.
    Missing,
}

/// The account a view's definer `name@host` runs as, found as MySQL finds
/// it: of the accounts named `name`, the one a login from a client known by
/// `host` would use ([`elyra_core::users::pick_login`]). Measured on MySQL
/// 8.4.3: a definer `'app'@'localhost'` runs as `'app'@'localhost'`, or,
/// when there is none (it was dropped, or never created), as `'app'@'%'`;
/// `'g'@'10.0.0.1'` as `'g'@'10.%'`; `'g'@'%'` matches no `'g'@'10.%'`
/// (1449). A view from before accounts had hosts, whose definer was
/// recorded with a host its account did not have, runs as that account,
/// now at `%`, as it did.
///
/// An account configured at startup comes first, as at login. A definer
/// that matches no account is [`Definer::Missing`]: a view whose definer
/// was dropped reads nothing. It used to read everything, as a definer
/// with no stored account. The one exception is `root`, ElyraSQL's own
/// administrator, when no stored account matches it on a server started
/// without accounts ([`crate::StartupAccounts::root_is_admin`]).
pub(crate) async fn definer_account(
    sess: &Session,
    definer: &str,
    startup: &crate::StartupAccounts,
) -> Result<Definer> {
    let (name, host) = definer.rsplit_once('@').unwrap_or((definer, "%"));
    let host = host.to_lowercase();
    // A name or host that holds an id's separator could name an id itself.
    if name.is_empty() || !valid_account_part(name) || !valid_account_part(&host) {
        return Ok(Definer::Missing);
    }
    if (startup.configured)(name) || (startup.open)() {
        return Ok(Definer::Startup);
    }
    // (host, id) of every account named `name`.
    let mut found: Vec<(String, String)> = Vec::new();
    if sess.get(user_key(name)).await?.is_some() {
        found.push((stored_host(sess, name).await?, name.to_string()));
    }
    let prefix = user_key(&format!("{name}{}", elyra_core::users::HOST_SEPARATOR));
    let mut after = None;
    loop {
        let batch = sess.scan_batch(prefix.clone(), after, 512).await?;
        for (key, _) in &batch {
            let id = String::from_utf8_lossy(&key[USER_PREFIX.len()..]).to_string();
            found.push((stored_host(sess, &id).await?, id));
        }
        if batch.len() < 512 {
            break;
        }
        after = batch.last().map(|(k, _)| k.clone());
    }
    let pairs: Vec<(String, String)> = found
        .iter()
        .map(|(host, _)| (name.to_string(), host.clone()))
        .collect();
    let client = elyra_core::users::ClientHost::definer(&host);
    Ok(match elyra_core::users::pick_login(&pairs, name, &client) {
        Some(i) => Definer::Account(found[i].1.clone()),
        // `root` with no stored account to match is ElyraSQL's own
        // administrator, the definer procedures and triggers run as
        // (`crate::sessfn::DEFINER`) -- on a server started without
        // accounts, the one its first views were created by. Not on a
        // server with accounts configured, where it was every `root`.
        None if name == ROOT_DEFINER && startup.root_is_admin => Definer::Startup,
        None => Definer::Missing,
    })
}

/// What `CURRENT_USER()` answers in a view whose definer is `definer`: the
/// account it runs as, which may be at another host than the definer names
/// (`'app'@'10.0.0.1'` runs as `'app'@'%'`, and is `app@%`, as in MySQL). A
/// definer that is no stored account's is as written.
pub(crate) async fn matched_definer(sess: &Session, definer: String) -> Result<String> {
    Ok(
        match definer_account(sess, &definer, &sess.startup_accounts()).await? {
            Definer::Account(id) => format!("{}@{}", id_name(&id), stored_host(sess, &id).await?),
            Definer::Startup | Definer::Missing => definer,
        },
    )
}

/// An account id as MySQL shows the account: `` `name`@`host` ``.
pub(crate) async fn quoted_id(sess: &Session, id: &str) -> Result<String> {
    Ok(quoted_account(
        elyra_core::users::id_name(id),
        &stored_host(sess, id).await?,
    ))
}

/// The client's host for MySQL's privilege errors (1142, 1143): `USER()`'s
/// host when `user` is the account the session logged in as, `localhost`
/// otherwise (a session that runs as an account without a login). In a
/// stored program that runs as another account, that one's own.
pub(crate) fn client_host(sess: &Session, user: &str) -> String {
    let identity = sess.identity();
    if identity.user == user && !identity.host.is_empty() {
        return identity.host;
    }
    if let Some(definer) = sess.definer() {
        if let Some((name, host)) = definer.rsplit_once('@') {
            if name == id_name(user) {
                return host.to_string();
            }
        }
    }
    "localhost".into()
}

/// MySQL's 1142 for the account `user` (an id): `privileges` refused on
/// `table`. It names the user and the client's host.
pub(crate) fn table_denied(sess: &Session, user: &str, privileges: &str, table: &str) -> Error {
    Error::TableAccessDenied(Box::new([
        privileges.into(),
        id_name(user).into(),
        client_host(sess, user),
        table.into(),
    ]))
}

/// Table privileges in the order MySQL lists them in 1142, with the flag
/// each is held as (none: ElyraSQL has no such privilege, so it is never
/// held). `ALL` on a table is every one of them.
const TABLE_PRIVILEGE_ORDER: &[(&str, u32)] = &[
    ("SELECT", elyra_core::users::priv_bits::SELECT),
    ("INSERT", elyra_core::users::priv_bits::INSERT),
    ("UPDATE", elyra_core::users::priv_bits::UPDATE),
    ("DELETE", elyra_core::users::priv_bits::DELETE),
    ("CREATE", elyra_core::users::priv_bits::CREATE),
    ("DROP", elyra_core::users::priv_bits::DROP),
    ("GRANT", 0),
    ("REFERENCES", elyra_core::users::priv_bits::REFERENCES),
    ("INDEX", elyra_core::users::priv_bits::INDEX),
    ("ALTER", elyra_core::users::priv_bits::ALTER),
    ("CREATE VIEW", 0),
    ("SHOW VIEW", 0),
    ("TRIGGER", 0),
];

/// The error MySQL gives an account without the privilege an account
/// statement needs, measured on MySQL 8.4.3:
/// - `CREATE USER` / `DROP USER` / `ALTER USER`: 1227, CREATE USER (`CREATE
///   ROLE` and `DROP ROLE` also name their own privilege);
/// - `GRANT role` / `REVOKE role`: 1227, WITH ADMIN, ROLE_ADMIN, SUPER;
/// - `GRANT` / `REVOKE` privileges on a table: 1142 naming the privileges the
///   caller does not hold on it, and GRANT; on `db.*`, 1044; on `*.*`, 1045;
/// - `SET PASSWORD FOR` another account: 1044 for database `mysql`.
async fn account_statement_denied(
    sql: &str,
    toks: &[Tok],
    sess: &Session,
    caller: &str,
) -> Result<Error> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    let generic = || Error::SpecificAccessDenied("CREATE USER");
    // 1044 and 1045 name the account, `CURRENT_USER()`'s host (1142 names
    // the client's).
    let (caller_name, caller_host) = (
        id_name(caller).to_string(),
        stored_host(sess, caller).await?,
    );
    if word(0, "create") && word(1, "role") {
        return Ok(Error::SpecificAccessDenied("CREATE USER, CREATE ROLE"));
    }
    if word(0, "drop") && word(1, "role") {
        return Ok(Error::SpecificAccessDenied("CREATE USER, DROP ROLE"));
    }
    if word(0, "set") && word(1, "password") {
        let target = if word(2, "for") {
            parse_account(toks, 3).map(|(name, host, _)| account_id(&name, &host))
        } else {
            None
        };
        return Ok(match target {
            Some(id) if id != caller => {
                Error::DbAccessDenied(caller_name, caller_host, "mysql".into())
            }
            _ => Error::Query("access denied: SET PASSWORD requires ADMIN privilege".into()),
        });
    }
    if !(word(0, "grant") || word(0, "revoke")) {
        return Ok(generic());
    }
    let Some(on) = toks.iter().position(|t| t.is_word("on")) else {
        return Ok(Error::SpecificAccessDenied("WITH ADMIN, ROLE_ADMIN, SUPER"));
    };
    let sep = if word(0, "grant") { "to" } else { "from" };
    let end = toks
        .iter()
        .rposition(|t| t.is_word(sep))
        .filter(|&end| end > on)
        .unwrap_or(toks.len());
    let object: String = toks[on + 1..end]
        .iter()
        .map(|t| match t {
            Tok::Word(w) | Tok::Str(w) => w.clone(),
            Tok::Sym(c) => c.to_string(),
        })
        .collect();
    if object == "*" || object == "*.*" {
        return Ok(Error::AccessDeniedGlobalGrant(caller_name, caller_host));
    }
    if let Some(database) = object.strip_suffix(".*") {
        return Ok(Error::DbAccessDenied(
            caller_name,
            caller_host,
            database.into(),
        ));
    }
    let table = object.rsplit('.').next().unwrap_or(&object).to_string();
    // The privileges named, as MySQL orders them.
    let mut named: Vec<&str> = Vec::new();
    let mut i = 1;
    while i < on {
        let next = |kw: &str| toks.get(i + 1).is_some_and(|t| t.is_word(kw));
        match &toks[i] {
            Tok::Word(w) if w.eq_ignore_ascii_case("all") => {
                named.extend(TABLE_PRIVILEGE_ORDER.iter().map(|(name, _)| *name));
            }
            Tok::Word(w) if w.eq_ignore_ascii_case("create") && next("view") => {
                named.push("CREATE VIEW");
                i += 1;
            }
            Tok::Word(w) if w.eq_ignore_ascii_case("show") && next("view") => {
                named.push("SHOW VIEW");
                i += 1;
            }
            Tok::Word(w) => {
                if let Some((name, _)) = TABLE_PRIVILEGE_ORDER
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(w))
                {
                    named.push(name);
                }
            }
            Tok::Sym('(') => {
                // A column list: skip it.
                while i < on && !matches!(toks[i], Tok::Sym(')')) {
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let held = if caller.is_empty() {
        0
    } else {
        let stored = crate::mysql_grant_scope(sql, sess, sep).ok().flatten();
        match stored {
            Some(stored) => effective_table_privset(sess, caller, &stored).await?,
            None => 0,
        }
    };
    let missing: Vec<&str> = TABLE_PRIVILEGE_ORDER
        .iter()
        .filter(|(name, bit)| *name == "GRANT" || (named.contains(name) && held & bit == 0))
        .map(|(name, _)| *name)
        .collect();
    Ok(table_denied(sess, caller, &missing.join(", "), &table))
}

/// How an account is shown with its host: `` `name`@`host` ``, `%` for a
/// user.
pub(crate) fn quoted_account(name: &str, host: &str) -> String {
    format!(
        "`{}`@`{}`",
        name.replace('`', "``"),
        host.replace('`', "``")
    )
}

/// Enforce the password strength policy on a new password. Configurable via env:
/// `ELYRASQL_PASSWORD_POLICY=off` disables it; `ELYRASQL_PASSWORD_MIN_LEN`
/// (default 8) sets the minimum length; `ELYRASQL_PASSWORD_REQUIRE_MIXED`
/// (default true) requires at least one letter and one digit.
pub fn check_password_policy(pw: &str) -> Result<()> {
    if std::env::var("ELYRASQL_PASSWORD_POLICY")
        .map(|v| v.eq_ignore_ascii_case("off"))
        .unwrap_or(false)
    {
        return Ok(());
    }
    let min_len: usize = std::env::var("ELYRASQL_PASSWORD_MIN_LEN")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    if pw.chars().count() < min_len {
        return Err(Error::Query(format!(
            "password does not meet policy: minimum length is {min_len} \
             (set ELYRASQL_PASSWORD_POLICY=off to disable)"
        )));
    }
    let require_mixed = std::env::var("ELYRASQL_PASSWORD_REQUIRE_MIXED")
        .map(|v| !v.eq_ignore_ascii_case("false") && v != "0")
        .unwrap_or(true);
    if require_mixed {
        let has_letter = pw.chars().any(|c| c.is_alphabetic());
        let has_digit = pw.chars().any(|c| c.is_ascii_digit());
        if !(has_letter && has_digit) {
            return Err(Error::Query(
                "password does not meet policy: must contain both letters and digits \
                 (set ELYRASQL_PASSWORD_REQUIRE_MIXED=false to relax)"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Whether `sql` is `SHOW GRANTS ...` or `SHOW CREATE USER ...`, the account
/// statements that only read: by its first words, so `SHOW GRANTS;`, `SHOW
/// GRANTS FOR u;` and comments are, and `SHOW GRANTSX` is not.
pub(crate) fn is_account_show(sql: &str) -> bool {
    let words = crate::sqllex::leading_words(sql, 3);
    let word = |i: usize| words.get(i).map(String::as_str);
    word(0) == Some("show")
        && (word(1) == Some("grants") || (word(1) == Some("create") && word(2) == Some("user")))
}

/// True if `sql` begins a user-management statement we handle, by its first
/// words: comments, a tab or a newline between them, and a `;` after them
/// change nothing.
pub fn is_user_stmt(sql: &str) -> bool {
    let words = crate::sqllex::leading_words(sql, 2);
    let first = words.first().map(String::as_str).unwrap_or("");
    let second = words.get(1).map(String::as_str).unwrap_or("");
    match (first, second) {
        ("create" | "drop", "user" | "role")
        | ("alter" | "rename", "user")
        | ("set", "password")
        | ("show", "grants") => true,
        ("show", "create") => is_account_show(sql),
        // `GRANT 'r' TO u`: the literal is no word, `TO` is the second.
        ("grant" | "revoke", second) => !second.is_empty(),
        _ => false,
    }
}

// Enforcement reads go through `schemacache`: every `SELECT ... FROM` checks
// the user's global privileges, and every write by a non-admin user its table
// grants. GRANT, REVOKE and the other account statements read fresh.

/// Whether `user` is a stored account (created with `CREATE USER`, or a role),
/// rather than one configured at startup.
pub async fn is_stored_account(sess: &Session, user: &str) -> Result<bool> {
    if gone(sess, user) {
        return Ok(false);
    }
    Ok(crate::schemacache::get(sess, user_key(user))
        .await?
        .is_some())
}

/// A user's per-column SELECT grants on `table`. `None` means the user is not
/// column-restricted on this table (no column grants); `Some(cols)` restricts
/// reads to exactly those columns.
pub async fn column_grants(sess: &Session, user: &str, table: &str) -> Result<Option<Vec<String>>> {
    if user.is_empty() || gone(sess, user) {
        return Ok(None);
    }
    let prefix = elyra_core::users::col_grant_prefix(user, table);
    let mut columns = scan_column_grants(sess, &prefix).await?;
    for role in roles_of(sess, user).await? {
        let role_prefix = elyra_core::users::col_grant_prefix(&role, table);
        columns.extend(scan_column_grants(sess, &role_prefix).await?);
    }
    if columns.is_empty() {
        return Ok(None);
    }
    columns.sort_unstable();
    columns.dedup();
    Ok(Some(columns))
}

async fn scan_column_grants(sess: &Session, prefix: &[u8]) -> Result<Vec<String>> {
    Ok(crate::schemacache::keys(sess, prefix)
        .await?
        .iter()
        .map(|key| String::from_utf8_lossy(&key[prefix.len()..]).into_owned())
        .collect())
}

/// The roles of `user` that count in privilege checks on this session: the
/// session's active roles (see [`Session::role_selection`]) that are still
/// granted to it. A role granted after they were activated -- at login or by
/// `SET ROLE` -- does not count until `SET ROLE` or a new login activates it;
/// one revoked since counts no longer.
pub async fn roles_of(sess: &Session, user: &str) -> Result<Vec<String>> {
    let granted = granted_role_ids(sess, user).await?;
    Ok(match sess.role_selection(user) {
        RoleSelection::All => granted.into_iter().map(|role| role.0).collect(),
        RoleSelection::Only(active) => granted
            .into_iter()
            .filter(|role| active.contains(role))
            .map(|role| role.0)
            .collect(),
    })
}

/// The ids of the roles granted (directly) to `user`. A membership in a role that no
/// longer exists is skipped: before 1.12.10, `DROP ROLE` left its members'
/// memberships (and its grants) behind, and they kept working.
pub async fn granted_roles(sess: &Session, user: &str) -> Result<Vec<String>> {
    Ok(granted_role_ids(sess, user)
        .await?
        .into_iter()
        .map(|role| role.0)
        .collect())
}

/// The roles granted (directly) to `user`, as `(id, host)`, sorted: the
/// role's id ([`account_id`]; its name is [`id_name`] of it) and its host.
pub async fn granted_role_ids(sess: &Session, user: &str) -> Result<Vec<(String, String)>> {
    if gone(sess, user) {
        return Ok(Vec::new());
    }
    let prefix = role_member_prefix(user);
    let mut roles = Vec::new();
    for key in crate::schemacache::keys(sess, &prefix).await?.iter() {
        let role = String::from_utf8_lossy(&key[prefix.len()..]).into_owned();
        if let Some(marker) = crate::schemacache::get(sess, role_flag_key(&role)).await? {
            if crate::schemacache::get(sess, user_key(&role))
                .await?
                .is_some()
            {
                let host = elyra_core::users::decode_role_host(&marker);
                roles.push((role, host));
            }
        }
    }
    roles.sort();
    Ok(roles)
}

/// Every key stored under an account's id: the account, its role marker, its
/// global, table and column grants, the roles granted to it, and its membership
/// in other accounts as a role. Dropping an account deletes all of them, so
/// nothing it was granted outlives it and an account created later under the
/// same name starts with nothing.
pub(crate) async fn account_keys(sess: &Session, name: &str) -> Result<Vec<Vec<u8>>> {
    let mut keys = vec![
        user_key(name),
        role_flag_key(name),
        elyra_core::users::ugrant_key(name),
        elyra_core::users::account_lock_key(name),
        elyra_core::users::account_instance_key(name),
    ];
    for prefix in [
        table_grant_prefix(name),
        elyra_core::users::routine_grant_prefix(name),
        format!("sys::colgrant::{name}::").into_bytes(),
        role_member_prefix(name),
        default_role_prefix(name),
    ] {
        keys.extend(scan_keys(sess, prefix).await?);
    }
    for others in [
        b"sys::rolemember::".to_vec(),
        b"sys::defaultrole::".to_vec(),
    ] {
        for key in scan_keys(sess, others.clone()).await? {
            let rest = String::from_utf8_lossy(&key[others.len()..]);
            if rest.split_once("::").is_some_and(|(_, role)| role == name) {
                keys.push(key);
            }
        }
    }
    Ok(keys)
}

pub(crate) async fn scan_keys(sess: &Session, prefix: Vec<u8>) -> Result<Vec<Vec<u8>>> {
    let mut keys = Vec::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let batch = sess.scan_batch(prefix.clone(), after.clone(), 512).await?;
        keys.extend(batch.iter().map(|(k, _)| k.clone()));
        after = batch.last().map(|(k, _)| k.clone());
        if batch.len() < 512 {
            break;
        }
    }
    Ok(keys)
}

/// What a version before 1.12.10 may have left under the name of an account
/// that no longer exists, minus the keys `puts` is about to write. Deleted when
/// an account of that name is created.
async fn stale_account_keys(
    sess: &Session,
    name: &str,
    puts: &[(Vec<u8>, Vec<u8>)],
) -> Result<Vec<Vec<u8>>> {
    Ok(account_keys(sess, name)
        .await?
        .into_iter()
        .filter(|k| !puts.iter().any(|(p, _)| p == k))
        .collect())
}

/// A principal's own global tier from its stored record: `None` without
/// one -- an account configured at startup, or one that was dropped.
async fn stored_privilege(sess: &Session, name: &str) -> Result<Option<Privilege>> {
    if gone(sess, name) {
        return Ok(None);
    }
    Ok(crate::schemacache::get(sess, user_key(name))
        .await?
        .and_then(|b| decode_user(&b))
        .map(|r| r.privilege))
}

/// A principal's own global privilege (`Read`, the lowest tier, if it has
/// no record: what a tier of `Read` lets it read is its privilege set's
/// SELECT, which it does not have).
async fn own_privilege(sess: &Session, name: &str) -> Result<Privilege> {
    Ok(stored_privilege(sess, name)
        .await?
        .unwrap_or(Privilege::Read))
}

/// Effective global privilege of `user`: their own level raised by every role
/// granted to them.
pub async fn effective_global(sess: &Session, user: &str) -> Result<Privilege> {
    let mut p = own_privilege(sess, user).await?;
    for role in roles_of(sess, user).await? {
        p = p.max(own_privilege(sess, &role).await?);
    }
    Ok(p)
}

/// A principal's own grant on one table as a coarse tier (`Read` default).
/// Per-table grants are now stored as a 4-byte flag set; a 1-byte value is a
/// legacy tier encoding.
async fn own_table_grant(sess: &Session, name: &str, table: &str) -> Result<Privilege> {
    if gone(sess, name) {
        return Ok(Privilege::Read);
    }
    Ok(
        match crate::schemacache::get(sess, table_grant_key(name, table)).await? {
            Some(b) if b.len() == 4 => {
                elyra_core::users::tier_from_privset(elyra_core::users::decode_privset(&b))
            }
            Some(b) => decode_privilege(&b).unwrap_or(Privilege::Read),
            None => Privilege::Read,
        },
    )
}

/// Effective per-table privilege of `user` on `table`, including roles.
pub async fn effective_table_grant(sess: &Session, user: &str, table: &str) -> Result<Privilege> {
    let mut p = own_table_grant(sess, user, table).await?;
    for role in roles_of(sess, user).await? {
        p = p.max(own_table_grant(sess, &role, table).await?);
    }
    Ok(p)
}

// --- Fine-grained (per-privilege) accessors --------------------------------
//
// The coarse `effective_*` helpers above collapse grants to a Read/Write/Admin
// tier for the fast-path gate. These return the exact privilege flag set so
// enforcement can require the *specific* privilege (e.g. INSERT vs UPDATE),
// closing the gap where any single write grant allowed every write action.

/// A principal's own global privilege flag set (migrating a legacy account that
/// only stored a coarse tier). Nothing without a stored record: the name of
/// an account that was dropped -- or of one configured at startup, which
/// reads everything by being one (`Engine::configured_account`), not by a
/// grant. It used to be the global SELECT of a `Read` tier, so a session
/// whose account was dropped read every table.
async fn own_global_privset(sess: &Session, name: &str) -> Result<u32> {
    if gone(sess, name) {
        return Ok(0);
    }
    match crate::schemacache::get(sess, elyra_core::users::ugrant_key(name)).await? {
        Some(b) => Ok(elyra_core::users::decode_global_privset(&b)),
        None => Ok(stored_privilege(sess, name)
            .await?
            .map_or(0, elyra_core::users::privset_from_tier)),
    }
}

/// A principal's own per-table grant flag set (0 if none). Migrates the legacy
/// single-byte tier encoding to a flag set.
async fn own_table_privset(sess: &Session, name: &str, table: &str) -> Result<u32> {
    if gone(sess, name) {
        return Ok(0);
    }
    match crate::schemacache::get(sess, table_grant_key(name, table)).await? {
        Some(b) if b.len() == 4 => Ok(elyra_core::users::decode_privset(&b)),
        Some(b) => Ok(elyra_core::users::privset_from_tier(
            decode_privilege(&b).unwrap_or(Privilege::Read),
        )),
        None => Ok(0),
    }
}

/// Effective global privilege flag set of `user`, unioned across their roles.
pub async fn effective_global_privset(sess: &Session, user: &str) -> Result<u32> {
    let mut bits = own_global_privset(sess, user).await?;
    for role in roles_of(sess, user).await? {
        bits |= own_global_privset(sess, &role).await?;
    }
    Ok(bits)
}

/// The privileges `user` holds on `table` through table grants alone --
/// their own and their roles' -- without the global set.
pub async fn table_grant_privset(sess: &Session, user: &str, table: &str) -> Result<u32> {
    let mut bits = own_table_privset(sess, user, table).await?;
    for role in roles_of(sess, user).await? {
        bits |= own_table_privset(sess, &role, table).await?;
    }
    Ok(bits)
}

/// Effective privilege flag set of `user` on `table`: their global set unioned
/// with the per-table grant, both including grants inherited from roles.
pub async fn effective_table_privset(sess: &Session, user: &str, table: &str) -> Result<u32> {
    let mut bits = effective_global_privset(sess, user).await?;
    bits |= own_table_privset(sess, user, table).await?;
    for role in roles_of(sess, user).await? {
        bits |= own_table_privset(sess, &role, table).await?;
    }
    Ok(bits)
}

/// The privileges `user` holds on `table` to change what it is, and the
/// others with them: see [`elyra_core::users::definition_privset`]. A grant an
/// old version stored as a tier (`write`) gave none of these.
pub(crate) async fn definition_privset(sess: &Session, user: &str, table: &str) -> Result<u32> {
    let mut principals = roles_of(sess, user).await?;
    principals.push(user.to_string());
    let mut bits = 0;
    for name in principals {
        if gone(sess, &name) {
            continue;
        }
        let global = crate::schemacache::get(sess, elyra_core::users::ugrant_key(&name)).await?;
        bits |= global.map_or(0, |b| elyra_core::users::definition_privset(&b));
        let own = crate::schemacache::get(sess, table_grant_key(&name, table)).await?;
        bits |= own
            .filter(|b| b.len() == 4)
            .map_or(0, |b| elyra_core::users::definition_privset(&b));
    }
    Ok(bits)
}

/// Held by each statement that reads accounts or grants and writes what it
/// made of them. One at a time: a GRANT that read an account before a RENAME
/// USER or DROP USER of it and wrote after would put it back, and a RENAME
/// USER would carry over a grant revoked meanwhile. The grants on a routine
/// change with it too, when it is created and dropped.
pub(crate) fn changes() -> &'static tokio::sync::Mutex<()> {
    static CHANGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &CHANGES
}

/// Run one account statement for `caller` (empty: the server itself),
/// holding `privilege`.
///
/// `reads_all`: the caller is an account stored nowhere, which reads every
/// table (and so every account's grants). `startup`: the server's accounts
/// that are stored nowhere, whose names no stored user may take.
pub async fn execute(
    sql: &str,
    sess: &Session,
    caller: &str,
    privilege: Privilege,
    reads_all: bool,
    startup: &crate::StartupAccounts,
) -> Result<QueryResult> {
    let toks = tokenize(sql);

    // SHOW CREATE USER, SHOW GRANTS [FOR user] — readable; others require
    // Admin.
    if toks.first().map(|t| t.is_word("show")).unwrap_or(false) {
        if toks.get(1).is_some_and(|t| t.is_word("create")) {
            return Box::pin(show_create_user(&toks, sess, caller, privilege, reads_all)).await;
        }
        return Box::pin(show_grants(
            &toks, sess, caller, privilege, reads_all, startup,
        ))
        .await;
    }

    // On a routine: an account with GRANT OPTION on it may grant what it has
    // of it, as in MySQL.
    let granting = toks.first().is_some_and(|t| t.is_word("grant"));
    if granting || toks.first().is_some_and(|t| t.is_word("revoke")) {
        if let Some(object) = crate::routinegrant::object(&toks) {
            let _change = changes().lock().await;
            let all = privilege >= Privilege::Admin;
            Box::pin(crate::routinegrant::grant_revoke(
                &toks, sess, object, granting, caller, all,
            ))
            .await?;
            return Ok(QueryResult::Affected(0));
        }
    }

    let revoke_all = crate::revokeall::accounts_at(&toks);
    if privilege < Privilege::Admin && revoke_all.is_some() {
        return Err(Error::SpecificAccessDenied("CREATE USER"));
    }
    if privilege < Privilege::Admin {
        return Err(Box::pin(account_statement_denied(sql, &toks, sess, caller)).await?);
    }

    let _change = changes().lock().await;

    if let Some(accounts) = revoke_all {
        Box::pin(crate::revokeall::execute(&toks, sess, accounts)).await?;
        return Ok(QueryResult::Affected(0));
    }

    // RENAME USER old TO new [, old TO new ...]
    if toks.first().is_some_and(|t| t.is_word("rename")) {
        return Box::pin(crate::renameuser::execute(&toks, sess, caller, startup)).await;
    }

    // CREATE ROLE [IF NOT EXISTS] name [, name ...]
    if toks.first().map(|t| t.is_word("create")).unwrap_or(false)
        && toks.get(1).map(|t| t.is_word("role")).unwrap_or(false)
    {
        let mut i = 2;
        let if_not_exists = toks.get(i).map(|t| t.is_word("if")).unwrap_or(false);
        if if_not_exists {
            i += 3; // IF NOT EXISTS
        }
        let mut puts = Vec::new();
        let mut deletes = Vec::new();
        let mut queued: Vec<String> = Vec::new();
        let mut skipped = Vec::new();
        let mut named = false;
        while let Some((name, host, j)) = parse_account(&toks, i) {
            named = true;
            i = j;
            // An existing account -- a role, or a user -- is never overwritten:
            // that used to replace a user's password and make them a role. All
            // or nothing, as in MySQL: an error writes none of the names. So
            // is an account already created by this statement: `CREATE ROLE
            // r, r` is MySQL's 1396 too. `'r'@'localhost'` and `'r'@'%'` are
            // two roles.
            if let Some(refused) = name_refused(&name) {
                return Err(refused);
            }
            // Every login by the name of an account configured at startup
            // uses that account, and a role by its name is granted to it:
            // `GRANT ALL ON *.* TO boot` would raise a read-only startup
            // account `boot`, and an empty role `root` would narrow `root`.
            if let Some(refused) = startup_name_refused("CREATE ROLE", &name, startup) {
                return Err(refused);
            }
            let id = account_id(&name, &host);
            if queued.contains(&id) || !account_free(sess, &name, &host).await? {
                if !if_not_exists {
                    return Err(Error::AccountOperation("CREATE ROLE", name, host));
                }
                skipped.push((name, host));
            } else {
                let name = id;
                // A role is a principal (empty password) plus a role marker.
                let rec = UserRecord {
                    digest: password_digest(b""),
                    privilege: Privilege::Read,
                };
                // Like a new user, a new role grants nothing until granted some.
                let role_puts = vec![
                    (user_key(&name), encode_user(&rec)),
                    (
                        role_flag_key(&name),
                        elyra_core::users::encode_role_host(&host),
                    ),
                    (
                        elyra_core::users::ugrant_key(&name),
                        elyra_core::users::encode_privset(0),
                    ),
                    (
                        elyra_core::users::account_instance_key(&name),
                        new_instance(),
                    ),
                ];
                deletes.extend(stale_account_keys(sess, &name, &role_puts).await?);
                puts.extend(role_puts);
                queued.push(name);
            }
            if matches!(toks.get(i), Some(Tok::Sym(','))) {
                i += 1;
            } else {
                break;
            }
        }
        if !named {
            return Err(Error::Parse("CREATE ROLE: expected a role name".into()));
        }
        sess.commit_write(puts, deletes).await?;
        skipped_notes(3163, "already exists", &skipped);
        return Ok(QueryResult::Affected(0));
    }

    // DROP ROLE [IF EXISTS] name [, name ...]
    if toks.first().map(|t| t.is_word("drop")).unwrap_or(false)
        && toks.get(1).map(|t| t.is_word("role")).unwrap_or(false)
    {
        return drop_accounts(&toks, sess, "DROP ROLE").await;
    }

    // Role membership: GRANT <role...> TO <user...>  /  REVOKE <role...> FROM
    // <user...> — distinguished from privilege grants by the absence of ON.
    let has_on = toks.iter().any(|t| t.is_word("on"));
    if !has_on {
        if toks.first().map(|t| t.is_word("grant")).unwrap_or(false) {
            return role_membership(&toks, sess, true).await;
        }
        if toks.first().map(|t| t.is_word("revoke")).unwrap_or(false) {
            return role_membership(&toks, sess, false).await;
        }
    }

    // CREATE USER [IF NOT EXISTS] spec [IDENTIFIED ...] [, spec ...]
    if toks.first().map(|t| t.is_word("create")).unwrap_or(false) {
        let mut i = 2; // after CREATE USER
        let if_not_exists = toks.get(i).map(|t| t.is_word("if")).unwrap_or(false);
        if if_not_exists {
            i += 3; // IF NOT EXISTS
        }
        let mut puts = Vec::new();
        let mut deletes = Vec::new();
        let mut queued: Vec<String> = Vec::new();
        let mut created = Vec::new();
        let mut skipped = Vec::new();
        // Every account named, each with its own password. Only the first
        // used to be read: `CREATE USER a ..., b ...` answered OK without
        // creating `b`.
        loop {
            let (name, host, j) = parse_account(&toks, i)
                .ok_or_else(|| Error::Parse("CREATE USER: expected a user name".into()))?;
            // IDENTIFIED ... (none: no password), read up to this account's
            // end: the scan for BY used to run on into the next account's.
            let (credential, j) = parse_identified(&toks, j)?;
            let credential = credential.unwrap_or(Credential::Password(String::new()));
            i = j;
            // All or nothing, as in MySQL: an existing account, or one this
            // statement already names (`CREATE USER u, u`: 1396), writes none.
            // `'u'@'localhost'` and `'u'@'%'` are two accounts.
            if let Some(refused) = name_refused(&name) {
                return Err(refused);
            }
            // Every login by the name of an account configured at startup
            // uses that account, on any host: a stored one by its name would
            // never log in, and its grants and lock would be the startup
            // account's. ElyraSQL's own; MySQL has no such accounts.
            if let Some(refused) = startup_name_refused("CREATE USER", &name, startup) {
                return Err(refused);
            }
            let id = account_id(&name, &host);
            if queued.contains(&id) || !account_free(sess, &name, &host).await? {
                // An existing account is left as it is, password included.
                if !if_not_exists {
                    return Err(Error::AccountOperation("CREATE USER", name, host));
                }
                skipped.push((name, host));
            } else {
                let called = name;
                let name = id;
                let rec = UserRecord {
                    digest: credential.digest()?,
                    privilege: Privilege::Read,
                };
                // A new account has no privileges until granted some (MySQL's
                // USAGE): an explicit empty set. An account created before
                // this has none stored and keeps the global SELECT that used
                // to be the default.
                let account_puts = vec![
                    (user_key(&name), encode_user(&rec)),
                    (
                        elyra_core::users::ugrant_key(&name),
                        elyra_core::users::encode_privset(0),
                    ),
                    (
                        elyra_core::users::account_instance_key(&name),
                        new_instance(),
                    ),
                ];
                deletes.extend(stale_account_keys(sess, &name, &account_puts).await?);
                puts.extend(account_puts);
                queued.push(name);
                created.push((called, host));
            }
            if matches!(toks.get(i), Some(Tok::Sym(','))) {
                i += 1;
            } else {
                break;
            }
        }
        // The options apply to every account the statement creates.
        if parse_account_options(&toks, i)? == Some(true) {
            for id in &queued {
                puts.push((elyra_core::users::account_lock_key(id), vec![1]));
            }
        }
        sess.commit_write(puts, deletes).await?;
        crate::runas::warn_definers(sess, created).await?;
        skipped_notes(3163, "already exists", &skipped);
        return Ok(QueryResult::Affected(0));
    }

    // DROP USER [IF EXISTS] spec [, spec ...]
    if toks.first().map(|t| t.is_word("drop")).unwrap_or(false) {
        return drop_accounts(&toks, sess, "DROP USER").await;
    }

    // ALTER USER spec [IDENTIFIED ...] [, spec ...] [options]
    if toks.first().map(|t| t.is_word("alter")).unwrap_or(false) {
        return alter_user(&toks, sess).await;
    }
    // SET PASSWORD FOR spec = 'pw'
    if toks.first().map(|t| t.is_word("set")).unwrap_or(false) {
        return set_password(&toks, sess).await;
    }

    // GRANT / REVOKE
    if toks.first().map(|t| t.is_word("grant")).unwrap_or(false) {
        return grant_revoke(sql, &toks, sess, true).await;
    }
    if toks.first().map(|t| t.is_word("revoke")).unwrap_or(false) {
        return grant_revoke(sql, &toks, sess, false).await;
    }

    Err(Error::Parse("unsupported user-management statement".into()))
}

/// MySQL's notes for the accounts an `IF [NOT] EXISTS` passed over: 3163
/// "already exists", 3162 "does not exist".
fn skipped_notes(code: u16, what: &str, accounts: &[(String, String)]) {
    for (name, host) in accounts {
        crate::diag::note(code, || {
            format!("Authorization ID '{name}'@'{host}' {what}.")
        });
    }
}

/// `DROP ROLE|USER [IF EXISTS] name [, name ...]`: all or nothing, as in
/// MySQL -- an error drops none of the names. A name dropped earlier in the
/// statement no longer exists: `DROP USER u, u` is MySQL's 1396, where it
/// used to answer OK.
async fn drop_accounts(toks: &[Tok], sess: &Session, op: &'static str) -> Result<QueryResult> {
    let mut i = 2;
    let if_exists = toks.get(i).map(|t| t.is_word("if")).unwrap_or(false);
    if if_exists {
        i += 2; // IF EXISTS
    }
    let mut deletes = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut gone = Vec::new();
    let mut skipped = Vec::new();
    let mut named = false;
    while let Some((name, host, j)) = parse_account(toks, i) {
        named = true;
        i = j;
        match resolve_account(sess, &name, &host).await? {
            Some(id) if !dropped.contains(&id) => {
                deletes.extend(account_keys(sess, &id).await?);
                dropped.push(id);
                gone.push((name, host));
            }
            _ => {
                if !if_exists {
                    return Err(Error::AccountOperation(op, name, host));
                }
                skipped.push((name, host));
            }
        }
        if matches!(toks.get(i), Some(Tok::Sym(','))) {
            i += 1;
        } else {
            break;
        }
    }
    if !named {
        let what = if op == "DROP ROLE" { "role" } else { "user" };
        return Err(Error::Parse(format!("{op}: expected a {what} name")));
    }
    sess.commit_write(vec![], deletes).await?;
    crate::runas::warn_definers(sess, gone).await?;
    skipped_notes(3162, "does not exist", &skipped);
    Ok(QueryResult::Affected(0))
}

/// `ALTER USER [IF EXISTS] spec [IDENTIFIED ...] [, spec ...] [options]`:
/// each account's password, and `ACCOUNT LOCK` / `UNLOCK` for all of them.
/// All or nothing, as in MySQL: an account that does not exist is 1396 and
/// changes none (`IF EXISTS`: note 3162, and the others change). Only the
/// first account used to change.
async fn alter_user(toks: &[Tok], sess: &Session) -> Result<QueryResult> {
    let mut i = 2;
    let if_exists = toks.get(i).is_some_and(|t| t.is_word("if"))
        && toks.get(i + 1).is_some_and(|t| t.is_word("exists"));
    if if_exists {
        i += 2;
    }
    let mut specs = Vec::new();
    loop {
        let (name, host, j) = parse_account(toks, i)
            .ok_or_else(|| Error::Parse("ALTER USER: expected a user name".into()))?;
        let (credential, j) = parse_identified(toks, j)?;
        specs.push((name, host, credential));
        i = j;
        if matches!(toks.get(i), Some(Tok::Sym(','))) {
            i += 1;
        } else {
            break;
        }
    }
    let lock = parse_account_options(toks, i)?;
    let mut puts = Vec::new();
    let mut deletes = Vec::new();
    let mut skipped = Vec::new();
    for (name, host, credential) in specs {
        let Some(id) = resolve_account(sess, &name, &host).await? else {
            if if_exists {
                skipped.push((name, host));
                continue;
            }
            return Err(Error::AccountOperation("ALTER USER", name, host));
        };
        if let Some(credential) = credential {
            let bytes = sess
                .get(user_key(&id))
                .await?
                .ok_or_else(|| Error::Storage("corrupt user record".into()))?;
            let mut rec =
                decode_user(&bytes).ok_or_else(|| Error::Storage("corrupt user record".into()))?;
            rec.digest = credential.digest()?;
            puts.push((user_key(&id), encode_user(&rec)));
        }
        match lock {
            Some(true) => puts.push((elyra_core::users::account_lock_key(&id), vec![1])),
            Some(false) => deletes.push(elyra_core::users::account_lock_key(&id)),
            None => {}
        }
    }
    sess.commit_write(puts, deletes).await?;
    skipped_notes(3162, "does not exist", &skipped);
    Ok(QueryResult::Affected(0))
}

/// `SET PASSWORD FOR spec = 'pw'`. `TO RANDOM`, `REPLACE` and `RETAIN
/// CURRENT PASSWORD` are refused (1235); MySQL 5.7's `= PASSWORD('pw')` is
/// a syntax error, as in MySQL 8.4. They used to set the empty password, or
/// the first string anywhere after `=`.
async fn set_password(toks: &[Tok], sess: &Session) -> Result<QueryResult> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    if !word(2, "for") {
        return Err(Error::Query(
            "SET PASSWORD without FOR is not supported (specify FOR '<user>')".into(),
        ));
    }
    let (name, host, i) = parse_account(toks, 3)
        .ok_or_else(|| Error::Parse("SET PASSWORD FOR: expected a user name".into()))?;
    if word(i, "to") && word(i + 1, "random") {
        return Err(not_supported("SET PASSWORD ... TO RANDOM"));
    }
    if !matches!(toks.get(i), Some(Tok::Sym('='))) {
        return Err(syntax_near(toks, i));
    }
    let Some(Tok::Str(pw)) = toks.get(i + 1) else {
        return Err(syntax_near(toks, i + 1));
    };
    if word(i + 2, "replace") || word(i + 2, "retain") {
        return Err(not_supported("REPLACE or RETAIN CURRENT PASSWORD"));
    }
    if toks.len() > i + 2 {
        return Err(syntax_near(toks, i + 2));
    }
    // An account that does not exist is MySQL's 1133.
    let Some(id) = resolve_account(sess, &name, &host).await? else {
        return Err(Error::NoMatchingUser);
    };
    let bytes = sess
        .get(user_key(&id))
        .await?
        .ok_or_else(|| Error::Storage("corrupt user record".into()))?;
    let mut rec =
        decode_user(&bytes).ok_or_else(|| Error::Storage("corrupt user record".into()))?;
    rec.digest = Credential::Password(pw.clone()).digest()?;
    sess.commit_write(vec![(user_key(&id), encode_user(&rec))], vec![])
        .await?;
    Ok(QueryResult::Affected(0))
}

/// The second word of a privilege that has two, and is not the one its first
/// word names alone.
fn second_word(toks: &[Tok], i: usize) -> Option<&'static str> {
    let seconds: &[&'static str] = match &toks[i] {
        t if t.is_word("create") => &["ROUTINE", "VIEW", "USER", "ROLE", "TEMPORARY", "TABLESPACE"],
        t if t.is_word("alter") => &["ROUTINE"],
        t if t.is_word("drop") => &["ROLE"],
        _ => return None,
    };
    let next = toks.get(i + 1)?;
    seconds.iter().copied().find(|word| next.is_word(word))
}

async fn grant_revoke(sql: &str, toks: &[Tok], sess: &Session, grant: bool) -> Result<QueryResult> {
    // Collect action words up to ON, capturing any `ACTION(col, col)` column list
    // (per-column grants).
    let mut i = 1;
    let mut actions: Vec<String> = Vec::new();
    let mut cols: Vec<String> = Vec::new();
    while i < toks.len() && !toks[i].is_word("on") {
        match &toks[i] {
            // Two words, one privilege: `CREATE ROUTINE` is no CREATE.
            // Nor is `CREATE VIEW` or `DROP ROLE`, which give nothing here.
            Tok::Word(s) if second_word(toks, i).is_some() => {
                let second = second_word(toks, i).unwrap_or_default();
                actions.push(format!("{s} {second}"));
                i += if second == "TEMPORARY" { 2 } else { 1 };
            }
            Tok::Word(s) => actions.push(s.clone()),
            Tok::Sym('(') => {
                i += 1;
                while i < toks.len() && !matches!(toks[i], Tok::Sym(')')) {
                    if let Tok::Word(s) | Tok::Str(s) = &toks[i] {
                        cols.push(s.clone());
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    // Parse the object clause (ON <obj>). `*`/`*.*`/`db.*` → global; otherwise
    // the last dotted component names a specific table (scoped grant).
    let sep = if grant { "to" } else { "from" };
    if i < toks.len() && toks[i].is_word("on") {
        i += 1;
        while i < toks.len() && !toks[i].is_word(sep) {
            i += 1;
        }
    }
    let scoped_table = crate::mysql_grant_scope(sql, sess, sep)?;
    if scoped_table.is_some() {
        // MySQL has no routine privilege on a table; stored, it would be
        // shown and give nothing.
        let on_table = elyra_core::users::privset_from_actions(
            actions.iter().filter(|a| !a.eq_ignore_ascii_case("all")),
        );
        if on_table & elyra_core::users::priv_bits::ROUTINE != 0 {
            return Err(Error::Raised(
                1144,
                "Illegal GRANT/REVOKE command; please consult the manual to see which privileges can be used"
                    .into(),
            ));
        }
    }
    while i < toks.len() && !toks[i].is_word(sep) {
        i += 1;
    }
    if i >= toks.len() {
        return Err(Error::Parse(format!(
            "{} requires {} <user>",
            if grant { "GRANT" } else { "REVOKE" },
            sep.to_uppercase()
        )));
    }
    i += 1; // past TO/FROM

    let level = privilege_from_actions(&actions);

    // Apply to each grantee.
    let mut applied = 0u64;
    while let Some((name, host, j)) = parse_account(toks, i) {
        // An account that does not exist: MySQL's 1410 for GRANT (which
        // creates none), 1141 for REVOKE.
        let missing = || {
            if grant {
                Error::GrantCreatesUser
            } else {
                Error::NoSuchGrant(name.clone(), host.clone())
            }
        };
        let Some(id) = resolve_account(sess, &name, &host).await? else {
            return Err(missing());
        };
        let Some(bytes) = sess.get(user_key(&id)).await? else {
            return Err(missing());
        };
        let name = id;
        if let (Some(table), false) = (&scoped_table, cols.is_empty()) {
            // Per-column grant: SELECT(col, ...) ON table.
            let mut puts = Vec::new();
            let mut dels = Vec::new();
            let stored_columns = if grant {
                Vec::new()
            } else {
                column_grants(sess, &name, table).await?.unwrap_or_default()
            };
            for col in &cols {
                if grant {
                    let key = elyra_core::users::col_grant_key(&name, table, col);
                    puts.push((key, encode_privilege(Privilege::Read)));
                } else {
                    dels.extend(
                        stored_columns
                            .iter()
                            .filter(|stored| predicate::identifier_eq(stored, col))
                            .map(|stored| elyra_core::users::col_grant_key(&name, table, stored)),
                    );
                }
            }
            sess.commit_write(puts, dels).await?;
            applied += 1;
            i = j;
            if matches!(toks.get(i), Some(Tok::Sym(','))) {
                i += 1;
                continue;
            } else {
                break;
            }
        }
        if let Some(table) = &scoped_table {
            // Per-table grant stored as a flag set (like the global one), so
            // REVOKE removes only the named privileges and enforcement can check
            // the specific privilege. Migrates a legacy single-byte tier value.
            let _ = level; // coarse tier no longer stored per table
            let key = table_grant_key(&name, table);
            let current = match sess.get(key.clone()).await? {
                Some(b) if b.len() == 4 => elyra_core::users::raw_privset(&b),
                Some(b) => elyra_core::users::privset_from_tier(
                    decode_privilege(&b).unwrap_or(Privilege::Read),
                ),
                None => 0,
            };
            let delta = elyra_core::users::privset_from_actions(&actions)
                & elyra_core::users::priv_bits::TABLE_ALL;
            let flags = elyra_core::users::change_privset(current, delta, grant);
            if !grant && flags == 0 {
                sess.commit_write(vec![], vec![key]).await?;
            } else {
                sess.commit_write(
                    vec![(key, elyra_core::users::encode_privset(flags))],
                    vec![],
                )
                .await?;
            }
            applied += 1;
            i = j;
            if matches!(toks.get(i), Some(Tok::Sym(','))) {
                i += 1;
                continue;
            } else {
                break;
            }
        }
        let mut rec =
            decode_user(&bytes).ok_or_else(|| Error::Storage("corrupt user record".into()))?;
        // Global privileges are tracked as a flag set, so REVOKE removes only the
        // named privileges (set difference) instead of collapsing the account to
        // Read. The coarse tier stored in the user record is derived from the
        // resulting set for enforcement and backward compatibility.
        let ugkey = elyra_core::users::ugrant_key(&name);
        let current = match sess.get(ugkey.clone()).await? {
            Some(b) => {
                elyra_core::users::decode_global_privset(&b) | elyra_core::users::raw_privset(&b)
            }
            // Account created before per-privilege tracking: migrate its tier.
            None => elyra_core::users::privset_from_tier(rec.privilege),
        };
        let delta = elyra_core::users::privset_from_actions(&actions);
        let flags = elyra_core::users::change_privset(current, delta, grant);
        rec.privilege = elyra_core::users::tier_from_privset(flags);
        sess.commit_write(
            vec![
                (ugkey, elyra_core::users::encode_global_privset(flags)),
                (user_key(&name), encode_user(&rec)),
            ],
            vec![],
        )
        .await?;
        applied += 1;
        i = j;
        if matches!(toks.get(i), Some(Tok::Sym(','))) {
            i += 1;
        } else {
            break;
        }
    }
    if applied == 0 {
        return Err(Error::Parse("no grantee specified".into()));
    }
    Ok(QueryResult::Affected(0))
}

/// GRANT role[, role] TO user[, user]  /  REVOKE role[, role] FROM user[, user].
///
/// A role is named as `r` or `'r'@'host'` (`%` when no host is given), and
/// must be the role of that name and host: anything else is 3523, as in
/// MySQL. So is a grantee that does not exist.
async fn role_membership(toks: &[Tok], sess: &Session, grant: bool) -> Result<QueryResult> {
    let sep = if grant { "to" } else { "from" };
    let usage = || {
        Error::Parse(format!(
            "{} <role> {} <user>",
            if grant { "GRANT" } else { "REVOKE" },
            sep.to_uppercase()
        ))
    };
    // Roles named between the verb and TO/FROM.
    let mut i = 1;
    let mut roles: Vec<(String, String)> = Vec::new();
    loop {
        if toks.get(i).is_some_and(|t| t.is_word(sep)) {
            return Err(usage());
        }
        let Some((name, host, next)) = parse_account(toks, i) else {
            return Err(usage());
        };
        roles.push((name, host));
        i = next;
        match toks.get(i) {
            Some(Tok::Sym(',')) => i += 1,
            Some(t) if t.is_word(sep) => break,
            _ => return Err(usage()),
        }
    }
    i += 1; // past TO/FROM
            // Each role's id: it must be a role, with that host.
    let mut role_ids = Vec::with_capacity(roles.len());
    for (name, host) in &roles {
        match resolve_account(sess, name, host).await? {
            Some(id) if stored_role_host(sess, &id).await?.is_some() => role_ids.push(id),
            _ => return Err(Error::UnknownAuthId(name.clone(), host.clone())),
        }
    }
    let mut puts = Vec::new();
    let mut deletes = Vec::new();
    let mut applied = 0u64;
    while let Some((user, host, j)) = parse_account(toks, i) {
        let Some(user) = resolve_account(sess, &user, &host).await? else {
            return Err(Error::UnknownAuthId(user, host));
        };
        for r in &role_ids {
            if grant {
                puts.push((role_member_key(&user, r), vec![1]));
            } else {
                deletes.push(role_member_key(&user, r));
                // A revoked role is no default role either, as in MySQL:
                // granted again, it is not one until SET DEFAULT ROLE says so.
                deletes.push(default_role_key(&user, r));
            }
        }
        applied += 1;
        i = j;
        if matches!(toks.get(i), Some(Tok::Sym(','))) {
            i += 1;
        } else {
            break;
        }
    }
    if applied == 0 {
        return Err(Error::Parse(
            "role membership: expected roles and users".into(),
        ));
    }
    sess.commit_write(puts, deletes).await?;
    Ok(QueryResult::Affected(0))
}

/// The index after `CURRENT_USER` or `CURRENT_USER()` at `i`, if it is there.
pub(crate) fn current_user_at(toks: &[Tok], i: usize) -> Option<usize> {
    if !toks.get(i)?.is_word("current_user") {
        return None;
    }
    let parentheses = matches!(toks.get(i + 1), Some(Tok::Sym('(')))
        && matches!(toks.get(i + 2), Some(Tok::Sym(')')));
    Some(if parentheses { i + 3 } else { i + 1 })
}

/// `SHOW CREATE USER {user | CURRENT_USER[()]}`: the `CREATE USER` that makes
/// the account, as MySQL 8.4.3 writes it. The password is ElyraSQL's own,
/// a `mysql_native_password` hash, which its `CREATE USER` takes back.
///
/// An account may ask for itself; for another -- one that does not exist
/// included -- MySQL asks SELECT on its `mysql` schema (1044), here a global
/// SELECT, as `mysql.user` does: ADMIN alone is not enough in either. MySQL
/// shows the hash to an account with that SELECT and `<secret>` to one that
/// asks for itself without it. ElyraSQL also asks ADMIN for the hash, which
/// no statement showed before (`mysql.user.authentication_string` is empty):
/// an account that may only read every table does not get a hash to crack. On
/// a read-only node an account configured at startup sees `<secret>` too.
async fn show_create_user(
    toks: &[Tok],
    sess: &Session,
    caller: &str,
    privilege: Privilege,
    reads_all: bool,
) -> Result<QueryResult> {
    let i = 3; // after SHOW CREATE USER
    let (name, host, target, end) = match current_user_at(toks, i) {
        Some(end) => {
            let host = stored_host(sess, caller).await?;
            let target = Some(caller.to_string());
            (id_name(caller).to_string(), host, target, end)
        }
        None => {
            let (name, host, end) = parse_account(toks, i).ok_or_else(|| syntax_near(toks, i))?;
            let target = resolve_account(sess, &name, &host).await?;
            (name, host, target, end)
        }
    };
    if end != toks.len() {
        return Err(syntax_near(toks, end));
    }
    let own = !caller.is_empty()
        && (target.as_deref() == Some(caller) || account_id(&name, &host) == caller);
    let reads_accounts = caller.is_empty()
        || reads_all
        || effective_global_privset(sess, caller).await? & elyra_core::users::priv_bits::SELECT
            != 0;
    if !own && !reads_accounts {
        return Err(Error::DbAccessDenied(
            id_name(caller).to_string(),
            stored_host(sess, caller).await?,
            "mysql".into(),
        ));
    }
    let failed = || Error::AccountOperation("SHOW CREATE USER", name.clone(), host.clone());
    // A session's own account found gone is no account: not the one created
    // again under its name.
    let id = target.filter(|id| !gone(sess, id)).ok_or_else(failed)?;
    let record = sess
        .get(user_key(&id))
        .await?
        .and_then(|bytes| decode_user(&bytes))
        .ok_or_else(failed)?;
    let shows_hash = reads_accounts
        && (privilege >= Privilege::Admin
            || (!caller.is_empty() && effective_global(sess, caller).await? >= Privilege::Admin));

    let role = stored_role_host(sess, &id).await?.is_some();
    let mut sql = format!(
        "CREATE USER {} IDENTIFIED WITH 'mysql_native_password'",
        quoted_account(&name, &host)
    );
    if record.digest != password_digest(b"") {
        if shows_hash {
            sql.push_str(" AS '*");
            for byte in record.digest {
                sql.push_str(&format!("{byte:02X}"));
            }
            sql.push('\'');
        } else {
            sql.push_str(" AS <secret>");
        }
    }
    let defaults = crate::roles::default_roles(sess, &id).await?;
    if !defaults.is_empty() {
        let list: Vec<String> = defaults
            .iter()
            .map(|(id, host)| quoted_account(id_name(id), host))
            .collect();
        sql.push_str(" DEFAULT ROLE ");
        sql.push_str(&list.join(","));
    }
    // A role never logs in: MySQL creates it locked, its password expired.
    let locked = role
        || sess
            .get(elyra_core::users::account_lock_key(&id))
            .await?
            .is_some();
    sql.push_str(&format!(
        " REQUIRE NONE PASSWORD EXPIRE{} ACCOUNT {} PASSWORD HISTORY DEFAULT \
         PASSWORD REUSE INTERVAL DEFAULT PASSWORD REQUIRE CURRENT DEFAULT",
        if role { "" } else { " DEFAULT" },
        if locked { "LOCK" } else { "UNLOCK" },
    ));
    Ok(QueryResult::scalar(
        &format!("CREATE USER for {name}@{host}"),
        elyra_core::ColumnType::Text,
        Value::Text(sql),
    ))
}

/// The privileges an account configured at startup has by its tier. `write`
/// defines no tables: what `privset_from_tier` reads from a stored tier, which
/// was the least one that gave every privilege in the set, says it does.
fn startup_privset(tier: Privilege) -> u32 {
    use elyra_core::users::priv_bits::{DELETE, INSERT, SELECT, UPDATE};
    match tier {
        Privilege::Write => SELECT | INSERT | UPDATE | DELETE,
        Privilege::Read | Privilege::Admin => elyra_core::users::privset_from_tier(tier),
    }
}

/// `SHOW GRANTS [FOR user | FOR CURRENT_USER[()]]`.
///
/// Without FOR, the caller's own grants, as in MySQL. The server itself, which
/// is no account, gets every stored account's.
///
/// An account sees its own grants. Another account's take global SELECT or
/// ADMIN, as MySQL asks SELECT on its `mysql` schema: they used to be shown
/// to anyone, and now list who holds which role too.
///
/// An account configured at startup is stored nowhere: it has what its tier
/// gives, at every host. It used to be 1141, and no rows without FOR.
async fn show_grants(
    toks: &[Tok],
    sess: &Session,
    caller: &str,
    privilege: Privilege,
    reads_all: bool,
    startup: &crate::StartupAccounts,
) -> Result<QueryResult> {
    // The account asked for: its id, or the name and host of one that does
    // not exist.
    let name: Option<std::result::Result<String, (String, String)>> =
        if toks.get(2).map(|t| t.is_word("for")).unwrap_or(false) {
            if toks.get(3).is_some_and(|t| t.is_word("current_user")) {
                Some(Ok(caller.to_string()))
            } else {
                match parse_account(toks, 3) {
                    Some((n, h, _)) => Some(match resolve_account(sess, &n, &h).await? {
                        Some(id) => Ok(id),
                        None if h == "%" && (startup.configured)(&n) => Ok(account_id(&n, &h)),
                        None => Err((n, h)),
                    }),
                    None => None,
                }
            }
        } else if caller.is_empty() {
            None
        } else {
            Some(Ok(caller.to_string()))
        };
    let privileged = caller.is_empty()
        || privilege >= Privilege::Admin
        || reads_all
        || effective_global_privset(sess, caller).await? & elyra_core::users::priv_bits::SELECT
            != 0;
    if !privileged {
        match &name {
            Some(Ok(id)) if id == caller => {}
            _ => return Err(table_denied(sess, caller, "SELECT", "user")),
        }
    }
    let schema = Schema::new(vec![elyra_core::ColumnDef {
        name: "Grants".into(),
        ty: elyra_core::ColumnType::Text,
        nullable: false,
        collation: elyra_core::Collation::Ci,
        qualifier: Vec::new(),
        result_metadata: Default::default(),
    }]);
    let mut rows = Vec::new();
    let emit = |rows: &mut Vec<Vec<Value>>, to: &str, flags: u32| {
        let privs = elyra_core::users::privset_to_names(flags);
        rows.push(vec![Value::Text(format!("GRANT {privs} ON *.* TO {to}"))]);
    };
    // The roles granted to an account, in one line as MySQL lists them.
    async fn emit_roles(
        sess: &Session,
        user: &str,
        to: &str,
        rows: &mut Vec<Vec<Value>>,
    ) -> Result<()> {
        let roles = granted_role_ids(sess, user).await?;
        if !roles.is_empty() {
            let list = roles
                .iter()
                .map(|(id, host)| quoted_account(id_name(id), host))
                .collect::<Vec<_>>()
                .join(",");
            rows.push(vec![Value::Text(format!("GRANT {list} TO {to}"))]);
        }
        Ok(())
    }
    // A user's global flag set (migrating legacy accounts from their tier).
    async fn global_flags(sess: &Session, user: &str, tier: Privilege) -> Result<u32> {
        Ok(match sess.get(elyra_core::users::ugrant_key(user)).await? {
            Some(b) => elyra_core::users::decode_global_privset(&b),
            None => elyra_core::users::privset_from_tier(tier),
        })
    }
    // Append per-table (scoped) grants for a user.
    async fn emit_table_grants(
        sess: &Session,
        user: &str,
        to: &str,
        rows: &mut Vec<Vec<Value>>,
    ) -> Result<()> {
        let prefix = table_grant_prefix(user);
        let batch = sess.scan_batch(prefix.clone(), None, 4096).await?;
        for (k, v) in &batch {
            let table = String::from_utf8_lossy(&k[prefix.len()..]).to_string();
            // A flag set, the exact privileges; or a legacy one-byte tier.
            // The flag set used to be read as a tier, so `GRANT SELECT ON t`
            // was shown as SELECT, INSERT, UPDATE, DELETE.
            let privs = if v.len() == 4 {
                elyra_core::users::table_privset_to_names(elyra_core::users::decode_privset(v))
            } else {
                match decode_privilege(v).unwrap_or(Privilege::Read) {
                    Privilege::Admin => "ALL PRIVILEGES",
                    Privilege::Write => "SELECT, INSERT, UPDATE, DELETE",
                    Privilege::Read => "SELECT",
                }
                .to_string()
            };
            rows.push(vec![Value::Text(format!(
                "GRANT {privs} ON `{table}` TO {to}"
            ))]);
        }
        let routines = crate::routinegrant::shown(sess, user).await?;
        rows.extend(routines.into_iter().map(|line| vec![Value::Text(line)]));
        Ok(())
    }

    match name {
        Some(Err((n, host))) => return Err(Error::NoSuchGrant(n, host)),
        Some(Ok(n)) => {
            // A session's own account found gone is no account, as for a
            // dropped one (MySQL's 1141): not the account created again.
            let bytes = if gone(sess, &n) {
                None
            } else {
                sess.get(user_key(&n)).await?
            };
            // The caller is an account stored nowhere if it reads every table
            // by being one; without a login (an embedded session) its tier is
            // the one it runs with.
            let own = reads_all && n == caller;
            let flags = match bytes.as_deref().and_then(decode_user) {
                Some(rec) => {
                    let stored = global_flags(sess, &n, rec.privilege).await?;
                    // An account stored and configured both is held to its
                    // stored grants, but for an administrator, who has all
                    // beside them that is not reading tables.
                    if (startup.configured)(&n) && startup.tier_of(&n) == Privilege::Admin {
                        stored
                            | (elyra_core::users::priv_bits::ALL
                                & !elyra_core::users::priv_bits::SELECT)
                    } else {
                        stored
                    }
                }
                None if own && !sess.logged_in() => startup_privset(privilege),
                None if own || (startup.configured)(&n) => startup_privset(startup.tier_of(&n)),
                None => {
                    return Err(Error::NoSuchGrant(
                        id_name(&n).to_string(),
                        stored_host(sess, &n).await?,
                    ))
                }
            };
            let to = quoted_id(sess, &n).await?;
            emit(&mut rows, &to, flags);
            emit_table_grants(sess, &n, &to, &mut rows).await?;
            emit_roles(sess, &n, &to, &mut rows).await?;
        }
        None => {
            // All users.
            let mut after: Option<Vec<u8>> = None;
            let mut names: Vec<(String, Privilege)> = Vec::new();
            loop {
                let batch = sess
                    .scan_batch(USER_PREFIX.to_vec(), after.clone(), 512)
                    .await?;
                if batch.is_empty() {
                    break;
                }
                for (k, v) in &batch {
                    let user = String::from_utf8_lossy(&k[USER_PREFIX.len()..]).to_string();
                    if let Some(rec) = decode_user(v) {
                        names.push((user, rec.privilege));
                    }
                }
                after = batch.last().map(|(k, _)| k.clone());
                if batch.len() < 512 {
                    break;
                }
            }
            for (user, p) in &names {
                let to = quoted_id(sess, user).await?;
                let flags = global_flags(sess, user, *p).await?;
                emit(&mut rows, &to, flags);
                emit_table_grants(sess, user, &to, &mut rows).await?;
                emit_roles(sess, user, &to, &mut rows).await?;
            }
        }
    }
    Ok(QueryResult::Rows(RowStream::literal(schema, rows)))
}

#[cfg(test)]
mod auth_cache_tests {
    use super::*;
    use elyra_core::users::{encode_privset, priv_bits, ugrant_key};

    /// A replica or cluster follower applies the primary's writes straight to
    /// storage, never through a session: a grant changed that way must still
    /// replace the cached answer.
    #[tokio::test]
    async fn a_grant_written_below_the_session_is_seen() {
        let engine = crate::Engine::new(elyra_storage::Db::in_memory().unwrap());
        let sess = engine.session();
        for sql in [
            "CREATE USER cache_bob IDENTIFIED BY 'passw0rd'",
            "GRANT SELECT ON *.* TO cache_bob",
        ] {
            engine.execute(sql, Privilege::Admin, &sess).await.unwrap();
        }
        let bits = effective_global_privset(&sess, "cache_bob").await.unwrap();
        assert_ne!(bits & priv_bits::SELECT, 0);
        // Cached now; change it the way a replica would.
        sess.raw_db()
            .commit(vec![(ugrant_key("cache_bob"), encode_privset(0))], vec![])
            .await
            .unwrap();
        assert_eq!(
            effective_global_privset(&sess, "cache_bob").await.unwrap(),
            0
        );
    }

    /// An account stored before new accounts started without privileges has no
    /// privilege set; it keeps the global SELECT that was the default then. A
    /// new account has an explicit empty set.
    #[tokio::test]
    async fn an_account_from_before_keeps_reading_a_new_one_does_not() {
        let engine = crate::Engine::new(elyra_storage::Db::in_memory().unwrap());
        let sess = engine.session();
        engine
            .execute(
                "CREATE USER cache_new IDENTIFIED BY 'passw0rd'",
                Privilege::Admin,
                &sess,
            )
            .await
            .unwrap();
        let old = UserRecord {
            digest: password_digest(b"passw0rd"),
            privilege: Privilege::Read,
        };
        sess.commit_write(vec![(user_key("cache_old"), encode_user(&old))], vec![])
            .await
            .unwrap();
        assert_ne!(
            effective_global_privset(&sess, "cache_old").await.unwrap() & priv_bits::SELECT,
            0
        );
        assert_eq!(
            effective_global_privset(&sess, "cache_new").await.unwrap(),
            0
        );
    }

    /// Inside a transaction reads bypass the cache, so the transaction's own
    /// uncommitted write is what it sees.
    #[tokio::test]
    async fn a_transaction_sees_its_own_uncommitted_grant() {
        let engine = crate::Engine::new(elyra_storage::Db::in_memory().unwrap());
        let sess = engine.session();
        engine
            .execute(
                "CREATE USER cache_carol IDENTIFIED BY 'passw0rd'",
                Privilege::Admin,
                &sess,
            )
            .await
            .unwrap();
        assert_eq!(
            effective_global_privset(&sess, "cache_carol")
                .await
                .unwrap()
                & priv_bits::INSERT,
            0
        );
        sess.begin().unwrap();
        sess.commit_write(
            vec![(ugrant_key("cache_carol"), encode_privset(priv_bits::INSERT))],
            vec![],
        )
        .await
        .unwrap();
        assert_ne!(
            effective_global_privset(&sess, "cache_carol")
                .await
                .unwrap()
                & priv_bits::INSERT,
            0
        );
        sess.rollback();
        assert_eq!(
            effective_global_privset(&sess, "cache_carol")
                .await
                .unwrap()
                & priv_bits::INSERT,
            0
        );
    }
}

#[cfg(test)]
mod drop_account_tests {
    use super::*;

    async fn run(engine: &crate::Engine, sess: &Session, sql: &str) {
        engine
            .execute(sql, Privilege::Admin, sess)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn setup() -> (crate::Engine, Session) {
        let engine = crate::Engine::new(elyra_storage::Db::in_memory().unwrap());
        let sess = engine.session();
        for sql in [
            "CREATE TABLE t (id INT PRIMARY KEY, secret INT)",
            "INSERT INTO t VALUES (1, 10)",
            "CREATE TABLE t2 (id INT PRIMARY KEY, v INT)",
            "CREATE ROLE r",
            "CREATE ROLE rc",
            "GRANT SELECT, INSERT ON t TO r",
            "GRANT SELECT (id) ON t2 TO rc",
            "CREATE USER u IDENTIFIED BY 'passw0rd'",
            "GRANT r, rc TO u",
        ] {
            run(&engine, &sess, sql).await;
        }
        (engine, sess)
    }

    /// What `u` may do: read `t`, insert into `t`, read `t2.id`.
    async fn allowed(engine: &crate::Engine, sess: &Session) -> [bool; 3] {
        let mut out = [false; 3];
        for (i, sql) in [
            "SELECT * FROM t",
            "INSERT INTO t VALUES (2, 20)",
            "SELECT id FROM t2",
        ]
        .into_iter()
        .enumerate()
        {
            out[i] = engine
                .execute_as(sql, Privilege::Read, "u", sess)
                .await
                .is_ok();
        }
        out
    }

    /// `DROP ROLE` took the role away but left its grants and its members'
    /// memberships, so the members kept every privilege it had given them, and
    /// a role created later under the same name gave them back.
    #[tokio::test]
    async fn a_dropped_role_takes_its_privileges_with_it() {
        let (engine, sess) = setup().await;
        assert_eq!(allowed(&engine, &sess).await, [true, true, true]);
        run(&engine, &sess, "DELETE FROM t WHERE id = 2").await;
        run(&engine, &sess, "DROP ROLE r, rc").await;
        assert_eq!(allowed(&engine, &sess).await, [false, false, false]);
        run(&engine, &sess, "CREATE ROLE r").await;
        run(&engine, &sess, "GRANT r TO u").await;
        assert_eq!(allowed(&engine, &sess).await, [false, false, false]);
    }

    /// A role is an account: `DROP USER` of one ends its members' privileges
    /// too, and leaves no role behind to grant.
    #[tokio::test]
    async fn drop_user_of_a_role_takes_its_privileges_with_it() {
        let (engine, sess) = setup().await;
        run(&engine, &sess, "DROP USER r, rc").await;
        assert_eq!(allowed(&engine, &sess).await, [false, false, false]);
        assert!(engine
            .execute("GRANT r TO u", Privilege::Admin, &sess)
            .await
            .is_err());
    }

    /// A role dropped before this fix left its grants and memberships stored.
    /// They no longer give anything, and creating an account under that name
    /// clears them.
    #[tokio::test]
    async fn what_an_earlier_drop_role_left_behind_gives_nothing() {
        let (engine, sess) = setup().await;
        // What `DROP ROLE r, rc` deleted before this fix.
        let mut deletes = Vec::new();
        for role in ["r", "rc"] {
            deletes.push(user_key(role));
            deletes.push(role_flag_key(role));
            deletes.push(elyra_core::users::ugrant_key(role));
        }
        sess.commit_write(vec![], deletes).await.unwrap();
        assert_eq!(allowed(&engine, &sess).await, [false, false, false]);

        run(&engine, &sess, "CREATE ROLE r").await;
        run(&engine, &sess, "CREATE USER rc IDENTIFIED BY 'passw0rd'").await;
        assert!(scan_keys(&sess, table_grant_prefix("r"))
            .await
            .unwrap()
            .is_empty());
        assert!(scan_keys(&sess, b"sys::colgrant::rc::".to_vec())
            .await
            .unwrap()
            .is_empty());
        run(&engine, &sess, "GRANT r TO u").await;
        assert_eq!(allowed(&engine, &sess).await, [false, false, false]);
    }
}

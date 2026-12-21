//! User management DDL: `CREATE USER`, `DROP USER`, `ALTER USER` /
//! `SET PASSWORD`, `GRANT`, `REVOKE`, and `SHOW GRANTS`.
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

/// Whether `name`@`host` can be created: neither that account nor anything
/// else is stored under its id. `'r'@'%'` cannot be while a role from
/// 1.13.35 with another host holds the bare name `r`.
async fn account_free(sess: &Session, name: &str, host: &str) -> Result<bool> {
    Ok(sess.get(user_key(&account_id(name, host))).await?.is_none()
        && resolve_account(sess, name, host).await?.is_none())
}

/// Whom a view's definer, `name@host`, names.
pub(crate) enum Definer {
    /// The stored account with this id.
    Account(String),
    /// No stored account has the name: `root@%`, or an account configured
    /// at startup, which read everything.
    Unstored,
    /// Accounts of that name are stored, none of them at that host.
    Missing,
}

/// The account a view's definer `name@host` names.
///
/// Before accounts had hosts, the host was not looked at: `DEFINER =
/// 'app'@'localhost'` -- as mysqldump writes it -- named the account `app`,
/// which is now `'app'@'%'`. A view with a definer at a host no account of
/// that name has keeps running as that account; MySQL would refuse it (1449,
/// its definer does not exist). A name stored only at other hosts is never
/// one that reads everything.
pub(crate) async fn definer_account(sess: &Session, definer: &str) -> Result<Definer> {
    let (name, host) = definer.rsplit_once('@').unwrap_or((definer, "%"));
    let host = host.to_lowercase();
    // A name or host that holds an id's separator could name an id itself.
    if !valid_account_part(name) || !valid_account_part(&host) {
        return Ok(Definer::Missing);
    }
    if let Some(id) = resolve_account(sess, name, &host).await? {
        return Ok(Definer::Account(id));
    }
    if sess.get(user_key(name)).await?.is_some() {
        return Ok(Definer::Account(name.to_string()));
    }
    let hosts = user_key(&format!("{name}{}", elyra_core::users::HOST_SEPARATOR));
    if !sess.scan_batch(hosts.clone(), None, 1).await?.is_empty() {
        return Ok(Definer::Missing);
    }
    Ok(Definer::Unstored)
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
/// otherwise (a session that runs as an account without a login).
pub(crate) fn client_host(sess: &Session, user: &str) -> String {
    let identity = sess.identity();
    if identity.user == user && !identity.host.is_empty() {
        identity.host
    } else {
        "localhost".into()
    }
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

/// Whether `sql` is `SHOW GRANTS ...`: by its first two words, so `SHOW
/// GRANTS;`, `SHOW GRANTS FOR u;` and comments are, and `SHOW GRANTSX` is not.
pub(crate) fn is_show_grants(sql: &str) -> bool {
    let words = crate::sqllex::leading_words(sql, 2);
    matches!(words.as_slice(), [a, b] if a == "show" && b == "grants")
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
        | ("alter", "user")
        | ("set", "password")
        | ("show", "grants") => true,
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
    Ok(crate::schemacache::get(sess, user_key(user))
        .await?
        .is_some())
}

/// A user's per-column SELECT grants on `table`. `None` means the user is not
/// column-restricted on this table (no column grants); `Some(cols)` restricts
/// reads to exactly those columns.
pub async fn column_grants(sess: &Session, user: &str, table: &str) -> Result<Option<Vec<String>>> {
    if user.is_empty() {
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
async fn account_keys(sess: &Session, name: &str) -> Result<Vec<Vec<u8>>> {
    let mut keys = vec![
        user_key(name),
        role_flag_key(name),
        elyra_core::users::ugrant_key(name),
    ];
    for prefix in [
        table_grant_prefix(name),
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

async fn scan_keys(sess: &Session, prefix: Vec<u8>) -> Result<Vec<Vec<u8>>> {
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

/// A principal's own global privilege (`Read` if unknown).
async fn own_privilege(sess: &Session, name: &str) -> Result<Privilege> {
    Ok(crate::schemacache::get(sess, user_key(name))
        .await?
        .and_then(|b| decode_user(&b))
        .map(|r| r.privilege)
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
/// only stored a coarse tier).
async fn own_global_privset(sess: &Session, name: &str) -> Result<u32> {
    match crate::schemacache::get(sess, elyra_core::users::ugrant_key(name)).await? {
        Some(b) => Ok(elyra_core::users::decode_privset(&b)),
        None => Ok(elyra_core::users::privset_from_tier(
            own_privilege(sess, name).await?,
        )),
    }
}

/// A principal's own per-table grant flag set (0 if none). Migrates the legacy
/// single-byte tier encoding to a flag set.
async fn own_table_privset(sess: &Session, name: &str, table: &str) -> Result<u32> {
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

/// Run one account statement for `caller` (empty: the server itself),
/// holding `privilege`.
pub async fn execute(
    sql: &str,
    sess: &Session,
    caller: &str,
    privilege: Privilege,
) -> Result<QueryResult> {
    let toks = tokenize(sql);
    let w = |i: usize| {
        toks.get(i)
            .map(|t| t.text().to_string())
            .unwrap_or_default()
    };

    // SHOW GRANTS [FOR user] — readable; others require Admin.
    if toks.first().map(|t| t.is_word("show")).unwrap_or(false) {
        return Box::pin(show_grants(&toks, sess, caller, privilege)).await;
    }

    if privilege < Privilege::Admin {
        return Err(Box::pin(account_statement_denied(sql, &toks, sess, caller)).await?);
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
            if name.is_empty() {
                return Err(anonymous_refused());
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
        let mut skipped = Vec::new();
        // Every account named, each with its own password. Only the first
        // used to be read: `CREATE USER a ..., b ...` answered OK without
        // creating `b`.
        loop {
            let (name, host, mut j) = parse_account(&toks, i)
                .ok_or_else(|| Error::Parse("CREATE USER: expected a user name".into()))?;
            // IDENTIFIED [WITH plugin] [BY 'pw' | AS 'hash'] (none → empty
            // password), read up to this account's end: the scan for BY used
            // to run on into the next account's.
            let mut password = String::new();
            if toks.get(j).is_some_and(|t| t.is_word("identified")) {
                j += 1;
                if toks.get(j).is_some_and(|t| t.is_word("with")) {
                    j += 2; // the plugin
                }
                if toks.get(j).is_some_and(|t| t.is_word("by")) {
                    password = w(j + 1);
                    j += 2;
                } else if toks.get(j).is_some_and(|t| t.is_word("as")) {
                    j += 2;
                }
            }
            i = j;
            // All or nothing, as in MySQL: an existing account, or one this
            // statement already names (`CREATE USER u, u`: 1396), writes none.
            // `'u'@'localhost'` and `'u'@'%'` are two accounts.
            if name.is_empty() {
                return Err(anonymous_refused());
            }
            let id = account_id(&name, &host);
            if queued.contains(&id) || !account_free(sess, &name, &host).await? {
                // An existing account is left as it is, password included.
                if !if_not_exists {
                    return Err(Error::AccountOperation("CREATE USER", name, host));
                }
                skipped.push((name, host));
            } else {
                let name = id;
                check_password_policy(&password)?;
                let rec = UserRecord {
                    digest: password_digest(password.as_bytes()),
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
                ];
                deletes.extend(stale_account_keys(sess, &name, &account_puts).await?);
                puts.extend(account_puts);
                queued.push(name);
            }
            if matches!(toks.get(i), Some(Tok::Sym(','))) {
                i += 1;
            } else {
                break;
            }
        }
        sess.commit_write(puts, deletes).await?;
        skipped_notes(3163, "already exists", &skipped);
        return Ok(QueryResult::Affected(0));
    }

    // DROP USER [IF EXISTS] spec [, spec ...]
    if toks.first().map(|t| t.is_word("drop")).unwrap_or(false) {
        return drop_accounts(&toks, sess, "DROP USER").await;
    }

    // ALTER USER spec IDENTIFIED BY 'pw'  |  SET PASSWORD [FOR spec] = 'pw'
    if toks.first().map(|t| t.is_word("alter")).unwrap_or(false)
        || toks.first().map(|t| t.is_word("set")).unwrap_or(false)
    {
        return set_password(&toks, sess, &w).await;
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
    let mut skipped = Vec::new();
    let mut named = false;
    while let Some((name, host, j)) = parse_account(toks, i) {
        named = true;
        i = j;
        match resolve_account(sess, &name, &host).await? {
            Some(id) if !dropped.contains(&id) => {
                deletes.extend(account_keys(sess, &id).await?);
                dropped.push(id);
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
    skipped_notes(3162, "does not exist", &skipped);
    Ok(QueryResult::Affected(0))
}

async fn set_password(
    toks: &[Tok],
    sess: &Session,
    w: &impl Fn(usize) -> String,
) -> Result<QueryResult> {
    // Locate the target user and the new password.
    let alter = toks[0].is_word("alter");
    let mut if_exists = false;
    let (name, host, pw) = if alter {
        let mut i = 2;
        if toks.get(i).is_some_and(|t| t.is_word("if"))
            && toks.get(i + 1).is_some_and(|t| t.is_word("exists"))
        {
            if_exists = true;
            i += 2;
        }
        let (name, host, mut j) = parse_account(toks, i)
            .ok_or_else(|| Error::Parse("ALTER USER: expected a user name".into()))?;
        while j < toks.len() && !toks[j].is_word("by") {
            j += 1;
        }
        // Without `IDENTIFIED BY` there is no password to set: an `ALTER
        // USER u ACCOUNT LOCK` used to set the empty one.
        if j >= toks.len() {
            return Err(Error::Unsupported(
                "ALTER USER: only IDENTIFIED BY 'password' is supported".into(),
            ));
        }
        (name, host, w(j + 1))
    } else {
        // SET PASSWORD [FOR spec] = 'pw'
        let mut i = 2; // after SET PASSWORD
        let (name, host) = if toks.get(i).map(|t| t.is_word("for")).unwrap_or(false) {
            let (n, h, j) = parse_account(toks, i + 1)
                .ok_or_else(|| Error::Parse("SET PASSWORD FOR: expected a user name".into()))?;
            i = j;
            (n, h)
        } else {
            return Err(Error::Query(
                "SET PASSWORD without FOR is not supported (specify FOR '<user>')".into(),
            ));
        };
        // expect = 'pw'   (PASSWORD('pw') form: the quoted arg is the value)
        while i < toks.len() && !matches!(toks[i], Tok::Sym('=')) {
            i += 1;
        }
        // find the first string token after '='
        let mut pw = String::new();
        for t in toks.iter().skip(i + 1) {
            if let Tok::Str(s) = t {
                pw = s.clone();
                break;
            }
        }
        (name, host, pw)
    };

    // An account that does not exist is MySQL's 1396 for ALTER USER, 1133
    // for SET PASSWORD.
    // `ALTER USER IF EXISTS` notes it (3162).
    let Some(id) = resolve_account(sess, &name, &host).await? else {
        if if_exists {
            skipped_notes(3162, "does not exist", &[(name, host)]);
            return Ok(QueryResult::Affected(0));
        }
        return Err(if alter {
            Error::AccountOperation("ALTER USER", name, host)
        } else {
            Error::NoMatchingUser
        });
    };
    let bytes = sess
        .get(user_key(&id))
        .await?
        .ok_or_else(|| Error::Storage("corrupt user record".into()))?;
    let mut rec =
        decode_user(&bytes).ok_or_else(|| Error::Storage("corrupt user record".into()))?;
    check_password_policy(&pw)?;
    rec.digest = password_digest(pw.as_bytes());
    sess.commit_write(vec![(user_key(&id), encode_user(&rec))], vec![])
        .await?;
    Ok(QueryResult::Affected(0))
}

async fn grant_revoke(sql: &str, toks: &[Tok], sess: &Session, grant: bool) -> Result<QueryResult> {
    // Collect action words up to ON, capturing any `ACTION(col, col)` column list
    // (per-column grants).
    let mut i = 1;
    let mut actions: Vec<String> = Vec::new();
    let mut cols: Vec<String> = Vec::new();
    while i < toks.len() && !toks[i].is_word("on") {
        match &toks[i] {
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
                Some(b) if b.len() == 4 => elyra_core::users::decode_privset(&b),
                Some(b) => elyra_core::users::privset_from_tier(
                    decode_privilege(&b).unwrap_or(Privilege::Read),
                ),
                None => 0,
            };
            let delta = elyra_core::users::privset_from_actions(&actions);
            let flags = if grant {
                current | delta
            } else {
                current & !delta
            };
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
            Some(b) => elyra_core::users::decode_privset(&b),
            // Account created before per-privilege tracking: migrate its tier.
            None => elyra_core::users::privset_from_tier(rec.privilege),
        };
        let delta = elyra_core::users::privset_from_actions(&actions);
        let flags = if grant {
            current | delta
        } else {
            current & !delta
        };
        rec.privilege = elyra_core::users::tier_from_privset(flags);
        sess.commit_write(
            vec![
                (ugkey, elyra_core::users::encode_privset(flags)),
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

/// `SHOW GRANTS [FOR user | FOR CURRENT_USER[()]]`.
///
/// An account sees its own grants. Another account's -- and, without FOR,
/// every account's -- take global SELECT or ADMIN, as MySQL asks SELECT on
/// its `mysql` schema: they used to be shown to anyone, and now list who
/// holds which role too.
async fn show_grants(
    toks: &[Tok],
    sess: &Session,
    caller: &str,
    privilege: Privilege,
) -> Result<QueryResult> {
    // The account asked for: its id, or the name and host of one that does
    // not exist.
    let mut name: Option<std::result::Result<String, (String, String)>> =
        if toks.get(2).map(|t| t.is_word("for")).unwrap_or(false) {
            if toks.get(3).is_some_and(|t| t.is_word("current_user")) {
                Some(Ok(caller.to_string()))
            } else {
                match parse_account(toks, 3) {
                    Some((n, h, _)) => Some(resolve_account(sess, &n, &h).await?.ok_or((n, h))),
                    None => None,
                }
            }
        } else {
            None
        };
    let privileged = caller.is_empty()
        || privilege >= Privilege::Admin
        || effective_global_privset(sess, caller).await? & elyra_core::users::priv_bits::SELECT
            != 0;
    if !privileged {
        match &name {
            Some(Ok(id)) if id == caller => {}
            Some(_) => {
                return Err(table_denied(sess, caller, "SELECT", "user"));
            }
            // Without FOR, the caller's own, as in MySQL.
            None => name = Some(Ok(caller.to_string())),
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
            Some(b) => elyra_core::users::decode_privset(&b),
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
                elyra_core::users::privset_to_names(elyra_core::users::decode_privset(v))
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
        Ok(())
    }

    match name {
        Some(Err((n, host))) => return Err(Error::NoSuchGrant(n, host)),
        Some(Ok(n)) => {
            let bytes = sess.get(user_key(&n)).await?;
            let rec = match bytes.as_deref().and_then(decode_user) {
                Some(rec) => rec,
                None => {
                    return Err(Error::NoSuchGrant(
                        id_name(&n).to_string(),
                        stored_host(sess, &n).await?,
                    ))
                }
            };
            let to = quoted_id(sess, &n).await?;
            let flags = global_flags(sess, &n, rec.privilege).await?;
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

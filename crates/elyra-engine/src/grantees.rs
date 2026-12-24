//! Who has an account and what each holds: the rows of `mysql.user` and of
//! `information_schema.USER_PRIVILEGES`, `SCHEMA_PRIVILEGES`,
//! `TABLE_PRIVILEGES` and `COLUMN_PRIVILEGES`, from the same reads as `SHOW
//! GRANTS`, so that they cannot tell another story.

use elyra_core::users::{
    account_id, decode_global_privset, decode_privilege, decode_privset, decode_user, id_name,
    priv_bits, privset_from_tier, table_grant_prefix, ugrant_key, user_key, USER_PREFIX,
};
use elyra_core::{Error, Privilege, Result, Value};

use crate::session::Session;
use crate::users::{scan_keys, stored_host};

/// The privileges an account configured at startup has by its tier. `write`
/// defines no tables: what `privset_from_tier` reads from a stored tier, which
/// was the least one that gave every privilege in the set, says it does.
pub(crate) fn startup_privset(tier: Privilege) -> u32 {
    use priv_bits::{DELETE, INSERT, SELECT, UPDATE};
    match tier {
        Privilege::Write => SELECT | INSERT | UPDATE | DELETE,
        Privilege::Read | Privilege::Admin => privset_from_tier(tier),
    }
}

/// What the account `id` holds on everything, as itself and not through its
/// roles; `None` if there is no such account.
pub(crate) async fn global_set(sess: &Session, id: &str) -> Result<Option<u32>> {
    let startup = sess.startup_accounts();
    let tier = || startup.tier_of(id_name(id));
    // A session's own account found gone is no account, as for a dropped one:
    // not the account created again.
    let stored = if sess.account_gone(id) {
        None
    } else {
        sess.get(user_key(id)).await?
    };
    let Some(record) = stored.as_deref().and_then(decode_user) else {
        return Ok(startup.account(sess, id).map(|_| startup_privset(tier())));
    };
    let stored = match sess.get(ugrant_key(id)).await? {
        Some(b) => decode_global_privset(&b),
        None => privset_from_tier(record.privilege),
    };
    // An account stored and configured both is held to its stored grants, but
    // for an administrator, who has all beside them that is not reading
    // tables.
    if (startup.configured)(id) && tier() == Privilege::Admin {
        return Ok(Some(stored | (priv_bits::ALL & !priv_bits::SELECT)));
    }
    Ok(Some(stored))
}

/// What an account holds on one table: a privilege set, and the columns it
/// may read.
#[derive(Default)]
pub(crate) struct TableGrant {
    /// `None`: columns alone.
    pub set: Option<u32>,
    pub columns: Vec<String>,
}

/// The grants of the account `id` on single tables, by table.
pub(crate) async fn table_grants(
    sess: &Session,
    id: &str,
) -> Result<std::collections::BTreeMap<String, TableGrant>> {
    let mut found: std::collections::BTreeMap<String, TableGrant> = Default::default();
    let prefix = table_grant_prefix(id);
    for key in scan_keys(sess, prefix.clone()).await? {
        let Some(value) = sess.get(key.clone()).await? else {
            continue;
        };
        // A flag set, the exact privileges; or a legacy one-byte tier.
        let set = if value.len() == 4 {
            decode_privset(&value)
        } else {
            match decode_privilege(&value).unwrap_or(Privilege::Read) {
                Privilege::Admin => priv_bits::TABLE_ALL,
                tier => startup_privset(tier),
            }
        };
        let table = String::from_utf8_lossy(&key[prefix.len()..]).into_owned();
        found.entry(table).or_default().set = Some(set);
    }
    let prefix = format!("sys::colgrant::{id}::").into_bytes();
    for key in scan_keys(sess, prefix.clone()).await? {
        let rest = String::from_utf8_lossy(&key[prefix.len()..]).into_owned();
        if let Some((table, column)) = rest.split_once("::") {
            let grant = found.entry(table.into()).or_default();
            grant.columns.push(column.into());
        }
    }
    Ok(found)
}

/// One account, stored or configured at startup.
struct Grantee {
    id: String,
    name: String,
    host: String,
    /// A role, or an account with `ACCOUNT LOCK`.
    locked: bool,
}

/// Every account: the stored ones, roles among them, and those configured at
/// startup ([`crate::StartupAccounts::accounts`]), which are at any host. One
/// that is both is one account.
async fn all(sess: &Session) -> Result<Vec<Grantee>> {
    let mut found = Vec::new();
    for account in sess.startup_accounts().accounts(sess) {
        found.push(Grantee {
            id: account_id(&account.name, "%"),
            name: account.name,
            host: "%".into(),
            locked: false,
        });
    }
    let startup = found.len();
    for key in scan_keys(sess, USER_PREFIX.to_vec()).await? {
        let id = String::from_utf8_lossy(&key[USER_PREFIX.len()..]).into_owned();
        let host = stored_host(sess, &id).await?;
        if host == "%" && found[..startup].iter().any(|a| a.id == id) {
            continue;
        }
        let role = crate::users::stored_role_host(sess, &id).await?.is_some();
        let locked = role
            || sess
                .get(elyra_core::users::account_lock_key(&id))
                .await?
                .is_some();
        found.push(Grantee {
            name: id_name(&id).into(),
            host,
            id,
            locked,
        });
    }
    // As MySQL's `mysql.user` is read: by its primary key.
    found.sort_by(|a, b| (&a.host, &a.name).cmp(&(&b.host, &b.name)));
    Ok(found)
}

/// The rows of `mysql.user`: the accounts there are. (Who may read it is
/// checked with the statement.)
pub(crate) async fn user_rows(sess: &Session) -> Result<Vec<Vec<Value>>> {
    let mut rows = Vec::new();
    for account in all(sess).await? {
        let set = global_set(sess, &account.id).await?.unwrap_or(0);
        let flag = |on: bool| Value::Text(if on { "Y" } else { "N" }.into());
        let mut row = vec![Value::Text(account.host), Value::Text(account.name)];
        row.extend(
            [
                priv_bits::SELECT,
                priv_bits::INSERT,
                priv_bits::UPDATE,
                priv_bits::DELETE,
                priv_bits::CREATE,
                priv_bits::DROP,
                priv_bits::GRANT_OPTION,
            ]
            .map(|bit| flag(set & bit != 0)),
        );
        row.extend([
            Value::Text("mysql_native_password".into()),
            Value::Text(String::new()),
            flag(account.locked),
            flag(false),
        ]);
        rows.push(row);
    }
    Ok(rows)
}

/// The account whose rows alone whoever runs the statement sees in the
/// privilege views, by id; `None` for one that sees everyone's: as in MySQL
/// one that may read the `mysql` schema, which here takes a global SELECT, by
/// a grant or by being configured at startup. In a stored program it is the
/// program's account; in a view the caller, whoever defined it.
async fn sees_only(sess: &Session, view: &str) -> Result<Option<String>> {
    // What a materialized view stores, others read: the server refreshes it,
    // and everybody's grants would be in it.
    if sess.in_upkeep() {
        return Err(Error::Unsupported(format!(
            "information_schema.{} in a materialized view",
            view.to_ascii_uppercase()
        )));
    }
    if sess.acts_as_server() {
        return Ok(None);
    }
    let id = match sess.acting_account() {
        Some(id) => id,
        None if sess.logged_in() => sess.identity().user,
        // The server itself, or an embedded session of no account.
        None => return Ok(None),
    };
    if sess.account_gone(&id) {
        return Ok(Some(id));
    }
    let reads_all = if crate::users::is_stored_account(sess, &id).await? {
        crate::users::effective_global_privset(sess, &id).await? & priv_bits::SELECT != 0
    } else {
        let startup = sess.startup_accounts();
        let identity = sess.identity();
        (startup.configured)(&id)
            || (startup.open)()
            || !sess.logged_in()
            || (identity.configured && identity.user == id)
    };
    Ok((!reads_all).then_some(id))
}

/// The rows of one of the four privilege views, `view`, that whoever asks may
/// see.
pub(crate) async fn privilege_rows(sess: &Session, view: &str) -> Result<Vec<Vec<Value>>> {
    let only = sees_only(sess, view).await?;
    // `GRANT ... ON db.*` is a grant on everything, listed as one.
    if view == "schema_privileges" {
        return Ok(Vec::new());
    }
    let mut accounts = all(sess).await?;
    // A login to a server that had no accounts, and has by now: nobody can log
    // in as it any more, but it holds what it did, as SHOW GRANTS says.
    let own = sess.identity();
    if sess.logged_in() && own.configured && !accounts.iter().any(|a| a.id == own.user) {
        accounts.push(Grantee {
            name: id_name(&own.user).into(),
            host: "%".into(),
            id: own.user,
            locked: false,
        });
    }
    let mut rows = Vec::new();
    for account in accounts {
        if only.as_ref().is_some_and(|only| *only != account.id) || sess.account_gone(&account.id) {
            continue;
        }
        // As MySQL writes an account here: nothing in it is escaped.
        let grantee = format!("'{}'@'{}'", account.name, account.host);
        let mut push = |object: &[&str], privilege: &str, set: u32| {
            let grantable = set & priv_bits::GRANT_OPTION != 0;
            let mut row = vec![Value::Text(grantee.clone()), Value::Text("def".into())];
            row.extend(object.iter().map(|part| Value::Text(part.to_string())));
            row.push(Value::Text(privilege.into()));
            row.push(Value::Text(if grantable { "YES" } else { "NO" }.into()));
            rows.push(row);
        };
        if view == "user_privileges" {
            let set = match global_set(sess, &account.id).await? {
                Some(set) => set,
                // That login.
                None => startup_privset(sess.startup_accounts().tier_of(&account.name)),
            };
            let held = elyra_core::users::privset_privileges(set);
            // One with none, or GRANT OPTION alone.
            for privilege in if held.is_empty() { vec!["USAGE"] } else { held } {
                push(&[], privilege, set);
            }
            continue;
        }
        let database = sess.database();
        for (table, grant) in table_grants(sess, &account.id).await? {
            let set = grant.set.unwrap_or(0);
            if view == "column_privileges" {
                for column in &grant.columns {
                    push(&[&database, &table, column], "SELECT", set);
                }
                continue;
            }
            let held = elyra_core::users::privset_privileges(set);
            for privilege in &held {
                push(&[&database, &table], privilege, set);
            }
            if held.is_empty() && set & priv_bits::GRANT_OPTION != 0 {
                push(&[&database, &table], "USAGE", set);
            }
        }
    }
    Ok(rows)
}

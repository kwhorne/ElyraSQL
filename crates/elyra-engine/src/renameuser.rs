//! `RENAME USER old TO new [, old TO new] ...`.
//!
//! Every value here was measured on MySQL 8.4.3:
//! - the pairs are read in order, each seeing the ones before it (`a TO c, b
//!   TO a, c TO b` swaps two accounts), and all are carried out or none: a
//!   pair whose old account does not exist or whose new one does is 1396,
//!   which names the old account of every such pair;
//! - an account that is granted to another -- a role in use -- cannot be
//!   renamed: 3532, before any 1396. A role granted to nobody can;
//! - the password, the lock, the grants at every level, the roles granted to
//!   the account and its default roles follow it;
//! - an object keeps the definer it was created with. A view whose definer
//!   was renamed is 1449 (or runs as another account the definer matches),
//!   and one whose definer's name an account is renamed to runs as that
//!   account. An administrator gets warning 4005 for both.
//!
//! An open session of the renamed account does not follow it: in MySQL its
//! table grants and roles are gone at once and its global privileges stay
//! until it ends. Here it holds nothing, as after `DROP USER`: the account
//! under the new name is another instance
//! (`elyra_core::users::account_instance_key`), and so is one renamed back.

use elyra_core::users::{
    account_id, account_instance_key, account_lock_key, default_role_prefix, encode_role_host,
    role_flag_key, role_member_prefix, table_grant_prefix, ugrant_key, user_key,
};
use elyra_core::{Error, Result};
use std::collections::BTreeMap;

use crate::session::Session;
use crate::sqllex::Tok;
use crate::users::{
    account_keys, name_refused, new_instance, parse_account, resolve_account, scan_keys,
    stored_host, syntax_near,
};
use crate::QueryResult;

/// The longest account name and host MySQL takes, in characters.
const MAX_NAME: usize = 32;
const MAX_HOST: usize = 255;

struct Pair {
    old: (String, String),
    new: (String, String),
}

/// Where the accounts stand after the pairs read so far: for each id a pair
/// took or gave, the stored account (by its id now) that is under it, or
/// `None` if none is. An id not here is as it is stored.
type Moved = BTreeMap<String, Option<String>>;

/// The account `name`@`host` as the pairs read so far leave it: the id it is
/// under and the stored account it is.
async fn current(
    sess: &Session,
    moved: &Moved,
    (name, host): &(String, String),
) -> Result<Option<(String, String)>> {
    let id = account_id(name, host);
    if let Some(source) = moved.get(&id) {
        if let Some(source) = source {
            return Ok(Some((id, source.clone())));
        }
        // Moved away -- but a role from 1.13.35 may have the name with this
        // host under its bare name.
    }
    Ok(resolve_account(sess, name, host)
        .await?
        // Its own id was taken from it, or given to another account.
        .filter(|stored| !moved.contains_key(stored))
        .map(|stored| (stored.clone(), stored)))
}

pub(crate) async fn execute(
    toks: &[Tok],
    sess: &Session,
    caller: &str,
    startup: &crate::StartupAccounts,
) -> Result<QueryResult> {
    let pairs = parse(toks, sess, caller).await?;
    for pair in &pairs {
        for (name, host) in [&pair.old, &pair.new] {
            // An account configured at startup is stored nowhere, and every
            // login by its name uses it: there is nothing to rename, and an
            // account renamed to its name would never log in while its grants
            // became the startup account's.
            if (startup.configured)(name) {
                return Err(Error::Unsupported(format!(
                    "RENAME USER '{name}'@'{host}': an account by that name is configured at \
                     startup (--user or --auth), and every login as '{name}' uses it"
                )));
            }
        }
        // Without a stored `root` to match, a definer `root` is ElyraSQL's
        // own administrator on a server started without accounts
        // (`users::definer_account`): a view that runs as a stored `root`
        // would read every table once it was renamed.
        if startup.root_is_admin && pair.old.0 == crate::users::ROOT_DEFINER {
            return Err(Error::Unsupported(
                "RENAME USER 'root': on a server started without accounts, a view whose \
                 definer is 'root' would run as the administrator"
                    .into(),
            ));
        }
        for (name, _) in [&pair.old, &pair.new] {
            // Keys split at `::`: such a name's grants cannot be told from
            // another account's. The empty name is MySQL's 1396, below.
            if let Some(refused) = name_refused(name).filter(|_| !name.is_empty()) {
                return Err(refused);
            }
        }
    }

    let members = scan_keys(sess, b"sys::rolemember::".to_vec()).await?;
    for pair in &pairs {
        let (name, host) = &pair.old;
        if let Some(id) = resolve_account(sess, name, host).await? {
            let suffix = format!("::{id}").into_bytes();
            if members.iter().any(|key| key.ends_with(&suffix)) {
                return Err(Error::Raised(
                    3532,
                    "Renaming of a role identifier is forbidden".into(),
                ));
            }
        }
    }

    let mut moved = Moved::new();
    let mut failed = Vec::new();
    for pair in &pairs {
        let new_id = account_id(&pair.new.0, &pair.new.1);
        let from = current(sess, &moved, &pair.old).await?;
        // Free: no account by that name, and none stored under its id (a
        // role from 1.13.35 at another host may hold the bare name).
        let free = !pair.new.0.is_empty()
            && current(sess, &moved, &pair.new).await?.is_none()
            && (moved.contains_key(&new_id) || sess.get(user_key(&new_id)).await?.is_none());
        match from {
            Some((id, source)) if free => {
                moved.insert(id, None);
                moved.insert(new_id, Some(source));
            }
            _ => failed.push(format!("'{}'@'{}'", pair.old.0, pair.old.1)),
        }
    }
    if !failed.is_empty() {
        return Err(Error::Raised(
            1396,
            format!("Operation RENAME USER failed for {}", failed.join(",")),
        ));
    }

    // One commit: every key of every id that changes hands goes, and the
    // accounts' are written under their new ids.
    let mut puts: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    let mut deletes = Vec::new();
    for (id, source) in &moved {
        if source.as_ref() == Some(id) {
            continue; // Renamed away and back.
        }
        deletes.extend(account_keys(sess, id).await?);
        if let Some(source) = source {
            puts.extend(renamed_keys(sess, source, id).await?);
        }
    }
    deletes.retain(|key| !puts.contains_key(key));
    sess.commit_write(puts.into_iter().collect(), deletes)
        .await?;

    warn_definers(sess, &pairs).await?;
    Ok(QueryResult::Affected(0))
}

async fn parse(toks: &[Tok], sess: &Session, caller: &str) -> Result<Vec<Pair>> {
    let mut pairs = Vec::new();
    let mut i = 2; // after RENAME USER
    loop {
        let (old, next) = account(toks, i, sess, caller).await?;
        if !toks.get(next).is_some_and(|t| t.is_word("to")) {
            return Err(syntax_near(toks, next));
        }
        let (new, next) = account(toks, next + 1, sess, caller).await?;
        pairs.push(Pair { old, new });
        i = next;
        match toks.get(i) {
            None => return Ok(pairs),
            Some(Tok::Sym(',')) => i += 1,
            Some(_) => return Err(syntax_near(toks, i)),
        }
    }
}

/// An account at `i`, or `CURRENT_USER[()]`, the caller.
async fn account(
    toks: &[Tok],
    i: usize,
    sess: &Session,
    caller: &str,
) -> Result<((String, String), usize)> {
    if let Some(end) = crate::users::current_user_at(toks, i) {
        let name = elyra_core::users::id_name(caller).to_string();
        return Ok(((name, stored_host(sess, caller).await?), end));
    }
    let (name, host, end) = parse_account(toks, i).ok_or_else(|| syntax_near(toks, i))?;
    for (text, what, max) in [
        (&name, "user name", MAX_NAME),
        (&host, "host name", MAX_HOST),
    ] {
        if text.chars().count() > max {
            return Err(Error::Raised(
                1470,
                format!("String '{text}' is too long for {what} (should be no longer than {max})"),
            ));
        }
    }
    Ok(((name, host), end))
}

/// The keys of the stored account `source` as they are written under `id`:
/// everything `account_keys` lists but what other accounts hold of it as a
/// role, of which it has none (3532).
async fn renamed_keys(
    sess: &Session,
    source: &str,
    id: &str,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut puts = Vec::new();
    for key in [user_key, ugrant_key, account_lock_key] {
        if let Some(value) = sess.get(key(source)).await? {
            puts.push((key(id), value));
        }
    }
    // A role's host is in its marker too.
    if sess.get(role_flag_key(source)).await?.is_some() {
        puts.push((
            role_flag_key(id),
            encode_role_host(&elyra_core::users::id_host(id)),
        ));
    }
    puts.push((account_instance_key(id), new_instance()));
    let column_grants = |id: &str| format!("sys::colgrant::{id}::").into_bytes();
    for prefix in [
        table_grant_prefix as fn(&str) -> Vec<u8>,
        column_grants,
        role_member_prefix,
        default_role_prefix,
    ] {
        let (from, to) = (prefix(source), prefix(id));
        for key in scan_keys(sess, from.clone()).await? {
            if let Some(value) = sess.get(key.clone()).await? {
                let renamed = [to.as_slice(), &key[from.len()..]].concat();
                puts.push((renamed, value));
            }
        }
    }
    Ok(puts)
}

/// MySQL's warning 4005 for each account of `pairs`, old or new, that is a
/// view's definer: the view does not follow the account.
async fn warn_definers(sess: &Session, pairs: &[Pair]) -> Result<()> {
    let prefix = crate::definer::view_security_key("");
    let mut definers = std::collections::HashSet::new();
    for key in scan_keys(sess, prefix).await? {
        if let Some(value) = sess.get(key).await? {
            let definer = crate::definer::decode(&value).definer;
            let (name, host) = definer.rsplit_once('@').unwrap_or((&definer, "%"));
            definers.insert((name.to_string(), host.to_lowercase()));
        }
    }
    let mut warned = std::collections::HashSet::new();
    for pair in pairs {
        for account in [&pair.old, &pair.new] {
            if definers.contains(account) && warned.insert(account) {
                let (name, host) = account;
                crate::diag::warning(4005, || {
                    format!("User '{name}'@'{host}' is referenced as a definer account in a view.")
                });
            }
        }
    }
    Ok(())
}

//! `REVOKE [IF EXISTS] ALL [PRIVILEGES], GRANT OPTION FROM account [, ...]
//! [IGNORE UNKNOWN USER]`: everything an account was granted on all, on tables,
//! columns and routines. The roles granted to it stay, as in MySQL.

use elyra_core::users::{
    encode_global_privset, routine_grant_prefix, table_grant_prefix, ugrant_key, user_key,
};
use elyra_core::{Error, Privilege, Result};

use crate::session::Session;
use crate::sqllex::Tok;
use crate::users::{parse_account, resolve_account, scan_keys, syntax_near};

/// Where the accounts begin, for a statement of this form.
pub(crate) fn accounts_at(toks: &[Tok]) -> Option<usize> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    if !word(0, "revoke") {
        return None;
    }
    let mut i = 1;
    if word(i, "if") && word(i + 1, "exists") {
        i += 2;
    }
    if !word(i, "all") {
        return None;
    }
    i += if word(i + 1, "privileges") { 2 } else { 1 };
    let form = matches!(toks.get(i), Some(Tok::Sym(',')))
        && word(i + 1, "grant")
        && word(i + 2, "option")
        && word(i + 3, "from");
    form.then_some(i + 4)
}

/// Carry it out. All or nothing: an account that is not there is 1269 and
/// leaves the others as they were.
pub(crate) async fn execute(toks: &[Tok], sess: &Session, mut i: usize) -> Result<()> {
    let mut accounts = Vec::new();
    loop {
        let (name, host, next) = parse_account(toks, i).ok_or_else(|| syntax_near(toks, i))?;
        accounts.push((name, host));
        i = next;
        match toks.get(i) {
            Some(Tok::Sym(',')) => i += 1,
            _ => break,
        }
    }
    let ignored = ["ignore", "unknown", "user"]
        .iter()
        .enumerate()
        .all(|(at, word)| toks.get(i + at).is_some_and(|t| t.is_word(word)));
    if ignored {
        i += 3;
    }
    if toks.get(i).is_some_and(|t| !matches!(t, Tok::Sym(';'))) {
        return Err(syntax_near(toks, i));
    }
    let (mut puts, mut deletes, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
    for (name, host) in accounts {
        let id = resolve_account(sess, &name, &host).await?;
        let record = match &id {
            Some(id) => sess.get(user_key(id)).await?,
            None => None,
        };
        let (Some(id), Some(record)) = (id, record) else {
            unknown.push(name);
            continue;
        };
        let mut record = elyra_core::users::decode_user(&record)
            .ok_or_else(|| Error::Storage("corrupt user record".into()))?;
        record.privilege = Privilege::Read;
        puts.push((user_key(&id), elyra_core::users::encode_user(&record)));
        puts.push((ugrant_key(&id), encode_global_privset(0)));
        for prefix in [
            table_grant_prefix(&id),
            routine_grant_prefix(&id),
            format!("sys::colgrant::{id}::").into_bytes(),
        ] {
            deletes.extend(scan_keys(sess, prefix).await?);
        }
    }
    if !unknown.is_empty() && !ignored {
        return Err(Error::Raised(
            1269,
            "Can't revoke all privileges for one or more of the requested users".into(),
        ));
    }
    sess.commit_write(puts, deletes).await?;
    for name in unknown {
        crate::diag::warning(3162, || format!("Authorization ID {name} does not exist."));
    }
    Ok(())
}

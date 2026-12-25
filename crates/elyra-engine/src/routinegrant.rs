//! The privileges on stored procedures and functions: EXECUTE, CREATE
//! ROUTINE and ALTER ROUTINE, held on every routine (`ON *.*`, `ON db.*`: the
//! account's global set) or on one (`ON PROCEDURE p`, `ON FUNCTION f`), by an
//! account itself or through its roles.
//!
//! A routine from before ElyraSQL recorded definers asks for none of them to
//! be run (see `runas`).

use elyra_core::users::{
    decode_privset, encode_privset, id_name, priv_bits, privset_to_names, routine_grant_key,
    routine_grant_prefix, routine_grant_suffix, user_key, RoutineKind, ROUTINE_GRANT_PREFIX,
};
use elyra_core::{Error, Result};

use crate::sqllex::Tok;
use crate::users::{
    effective_global_privset, parse_account, quoted_id, resolve_account, roles_of, scan_keys,
    stored_host, syntax_near,
};
use crate::{catalog, Session};

/// MySQL's 1370 for the account `user` (an id): it names the account's host,
/// not the client's.
pub(crate) async fn denied(sess: &Session, user: &str, what: &str, routine: &str) -> Error {
    let host = match stored_host(sess, user).await {
        Ok(host) => host,
        Err(error) => return error,
    };
    Error::Raised(
        1370,
        format!(
            "{what} command denied to user '{}'@'{host}' for routine '{}.{routine}'",
            id_name(user),
            sess.database()
        ),
    )
}

/// What the stored account `user` holds on a routine: its global set, and its
/// own and its active roles' grants on that one.
pub(crate) async fn held(
    sess: &Session,
    user: &str,
    kind: RoutineKind,
    routine: &str,
) -> Result<u32> {
    let mut bits = effective_global_privset(sess, user).await?;
    if bits & priv_bits::ROUTINE == priv_bits::ROUTINE || sess.account_gone(user) {
        return Ok(bits);
    }
    let own = |id: &str| routine_grant_key(id, kind, routine);
    if let Some(b) = crate::schemacache::get(sess, own(user)).await? {
        bits |= decode_privset(&b);
    }
    for role in roles_of(sess, user).await? {
        if let Some(b) = crate::schemacache::get(sess, own(&role)).await? {
            bits |= decode_privset(&b);
        }
    }
    Ok(bits)
}

/// The keys of every account's grants on a routine. They go with it: one
/// created later under its name starts with none.
pub(crate) async fn keys_of(
    sess: &Session,
    kind: RoutineKind,
    routine: &str,
) -> Result<Vec<Vec<u8>>> {
    let suffix = routine_grant_suffix(kind, routine);
    let mut keys = scan_keys(sess, ROUTINE_GRANT_PREFIX.to_vec()).await?;
    keys.retain(|key| {
        let rest = &key[ROUTINE_GRANT_PREFIX.len()..];
        rest.windows(2)
            .position(|w| w == b"::")
            .is_some_and(|at| rest[at + 2..] == suffix[..])
    });
    Ok(keys)
}

/// What the creator of a routine is granted on it, as MySQL does with
/// `automatic_sp_privileges`, on by default: unless it holds that anyway.
pub(crate) async fn creators(
    sess: &Session,
    user: &str,
    kind: RoutineKind,
    routine: &str,
) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    const OWN: u32 = priv_bits::EXECUTE | priv_bits::ALTER_ROUTINE;
    if user.is_empty() || !crate::users::is_stored_account(sess, user).await? {
        return Ok(None);
    }
    // Not `held`: what others were granted on a routine of that name is gone.
    if effective_global_privset(sess, user).await? & OWN == OWN {
        return Ok(None);
    }
    Ok(Some((
        routine_grant_key(user, kind, routine),
        encode_privset(OWN),
    )))
}

/// The `ON {PROCEDURE | FUNCTION}` of a `GRANT` or `REVOKE`: the kind, and
/// where its name starts. `ON function` alone is a table of that name.
pub(crate) fn object(toks: &[Tok]) -> Option<(RoutineKind, usize)> {
    let on = toks.iter().position(|t| t.is_word("on"))?;
    let kind = match toks.get(on + 1)? {
        t if t.is_word("procedure") => RoutineKind::Procedure,
        t if t.is_word("function") => RoutineKind::Function,
        _ => return None,
    };
    let next = toks.get(on + 2)?;
    let names = matches!(next, Tok::Word(_) | Tok::Str(_) | Tok::Sym('*'));
    (names && !next.is_word("to") && !next.is_word("from")).then_some((kind, on + 2))
}

/// `GRANT` or `REVOKE` of privileges on one routine, by `caller`; `all` when
/// it is an administrator, who holds everything. Checked as MySQL checks it:
/// the privileges named are the routine's (1144), the caller holds them, and
/// GRANT OPTION (1370), the routine is there (1305, GRANT alone), and then
/// each account (1410 for one that is not; 1403 for a grant to revoke that it
/// does not have). All or nothing.
pub(crate) async fn grant_revoke(
    toks: &[Tok],
    sess: &Session,
    (kind, name_at): (RoutineKind, usize),
    grant: bool,
    caller: &str,
    all: bool,
) -> Result<()> {
    let illegal = || {
        Error::Raised(
            1144,
            "Illegal GRANT/REVOKE command; please consult the manual to see which privileges can be used"
                .into(),
        )
    };
    let mut wanted = 0;
    let on = name_at - 2;
    for privilege in toks[1..on].split(|t| matches!(t, Tok::Sym(','))) {
        let words: Vec<&str> = privilege.iter().map(Tok::text).collect();
        if let Some(at) = privilege.iter().position(|t| matches!(t, Tok::Sym(_))) {
            return Err(syntax_near(privilege, at));
        }
        wanted |= match words.join(" ").to_ascii_lowercase().as_str() {
            "execute" => priv_bits::EXECUTE,
            "alter routine" => priv_bits::ALTER_ROUTINE,
            "all" | "all privileges" => priv_bits::EXECUTE | priv_bits::ALTER_ROUTINE,
            "grant option" => priv_bits::GRANT_OPTION,
            "usage" => 0,
            "" => return Err(syntax_near(toks, on)),
            _ => return Err(illegal()),
        };
    }

    // [db.]name, and nothing after it but TO or FROM. A name that is not
    // quoted comes with its database in one word.
    let sep = if grant { "to" } else { "from" };
    let mut at = name_at;
    let mut written = Vec::new();
    while let Some(token) = toks.get(at).filter(|t| !t.is_word(sep)) {
        match token {
            Tok::Word(word) => {
                for (i, part) in word.split('.').enumerate() {
                    if i > 0 {
                        written.push(None);
                    }
                    if !part.is_empty() {
                        written.push(Some(part));
                    }
                }
            }
            Tok::Str(name) => written.push(Some(name)),
            Tok::Sym('*') => return Err(illegal()),
            Tok::Sym(_) => return Err(syntax_near(toks, at)),
        }
        at += 1;
    }
    let (database, name) = match written[..] {
        [Some(name)] => (None, name.to_string()),
        [Some(database), None, Some(name)] => (Some(database), name.to_string()),
        _ => return Err(syntax_near(toks, name_at)),
    };
    if !toks.get(at).is_some_and(|t| t.is_word(sep)) {
        return Err(syntax_near(toks, at));
    }
    at += 1;

    let mut accounts = Vec::new();
    loop {
        let (account, host, next) = parse_account(toks, at).ok_or_else(|| syntax_near(toks, at))?;
        accounts.push((account, host));
        at = next;
        if !matches!(toks.get(at), Some(Tok::Sym(','))) {
            break;
        }
        at += 1;
    }
    if grant && toks.get(at).is_some_and(|t| t.is_word("with")) {
        let option = |i: usize, kw: &str| toks.get(at + i).is_some_and(|t| t.is_word(kw));
        if !(option(1, "grant") && option(2, "option")) {
            return Err(syntax_near(toks, at + 1));
        }
        wanted |= priv_bits::GRANT_OPTION;
        at += 3;
    }
    if at < toks.len() && !matches!(toks[at..], [Tok::Sym(';')]) {
        return Err(syntax_near(toks, at));
    }

    if !all {
        let missing = (wanted | priv_bits::GRANT_OPTION) & !held(sess, caller, kind, &name).await?;
        if missing != 0 {
            let what = if missing & priv_bits::EXECUTE != 0 {
                "execute"
            } else if missing & priv_bits::ALTER_ROUTINE != 0 {
                "alter routine"
            } else {
                "grant"
            };
            return Err(denied(sess, caller, what, &name).await);
        }
    }
    let here = match database {
        None => true,
        Some(database) => {
            let database = sqlparser::ast::ObjectName(vec![sqlparser::ast::Ident::new(database)]);
            crate::exec::selected_database_ident(sess, &database).is_ok()
        }
    };
    if grant && !(here && exists(sess, kind, &name).await?) {
        return Err(Error::RoutineMissing(kind.name(), name));
    }

    let mut writes: std::collections::BTreeMap<Vec<u8>, u32> = Default::default();
    for (account, host) in accounts {
        let id = resolve_account(sess, &account, &host).await?;
        let id = match id {
            Some(id) if sess.get(user_key(&id)).await?.is_some() => Some(id),
            _ => None,
        };
        let no_grant = || {
            Error::Raised(
                1403,
                format!(
                    "There is no such grant defined for user '{account}' on host '{host}' on routine '{name}'"
                ),
            )
        };
        let Some(id) = id else {
            return Err(if grant {
                Error::GrantCreatesUser
            } else {
                no_grant()
            });
        };
        let key = routine_grant_key(&id, kind, &name);
        let has = match writes.get(&key) {
            Some(bits) => *bits,
            None => sess
                .get(key.clone())
                .await?
                .map_or(0, |b| decode_privset(&b)),
        };
        if !grant && (!here || has == 0 || has & wanted != wanted) {
            return Err(no_grant());
        }
        writes.insert(key, if grant { has | wanted } else { has & !wanted });
    }
    let (kept, gone): (Vec<_>, Vec<_>) = writes.into_iter().partition(|(_, bits)| *bits != 0);
    sess.commit_write(
        kept.into_iter()
            .map(|(key, bits)| (key, encode_privset(bits)))
            .collect(),
        gone.into_iter().map(|(key, _)| key).collect(),
    )
    .await
}

/// Whether the routine is there.
pub(crate) async fn exists(sess: &Session, kind: RoutineKind, name: &str) -> Result<bool> {
    let key = match kind {
        RoutineKind::Procedure => catalog::proc_key(name),
        RoutineKind::Function => catalog::func_key(name),
    };
    Ok(sess.get(key).await?.is_some())
}

/// The `SHOW GRANTS` lines of the account `id` for single routines:
/// procedures, then functions, as MySQL lists them.
pub(crate) async fn shown(sess: &Session, id: &str) -> Result<Vec<String>> {
    let prefix = routine_grant_prefix(id);
    let mut lines = Vec::new();
    for kind in [RoutineKind::Procedure, RoutineKind::Function] {
        let prefix = [prefix.clone(), routine_grant_suffix(kind, "")].concat();
        for key in scan_keys(sess, prefix.clone()).await? {
            let Some(value) = sess.get(key.clone()).await? else {
                continue;
            };
            let bits = decode_privset(&value);
            let quoted = |name: &str| format!("`{}`", name.replace('`', "``"));
            lines.push(format!(
                "GRANT {} ON {} {}.{} TO {}{}",
                privset_to_names(bits & !priv_bits::GRANT_OPTION),
                kind.name(),
                quoted(&sess.database()),
                quoted(&String::from_utf8_lossy(&key[prefix.len()..])),
                quoted_id(sess, id).await?,
                if bits & priv_bits::GRANT_OPTION != 0 {
                    " WITH GRANT OPTION"
                } else {
                    ""
                }
            ));
        }
    }
    Ok(lines)
}

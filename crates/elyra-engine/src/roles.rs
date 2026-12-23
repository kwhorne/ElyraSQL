//! `SET ROLE`, `SET DEFAULT ROLE` and `CURRENT_ROLE()`.
//!
//! Every role granted to an account is activated when it logs in, as with
//! MySQL's `activate_all_roles_on_login=ON`, which `@@activate_all_roles_on_login`
//! reports. `SET ROLE` activates others per session (see [`RoleSelection`]);
//! the privilege checks read the roles through [`users::roles_of`], which
//! applies it. `SET DEFAULT ROLE` stores the roles `SET ROLE DEFAULT`
//! activates.
//!
//! A role has a host, as in MySQL: `CREATE ROLE 'r'@'localhost'` makes
//! `` `r`@`localhost` ``, and `r` alone is `` `r`@`%` ``; the two are
//! different roles. Roles are handled by their ids
//! (`elyra_core::users::account_id`), and shown by name and host.

use elyra_core::users::{account_id, default_role_key, default_role_prefix, id_name};
use elyra_core::{Error, Privilege, Result};

use crate::session::{RoleSelection, Session};
use crate::sqllex::{tokenize, Tok};
use crate::users;

/// The two role statements, told apart by their opening words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleStatement {
    SetRole,
    SetDefaultRole,
}

/// Whether `sql` (trimmed at the start) is `SET ROLE ...` or `SET DEFAULT
/// ROLE ...`. `SET role = 1` -- an assignment to a variable of that name --
/// is neither.
pub fn role_statement(sql: &str) -> Option<RoleStatement> {
    let word_end = |s: &str| {
        s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(s.len())
    };
    let first = &sql[..word_end(sql)];
    if !first.eq_ignore_ascii_case("set") {
        return None;
    }
    let mut rest = sql[first.len()..].trim_start();
    let mut kind = RoleStatement::SetRole;
    let w = &rest[..word_end(rest)];
    if w.eq_ignore_ascii_case("default") {
        kind = RoleStatement::SetDefaultRole;
        rest = rest[w.len()..].trim_start();
    }
    let w = &rest[..word_end(rest)];
    if !w.eq_ignore_ascii_case("role") {
        return None;
    }
    let after = &rest[w.len()..];
    // `SET ROLE` must be followed by a space, a quote or nothing: `SET roles
    // = 1` and `SET role=1` are assignments.
    let next = after.chars().next();
    if !matches!(
        next,
        None | Some(' ' | '\t' | '\r' | '\n' | '`' | '\'' | '"' | ';')
    ) {
        return None;
    }
    if after.trim_start().starts_with('=') {
        return None;
    }
    Some(kind)
}

/// A role as a statement names it: `name`, `'name'@'host'`.
struct RoleSpec {
    name: String,
    host: String,
}

impl RoleSpec {
    /// Whether this is `role`, an `(id, host)` as
    /// [`users::granted_role_ids`] lists them.
    fn is(&self, role: &(String, String)) -> bool {
        id_name(&role.0) == self.name && role.1 == self.host
    }

    /// The one of `granted` this is, by name and host.
    fn among<'a>(&self, granted: &'a [(String, String)]) -> Option<&'a (String, String)> {
        granted.iter().find(|role| self.is(role))
    }
}

/// Read `name[@host]` at `i`.
fn role_spec(toks: &[Tok], mut i: usize) -> Option<(RoleSpec, usize)> {
    let name = match toks.get(i)? {
        // The statements' own keywords are no role names unless quoted:
        // `SET ROLE NONE, r` and `SET DEFAULT ROLE DEFAULT TO u` are 1064.
        Tok::Word(w)
            if ["all", "default", "except", "none", "to"]
                .iter()
                .any(|kw| w.eq_ignore_ascii_case(kw)) =>
        {
            return None
        }
        Tok::Word(s) | Tok::Str(s) => s.clone(),
        Tok::Sym(_) => return None,
    };
    i += 1;
    let mut host = "%".to_string();
    if matches!(toks.get(i), Some(Tok::Sym('@'))) {
        match toks.get(i + 1)? {
            // Hosts are compared and shown lower-cased, as MySQL stores them.
            Tok::Word(h) | Tok::Str(h) => host = h.to_lowercase(),
            Tok::Sym(_) => return None,
        }
        i += 2;
    }
    Some((RoleSpec { name, host }, i))
}

/// A comma-separated list of roles at `i`, at least one.
fn role_list(toks: &[Tok], mut i: usize) -> Option<(Vec<RoleSpec>, usize)> {
    let mut roles = Vec::new();
    loop {
        let (role, next) = role_spec(toks, i)?;
        roles.push(role);
        i = next;
        if matches!(toks.get(i), Some(Tok::Sym(','))) {
            i += 1;
        } else {
            return Some((roles, i));
        }
    }
}

/// The tokens of a statement, without a trailing `;`.
fn statement_tokens(sql: &str) -> Vec<Tok> {
    let mut toks = tokenize(sql);
    while matches!(toks.last(), Some(Tok::Sym(';'))) {
        toks.pop();
    }
    toks
}

fn syntax_error(sql: &str) -> Error {
    Error::Parse(format!(
        "You have an error in your SQL syntax near '{}'",
        sql.trim()
    ))
}

/// `SET ROLE {DEFAULT | NONE | ALL [EXCEPT role, ...] | role, ...}` for `user`
/// on `sess`.
///
/// In a procedure or trigger that runs as its definer it is the definer's, as
/// in MySQL, and for the body alone. (A session that runs as an account
/// without roles, the administrator `root@%`, sets none.) It used to set the
/// caller's: a procedure that ran `SET ROLE ALL` undid the caller's `SET ROLE
/// NONE` for the rest of the session.
pub async fn set_role(sql: &str, sess: &Session, user: &str) -> Result<()> {
    if !sess.has_roles() {
        return set_role_as_definer(sql);
    }
    let toks = statement_tokens(sql);
    // After SET ROLE.
    let i = 2;
    let keyword = |kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    // Every form activates a fixed set, as in MySQL: `ALL` is the roles
    // granted now, and one granted later is not active until the next
    // `SET ROLE` or login.
    let active = if keyword("none") || keyword("default") {
        if toks.len() != i + 1 {
            return Err(syntax_error(sql));
        }
        if keyword("none") {
            Vec::new()
        } else {
            default_roles(sess, user).await?
        }
    } else if keyword("all") {
        let granted = users::granted_role_ids(sess, user).await?;
        if toks.len() == i + 1 {
            granted
        } else if toks.get(i + 1).is_some_and(|t| t.is_word("except")) {
            let Some((except, end)) = role_list(&toks, i + 2) else {
                return Err(syntax_error(sql));
            };
            if end != toks.len() {
                return Err(syntax_error(sql));
            }
            // A role the account was not granted is left out without an
            // error, as in MySQL.
            granted
                .into_iter()
                .filter(|role| !except.iter().any(|spec| spec.is(role)))
                .collect()
        } else {
            return Err(syntax_error(sql));
        }
    } else {
        let Some((roles, end)) = role_list(&toks, i) else {
            return Err(syntax_error(sql));
        };
        if end != toks.len() {
            return Err(syntax_error(sql));
        }
        let granted = users::granted_role_ids(sess, user).await?;
        let mut active = Vec::with_capacity(roles.len());
        for role in roles {
            let Some(id) = role.among(&granted) else {
                return Err(Error::RoleNotGranted(
                    role.name,
                    role.host,
                    users::quoted_id(sess, user).await?,
                ));
            };
            active.push(id.clone());
        }
        active.sort();
        active.dedup();
        active
    };
    let selection = RoleSelection::Only(active);
    sess.set_role_selection(user, selection);
    Ok(())
}

/// [`set_role`] inside a procedure or trigger, for its definer `root`, who
/// has no roles: `NONE`, `DEFAULT`, `ALL` and `ALL EXCEPT` change nothing,
/// and a role named is 3530. Nothing outlives the body.
fn set_role_as_definer(sql: &str) -> Result<()> {
    let toks = statement_tokens(sql);
    let i = 2;
    let keyword = |kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    if keyword("none") || keyword("default") {
        return if toks.len() == i + 1 {
            Ok(())
        } else {
            Err(syntax_error(sql))
        };
    }
    if keyword("all") {
        let valid = toks.len() == i + 1
            || (toks.get(i + 1).is_some_and(|t| t.is_word("except"))
                && role_list(&toks, i + 2).is_some_and(|(_, end)| end == toks.len()));
        return if valid {
            Ok(())
        } else {
            Err(syntax_error(sql))
        };
    }
    match role_list(&toks, i) {
        Some((mut roles, end)) if end == toks.len() => {
            let role = roles.remove(0);
            let (definer, definer_host) = crate::sessfn::DEFINER
                .rsplit_once('@')
                .unwrap_or(("root", "%"));
            Err(Error::RoleNotGranted(
                role.name,
                role.host,
                users::quoted_account(definer, definer_host),
            ))
        }
        _ => Err(syntax_error(sql)),
    }
}

/// `user`'s default roles that are still granted to it, as `(id, host)`,
/// sorted.
pub(crate) async fn default_roles(sess: &Session, user: &str) -> Result<Vec<(String, String)>> {
    let prefix = default_role_prefix(user);
    let defaults: Vec<String> = crate::schemacache::keys(sess, &prefix)
        .await?
        .iter()
        .map(|key| String::from_utf8_lossy(&key[prefix.len()..]).into_owned())
        .collect();
    Ok(users::granted_role_ids(sess, user)
        .await?
        .into_iter()
        .filter(|(id, _)| defaults.contains(id))
        .collect())
}

/// What `CURRENT_ROLE()` answers for `user` on `sess`: the active roles as
/// `` `r1`@`%`,`r2`@`localhost` ``, sorted, or `NONE`.
pub async fn current_role(sess: &Session, user: &str) -> Result<String> {
    let mut roles = match sess.role_selection(user) {
        // Activated at login or by SET ROLE: listed even once revoked, as in
        // MySQL (they no longer give any privilege; see `users::roles_of`).
        RoleSelection::Only(roles) => roles,
        RoleSelection::All => users::granted_role_ids(sess, user).await?,
    };
    if roles.is_empty() {
        return Ok("NONE".into());
    }
    roles.sort();
    Ok(roles
        .iter()
        .map(|(id, host)| users::quoted_account(id_name(id), host))
        .collect::<Vec<_>>()
        .join(","))
}

/// `SET DEFAULT ROLE {NONE | ALL | role, ...} TO user, ...`, run by `caller`
/// holding `granted`. An account sets its own default roles; anyone else's
/// takes ADMIN (MySQL's CREATE USER). `writable` is false on a read-only node.
pub async fn set_default_role(
    sql: &str,
    sess: &Session,
    caller: &str,
    granted: Privilege,
    writable: bool,
) -> Result<()> {
    enum Which {
        None,
        All,
        Roles(Vec<RoleSpec>),
    }
    let toks = statement_tokens(sql);
    // After SET DEFAULT ROLE.
    let mut i = 3;
    let which = if toks.get(i).is_some_and(|t| t.is_word("none")) {
        i += 1;
        Which::None
    } else if toks.get(i).is_some_and(|t| t.is_word("all")) {
        i += 1;
        Which::All
    } else {
        let Some((roles, end)) = role_list(&toks, i) else {
            return Err(syntax_error(sql));
        };
        i = end;
        Which::Roles(roles)
    };
    if !toks.get(i).is_some_and(|t| t.is_word("to")) {
        return Err(syntax_error(sql));
    }
    i += 1;
    // (name, host, id): the id of the account it names, or `None` when there
    // is none.
    let mut targets = Vec::new();
    loop {
        // `TO CURRENT_USER` is a syntax error in MySQL: names only.
        let Some((name, host, next)) = users::parse_account(&toks, i) else {
            return Err(syntax_error(sql));
        };
        if matches!(toks.get(i), Some(Tok::Word(w)) if w.eq_ignore_ascii_case("current_user")) {
            return Err(syntax_error(sql));
        }
        // An account configured at startup is the caller, at `%`, though
        // none is stored.
        let id = match users::resolve_account(sess, &name, &host).await? {
            Some(id) => Some(id),
            None => Some(account_id(&name, &host)).filter(|id| id == caller),
        };
        targets.push((name, host, id));
        i = next;
        if matches!(toks.get(i), Some(Tok::Sym(','))) {
            i += 1;
        } else {
            break;
        }
    }
    if i != toks.len() {
        return Err(syntax_error(sql));
    }
    if targets
        .iter()
        .any(|(_, _, id)| id.as_deref() != Some(caller))
        && granted < Privilege::Admin
    {
        return Err(Error::SpecificAccessDenied("CREATE USER"));
    }
    if !writable {
        return Err(Error::Query(
            "access denied: SET DEFAULT ROLE writes accounts, and this node is read-only".into(),
        ));
    }
    // All or nothing, as in MySQL: one refused account changes none.
    let mut puts = Vec::new();
    let mut deletes = Vec::new();
    for (target_name, target_host, id) in &targets {
        let target = id
            .clone()
            .unwrap_or_else(|| account_id(target_name, target_host));
        let target = &target;
        let roles = match &which {
            Which::None => Vec::new(),
            Which::All => {
                if id.is_none() {
                    return Err(Error::UnknownAuthId(
                        target_name.clone(),
                        target_host.clone(),
                    ));
                }
                users::granted_roles(sess, target).await?
            }
            Which::Roles(roles) => {
                let have = users::granted_role_ids(sess, target).await?;
                let mut ids = Vec::with_capacity(roles.len());
                for role in roles {
                    let Some((role_id, _)) = role.among(&have) else {
                        return Err(Error::RoleNotGranted(
                            role.name.clone(),
                            role.host.clone(),
                            users::quoted_account(target_name, target_host),
                        ));
                    };
                    ids.push(role_id.clone());
                }
                ids
            }
        };
        let prefix = default_role_prefix(target);
        for key in crate::schemacache::keys(sess, &prefix).await?.iter() {
            deletes.push(key.clone());
        }
        for role in roles {
            let key = default_role_key(target, &role);
            deletes.retain(|k| *k != key);
            puts.push((key, vec![1]));
        }
    }
    if !puts.is_empty() || !deletes.is_empty() {
        sess.commit_write(puts, deletes).await?;
    }
    Ok(())
}

//! `CREATE`, `ALTER` and `DROP` of stored procedures and functions, and who
//! may: an administrator, and as in MySQL an account with CREATE ROUTINE or
//! ALTER ROUTINE.

use elyra_core::users::{id_name, priv_bits, RoutineKind};
use elyra_core::{Error, Privilege, Result};

use crate::catalog::{self, ProcSource};
use crate::proc::{self, Characteristics};
use crate::runas::Caller;
use crate::sqllex::keyword_at;
use crate::{
    diag, drop_if_exists, exec, mysql_named_object, parse_create_procedure, predicate,
    require_privilege, routine_check, routine_ident, routinegrant, runas, session, storedfn, users,
    CreateProcedure, Engine, PrivilegedAction, QueryResult, Session,
};

/// The time, in whole seconds, as a routine's `Created` has it.
fn now() -> i64 {
    predicate::wall_micros() / 1_000_000 * 1_000_000
}

fn encoded<T: serde::Serialize>(value: &T) -> Result<Vec<u8>> {
    bincode::serialize(value).map_err(|e| Error::Storage(e.to_string()))
}

/// Refuse a language that is not SQL: a body in one is not SQL to run.
pub(crate) fn sql_only(about: &Characteristics) -> Result<()> {
    match &about.language {
        Some(language) if !language.eq_ignore_ascii_case("sql") => Err(Error::Unsupported(
            format!("LANGUAGE {language} in a stored program"),
        )),
        _ => Ok(()),
    }
}

/// `sql`, which creates, alters or drops a procedure or a function, with one
/// space between the words that say so and nothing before them: the form such
/// a statement is recognised in. `None` when it is that already, or another
/// statement.
pub(crate) fn plain_head(sql: &str) -> Option<String> {
    let first = sql.bytes().next()?;
    if !matches!(first | 0x20, b'c' | b'a' | b'd') && !matches!(first, b'/' | b'-' | b'#') {
        return None;
    }
    let words = crate::sqllex::leading_words(sql, 4);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let head = match words[..] {
        ["create" | "alter" | "drop", "procedure" | "function", ..] => words[..2].join(" "),
        ["create", "or", "replace", "procedure"] => words.join(" "),
        _ => return None,
    };
    if sql
        .get(..head.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(&head))
    {
        return None;
    }
    let tokens = crate::spanned_tokens(sql);
    let (_, last) = tokens.get(head.split(' ').count() - 1)?;
    Some(format!("{head}{}", &sql[last.end..]))
}

/// The key a routine's [`ProcSource`] is stored under.
fn source_key(kind: RoutineKind, name: &str) -> Vec<u8> {
    match kind {
        RoutineKind::Procedure => catalog::procsrc_key(name),
        RoutineKind::Function => catalog::func_key(name),
    }
}

impl Engine {
    /// Whether `caller` may execute the routine `name`. An account stored
    /// nowhere may: no one could grant it that.
    pub(crate) async fn may_execute(
        &self,
        user: &str,
        sess: &Session,
        kind: RoutineKind,
        name: &str,
    ) -> Result<bool> {
        if user.is_empty() || self.reads_every_table(user, sess).await? {
            return Ok(true);
        }
        Ok(
            routinegrant::held(sess, user, kind, name).await? & priv_bits::EXECUTE != 0
                || users::effective_global(sess, user).await? >= Privilege::Admin,
        )
    }

    /// Whether `caller` may take `action` on the routine `name`: whether it
    /// is an administrator, or else has `needed` (CREATE ROUTINE, 1044, or
    /// ALTER ROUTINE, 1370).
    async fn authorize_routine(
        &self,
        caller: Caller<'_>,
        sess: &Session,
        action: PrivilegedAction,
        needed: u32,
        kind: RoutineKind,
        name: &str,
    ) -> Result<bool> {
        let tier = self
            .statement_privilege(caller.privilege, caller.user, sess)
            .await?;
        if tier >= Privilege::Admin {
            return Ok(true);
        }
        // No grant makes a read-only node writable, nor lets an account
        // stored nowhere do more than its tier.
        if self.node_read_only()
            || caller.user.is_empty()
            || sess.privilege_cap() < Privilege::Admin
        {
            require_privilege(tier, action)?;
        }
        let account = caller.user;
        let stored = !self.reads_every_table(account, sess).await?;
        if stored && routinegrant::held(sess, account, kind, name).await? & needed != 0 {
            return Ok(false);
        }
        if needed == priv_bits::CREATE_ROUTINE {
            return Err(Error::DbAccessDenied(
                id_name(account).to_string(),
                users::stored_host(sess, account).await?,
                sess.database(),
            ));
        }
        Err(routinegrant::denied(sess, account, "alter routine", name).await)
    }

    /// `CREATE [OR REPLACE] PROCEDURE` or `CREATE FUNCTION`.
    pub(crate) async fn create_routine(
        &self,
        sql: &str,
        kind: RoutineKind,
        caller: Caller<'_>,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        let keyword = kind.name().to_ascii_lowercase();
        let action = match kind {
            RoutineKind::Procedure => PrivilegedAction::CreateProcedure,
            RoutineKind::Function => PrivilegedAction::CreateFunction,
        };
        // The body is parsed now, not first at CALL. A body that cannot be
        // parsed should fail for the person who wrote it, with the statement
        // in front of them -- not for whoever calls the procedure later,
        // after it has been stored and has survived a restart. MySQL's
        // checks of what it declares and names are made here too. (An
        // account that may create none is told so first.)
        let object = mysql_named_object(sql, &keyword)?;
        let name = exec::object_ident(sess, &object)?;
        let admin = self
            .authorize_routine(caller, sess, action, priv_bits::CREATE_ROUTINE, kind, &name)
            .await?;
        let (mut source, procedure, if_not_exists) = match kind {
            RoutineKind::Function => {
                let (source, if_not_exists) = storedfn::read_create(self, sess, sql)?;
                (source, None, if_not_exists)
            }
            RoutineKind::Procedure => {
                let CreateProcedure {
                    def,
                    definition,
                    label,
                    statements,
                    if_not_exists,
                    ..
                } = parse_create_procedure(sql)?;
                routine_check::check_procedure(&def.params, label.as_deref(), &statements)?;
                let source = ProcSource::unrecorded(name.clone(), definition, now());
                (source, Some(encoded(&def)?), if_not_exists)
            }
        };
        // Its body runs under the mode it is created under, as in MySQL, and
        // as the account that creates it, or the one `DEFINER` names.
        source.sql_mode = Some(session::canonical_sql_mode(&sess.sql_mode()));
        source.definer = Some(runas::definer_of_new(sess, admin).await?);

        let _change = users::changes().lock().await;
        // An existing routine is MySQL's 1304, a note with `IF NOT EXISTS`;
        // `CREATE OR REPLACE PROCEDURE` replaces it, and leaves what was
        // granted on it, as in MariaDB, whose statement it is.
        let replace = kind == RoutineKind::Procedure
            && !{
                let after = sql.trim_start()["create".len()..].trim_start();
                keyword_at(after, 0, "procedure")
            };
        let exists = routinegrant::exists(sess, kind, &name).await?;
        if exists && !replace {
            let message = format!("{} {name} already exists", kind.name());
            if if_not_exists {
                diag::note(1304, || message);
                return Ok(vec![QueryResult::empty_ok()]);
            }
            return Err(routine_check::sp_error(1304, message));
        }
        if exists {
            self.authorize_change(caller, sess, action, kind, &name)
                .await?;
        }
        let mut puts = vec![(source_key(kind, &name), encoded(&source)?)];
        puts.extend(procedure.map(|def| (catalog::proc_key(&name), def)));
        let mut deletes = Vec::new();
        if !exists {
            // What an older version, which knew no such grants, left of them
            // when it dropped a routine of that name.
            deletes = routinegrant::keys_of(sess, kind, &name).await?;
            puts.extend(routinegrant::creators(sess, caller.user, kind, &name).await?);
            deletes.retain(|key| !puts.iter().any(|(put, _)| put == key));
        }
        sess.commit_write(puts, deletes).await?;
        // Only a call that names the database reaches it.
        if kind == RoutineKind::Function && exec::is_function_name(&name) {
            diag::note(1585, || {
                format!("This function '{name}' has the same name as a native function")
            });
        }
        Ok(vec![QueryResult::empty_ok()])
    }

    /// Whether `caller` may change or drop the routine `name`, which exists:
    /// ALTER ROUTINE on it, and one that an administrator defined takes an
    /// administrator (MySQL's SYSTEM_USER) -- as does one from before
    /// definers were recorded.
    async fn authorize_change(
        &self,
        caller: Caller<'_>,
        sess: &Session,
        action: PrivilegedAction,
        kind: RoutineKind,
        name: &str,
    ) -> Result<Option<ProcSource>> {
        let admin = self
            .authorize_routine(caller, sess, action, priv_bits::ALTER_ROUTINE, kind, name)
            .await?;
        let stored = sess.get(source_key(kind, name)).await?;
        let source = stored.as_deref().and_then(ProcSource::decode);
        if !admin && routinegrant::exists(sess, kind, name).await? {
            let definer = source.as_ref().and_then(|s| s.definer.as_deref());
            let of_admin = match definer {
                Some(definer) => runas::is_admin(sess, definer).await?,
                None => true,
            };
            if of_admin {
                return Err(Error::SpecificAccessDenied("SYSTEM_USER"));
            }
        }
        Ok(source)
    }

    /// `DROP {PROCEDURE | FUNCTION} [IF EXISTS] name`: what was granted on it
    /// goes with it.
    pub(crate) async fn drop_routine(
        &self,
        sql: &str,
        kind: RoutineKind,
        caller: Caller<'_>,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        let action = match kind {
            RoutineKind::Procedure => PrivilegedAction::DropProcedure,
            RoutineKind::Function => PrivilegedAction::DropFunction,
        };
        storedfn::check_drop(sql)?;
        let object = mysql_named_object(sql, &kind.name().to_ascii_lowercase())?;
        let _change = users::changes().lock().await;
        // A missing routine is MySQL's 1305 unless `IF EXISTS`, and a note
        // then; it used to be dropped silently either way. One of another
        // database is missing too.
        let missing = match routine_ident(sess, &object, kind.name()) {
            Ok(name) => {
                self.authorize_change(caller, sess, action, kind, &name)
                    .await?;
                if routinegrant::exists(sess, kind, &name).await? {
                    let mut keys = routinegrant::keys_of(sess, kind, &name).await?;
                    keys.push(source_key(kind, &name));
                    if kind == RoutineKind::Procedure {
                        keys.push(catalog::proc_key(&name));
                    }
                    sess.commit_write(vec![], keys).await?;
                    return Ok(vec![QueryResult::empty_ok()]);
                }
                Error::RoutineMissing(kind.name(), format!("{}.{name}", sess.database()))
            }
            Err(error) => {
                // Of whether it is there, only one who may drop it is told.
                let tier = self
                    .statement_privilege(caller.privilege, caller.user, sess)
                    .await?;
                require_privilege(tier, action)?;
                error
            }
        };
        if matches!(missing, Error::RoutineMissing(..)) && drop_if_exists(sql) {
            diag::note(1305, || missing.to_string());
            return Ok(vec![QueryResult::empty_ok()]);
        }
        Err(missing)
    }

    /// `ALTER {PROCEDURE | FUNCTION} name [characteristic ...]`: what it does
    /// not name stays as it was, and so do its body and its definer.
    pub(crate) async fn alter_routine(
        &self,
        sql: &str,
        kind: RoutineKind,
        caller: Caller<'_>,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        let action = match kind {
            RoutineKind::Procedure => PrivilegedAction::AlterProcedure,
            RoutineKind::Function => PrivilegedAction::AlterFunction,
        };
        let about = read_alter(sql)?;
        let object = mysql_named_object(sql, &kind.name().to_ascii_lowercase())?;
        let name = routine_ident(sess, &object, kind.name())?;
        let _change = users::changes().lock().await;
        let source = self
            .authorize_change(caller, sess, action, kind, &name)
            .await?;
        if !routinegrant::exists(sess, kind, &name).await? {
            return Err(Error::RoutineMissing(
                kind.name(),
                format!("{}.{name}", sess.database()),
            ));
        }
        let mut source = match source {
            Some(source) => source,
            // A procedure of which only its body was kept.
            None => exec::procedure_source(sess, &name)
                .await?
                .ok_or_else(|| Error::Storage(format!("procedure {name} cannot be read")))?,
        };
        // MySQL leaves the comment as it is when it is given as ''.
        let altered = &mut source.altered;
        if let Some(comment) = about.comment {
            let given = exec::literal_text(&comment);
            if !given.is_empty() {
                altered.comment = Some(comment);
            }
        }
        if let Some(access) = about.data_access {
            altered.data_access = Some(access.to_string());
        }
        if about.invoker.is_some() {
            altered.invoker = about.invoker;
            // One from before definers were recorded runs as MySQL's do once
            // it is said how, as whoever says it.
            if source.definer.is_none() {
                source.definer = Some(sess.current_account());
            }
        }
        source.modified = Some(now());
        sess.commit_write(
            vec![(source_key(kind, &name), encoded(&source)?)],
            Vec::new(),
        )
        .await?;
        Ok(vec![QueryResult::empty_ok()])
    }

    /// The procedure the `CALL` `sql` names -- its name, its body and its
    /// recorded source -- which `user` may execute, or 1370. As in MySQL that
    /// is also the answer for one that is not there: only who may call it is
    /// told that.
    pub(crate) async fn called_procedure(
        &self,
        sql: &str,
        user: &str,
        sess: &Session,
    ) -> Result<(String, proc::ProcDef, Option<ProcSource>)> {
        let procedure = mysql_named_object(sql, "call")?;
        let name = routine_ident(sess, &procedure, "PROCEDURE")?;
        let body = sess.get(catalog::proc_key(&name)).await?;
        let source = match body {
            Some(_) => catalog::load_proc_source(sess, &name).await?,
            None => None,
        };
        // Any account calls one from before definers were recorded, with its
        // own rights.
        let recorded = body.is_none() || source.as_ref().is_some_and(|s| s.definer.is_some());
        if recorded
            && !self
                .may_execute(user, sess, RoutineKind::Procedure, &name)
                .await?
        {
            return Err(routinegrant::denied(sess, user, "execute", &name).await);
        }
        let Some(body) = body else {
            return Err(Error::RoutineMissing(
                "PROCEDURE",
                format!("{}.{name}", sess.database()),
            ));
        };
        let def = bincode::deserialize(&body).map_err(|e| Error::Storage(e.to_string()))?;
        Ok((name, def, source))
    }
}

/// The characteristics an `ALTER PROCEDURE` or `ALTER FUNCTION` gives.
fn read_alter(sql: &str) -> Result<Characteristics> {
    let failed = |fail: proc::Fail| fail.into_error(sql);
    let mut t = proc::Tokens::new(sql);
    t.advance(2);
    let name = |t: &mut proc::Tokens<'_>| {
        let at = t.at();
        // MySQL has no `ALTER ... IF EXISTS`.
        if t.is_word("if") {
            return Err(failed(proc::Fail::At(at)));
        }
        t.name().ok_or_else(|| failed(proc::Fail::At(at)))
    };
    name(&mut t)?;
    if t.take_punct(b'.') {
        name(&mut t)?;
    }
    let from = t.at();
    let about = Characteristics::parse(&mut t).map_err(failed)?;
    // DETERMINISTIC is no characteristic to alter: MySQL's 1064 at the word.
    if let Some(at) = about.determinism {
        return Err(failed(proc::Fail::At(at.max(from))));
    }
    t.end_of_statement().map_err(failed)?;
    if about
        .language
        .as_ref()
        .is_some_and(|language| !language.eq_ignore_ascii_case("sql"))
    {
        return Err(Error::Raised(
            6004,
            "Altering the language of an existing routine is not possible.".into(),
        ));
    }
    Ok(about)
}

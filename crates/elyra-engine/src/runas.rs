//! Whose rights a stored procedure, function or trigger runs with.
//!
//! As in MySQL, a routine runs as its definer (`SQL SECURITY DEFINER`, the
//! default) or as whoever calls it (`INVOKER`), and a trigger as its
//! definer. The definer is found as a view's is
//! ([`crate::users::definer_account`]); one that is no account is 1449, and
//! a routine's definer must itself hold EXECUTE on it (1370).
//!
//! A routine stored before ElyraSQL recorded definers runs as it always has:
//! with its caller's rights, `CURRENT_USER()` being `root@%`, and with no
//! EXECUTE asked of anyone. Such a trigger runs as the server's
//! administrator.
//!
//! An account that is stored nowhere -- one configured at startup with a
//! tier, an embedded session, the MCP server's -- does no more through a
//! definer's rights than its own tier allows: it needs no EXECUTE, as nobody
//! could grant it, and a read-only one has to stay read-only.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use elyra_core::users::{id_name, priv_bits, RoutineKind};
use elyra_core::{Error, Privilege, Result};

use crate::catalog::ProcSource;
use crate::session::{DefinerGuard, Program};
use crate::users::{self, Definer};
use crate::Session;

/// Who is running what calls a routine: the account, by id (empty: the
/// server itself, or an embedded session), and the tier it was given.
#[derive(Clone, Copy)]
pub(crate) struct Caller<'c> {
    pub(crate) privilege: Privilege,
    pub(crate) user: &'c str,
}

/// What a stored program's statements run with, until it is dropped.
pub(crate) struct Entered<'s> {
    _program: Option<DefinerGuard<'s>>,
    pub(crate) privilege: Privilege,
    pub(crate) user: Arc<str>,
}

/// An account a definer names, resolved.
#[derive(Debug, Clone)]
struct RunAs {
    privilege: Privilege,
    /// Empty for an account configured at startup.
    user: Arc<str>,
    /// What `CURRENT_USER()` answers.
    account: Arc<str>,
}

/// What was resolved at one schema generation, by the definer's name and the
/// routine it was asked for: a function runs once for each row.
#[derive(Debug, Default)]
pub(crate) struct Memo {
    generation: u64,
    known: HashMap<(String, Option<(RoutineKind, String)>), RunAs>,
}

/// Whether a routine says `SQL SECURITY INVOKER`: in its `CREATE`, as
/// `created` says, or in an `ALTER` since.
pub(crate) fn invoker(source: &ProcSource, created: bool) -> bool {
    source.altered.invoker.unwrap_or(created)
}

/// Run the routine `source` (`None`: a procedure so old that only its body
/// was kept), whose `CREATE` says `SQL SECURITY INVOKER` when `invoker`, as
/// it runs when `caller` calls it.
///
/// `view` is the definer of the view that calls it, for a call in one: what
/// a view does is done with its definer's rights, a call of an INVOKER
/// function too.
pub(crate) async fn routine<'s>(
    sess: &'s Session,
    kind: RoutineKind,
    source: Option<&ProcSource>,
    invoker: bool,
    caller: Caller<'_>,
    view: Option<&str>,
) -> Result<Entered<'s>> {
    let recorded = source.and_then(|s| Some((s, s.definer.as_deref()?)));
    let Some((source, definer)) = recorded else {
        let mut program = Program::new(crate::sessfn::DEFINER);
        program.cap = sess.privilege_cap();
        program.callers = true;
        return Ok(Entered {
            _program: Some(sess.enter_program(program)),
            privilege: caller.privilege,
            user: caller.user.into(),
        });
    };
    if !self::invoker(source, invoker) {
        return enter(sess, definer, Some((kind, &source.name)), caller).await;
    }
    if let Some(definer) = view {
        return enter(sess, definer, None, caller).await;
    }
    // The server refreshes a materialized view with all its rights, for
    // whoever reads it: they are not for a function of someone's to have.
    if sess.in_upkeep() {
        return enter(sess, definer, None, caller).await;
    }
    Ok(Entered {
        _program: None,
        privilege: caller.privilege,
        user: caller.user.into(),
    })
}

/// Run a trigger whose definer is `definer`; `None` for one from before they
/// were recorded.
pub(crate) async fn trigger<'s>(sess: &'s Session, definer: Option<&str>) -> Result<Entered<'s>> {
    match definer {
        // Whoever fired it held what its statement needs: the trigger does
        // what its definer may, whatever they may.
        Some(definer) => {
            let account = resolve(sess, definer, None).await?;
            Ok(run_as(sess, account, Privilege::Admin))
        }
        None => Ok(Entered {
            _program: Some(sess.enter_program(Program::new(crate::sessfn::DEFINER))),
            privilege: Privilege::Admin,
            user: "".into(),
        }),
    }
}

/// The server's own work for a session, with all rights: a materialized
/// view's refresh.
pub(crate) fn upkeep(sess: &Session) -> DefinerGuard<'_> {
    let mut program = Program::new(&sess.current_account());
    program.upkeep = true;
    sess.enter_program(program)
}

/// Run as `definer`, for `caller`.
async fn enter<'s>(
    sess: &'s Session,
    definer: &str,
    routine: Option<(RoutineKind, &str)>,
    caller: Caller<'_>,
) -> Result<Entered<'s>> {
    let mut cap = sess.privilege_cap();
    if caller.user.is_empty() || !users::is_stored_account(sess, caller.user).await? {
        cap = cap.min(caller.privilege);
    }
    let account = resolve(sess, definer, routine).await?;
    Ok(run_as(sess, account, cap))
}

fn run_as(sess: &Session, account: RunAs, cap: Privilege) -> Entered<'_> {
    let mut program = Program::new("");
    program.account = account.account;
    program.id = (!account.user.is_empty()).then(|| account.user.clone());
    program.cap = cap;
    // A read-only node gives no one more than it gave the connection.
    let read_only = sess.engine().is_some_and(crate::Engine::node_read_only);
    let most = if read_only { Privilege::Read } else { cap };
    Entered {
        _program: Some(sess.enter_program(program)),
        privilege: account.privilege.min(most),
        user: account.user,
    }
}

/// The account `definer`, `user@host`, names, which holds EXECUTE on
/// `routine` when one is given.
async fn resolve(
    sess: &Session,
    definer: &str,
    routine: Option<(RoutineKind, &str)>,
) -> Result<RunAs> {
    // Loaded before the reads, so a change during them leaves this stale.
    let generation = elyra_storage::schema_generation();
    let key = (
        definer.to_string(),
        routine.map(|(kind, name)| (kind, name.to_string())),
    );
    let remember = sess.schema_cache_ok();
    let memo = || sess.run_as_memo.lock().unwrap_or_else(|e| e.into_inner());
    if remember {
        let memo = memo();
        if memo.generation == generation {
            if let Some(known) = memo.known.get(&key) {
                return Ok(known.clone());
            }
        }
    }
    let startup = sess.startup_accounts();
    let (name, host) = definer.rsplit_once('@').unwrap_or((definer, "%"));
    let found = match users::definer_account(sess, definer, &startup).await? {
        Definer::Startup => RunAs {
            privilege: startup.tier_of(name),
            user: "".into(),
            account: definer.into(),
        },
        Definer::Account(id) => {
            let host = users::stored_host(sess, &id).await?;
            if let Some((kind, routine)) = routine {
                // With its roles, as it runs: not those the session, which
                // may be the same account's, has active.
                let mut program = Program::new("");
                program.id = Some(id.as_str().into());
                let _program = sess.enter_program(program);
                let bits = crate::routinegrant::held(sess, &id, kind, routine).await?;
                if bits & priv_bits::EXECUTE == 0
                    && users::effective_global(sess, &id).await? < Privilege::Admin
                {
                    return Err(crate::routinegrant::denied(sess, &id, "execute", routine).await);
                }
            }
            RunAs {
                // Raised by its grants for each statement.
                privilege: Privilege::Read,
                account: format!("{}@{host}", id_name(&id)).into(),
                user: id.into(),
            }
        }
        Definer::Missing => {
            return Err(Error::NoSuchDefiner(name.to_string(), host.to_lowercase()))
        }
    };
    if remember {
        let mut memo = memo();
        if memo.generation != generation {
            memo.known.clear();
            memo.generation = generation;
        }
        memo.known.insert(key, found.clone());
    }
    Ok(found)
}

/// The definer of what `sess` creates: the `DEFINER` clause's account, which
/// only an administrator may give another than its own (1227), or its own. One
/// that is no account is note 1449, as in MySQL: it may be created later.
pub(crate) async fn definer_of_new(sess: &Session, admin: bool) -> Result<String> {
    let own = sess.current_account();
    let clause = sess.take_view_clauses().and_then(|clauses| clauses.definer);
    let Some(definer) = clause else {
        return Ok(own);
    };
    if !admin && definer != own {
        return Err(Error::SpecificAccessDenied("SUPER or SET_ANY_DEFINER"));
    }
    if let Definer::Missing =
        users::definer_account(sess, &definer, &sess.startup_accounts()).await?
    {
        let (name, host) = definer.rsplit_once('@').unwrap_or((&definer, "%"));
        let error = Error::NoSuchDefiner(name.to_string(), host.to_string());
        crate::diag::note(1449, || error.to_string());
    }
    Ok(definer)
}

/// Whether the account `definer` names is an administrator: one with ALTER
/// ROUTINE alone may not change or drop what it defined (MySQL's SYSTEM_USER).
pub(crate) async fn is_admin(sess: &Session, definer: &str) -> Result<bool> {
    let startup = sess.startup_accounts();
    Ok(
        match users::definer_account(sess, definer, &startup).await? {
            Definer::Startup => true,
            Definer::Account(id) => users::effective_global(sess, &id).await? >= Privilege::Admin,
            Definer::Missing => false,
        },
    )
}

/// MySQL's warning 4005 for each of `accounts` -- one that goes, comes or is
/// renamed -- that is the definer of a view, a routine or a trigger: what
/// runs as an account does not follow it, and does run as another that takes
/// its name.
pub(crate) async fn warn_definers(sess: &Session, accounts: Vec<(String, String)>) -> Result<()> {
    let mut views = HashSet::new();
    for key in users::scan_keys(sess, crate::definer::view_security_key("")).await? {
        let security = sess.get(key).await?;
        views.extend(security.map(|bytes| crate::definer::decode(&bytes).definer));
    }
    let mut routines = HashSet::new();
    for prefix in [&b"sys::procsrc::"[..], crate::catalog::FUNCTION_PREFIX] {
        for key in users::scan_keys(sess, prefix.to_vec()).await? {
            let source = sess.get(key).await?;
            let source = source.and_then(|bytes| ProcSource::decode(&bytes));
            routines.extend(source.and_then(|source| source.definer));
        }
    }
    let triggers = crate::exec::all_triggers(sess).await?;
    let triggers: HashSet<String> = triggers.into_iter().filter_map(|t| t.definer).collect();
    let mut warned = HashSet::new();
    for (name, host) in accounts {
        let is = |definer: &String| {
            let (of, at) = definer.rsplit_once('@').unwrap_or((definer, "%"));
            of == name && at.eq_ignore_ascii_case(&host)
        };
        if !warned.insert((name.clone(), host.clone())) {
            continue;
        }
        for (what, definers) in [
            ("view", &views),
            ("stored routine", &routines),
            ("trigger", &triggers),
        ] {
            if definers.iter().any(is) {
                crate::diag::warning(4005, || {
                    format!(
                        "User '{name}'@'{host}' is referenced as a definer account in a {what}."
                    )
                });
            }
        }
    }
    Ok(())
}

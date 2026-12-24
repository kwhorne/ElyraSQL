//! Triggers as a statement runs them: a table's triggers for one timing and
//! event, their bodies parsed once for the statement.

use std::sync::Arc;

use elyra_core::{Error, Result, Schema, Value};
use sqlparser::ast::Statement;

use crate::catalog::{self, TrigEvent, TriggerDef};
use crate::proc::{self, ProcStmt, SetTarget};
use crate::procrun::{Frame, Runner, TriggerRow};
use crate::{diag, exec, routine_check, Engine, Session, SpanTok};

/// A trigger, ready to run for each row.
#[derive(Debug)]
pub(crate) struct RowTrigger {
    sql_mode: String,
    /// See [`TriggerDef::definer`].
    definer: Option<String>,
    body: Body,
    /// See [`runs_sql`].
    runs_sql: bool,
}

#[derive(Debug)]
enum Body {
    /// A BEFORE trigger that only sets columns of `NEW`: column and
    /// expression.
    Assign(Vec<(String, String)>),
    /// An AFTER trigger of SQL statements only, as text.
    Sql(String),
    Program(Vec<ProcStmt>),
}

/// A table's triggers of one timing and event.
pub(crate) type RowTriggers = Arc<Vec<Arc<RowTrigger>>>;

/// Those of `triggers`, a table's, that run `before` or after `event`.
pub(crate) fn of(triggers: &[TriggerDef], before: bool, event: TrigEvent) -> Result<RowTriggers> {
    triggers
        .iter()
        .filter(|t| t.before == before && t.event == event)
        .map(RowTrigger::of)
        .collect::<Result<Vec<_>>>()
        .map(Arc::new)
}

/// Whether a statement firing `events` of a table with `triggers` writes one
/// row at a time, running its triggers around it: one of them runs SQL, and
/// what it reads or fails on depends on the rows before.
///
/// Only in a transaction -- the statement's own, or the one it is in (see
/// [`fired_by`]) -- where all of it is undone together.
pub(crate) fn row_by_row(
    sess: &Session,
    triggers: &[TriggerDef],
    events: &[TrigEvent],
) -> Result<bool> {
    if triggers.is_empty() || sess.engine().is_none() || !sess.in_txn() {
        return Ok(false);
    }
    for t in triggers.iter().filter(|t| events.contains(&t.event)) {
        if RowTrigger::of(t)?.runs_sql {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the body `body` runs a statement or a query of its own: it names
/// one, or a function that reads what the session's last statement did.
/// Without, a trigger only sets variables and columns of its row.
fn runs_sql(body: &str) -> bool {
    const WORDS: [&str; 14] = [
        "select",
        "insert",
        "update",
        "delete",
        "replace",
        "call",
        "open",
        "table",
        "values",
        "with",
        "savepoint",
        "last_insert_id",
        "row_count",
        "found_rows",
    ];
    if crate::storedfn::text_calls(body) {
        return true;
    }
    crate::spanned_tokens(body)
        .into_iter()
        .any(|(kind, range)| {
            kind == SpanTok::Word
                && WORDS
                    .iter()
                    .any(|word| body[range.clone()].eq_ignore_ascii_case(word))
        })
}

impl RowTrigger {
    /// The trigger `t`, parsed once for as long as its text stays. A
    /// statement that writes row by row asks for each row.
    fn of(t: &TriggerDef) -> Result<Arc<RowTrigger>> {
        type Key = (bool, u64, String, String, Option<String>);
        type Parsed = std::collections::HashMap<Key, Arc<RowTrigger>>;
        static PARSED: std::sync::OnceLock<std::sync::RwLock<Parsed>> = std::sync::OnceLock::new();
        let parsed = PARSED.get_or_init(Default::default);
        // Whether it runs SQL depends on the stored functions there are.
        let functions = crate::storedfn::generation();
        let key = (
            t.before,
            functions,
            t.sql_mode().to_string(),
            t.body.clone(),
            t.definer.clone(),
        );
        if let Some(trigger) = parsed.read().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(trigger.clone());
        }
        let trigger = Arc::new(RowTrigger::new(t)?);
        let mut parsed = parsed.write().unwrap_or_else(|e| e.into_inner());
        if parsed.len() >= 1024 {
            parsed.clear();
        }
        parsed.insert(key, trigger.clone());
        Ok(trigger)
    }

    fn new(t: &TriggerDef) -> Result<RowTrigger> {
        let runs_sql = runs_sql(&t.body);
        let body = match proc::parse_stored_body(&t.body) {
            Ok(body) => match body.label {
                None => Ok(body.statements),
                label => Ok(vec![ProcStmt::Block {
                    label,
                    body: body.statements,
                }]),
            },
            // One an earlier version stored, which did not check it.
            Err(_) => proc::parse(&exec::strip_begin_end(&t.body)),
        };
        let plain = |stmt: &ProcStmt| matches!(stmt, ProcStmt::Sql(sql) if crate::split_select_into(sql).is_none());
        let body = match body {
            Ok(body) if t.before => {
                let assignments: Option<Vec<_>> = body
                    .iter()
                    .map(|stmt| match stmt {
                        ProcStmt::Set {
                            target: SetTarget::New(column),
                            expr,
                        } => Some((column.clone(), expr.clone())),
                        _ => None,
                    })
                    .collect();
                match assignments {
                    Some(assignments) if !runs_sql => Body::Assign(assignments),
                    _ => Body::Program(body),
                }
            }
            Ok(body) if !body.iter().all(plain) => Body::Program(body),
            // SQL as it stands runs from its text, and so does a text that is
            // not understood: it fails there.
            Ok(_) => Body::Sql(exec::strip_begin_end(&t.body)),
            Err(error) if t.before => return Err(error),
            Err(_) => Body::Sql(exec::strip_begin_end(&t.body)),
        };
        Ok(RowTrigger {
            sql_mode: t.sql_mode().to_string(),
            definer: t.definer.clone(),
            body,
            runs_sql,
        })
    }
}

/// The row a BEFORE trigger runs for, as the statement has it.
pub(crate) struct Row<'r> {
    pub(crate) schema: &'r Schema,
    pub(crate) new: Option<&'r mut Vec<Value>>,
    pub(crate) old: Option<&'r [Value]>,
    pub(crate) number: usize,
}

/// What of the session a trigger's statements change and the statement that
/// fired it has back when they are done, as in MySQL: the diagnostics area
/// and `LAST_INSERT_ID()`, the latter also when they fail. (`ROW_COUNT()` is
/// what they left until the statement ends and sets its own: the next
/// trigger reads it.)
pub(crate) struct Around<'a> {
    sess: &'a Session,
    area: Option<diag::Area>,
    /// What the statement has warned of once, for its next rows.
    _once: diag::OnceScope,
    last_insert_id: i64,
}

impl<'a> Around<'a> {
    pub(crate) fn new(sess: &'a Session) -> Self {
        Around {
            sess,
            area: diag::current().map(|_| sess.diagnostics().snapshot()),
            _once: diag::once_scope(),
            last_insert_id: sess.last_insert_id(),
        }
    }

    pub(crate) fn end<T>(self, result: Result<T>) -> Result<T> {
        self.sess.assign_last_insert_id(self.last_insert_id);
        if result.is_ok() {
            if let Some(area) = self.area {
                self.sess.diagnostics().restore(area);
            }
        }
        result
    }
}

/// Run the BEFORE `triggers` for `row`. An error refuses the statement; what
/// it has written, and what their statements wrote, is undone with it.
///
/// The answer is the columns they left NULL by setting them so. MySQL refuses
/// that of a NOT NULL column in any mode, where a NULL the statement itself
/// gave may become the column's implicit default (see `exec::Nulls`).
pub(crate) async fn before(
    sess: &Session,
    triggers: &RowTriggers,
    mut row: Row<'_>,
) -> Result<Vec<usize>> {
    let mut nulled = Vec::new();
    for t in triggers.iter() {
        // Under the trigger's own sql_mode, the statement's back afterwards,
        // and as its definer.
        let _sql_mode = sess.switch_sql_mode(&t.sql_mode);
        let program = crate::runas::trigger(sess, t.definer.as_deref()).await?;
        match &t.body {
            Body::Assign(assignments) => {
                for (column, expr) in assignments {
                    let new = row
                        .new
                        .as_deref_mut()
                        .ok_or_else(crate::procrun::no_new_row)?;
                    let at = exec::assign_new_column(
                        sess, row.schema, new, row.old, column, expr, row.number,
                    )?;
                    note_null(&mut nulled, new, at);
                }
            }
            Body::Program(body) => {
                let runner = Runner {
                    engine: sess.engine(),
                    sess,
                    privilege: program.privilege,
                    user: &program.user,
                };
                sess.enter_call()?;
                let around = Around::new(sess);
                // A warning of the trigger's own queries is an error when
                // the statement and the trigger's mode are both strict.
                let _strict = diag::strict_write(diag::in_strict_write() && sess.strict_sql_mode());
                let mut frame = Frame {
                    row: Some(TriggerRow {
                        schema: row.schema,
                        new: row.new.as_deref_mut().map(Vec::as_mut_slice),
                        old: row.old,
                        before: true,
                        row_number: row.number,
                        nulled: std::mem::take(&mut nulled),
                    }),
                    ..Frame::default()
                };
                let result = WithStack(runner.run(body, &mut frame)).await;
                sess.leave_call();
                nulled = frame.row.map(|row| row.nulled).unwrap_or_default();
                around.end(result)?;
            }
            Body::Sql(_) => {
                return Err(Error::Unsupported(
                    "an SQL statement in a BEFORE trigger".into(),
                ))
            }
        }
    }
    Ok(nulled)
}

/// Note in `nulled` whether column `at`, just set, is NULL now.
pub(crate) fn note_null(nulled: &mut Vec<usize>, row: &[Value], at: usize) {
    nulled.retain(|column| *column != at);
    if row[at].is_null() {
        nulled.push(at);
    }
}

/// Run the AFTER triggers queued for the row just written, before the next
/// one is. Without an engine they wait for the end of the statement.
pub(crate) async fn run_queued(sess: &Session) -> Result<()> {
    match sess.engine() {
        Some(engine) => Box::pin(engine.fire_triggers(sess)).await,
        None => Ok(()),
    }
}

/// Polls a stored program's future with room on the stack for the statements
/// it runs. Each that fires a trigger in turn is polled inside the one before:
/// a chain of 32 tables' triggers did not fit on a thread's stack, and an
/// overflow aborts the server.
pub(crate) struct WithStack<F>(pub(crate) F);

impl<F: std::future::Future + Unpin> std::future::Future for WithStack<F> {
    type Output = F::Output;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        /// More than one level takes, in a debug build too.
        const RED_ZONE: usize = 1 << 20;
        const STACK_SIZE: usize = 8 << 20;
        stacker::maybe_grow(RED_ZONE, STACK_SIZE, || {
            std::pin::Pin::new(&mut self.0).poll(cx)
        })
    }
}

/// An AFTER trigger waiting to run for one row.
#[derive(Debug)]
pub(crate) enum Queued {
    /// SQL text, the row's values in it, and the trigger it is of.
    Sql(String, Arc<RowTrigger>),
    Program {
        trigger: Arc<RowTrigger>,
        schema: Arc<Schema>,
        new: Option<Vec<Value>>,
        old: Option<Vec<Value>>,
    },
}

/// Queue the AFTER `triggers` for a row, to run when the statement has
/// written its rows.
pub(crate) fn queue_after(
    sess: &Session,
    triggers: &RowTriggers,
    schema: &Arc<Schema>,
    new: Option<&[Value]>,
    old: Option<&[Value]>,
) -> Result<()> {
    for t in triggers.iter() {
        sess.queue_trigger(match &t.body {
            Body::Sql(text) => {
                Queued::Sql(exec::substitute_newold(text, schema, new, old)?, t.clone())
            }
            _ => Queued::Program {
                trigger: t.clone(),
                schema: schema.clone(),
                new: new.map(<[Value]>::to_vec),
                old: old.map(<[Value]>::to_vec),
            },
        });
    }
    Ok(())
}

impl Queued {
    fn trigger(&self) -> &Arc<RowTrigger> {
        match self {
            Queued::Sql(_, trigger) | Queued::Program { trigger, .. } => trigger,
        }
    }

    pub(crate) fn sql_mode(&self) -> &str {
        &self.trigger().sql_mode
    }

    /// Run it, with its definer's rights.
    pub(crate) async fn run(self, engine: &Engine, sess: &Session) -> Result<()> {
        let trigger = self.trigger().clone();
        let program = crate::runas::trigger(sess, trigger.definer.as_deref()).await?;
        let (privilege, user) = (program.privilege, &*program.user);
        match self {
            Queued::Sql(sql, _) => Box::pin(engine.execute_as(&sql, privilege, user, sess))
                .await
                .map(|_| ()),
            Queued::Program {
                trigger,
                schema,
                mut new,
                old,
            } => {
                let Body::Program(body) = &trigger.body else {
                    return Ok(());
                };
                let runner = Runner {
                    engine: Some(engine),
                    sess,
                    privilege,
                    user,
                };
                let mut frame = Frame {
                    row: Some(TriggerRow {
                        schema: &schema,
                        new: new.as_deref_mut(),
                        old: old.as_deref(),
                        before: false,
                        row_number: 1,
                        nulled: Vec::new(),
                    }),
                    ..Frame::default()
                };
                runner.run(body, &mut frame).await.map(|_| ())
            }
        }
    }
}

/// Whether `stmt` writes a table with triggers that write in turn: the
/// statement and what they write are one unit then. (What a BEFORE trigger
/// without SQL statements refuses has not been written.)
///
/// Every INSERT, UPDATE and DELETE asks: on a database without triggers the
/// answer is cached.
pub(crate) async fn fired_by(sess: &Session, stmt: &Statement) -> Result<bool> {
    if !matches!(
        stmt,
        Statement::Insert(_) | Statement::Update { .. } | Statement::Delete(_)
    ) || !catalog::triggers_exist(sess).await
    {
        return Ok(false);
    }
    let targets = crate::stmt_targets(stmt);
    for table in &targets {
        let triggers = catalog::load_triggers(sess, table).await?;
        if triggers.iter().any(|t| !t.before || runs_sql(&t.body)) {
            return Ok(true);
        }
    }
    // What a target is called may be an alias.
    Ok(targets.is_empty() || !matches!(stmt, Statement::Insert(_)) && targets.len() > 1)
}

/// MySQL's checks of the body of the `CREATE TRIGGER` statement `sql`, which
/// was read as `t`.
pub(crate) async fn check(sess: &Session, sql: &str, t: &TriggerDef) -> Result<()> {
    let columns = check_body(sql, t)?;
    // A table that is not there is not refused here, as before.
    if columns.is_empty() || !catalog::exists(sess, &t.table).await? {
        return Ok(());
    }
    let def = catalog::load(sess, &t.table).await?;
    for (row, column) in columns {
        exec::trigger_column(&def.schema, &column, row)?;
    }
    Ok(())
}

/// The part of [`check`] that needs no table: the `NEW` and `OLD` columns the
/// body names, to look for in it.
fn check_body(sql: &str, t: &TriggerDef) -> Result<Vec<(&'static str, String)>> {
    let failed = |fail: proc::Fail| fail.into_error(sql);
    let mut tokens = proc::Tokens::new(sql);
    let start = proc::trigger_header(&mut tokens).map_err(failed)?.body;
    let body = proc::parse_body(sql, start, &[]).map_err(failed)?;
    let mut columns = Vec::new();
    while tokens.kind(0).is_some() {
        let row = if tokens.is_word("new") { "NEW" } else { "OLD" };
        let field = (row == "NEW" || tokens.is_word("old"))
            && tokens.kind(1) == Some(SpanTok::Punct(b'.'))
            && !tokens.follows_dot();
        if field {
            if row == "OLD" && tokens.follows_set() {
                return Err(routine_check::old_not_changeable());
            }
            let event = match (t.event, row) {
                (TrigEvent::Insert, "OLD") => Some("INSERT"),
                (TrigEvent::Delete, "NEW") => Some("DELETE"),
                _ => None,
            };
            if let Some(event) = event {
                return Err(routine_check::sp_error(
                    1363,
                    format!("There is no {row} row in on {event} trigger"),
                ));
            }
            tokens.advance(2);
            if let Some(column) = tokens.name() {
                columns.push((row, column));
            }
            continue;
        }
        tokens.advance(1);
    }
    routine_check::check_trigger(t.before, body.label.as_deref(), &body.statements)?;
    proc::Tokens::at_byte(sql, body.end)
        .end_of_statement()
        .map_err(failed)?;
    Ok(columns)
}

//! Triggers as a statement runs them: a table's triggers for one timing and
//! event, their bodies parsed once for the statement.

use std::sync::Arc;

use elyra_core::{Error, Privilege, Result, Schema, Value};
use sqlparser::ast::Statement;

use crate::catalog::{self, TrigEvent, TriggerDef};
use crate::proc::{self, ProcStmt, SetTarget};
use crate::procrun::{Frame, Runner, TriggerRow};
use crate::{diag, exec, routine_check, Engine, Session, SpanTok};

/// A trigger, ready to run for each row.
#[derive(Debug)]
pub(crate) struct RowTrigger {
    sql_mode: String,
    body: Body,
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
        .map(|t| RowTrigger::new(t).map(Arc::new))
        .collect::<Result<Vec<_>>>()
        .map(Arc::new)
}

impl RowTrigger {
    fn new(t: &TriggerDef) -> Result<RowTrigger> {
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
                assignments.map_or(Body::Program(body), Body::Assign)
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
            body,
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

/// Run the BEFORE `triggers` for `row`. An error refuses the statement,
/// which has written nothing yet.
pub(crate) async fn before(sess: &Session, triggers: &RowTriggers, mut row: Row<'_>) -> Result<()> {
    for t in triggers.iter() {
        // Under the trigger's own sql_mode, the statement's back afterwards,
        // and as its definer.
        let _sql_mode = sess.switch_sql_mode(&t.sql_mode);
        let _definer = sess.as_definer();
        match &t.body {
            Body::Assign(assignments) => {
                for (column, expr) in assignments {
                    let new = row
                        .new
                        .as_deref_mut()
                        .ok_or_else(crate::procrun::no_new_row)?;
                    exec::assign_new_column(
                        sess, row.schema, new, row.old, column, expr, row.number,
                    )?;
                }
            }
            Body::Program(body) => {
                let runner = Runner {
                    engine: None,
                    sess,
                    privilege: Privilege::Admin,
                    user: "",
                };
                let area = diag::current().map(|_| sess.diagnostics().snapshot());
                let row_count = sess.row_count();
                let mut frame = Frame {
                    row: Some(TriggerRow {
                        schema: row.schema,
                        new: row.new.as_deref_mut().map(Vec::as_mut_slice),
                        old: row.old,
                        before: true,
                        row_number: row.number,
                    }),
                    ..Frame::default()
                };
                runner.run(body, &mut frame).await?;
                sess.set_row_count(row_count);
                if let Some(area) = area {
                    sess.diagnostics().restore(area);
                }
            }
            Body::Sql(_) => {
                return Err(Error::Unsupported(
                    "an SQL statement in a BEFORE trigger".into(),
                ))
            }
        }
    }
    Ok(())
}

/// An AFTER trigger waiting to run for one row.
#[derive(Debug)]
pub(crate) enum Queued {
    /// SQL text, the row's values in it, and the trigger's sql_mode.
    Sql(String, String),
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
            Body::Sql(text) => Queued::Sql(
                exec::substitute_newold(text, schema, new, old)?,
                t.sql_mode.clone(),
            ),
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
    pub(crate) fn sql_mode(&self) -> &str {
        match self {
            Queued::Sql(_, sql_mode) => sql_mode,
            Queued::Program { trigger, .. } => &trigger.sql_mode,
        }
    }

    /// Run it, with its definer's rights.
    pub(crate) async fn run(self, engine: &Engine, sess: &Session) -> Result<()> {
        match self {
            Queued::Sql(sql, _) => Box::pin(engine.execute_as(&sql, Privilege::Admin, "", sess))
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
                    privilege: Privilege::Admin,
                    user: "",
                };
                let mut frame = Frame {
                    row: Some(TriggerRow {
                        schema: &schema,
                        new: new.as_deref_mut(),
                        old: old.as_deref(),
                        before: false,
                        row_number: 1,
                    }),
                    ..Frame::default()
                };
                runner.run(body, &mut frame).await.map(|_| ())
            }
        }
    }
}

/// Whether `stmt` writes a table with AFTER triggers, which write in turn:
/// the statement and what they write are one unit then. (What a BEFORE
/// trigger refuses has not been written.)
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
        if triggers.iter().any(|t| !t.before) {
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
    if tokens.is_word("follows") || tokens.is_word("precedes") {
        return Err(Error::Unsupported(
            "FOLLOWS and PRECEDES in CREATE TRIGGER".into(),
        ));
    }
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

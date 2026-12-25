//! Runs the statements of a stored program (see `crate::proc`): a procedure's
//! body, or a trigger's.
//!
//! Each statement that is no control flow, and each condition control flow
//! evaluates, is one instruction, as in MySQL: it starts with an empty
//! diagnostics area, and the condition it raises is offered to the handlers in
//! scope. What no handler takes ends the program with its error; that error
//! is not offered again to a statement around the one that raised it.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use elyra_core::{Error, Privilege, Result, Schema, Value};

use crate::assign;
use crate::diag::{self, Condition, Diagnostics, Level};
use crate::proc::{self, Flow, HandlerKind, ProcCtx, ProcStmt, SetTarget};
use crate::routine_check::sp_error;
use crate::signal::{self, Operand, Stacked, Target};
use crate::vartype::{Source, VarType};
use crate::{exec, split_select_into, subst_proc, sysvars, truthy};
use crate::{Engine, IntoTarget, QueryResult, Session};

/// The variable a simple CASE keeps its operand in while a WHEN is compared
/// with it. No statement of the body can name it: it has no quotes there.
const CASE_OPERAND: &str = "__elyra_case_operand";

/// Runs a body as an account, with an engine for its SQL statements. A
/// BEFORE trigger's is its session's; without one (`Session::new`) an SQL
/// statement in it is refused (1235).
pub(crate) struct Runner<'a> {
    pub(crate) engine: Option<&'a Engine>,
    pub(crate) sess: &'a Session,
    pub(crate) privilege: Privilege,
    pub(crate) user: &'a str,
}

/// What a running program has: its variables, what its blocks have declared,
/// and a trigger's row.
#[derive(Default)]
pub(crate) struct Frame<'r> {
    pub(crate) env: HashMap<String, Value>,
    pub(crate) ctx: ProcCtx,
    pub(crate) row: Option<TriggerRow<'r>>,
    pub(crate) returns: Option<Returns<'r>>,
}

/// What a function returns.
pub(crate) struct Returns<'r> {
    pub(crate) declared: &'r exec::Declared,
    /// What an error of the conversion to its type calls the result.
    pub(crate) name: &'r str,
    /// The value, once `RETURN` has run.
    pub(crate) value: Option<Value>,
}

/// The row a trigger runs for.
pub(crate) struct TriggerRow<'r> {
    pub(crate) schema: &'r Schema,
    pub(crate) new: Option<&'r mut [Value]>,
    pub(crate) old: Option<&'r [Value]>,
    /// A BEFORE trigger, which may change `NEW`.
    pub(crate) before: bool,
    pub(crate) row_number: usize,
    /// The columns the trigger has set to NULL (see [`crate::trigger::before`]).
    pub(crate) nulled: Vec<usize>,
}

/// What evaluating a condition of control flow came to.
enum Checked<T> {
    Value(T),
    /// A handler took what it raised: the program goes on after the whole
    /// statement, as MySQL's CONTINUE does, or as the handler's flow says.
    Handled(Flow),
}

/// What an OUT or INOUT argument of a `CALL` in a body names.
enum OutTarget {
    /// A local variable or parameter.
    Local(String),
    /// `NEW.column` in a BEFORE trigger.
    New(String),
}

impl Frame<'_> {
    /// The local variable or `NEW` column that `arg`, an OUT or INOUT
    /// argument, is, and its value; `None` when it is neither.
    fn out_target(&self, arg: &str) -> Result<Option<(OutTarget, Value)>> {
        let name = crate::user_var_name(arg);
        if let Some(value) = self.env.get(&name.to_ascii_lowercase()) {
            return Ok(Some((OutTarget::Local(name), value.clone())));
        }
        let Some(row) = self.row.as_ref().filter(|row| row.before) else {
            return Ok(None);
        };
        let mut tokens = proc::Tokens::new(arg);
        if !tokens.is_word("new") || tokens.kind(1) != Some(crate::SpanTok::Punct(b'.')) {
            return Ok(None);
        }
        tokens.advance(2);
        let Some(column) = tokens.name() else {
            return Ok(None);
        };
        let at = exec::trigger_column(row.schema, &column, "NEW")?;
        let new = row.new.as_deref().ok_or_else(no_new_row)?;
        let value = new.get(at).cloned().unwrap_or(Value::Null);
        Ok(Some((OutTarget::New(column), value)))
    }

    /// `sql` with the trigger's `NEW.col` and `OLD.col` as literals.
    fn with_row(&self, sql: &str) -> Result<String> {
        match &self.row {
            Some(row) => exec::substitute_newold(sql, row.schema, row.new.as_deref(), row.old),
            None => Ok(sql.to_string()),
        }
    }

    /// `sql`, a statement, with the program's variables as literals.
    fn with_variables(&self, sql: &str) -> Result<String> {
        Ok(exec::substitute_vars_pasted(
            &self.with_row(sql)?,
            &self.env,
            &self.ctx.var_types,
        ))
    }

    /// The value of `expr` for a variable of type `target`, when `expr` is
    /// only the name of a variable or a column of the trigger's row: MySQL
    /// copies a field to a field, which is not quite as it stores a computed
    /// value (see [`Source`]).
    fn field(&self, expr: &str, target: &VarType) -> Option<(Value, Source)> {
        let mut t = proc::Tokens::new(expr);
        let mut names = vec![t.name()?];
        if self.row.is_some() && t.take_punct(b'.') {
            names.push(t.name()?);
        }
        if !t.at_statement_end() {
            return None;
        }
        if let [name] = names.as_slice() {
            let key = name.to_ascii_lowercase();
            let ty = self.ctx.var_types.get(&key)?;
            return Some(ty.as_source(self.env.get(&key)?.clone(), target));
        }
        let row = self.row.as_ref()?;
        let column = row
            .schema
            .columns
            .iter()
            .find(|c| crate::predicate::identifier_eq(&c.name, &names[1]))?;
        let value = self.operand(&Operand::Qualified(names)).ok()??;
        Some(target.column_source(value, column))
    }

    /// `value`, of the expression `expr`, as `target` stores it (see
    /// [`crate::assign`]).
    fn adapted(&self, value: Value, expr: &str, target: Option<assign::Target>) -> Result<Value> {
        let Some(target) = target else {
            return Ok(value);
        };
        let mut failed = None;
        let value = assign::adapt(value, target, || match self.with_variables(expr) {
            Ok(expr) => assign::Source::of_text(&expr),
            Err(error) => {
                failed = Some(error);
                assign::Source::COMPUTED
            }
        });
        failed.map_or(Ok(value), Err)
    }

    fn operand(&self, operand: &Operand) -> Result<Option<Value>> {
        match (operand, &self.row) {
            (Operand::Local(name), _) => Ok(self.env.get(&name.to_ascii_lowercase()).cloned()),
            (Operand::Qualified(names), Some(row)) => {
                let [table, column] = names.as_slice() else {
                    return Ok(None);
                };
                let values = if table.eq_ignore_ascii_case("new") {
                    row.new.as_deref()
                } else if table.eq_ignore_ascii_case("old") {
                    row.old
                } else {
                    None
                };
                let at = row
                    .schema
                    .columns
                    .iter()
                    .position(|c| crate::predicate::identifier_eq(&c.name, column));
                Ok(at.and_then(|at| values?.get(at).cloned()))
            }
            _ => Ok(None),
        }
    }
}

/// Whether a handler declared in `rest` is one for `raised`.
fn hides(rest: &[ProcStmt], ctx: &ProcCtx, raised: &Condition) -> bool {
    let mut conditions = None;
    rest.iter().any(|stmt| match stmt {
        ProcStmt::DeclareCondition { name, value } => {
            conditions
                .get_or_insert_with(|| ctx.conditions.clone())
                .insert(name.to_ascii_lowercase(), value.clone());
            false
        }
        ProcStmt::DeclareHandler(h) => {
            let handler = h.resolved(conditions.as_ref().unwrap_or(&ctx.conditions));
            proc::find_handler(&[handler], raised).is_some()
        }
        _ => false,
    })
}

impl Runner<'_> {
    fn area(&self) -> &Diagnostics {
        self.sess.diagnostics()
    }

    fn engine(&self) -> Result<&Engine> {
        self.engine
            .ok_or_else(|| Error::Unsupported("an SQL statement in a BEFORE trigger".into()))
    }

    /// Run `stmts` in turn, returning any control flow that left them. An
    /// error is one no handler took.
    ///
    /// The future's type is erased: a body holds bodies, and a statement in
    /// it may be a `CALL`, or fire a trigger, that runs another.
    pub(crate) fn run<'f>(
        &'f self,
        stmts: &'f [ProcStmt],
        frame: &'f mut Frame<'_>,
    ) -> Pin<Box<dyn Future<Output = Result<Flow>> + Send + 'f>> {
        Box::pin(self.run_statements(stmts, frame))
    }

    async fn run_statements(&self, stmts: &[ProcStmt], frame: &mut Frame<'_>) -> Result<Flow> {
        for (at, stmt) in stmts.iter().enumerate() {
            self.sess.cancel_token().check()?;
            let flow = match stmt {
                ProcStmt::Leave(label) => Flow::Leave(label.clone()),
                ProcStmt::Iterate(label) => Flow::Iterate(label.clone()),
                ProcStmt::If { branches, els } => {
                    Box::pin(self.run_if(branches, els.as_deref(), frame)).await?
                }
                ProcStmt::Case {
                    operand,
                    whens,
                    els,
                } => {
                    Box::pin(self.run_case(operand.as_deref(), whens, els.as_deref(), frame))
                        .await?
                }
                ProcStmt::While { .. } | ProcStmt::Loop { .. } | ProcStmt::Repeat { .. } => {
                    Box::pin(self.run_loop(stmt, frame)).await?
                }
                ProcStmt::Block { label, body } => {
                    Box::pin(self.run_block(label, body, frame)).await?
                }
                ProcStmt::DeclareHandler(h) => {
                    let mut handler = h.resolved(&frame.ctx.conditions);
                    handler.depth = frame.ctx.depth;
                    frame.ctx.handlers.push(handler);
                    Flow::Normal
                }
                ProcStmt::DeclareCondition { name, value } => {
                    frame
                        .ctx
                        .conditions
                        .insert(name.to_ascii_lowercase(), value.clone());
                    Flow::Normal
                }
                ProcStmt::DeclareCursor { name, query } => {
                    frame
                        .ctx
                        .cursor_defs
                        .insert(name.to_ascii_lowercase(), query.clone());
                    Flow::Normal
                }
                ProcStmt::Declare { .. } => {
                    Box::pin(self.run_instruction(stmt, &stmts[at + 1..], frame)).await?
                }
                _ => Box::pin(self.run_instruction(stmt, &[], frame)).await?,
            };
            if flow != Flow::Normal {
                return Ok(flow);
            }
        }
        Ok(Flow::Normal)
    }

    /// Run a statement that is no control flow, and any handler for what it
    /// raises. `rest` is what follows a declaration in its block.
    async fn run_instruction(
        &self,
        stmt: &ProcStmt,
        rest: &[ProcStmt],
        frame: &mut Frame<'_>,
    ) -> Result<Flow> {
        // A statement that reads the area leaves what it reads, and what is
        // in it has been offered to the handlers already.
        let reads_area = match stmt {
            ProcStmt::Sql(sql) => diag::is_diagnostic_statement(sql),
            ProcStmt::GetDiagnostics(_) => true,
            _ => false,
        };
        if !reads_area && !matches!(stmt, ProcStmt::Signal(_)) {
            self.area().clear();
        }
        let outcome = self.execute(stmt, frame).await;
        if reads_area && outcome.is_ok() {
            return Ok(Flow::Normal);
        }
        let returned = matches!(stmt, ProcStmt::Return(_)) && outcome.is_ok();
        let flow = self
            .handle(outcome, rest, frame)
            .await?
            .unwrap_or(Flow::Normal);
        Ok(match flow {
            // Whatever a handler did for a warning of it.
            Flow::Normal if returned => Flow::Return,
            flow => flow,
        })
    }

    /// Offer what an instruction raised to the handlers: its error, or else
    /// the last of its warnings and notes that has one. The flow of the
    /// handler that ran, `None` when none did; the error when none takes it.
    ///
    /// The error of a `DEFAULT` that a handler declared after it, in `rest`,
    /// is for is taken by none: that one is not active yet, and it hides an
    /// outer block's all the same, as in MySQL.
    async fn handle(
        &self,
        outcome: Result<()>,
        rest: &[ProcStmt],
        frame: &mut Frame<'_>,
    ) -> Result<Option<Flow>> {
        let Err(error) = outcome else {
            if frame.ctx.handlers.is_empty() || self.area().is_empty() {
                return Ok(None);
            }
            let conditions = self.area().conditions();
            let taken = conditions
                .into_iter()
                .enumerate()
                .rev()
                .filter(|(_, condition)| condition.level != Level::Error && !condition.is_old())
                .find_map(|(at, condition)| {
                    let handler = proc::find_handler(&frame.ctx.handlers, &condition)?;
                    Some((handler, at, condition))
                });
            return match taken {
                Some((handler, at, condition)) => self
                    .run_handler(handler, at, condition, frame)
                    .await
                    .map(Some),
                None => Ok(None),
            };
        };
        self.sess.set_row_count(-1);
        // A killed or timed-out statement ends the program, as in MySQL, and
        // so does `GET STACKED DIAGNOSTICS` outside a handler.
        self.sess.cancel_token().check()?;
        if error.mysql_code() == diag::GET_STACKED_WITHOUT_HANDLER {
            return Err(error);
        }
        self.area().push_error(&error);
        let raised = Condition::of_error(&error);
        let handler = match hides(rest, &frame.ctx, &raised) {
            true => None,
            false => proc::find_handler(&frame.ctx.handlers, &raised),
        };
        let Some(handler) = handler else {
            return Err(error);
        };
        let at = self.area().conditions().len().saturating_sub(1);
        self.run_handler(handler, at, raised, frame).await.map(Some)
    }

    /// Run handler number `handler` for `raised`, the condition at `index` of
    /// the area.
    ///
    /// The action runs in the handler's block, whose handlers -- and those of
    /// the blocks inside it -- are not active meanwhile, as in MySQL; an outer
    /// block's are. (The action used to be its own handler, so an action that
    /// failed called itself until the stack overflowed.)
    async fn run_handler(
        &self,
        handler: usize,
        index: usize,
        raised: Condition,
        frame: &mut Frame<'_>,
    ) -> Result<Flow> {
        let (kind, action, depth) = {
            let h = &frame.ctx.handlers[handler];
            (h.kind, h.action.clone(), h.depth)
        };
        let ctx = &mut frame.ctx;
        let first_inactive = ctx
            .handlers
            .iter()
            .position(|h| h.depth >= depth)
            .unwrap_or(ctx.handlers.len());
        let inactive = ctx.handlers.split_off(first_inactive);
        let running_depth = std::mem::replace(&mut ctx.depth, depth);
        // The action sees the variables of the handler's scope: a variable
        // a block inside it declares is out of sight, and the one it hides
        // is back, innermost first.
        let first_inner = ctx
            .shadowed
            .iter()
            .position(|v| v.depth > depth)
            .unwrap_or(ctx.shadowed.len());
        let env = &mut frame.env;
        let mut inner_values = Vec::new();
        for v in ctx.shadowed[first_inner..].iter().rev() {
            let inner = match &v.hidden {
                Some(outer) => env.insert(v.name.clone(), outer.clone()),
                None => env.remove(&v.name),
            };
            let inner_type = match &v.hidden_type {
                Some(outer) => ctx.var_types.insert(v.name.clone(), outer.clone()),
                None => ctx.var_types.remove(&v.name),
            };
            inner_values.push((inner, inner_type));
        }
        ctx.stacked.push(Stacked {
            area: self.area().snapshot(),
            raised,
            index,
            row_count: self.sess.row_count(),
        });
        self.area().mark_old();
        let ran = self.run(std::slice::from_ref(&*action), frame).await;
        if ran.is_ok() {
            self.area().drop_old();
        }
        let ctx = &mut frame.ctx;
        let env = &mut frame.env;
        ctx.stacked.pop();
        // What the action set, the hidden variables keep; the inner ones are
        // back in sight.
        for (v, (inner, inner_type)) in ctx.shadowed[first_inner..]
            .iter_mut()
            .zip(inner_values.into_iter().rev())
        {
            v.hidden = env.get(&v.name).cloned();
            match inner {
                Some(value) => env.insert(v.name.clone(), value),
                None => env.remove(&v.name),
            };
            match inner_type {
                Some(ty) => ctx.var_types.insert(v.name.clone(), ty),
                None => ctx.var_types.remove(&v.name),
            };
        }
        ctx.depth = running_depth;
        ctx.handlers.truncate(first_inactive);
        ctx.handlers.extend(inactive);
        Ok(match ran? {
            // An outer block's EXIT handler took a condition of the action.
            flow @ (Flow::Exit(_) | Flow::Return) => flow,
            _ => match kind {
                HandlerKind::Exit => Flow::Exit(depth),
                HandlerKind::Continue => Flow::Normal,
            },
        })
    }

    /// Run a nested `BEGIN ... END` block: what it declares is gone at its
    /// end, and `LEAVE label` or an EXIT handler of its own ends it.
    async fn run_block(
        &self,
        label: &Option<String>,
        body: &[ProcStmt],
        frame: &mut Frame<'_>,
    ) -> Result<Flow> {
        // What the block's declarations hide, to put back at its end.
        let ctx = &mut frame.ctx;
        let shadowed = ctx.shadowed.len();
        let mut conditions: Vec<(String, Option<proc::Cond>)> = Vec::new();
        let mut cursors: Vec<(String, Option<String>)> = Vec::new();
        for stmt in body {
            match stmt {
                ProcStmt::Declare { name, .. } => {
                    let key = name.to_ascii_lowercase();
                    let hidden = frame.env.get(&key).cloned();
                    let hidden_type = ctx.var_types.get(&key).cloned();
                    ctx.shadowed.push(proc::Shadowed {
                        depth: ctx.depth + 1,
                        name: key,
                        hidden,
                        hidden_type,
                    });
                }
                ProcStmt::DeclareCondition { name, .. } => {
                    let key = name.to_ascii_lowercase();
                    let hidden = ctx.conditions.get(&key).cloned();
                    conditions.push((key, hidden));
                }
                ProcStmt::DeclareCursor { name, .. } => {
                    let key = name.to_ascii_lowercase();
                    let hidden = ctx.cursor_defs.get(&key).cloned();
                    cursors.push((key, hidden));
                }
                _ => {}
            }
        }
        let handlers = ctx.handlers.len();
        ctx.depth += 1;
        let depth = ctx.depth;
        let ran = self.run(body, frame).await;
        let ctx = &mut frame.ctx;
        let env = &mut frame.env;
        ctx.depth -= 1;
        ctx.handlers.truncate(handlers);
        for v in ctx.shadowed.drain(shadowed..).rev() {
            match v.hidden_type {
                Some(ty) => ctx.var_types.insert(v.name.clone(), ty),
                None => ctx.var_types.remove(&v.name),
            };
            match v.hidden {
                Some(value) => env.insert(v.name, value),
                None => env.remove(&v.name),
            };
        }
        for (key, hidden) in conditions.into_iter().rev() {
            match hidden {
                Some(c) => ctx.conditions.insert(key, c),
                None => ctx.conditions.remove(&key),
            };
        }
        for (key, hidden) in cursors.into_iter().rev() {
            // A cursor of the block is closed at its end, as in MySQL.
            ctx.cursors.remove(&key);
            match hidden {
                Some(q) => ctx.cursor_defs.insert(key, q),
                None => ctx.cursor_defs.remove(&key),
            };
        }
        Ok(match ran? {
            Flow::Exit(d) if d == depth => Flow::Normal,
            Flow::Leave(l) if label.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(&l)) => {
                Flow::Normal
            }
            other => other,
        })
    }

    async fn run_if(
        &self,
        branches: &[(String, Vec<ProcStmt>)],
        els: Option<&[ProcStmt]>,
        frame: &mut Frame<'_>,
    ) -> Result<Flow> {
        for (cond, body) in branches {
            match self.check(cond, frame).await? {
                Checked::Value(true) => return self.run(body, frame).await,
                Checked::Value(false) => {}
                Checked::Handled(flow) => return Ok(flow),
            }
        }
        match els {
            Some(body) => self.run(body, frame).await,
            None => Ok(Flow::Normal),
        }
    }

    /// `CASE`: the statements of the first WHEN that is true -- equal to the
    /// operand, evaluated once, when there is one -- or of the ELSE; without
    /// one, error 1339.
    async fn run_case(
        &self,
        operand: Option<&str>,
        whens: &[(String, Vec<ProcStmt>)],
        els: Option<&[ProcStmt]>,
        frame: &mut Frame<'_>,
    ) -> Result<Flow> {
        let operand = match operand {
            Some(expr) => {
                self.area().clear();
                let value = self.eval(expr, frame).await;
                match self.checked(value, frame).await? {
                    Checked::Value(value) => Some(value),
                    Checked::Handled(flow) => return Ok(flow),
                }
            }
            None => None,
        };
        for (when, body) in whens {
            let checked = match &operand {
                Some(value) => {
                    frame.env.insert(CASE_OPERAND.into(), value.clone());
                    let equal = format!("{CASE_OPERAND} = ({when})");
                    self.area().clear();
                    let equal = self.eval(&equal, frame).await;
                    frame.env.remove(CASE_OPERAND);
                    self.checked(equal.map(|v| truthy(&v)), frame).await?
                }
                None => self.check(when, frame).await?,
            };
            match checked {
                Checked::Value(true) => return self.run(body, frame).await,
                Checked::Value(false) => {}
                Checked::Handled(flow) => return Ok(flow),
            }
        }
        if let Some(body) = els {
            return self.run(body, frame).await;
        }
        self.area().clear();
        let not_found = sp_error(1339, "Case not found for CASE statement".into());
        self.handle(Err(not_found), &[], frame)
            .await
            .map(|flow| flow.unwrap_or(Flow::Normal))
    }

    /// `WHILE`, `LOOP` and `REPEAT`.
    async fn run_loop(&self, stmt: &ProcStmt, frame: &mut Frame<'_>) -> Result<Flow> {
        const MAX_LOOP: u64 = 10_000_000;
        let (name, label, body, before, after) = match stmt {
            ProcStmt::While { label, cond, body } => ("WHILE", label, body, Some(cond), None),
            ProcStmt::Loop { label, body } => ("LOOP", label, body, None, None),
            ProcStmt::Repeat { label, body, until } => ("REPEAT", label, body, None, Some(until)),
            _ => return Ok(Flow::Normal),
        };
        let ours = |l: &str| {
            label
                .as_deref()
                .is_some_and(|own| own.eq_ignore_ascii_case(l))
        };
        let mut n = 0u64;
        loop {
            if let Some(cond) = before {
                match self.check(cond, frame).await? {
                    Checked::Value(true) => {}
                    Checked::Value(false) => return Ok(Flow::Normal),
                    Checked::Handled(flow) => return Ok(flow),
                }
            }
            let iterate = match self.run(body, frame).await? {
                Flow::Normal => false,
                Flow::Iterate(l) if ours(&l) => true,
                Flow::Leave(l) if ours(&l) => return Ok(Flow::Normal),
                other => return Ok(other),
            };
            // ITERATE starts the loop again: a REPEAT's UNTIL is not read.
            if let Some(until) = after.filter(|_| !iterate) {
                match self.check(until, frame).await? {
                    Checked::Value(true) => return Ok(Flow::Normal),
                    Checked::Value(false) => {}
                    Checked::Handled(flow) => return Ok(flow),
                }
            }
            n += 1;
            if n.is_multiple_of(64) {
                self.sess.cancel_token().check()?;
            }
            if n.is_multiple_of(1024) {
                tokio::task::yield_now().await;
            }
            if n >= MAX_LOOP {
                return Err(Error::Query(format!("{name} exceeded iteration limit")));
            }
        }
    }

    /// Evaluate a condition of control flow: an instruction of its own.
    async fn check(&self, cond: &str, frame: &mut Frame<'_>) -> Result<Checked<bool>> {
        self.area().clear();
        let value = self.eval(cond, frame).await;
        self.checked(value.map(|v| truthy(&v)), frame).await
    }

    async fn checked<T>(&self, value: Result<T>, frame: &mut Frame<'_>) -> Result<Checked<T>> {
        let (value, outcome) = match value {
            Ok(value) => (Some(value), Ok(())),
            Err(error) => (None, Err(error)),
        };
        Ok(match (self.handle(outcome, &[], frame).await?, value) {
            (None, Some(value)) => Checked::Value(value),
            (flow, _) => Checked::Handled(flow.unwrap_or(Flow::Normal)),
        })
    }

    /// Evaluate an expression of the body.
    ///
    /// One with a subquery, or with a function that reads what the session's
    /// last statement did, is a query: the scalar evaluator has neither.
    async fn eval(&self, expr: &str, frame: &Frame<'_>) -> Result<Value> {
        let collated = Box::pin(self.eval_collated(expr, frame)).await?;
        Ok(collated.0)
    }

    /// [`Self::eval`], and the collation of a string that has another than
    /// the default.
    async fn eval_collated(
        &self,
        expr: &str,
        frame: &Frame<'_>,
    ) -> Result<(Value, Option<String>)> {
        let expr = frame.with_row(expr)?;
        match self.engine {
            Some(engine) if is_query(&expr) => {
                let row_count = self.sess.row_count();
                let found_rows = self.sess.found_rows();
                let query = frame.with_variables(&format!("SELECT {expr}"))?;
                let row = Box::pin(engine.select_into_row(
                    &query,
                    1,
                    self.privilege,
                    self.user,
                    self.sess,
                ))
                .await;
                self.sess.set_row_count(row_count);
                self.sess.set_found_rows(found_rows);
                let (schema, row, _) = row?;
                let value = row.and_then(|mut row| row.pop()).unwrap_or(Value::Null);
                let collation = crate::collationfn::other_name_of_column(&schema.columns[0]);
                Ok((value, collation))
            }
            _ => exec::eval_scalar_collated(
                self.sess,
                &subst_proc(&expr, &frame.env, &frame.ctx.var_types, self.sess),
            ),
        }
    }

    /// Set the local variable or parameter `name` to `value`, converted to
    /// its declared type: in strict mode, what does not fit is an error, and
    /// the variable is NULL after it, as in MySQL.
    fn assign(
        &self,
        name: &str,
        value: Value,
        source: &Source,
        frame: &mut Frame<'_>,
    ) -> Result<()> {
        let key = name.to_ascii_lowercase();
        let stored = match frame.ctx.var_types.get(&key) {
            Some(ty) => ty.store(name, value, source, self.sess.strict_sql_mode()),
            None => Ok(value),
        };
        let (value, outcome) = match stored {
            Ok(value) => (value, Ok(())),
            Err(error) => (Value::Null, Err(error)),
        };
        frame.env.insert(key, value);
        outcome
    }

    /// Set the variable `name` to what GET DIAGNOSTICS read: what does not
    /// fit is cut without a word, in strict mode too, so that a handler can
    /// read a message into a variable shorter than it. For JSON that is none
    /// the error is added to the conditions, and the variable is NULL.
    fn assign_diagnostic(&self, name: &str, value: Value, frame: &mut Frame<'_>) {
        let key = name.to_ascii_lowercase();
        let value = match frame.ctx.var_types.get(&key) {
            Some(ty) => diag::quiet(|| ty.store(name, value, &Source::Computed, false)),
            None => Ok(value),
        };
        let value = value.unwrap_or_else(|error| {
            self.area().push_error(&error);
            Value::Null
        });
        frame.env.insert(key, value);
    }

    /// Set the variable `name` to the expression `expr`.
    async fn assign_expression(&self, name: &str, expr: &str, frame: &mut Frame<'_>) -> Result<()> {
        // A local variable is stored as a column is: in strict mode, what
        // would be a warning is an error (1441, 1365).
        let _strict = diag::strict_write(self.sess.strict_sql_mode());
        let known = frame.ctx.var_types.get(&name.to_ascii_lowercase());
        let (value, source) = match known.and_then(|ty| frame.field(expr, ty)) {
            Some(field) => field,
            None => match self.eval(expr, frame).await {
                Ok(value) => {
                    let target = known.map(VarType::target);
                    (
                        frame.adapted(value, expr, target)?,
                        Source::of_literal(expr),
                    )
                }
                Err(error) => {
                    frame.env.insert(name.to_ascii_lowercase(), Value::Null);
                    return Err(error);
                }
            },
        };
        self.assign(name, value, &source, frame)
    }

    /// Run one statement that is no control flow, but for its handlers.
    async fn execute(&self, stmt: &ProcStmt, frame: &mut Frame<'_>) -> Result<()> {
        match stmt {
            ProcStmt::Declare { name, default, ty } => {
                let key = name.to_ascii_lowercase();
                // Its DEFAULT may name the variable it hides.
                let default = match default {
                    Some(expr) => {
                        let _strict = diag::strict_write(self.sess.strict_sql_mode());
                        match ty.as_ref().and_then(|ty| frame.field(expr, ty)) {
                            Some(field) => Ok(field),
                            None => match self.eval(expr, frame).await {
                                Ok(value) => frame
                                    .adapted(value, expr, ty.as_ref().map(VarType::target))
                                    .map(|value| (value, Source::of_literal(expr))),
                                Err(error) => Err(error),
                            },
                        }
                    }
                    None => Ok((Value::Null, Source::Computed)),
                };
                match ty {
                    Some(ty) => frame.ctx.var_types.insert(key.clone(), ty.clone()),
                    None => frame.ctx.var_types.remove(&key),
                };
                // It is declared, and NULL, whatever becomes of its DEFAULT.
                frame.env.insert(key, Value::Null);
                let (value, source) = default?;
                self.assign(name, value, &source, frame)
            }
            ProcStmt::Set { target, expr } => {
                let row_count = self.sess.row_count();
                self.set(target, expr, frame).await?;
                // A variable of the program's own is no statement's work.
                self.sess.set_row_count(match target {
                    SetTarget::Name(name) if frame.env.contains_key(&name.to_ascii_lowercase()) => {
                        row_count
                    }
                    SetTarget::New(_) => row_count,
                    _ => 0,
                });
                Ok(())
            }
            ProcStmt::Signal(signal) => {
                let sqlstate = match &signal.condition {
                    Some(proc::Cond::Named(name)) => {
                        let value = frame.ctx.conditions.get(&name.to_ascii_lowercase());
                        let value = value.ok_or_else(|| signal::undefined_condition(name))?;
                        Some(value.sqlstate().ok_or_else(signal::condition_of_code)?)
                    }
                    other => other.as_ref().and_then(proc::Cond::sqlstate),
                };
                let result = signal.run(
                    self.area(),
                    self.sess,
                    sqlstate,
                    frame.ctx.stacked.last(),
                    &|operand| frame.operand(operand),
                );
                self.sess.set_row_count(0);
                result
            }
            ProcStmt::GetDiagnostics(get) => {
                let values = get.run(
                    self.area(),
                    self.sess,
                    frame.ctx.stacked.last(),
                    &|operand| frame.operand(operand),
                )?;
                for (target, value) in values {
                    match target {
                        Target::User(name) => self.sess.set_user_var(&name, value),
                        Target::Local(name) => {
                            if !frame.env.contains_key(&name.to_ascii_lowercase()) {
                                return Err(Error::UndeclaredVariable(name));
                            }
                            self.assign_diagnostic(&name, value, frame);
                        }
                    }
                }
                Ok(())
            }
            ProcStmt::OpenCursor(_) | ProcStmt::CloseCursor(_) | ProcStmt::Fetch { .. } => {
                self.cursor(stmt, frame).await
            }
            ProcStmt::Sql(sql) => match split_select_into(sql) {
                Some(split) => {
                    let (query, targets) = split?;
                    self.select_into(&query, &targets, frame).await
                }
                None => self.sql(sql, frame).await,
            },
            ProcStmt::Return(expr) => {
                let Some((declared, name)) = frame.returns.as_ref().map(|r| (r.declared, r.name))
                else {
                    return Err(crate::routine_check::return_outside_function());
                };
                let _strict = diag::strict_write(self.sess.strict_sql_mode());
                let (value, source) = match declared.var().and_then(|ty| frame.field(expr, ty)) {
                    Some(field) => field,
                    None => (self.eval(expr, frame).await?, Source::of_literal(expr)),
                };
                // A sleep killed in it answers, and the function ends.
                self.sess.check_stopped()?;
                let value = declared.hold(self.sess, value, &source, name)?;
                if let Some(returns) = &mut frame.returns {
                    returns.value = Some(value);
                }
                Ok(())
            }
            // Control flow and declarations: `run` has them.
            _ => Ok(()),
        }
    }

    /// Set `NEW.column` of a BEFORE trigger's row.
    fn set_new(&self, column: &str, value: Value, frame: &mut Frame<'_>) -> Result<()> {
        let Some(row) = frame.row.as_mut().filter(|row| row.before) else {
            return Err(match frame.row {
                Some(_) => new_not_changeable(),
                None => sysvars::unknown(&format!("NEW.{column}")),
            });
        };
        let (schema, number) = (row.schema, row.row_number);
        let new = row.new.as_deref_mut().ok_or_else(no_new_row)?;
        let at = exec::set_new_column(self.sess, schema, new, column, value, number)?;
        crate::trigger::note_null(&mut row.nulled, new, at);
        Ok(())
    }

    async fn set(&self, target: &SetTarget, expr: &str, frame: &mut Frame<'_>) -> Result<()> {
        let system = |name: &str| (name.to_string(), expr);
        let (name, expr) = match target {
            // A `@user` variable belongs to the session and outlives the
            // CALL (as in MySQL).
            SetTarget::User(name) => {
                let (value, collation) = Box::pin(self.eval_collated(expr, frame)).await?;
                self.sess.set_user_var_as(name, value, collation);
                return Ok(());
            }
            SetTarget::New(column) => {
                let value = {
                    let _strict = diag::strict_write(self.sess.strict_sql_mode());
                    self.eval(expr, frame).await?
                };
                let target = frame.row.as_ref().and_then(|row| {
                    let mut columns = row.schema.columns.iter();
                    columns
                        .find(|c| crate::predicate::identifier_eq(&c.name, column))
                        .map(assign::Target::of)
                });
                let value = frame.adapted(value, expr, target)?;
                return self.set_new(column, value, frame);
            }
            // A bare name is a variable of the program when it has one of the
            // name, and a system variable otherwise. An earlier version made
            // any other a local when it was first set, and a body of its time
            // may count on that.
            SetTarget::Name(name)
                if frame.env.contains_key(&name.to_ascii_lowercase())
                    || !sysvars::is_system_variable(name) =>
            {
                return self.assign_expression(name, expr, frame).await;
            }
            SetTarget::Name(name) => system(&format!("SESSION {name}")),
            SetTarget::System(name) => system(name),
            SetTarget::Qualified(name) if sysvars::is_system_variable(name) => system(name),
            SetTarget::Qualified(name) => return Err(sysvars::unknown(name)),
        };
        // The session's variable; its sql_mode the CALL puts back when it ends.
        let expr = subst_proc(
            &frame.with_row(expr)?,
            &frame.env,
            &frame.ctx.var_types,
            self.sess,
        );
        let sql = format!("SET {name} = {expr}");
        Box::pin(
            self.engine()?
                .execute_as(&sql, self.privilege, self.user, self.sess),
        )
        .await
        .map(|_| ())
    }

    /// `SELECT ... INTO` locals and `@variables`. The targets are cut out
    /// before locals are substituted: substituting them made `INTO n` read
    /// `INTO 0`, a syntax error.
    async fn select_into(
        &self,
        query: &str,
        targets: &[IntoTarget],
        frame: &mut Frame<'_>,
    ) -> Result<()> {
        frame.ctx.last_affected = 0;
        for target in targets {
            if let IntoTarget::Local(name) = target {
                if !frame.env.contains_key(&name.to_ascii_lowercase()) {
                    return Err(Error::UndeclaredVariable(name.clone()));
                }
            }
        }
        // A local variable is stored as a column is, and so is the query that
        // gives it its value: `CAST('x' AS SIGNED)` is an error in strict mode.
        let local = targets.iter().any(|t| matches!(t, IntoTarget::Local(_)));
        let _strict =
            diag::strict_write(diag::in_strict_write() || local && self.sess.strict_sql_mode());
        let query = frame.with_variables(query)?;
        let (schema, row, more) = Box::pin(self.engine()?.select_into_row(
            &query,
            targets.len(),
            self.privilege,
            self.user,
            self.sess,
        ))
        .await?;
        let found = row.is_some();
        self.sess.set_row_count(i64::from(found));
        let row = schema.columns.iter().zip(row.unwrap_or_default());
        for (target, (column, value)) in targets.iter().zip(row) {
            match target {
                IntoTarget::User(name) => {
                    let collation = crate::collationfn::other_name_of_column(column);
                    self.sess.set_user_var_as(name, value, collation);
                }
                IntoTarget::Local(name) => {
                    let ty = frame.ctx.var_types.get(&name.to_ascii_lowercase());
                    let (value, source) = match ty {
                        Some(ty) => ty.column_source(value, column),
                        None => (value, Source::Computed),
                    };
                    self.assign(name, value, &source, frame)?;
                }
            }
        }
        if more {
            return Err(Error::TooManyRows);
        }
        if !found {
            // MySQL's NOT FOUND condition is a warning here, an error in FETCH.
            diag::warning(1329, no_data);
        }
        Ok(())
    }

    /// The `CALL` `sql` with a user variable of its own in place of each local
    /// variable that is an OUT or INOUT argument, and which stands for which:
    /// a statement's locals are replaced by their values before it runs, and
    /// the called procedure had nothing to write to -- the local stayed as it
    /// was. `None` when it has none.
    async fn out_arguments(
        &self,
        sql: &str,
        frame: &Frame<'_>,
    ) -> Result<Option<(String, Vec<(OutTarget, String)>)>> {
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (Some(open), Some(close)) = (sql.find('('), sql.rfind(')')) else {
            return Ok(None);
        };
        // What is wrong with the call is the call's to say.
        let called = self
            .engine()?
            .called_procedure(sql.trim_start(), self.user, self.sess);
        let Ok((_, def, _)) = Box::pin(called).await else {
            return Ok(None);
        };
        let mut args = crate::sqllex::split_top_level(&sql[open + 1..close], ',');
        let mut locals = Vec::new();
        for (arg, (_, mode)) in args.iter_mut().zip(&def.params) {
            if *mode == crate::proc::ParamMode::In {
                continue;
            }
            let Some((target, value)) = frame.out_target(arg)? else {
                continue;
            };
            let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let variable = format!("__elyra_out_{call}");
            self.sess.set_user_var(&variable, value);
            *arg = format!("@{variable}");
            locals.push((target, variable));
        }
        let text = format!("{}{}{}", &sql[..=open], args.join(","), &sql[close..]);
        Ok((!locals.is_empty()).then_some((text, locals)))
    }

    async fn sql(&self, sql: &str, frame: &mut Frame<'_>) -> Result<()> {
        let engine = self.engine()?;
        let outs = match crate::sqllex::keyword_at(sql.trim_start(), 0, "call") {
            true => self.out_arguments(sql, frame).await?,
            false => None,
        };
        let (text, locals) = match &outs {
            Some((text, locals)) => (text.as_str(), locals.as_slice()),
            None => (sql, &[][..]),
        };
        let sql = frame.with_variables(text)?;
        let ran = Box::pin(engine.execute_as(&sql, self.privilege, self.user, self.sess)).await;
        for (local, variable) in locals {
            let value = self.sess.user_var(variable);
            self.sess.remove_user_var(variable);
            if ran.is_ok() {
                match local {
                    // The parameter it comes from is a variable too.
                    OutTarget::Local(name) => self.assign(name, value, &Source::Varchar, frame)?,
                    OutTarget::New(column) => self.set_new(column, value, frame)?,
                }
            }
        }
        if self.sess.in_trigger() {
            if let Ok(results) = &ran {
                if results.iter().any(|r| matches!(r, QueryResult::Rows(_))) {
                    return Err(crate::routine_check::result_set_in(
                        match self.sess.in_function() {
                            true => "function",
                            false => "trigger",
                        },
                    ));
                }
            }
        }
        let results = match ran {
            Ok(results) => results,
            Err(error) => {
                // What a CALL that failed had returned already is this
                // program's to return, whether or not it handles the error.
                let partial = self.sess.take_partial_results();
                frame.ctx.results.extend(partial);
                return Err(error);
            }
        };
        for result in results {
            frame.ctx.last_affected = match result {
                QueryResult::Rows(mut rows) => {
                    let mut all = Vec::new();
                    loop {
                        let batch = rows.next_batch(1024).await?;
                        if batch.is_empty() {
                            break;
                        }
                        all.extend(batch);
                    }
                    frame.ctx.results.push((rows.schema.clone(), all));
                    0
                }
                other => other.affected_rows().unwrap_or(0),
            };
        }
        Ok(())
    }

    /// `OPEN`, `FETCH` and `CLOSE`, with MySQL's errors: 1324 (no such
    /// cursor), 1325 (open already), 1326 (not open), 1328 (the row has
    /// another number of columns than FETCH has variables) and 1329, the NOT
    /// FOUND of a FETCH past the last row.
    async fn cursor(&self, stmt: &ProcStmt, frame: &mut Frame<'_>) -> Result<()> {
        let undefined = |name: &str| sp_error(1324, format!("Undefined CURSOR: {name}"));
        let not_open = || sp_error(1326, "Cursor is not open".into());
        match stmt {
            ProcStmt::OpenCursor(name) => {
                let key = name.to_ascii_lowercase();
                let query = frame
                    .ctx
                    .cursor_defs
                    .get(&key)
                    .cloned()
                    .ok_or_else(|| undefined(name))?;
                if frame.ctx.cursors.contains_key(&key) {
                    return Err(sp_error(1325, "Cursor is already open".into()));
                }
                let sql = frame.with_variables(&query)?;
                let row_count = self.sess.row_count();
                let found_rows = self.sess.found_rows();
                let rows = self
                    .engine()?
                    .materialize_rows(&sql, self.privilege, self.user, self.sess)
                    .await?;
                self.sess.set_row_count(row_count);
                self.sess.set_found_rows(found_rows);
                frame.ctx.cursors.insert(key, proc::Cursor { rows, pos: 0 });
            }
            ProcStmt::CloseCursor(name) => {
                let key = name.to_ascii_lowercase();
                if !frame.ctx.cursor_defs.contains_key(&key) {
                    return Err(undefined(name));
                }
                frame.ctx.cursors.remove(&key).ok_or_else(not_open)?;
            }
            ProcStmt::Fetch { cursor, vars } => {
                let key = cursor.to_ascii_lowercase();
                if !frame.ctx.cursor_defs.contains_key(&key) {
                    return Err(undefined(cursor));
                }
                let cur = frame.ctx.cursors.get_mut(&key).ok_or_else(not_open)?;
                let Some(row) = cur.rows.get(cur.pos).cloned() else {
                    return Err(sp_error(1329, no_data()));
                };
                if row.len() != vars.len() {
                    return Err(sp_error(1328, "Incorrect number of FETCH variables".into()));
                }
                cur.pos += 1;
                for (var, value) in vars.iter().zip(row) {
                    // What a cursor reads is a column of its own.
                    let source = match value {
                        Value::Text(_) => Source::Varchar,
                        _ => Source::Computed,
                    };
                    let value = match frame.ctx.var_types.get(&var.to_ascii_lowercase()) {
                        Some(ty) => {
                            assign::adapt(value, ty.target(), || assign::Source::column(None))
                        }
                        None => value,
                    };
                    self.assign(var, value, &source, frame)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn no_data() -> String {
    "No data - zero rows fetched, selected, or processed".into()
}

/// `SET NEW.col` in an AFTER trigger.
pub(crate) fn new_not_changeable() -> Error {
    sp_error(
        1362,
        "Updating of NEW row is not allowed in after trigger".into(),
    )
}

/// `NEW.col` in a trigger on DELETE.
pub(crate) fn no_new_row() -> Error {
    sp_error(1363, "There is no NEW row in on DELETE trigger".into())
}

/// Whether the expression `expr` has to be run as a query: it has a
/// subquery, or a function of the last statement's result.
pub(crate) fn is_query(expr: &str) -> bool {
    const FUNCTIONS: [&str; 3] = ["row_count", "last_insert_id", "found_rows"];
    let lower = expr.to_ascii_lowercase();
    if crate::storedfn::text_calls(expr) {
        return true;
    }
    if !lower.contains("select") && !FUNCTIONS.iter().any(|f| lower.contains(f)) {
        return false;
    }
    let tokens = crate::spanned_tokens(expr);
    tokens.iter().enumerate().any(|(i, (kind, range))| {
        if *kind != crate::SpanTok::Word {
            return false;
        }
        let word = &lower[range.clone()];
        let called = matches!(tokens.get(i + 1), Some((crate::SpanTok::Punct(b'('), _)));
        word == "select" || (called && FUNCTIONS.contains(&word))
    })
}

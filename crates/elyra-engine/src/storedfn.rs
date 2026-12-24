//! Stored functions: `CREATE FUNCTION`, and a call of one in an expression.
//!
//! A call is evaluated where any other function's is, by `predicate`: once
//! for each row that needs its value, and not at all for a branch that is
//! not taken. The evaluator is synchronous and knows no session, so what a
//! call needs is kept on the statement's diagnostics area, which reaches
//! every place an expression is evaluated in (see `crate::diag`): the
//! functions there are ([`Functions`]), and, while a statement that calls
//! one runs, the session it runs in ([`Running`]). The call then runs the
//! body to its end on the thread it is on, with the statement waiting for
//! it: the body's statements run in the same session and transaction.
//!
//! A statement that calls a stored function is one unit with what the
//! function writes, as one that fires a trigger is, and its rows are read
//! before it returns (see `Engine::run_statements`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use elyra_core::users::RoutineKind;
use elyra_core::{Error, Privilege, Result, Schema, Value};
use sqlparser::ast::{Expr, Function, FunctionArguments, Statement};

use crate::catalog::{self, ProcSource};
use crate::exec::{self, Declared};
use crate::proc::{self, ProcStmt};
use crate::procrun::{Frame, Returns, Runner};
use crate::routine_check::{self, sp_error};
use crate::runas::{self, Caller};
use crate::trigger::{Around, WithStack};
use crate::vartype::{Source, VarType};
use crate::{diag, predicate, spanned_tokens, Engine, Session, SpanTok};

/// The stored functions of a database, by lowercased name, as they were when
/// the statement started.
#[derive(Debug, Default)]
pub(crate) struct Functions {
    /// The schema generation they were read at; 0 when there is none.
    generation: u64,
    by_name: HashMap<String, Arc<StoredFunction>>,
}

/// A stored function, read once for as long as the schema stays as it is.
#[derive(Debug)]
pub(crate) struct StoredFunction {
    pub(crate) source: ProcSource,
    /// What its text says; an error for a text this version cannot read.
    parsed: std::result::Result<Parsed, String>,
}

#[derive(Debug)]
struct Parsed {
    /// Its `CREATE` says `SQL SECURITY INVOKER`.
    invoker: bool,
    params: Vec<(String, Declared)>,
    /// The parameters' types as the body's variables have them.
    var_types: HashMap<String, VarType>,
    returns: Declared,
    body: Vec<ProcStmt>,
}

/// The statement running, for the functions it calls.
pub(crate) struct Running {
    sess: Session,
    privilege: Privilege,
    user: String,
    /// The calls that are a select list's items, by their text, and what
    /// the item is called: MySQL names the result so in an error.
    items: HashMap<String, String>,
}

/// Ends what [`run`] started.
pub(crate) struct RunningGuard<'a>(&'a Session);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.diagnostics().functions_mut().1.pop();
    }
}

/// What the diagnostics area holds of this: the functions there are, the
/// statements running that call one, outermost first, and the current
/// database, whose they are.
#[derive(Default)]
pub(crate) struct Held(Arc<Functions>, Vec<Arc<Running>>, String);

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Held({} functions)", self.0.by_name.len())
    }
}

impl Held {
    pub(crate) fn set(&mut self, functions: Arc<Functions>) {
        self.0 = functions;
    }
}

/// The current database: a function named without one is in it.
pub(crate) fn database() -> String {
    diag::current()
        .map(|area| area.functions_mut().2.clone())
        .filter(|database| !database.is_empty())
        .unwrap_or_else(|| DATABASE.into())
}

/// The database a session is in until it chooses one. ElyraSQL has the one,
/// whatever it is called: a view keeps the name its functions were called by
/// when it was created.
const DATABASE: &str = "elyra";

/// Whether `database` is the one the functions are in.
fn is_own(database: &str) -> bool {
    database.eq_ignore_ascii_case(DATABASE) || database.eq_ignore_ascii_case(&self::database())
}

/// What ends the name of a function called in a view, before the account the
/// view runs as (see [`tag_calls`]): no name has it.
const CALLED_BY: char = '\0';

/// A called function's name as it was written, and the account the view that
/// calls it runs as.
fn untagged(name: &str) -> (&str, Option<&str>) {
    match name.split_once(CALLED_BY) {
        Some((name, account)) => (name, Some(account)),
        None => (name, None),
    }
}

/// A name as an error shows it.
pub(crate) fn shown_name(name: &str) -> &str {
    untagged(name).0
}

/// Note at each call of an INVOKER function in `query`, a view's, that the
/// view runs as `definer`: that is who calls the function, not whoever reads
/// the view.
pub(crate) fn tag_calls(query: &mut sqlparser::ast::Query, definer: &str) {
    let Some(functions) = functions() else {
        return;
    };
    let _ = sqlparser::ast::visit_expressions_mut(query, |e| {
        if let Expr::Function(f) = e {
            let called = find(&functions, &f.name).filter(|function| function.is_invokers());
            if let (Some(_), Some(name)) = (called, f.name.0.last_mut()) {
                if untagged(&name.value).1.is_none() {
                    name.value = format!("{}{CALLED_BY}{definer}", name.value);
                }
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

fn functions() -> Option<Arc<Functions>> {
    let functions = diag::current()?.functions_mut().0.clone();
    (functions.generation != 0).then_some(functions)
}

/// The generation of the functions the statement running sees; 0 when there
/// is none.
pub(crate) fn generation() -> u64 {
    functions().map_or(0, |f| f.generation)
}

/// Read the stored functions for the statement that starts, into its
/// diagnostics area: from the cache, unless the schema has changed.
pub(crate) async fn refresh(engine: &Engine, sess: &Session, area: &diag::Diagnostics) {
    let functions = match load(engine, sess).await {
        Ok(functions) => functions,
        // The read of what the statement needs fails too, with the error.
        Err(_) => return,
    };
    let mut held = area.functions_mut();
    if !Arc::ptr_eq(&held.0, &functions) {
        held.set(functions);
    }
    if !sess.database_is(&held.2) {
        held.2 = sess.database();
    }
}

/// By database: the generation of the schema its functions were read at, and
/// the functions.
type Cache = RwLock<HashMap<u64, (u64, Arc<Functions>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Whether the session's area has the functions there are now: every
/// statement asks.
pub(crate) fn is_current(sess: &Session) -> bool {
    let cache = cache().read().unwrap_or_else(|e| e.into_inner());
    cache.get(&sess.db_id()).is_some_and(|(at, functions)| {
        let held = sess.diagnostics().functions_mut();
        *at == elyra_storage::schema_generation()
            && Arc::ptr_eq(functions, &held.0)
            && sess.database_is(&held.2)
    })
}

async fn load(engine: &Engine, sess: &Session) -> Result<Arc<Functions>> {
    let cache = cache();
    // Loaded before the read: a change the read might miss moves it on.
    let generation = elyra_storage::schema_generation();
    let known = cache
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&sess.db_id())
        .cloned();
    if let Some((at, functions)) = &known {
        if *at == generation {
            return Ok(functions.clone());
        }
    }
    let mut sources = Vec::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let batch = sess
            .raw_db()
            .scan_batch(catalog::FUNCTION_PREFIX.to_vec(), after.clone(), 512)
            .await?;
        sources.extend(batch.iter().filter_map(|(_, v)| ProcSource::decode(v)));
        after = batch.last().map(|(k, _)| k.clone());
        if batch.len() < 512 {
            break;
        }
    }
    // Most schema changes are of something else: what was read stays.
    let known = known.map(|(_, functions)| functions).unwrap_or_default();
    let unchanged = known.by_name.len() == sources.len()
        && sources.iter().all(|source| {
            known
                .by_name
                .get(&source.name.to_ascii_lowercase())
                .is_some_and(|f| f.source == *source)
        });
    let functions = if unchanged {
        known
    } else {
        let by_name = sources
            .into_iter()
            .map(|source| {
                let name = source.name.to_ascii_lowercase();
                let known = known.by_name.get(&name).filter(|f| f.source == source);
                let function = match known {
                    Some(function) => function.clone(),
                    None => Arc::new(StoredFunction {
                        parsed: Parsed::of(engine, sess, &source).map_err(|e| e.to_string()),
                        source,
                    }),
                };
                (name, function)
            })
            .collect::<HashMap<_, _>>();
        let none = by_name.is_empty();
        Arc::new(Functions {
            generation: if none { 0 } else { generation.max(1) },
            by_name,
        })
    };
    cache
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(sess.db_id(), (generation, functions.clone()));
    Ok(functions)
}

/// The type `typed`, read as a column's in `CREATE TABLE`.
pub(crate) fn declared(engine: &Engine, sess: &Session, typed: proc::Typed) -> Result<Declared> {
    let text = typed.text.as_str();
    // `CHARSET name` is `CHARACTER SET name`, which the parser knows.
    let mut written = String::new();
    let mut at = 0;
    let mut character_set = false;
    for (kind, range) in spanned_tokens(text) {
        if kind != SpanTok::Word {
            continue;
        }
        let word = &text[range.clone()];
        if word.eq_ignore_ascii_case("charset") {
            written.push_str(&text[at..range.start]);
            written.push_str("CHARACTER SET");
            at = range.end;
        }
        character_set |= ["charset", "set", "character"]
            .iter()
            .any(|kw| word.eq_ignore_ascii_case(kw) && range.start > 0);
        if word.eq_ignore_ascii_case("collate") && !character_set {
            return Err(Error::Unsupported(
                "COLLATE with no CHARACTER SET in SP parameters, RETURNS, DECLARE".into(),
            ));
        }
    }
    written.push_str(&text[at..]);
    let sql = format!("CREATE TABLE `r` (`v` {written})");
    let frontend = engine.parse_frontend(&sql, sess)?;
    match frontend.statements.as_slice() {
        [Statement::CreateTable(create)] => Declared::of(create, typed.ty),
        _ => Err(Error::Parse(format!("near '{text}': no data type"))),
    }
}

impl Parsed {
    fn of(engine: &Engine, sess: &Session, source: &ProcSource) -> Result<Parsed> {
        let sql = &source.definition;
        // Read under the mode it was written under: `"a"` is a name in one.
        let _sql_mode = sess.switch_sql_mode(source.sql_mode());
        let function = proc::Function::parse(&mut proc::Tokens::new(sql))
            .map_err(|fail| fail.into_error(sql))?;
        let mut params = Vec::with_capacity(function.params.len());
        let mut var_types = HashMap::new();
        for (name, typed) in function.params {
            let key = name.to_ascii_lowercase();
            if let Some(ty) = &typed.ty {
                var_types.insert(key.clone(), ty.clone());
            }
            params.push((key, declared(engine, sess, typed)?));
        }
        let body = match function.body.label {
            None => function.body.statements,
            label => vec![ProcStmt::Block {
                label,
                body: function.body.statements,
            }],
        };
        Ok(Parsed {
            invoker: function.about.invoker == Some(true),
            params,
            var_types,
            returns: declared(engine, sess, function.returns)?,
            body,
        })
    }
}

impl StoredFunction {
    fn parsed(&self) -> Result<&Parsed> {
        self.parsed.as_ref().map_err(|error| {
            Error::Query(format!(
                "stored function {} cannot be run: {error}",
                self.source.name
            ))
        })
    }

    /// Whether it runs with the rights of whoever calls it, by its own word:
    /// not one from before definers were recorded.
    fn is_invokers(&self) -> bool {
        let created = self.parsed.as_ref().is_ok_and(|parsed| parsed.invoker);
        self.source.definer.is_some() && crate::runas::invoker(&self.source, created)
    }

    fn check_arity(&self, given: usize) -> Result<()> {
        let expected = self.parsed()?.params.len();
        if given == expected {
            return Ok(());
        }
        Err(sp_error(
            1318,
            format!(
                "Incorrect number of arguments for FUNCTION {}.{}; expected {expected}, got {given}",
                database(),
                self.source.name
            ),
        ))
    }
}

/// The stored function a call of `name` calls: a built-in one hides it from
/// a call without its database.
fn find(functions: &Functions, name: &sqlparser::ast::ObjectName) -> Option<Arc<StoredFunction>> {
    let name = match name.0.as_slice() {
        [name] => match untagged(&name.value).0.split_once('.') {
            Some((database, name)) if is_own(database) => name,
            Some(_) => return None,
            None if exec::is_function_name(untagged(&name.value).0) => return None,
            None => untagged(&name.value).0,
        },
        [database, name] if is_own(&database.value) => untagged(&name.value).0,
        _ => return None,
    };
    functions.by_name.get(&name.to_ascii_lowercase()).cloned()
}

/// The stored function `f` calls, if it calls one.
pub(crate) fn of_call(f: &Function) -> Option<Arc<StoredFunction>> {
    find(&*functions()?, &f.name)
}

/// The type of what `f` returns, when it is a call of a stored function.
pub(crate) fn return_column(f: &Function) -> Option<elyra_core::ColumnDef> {
    let function = of_call(f)?;
    let parsed = function.parsed.as_ref().ok()?;
    Some(parsed.returns.column().clone())
}

/// How what `f` returns is declared, when it calls a stored function.
pub(crate) fn return_declaration(f: &Function) -> Option<catalog::ColumnDeclaration> {
    let function = of_call(f)?;
    let parsed = function.parsed.as_ref().ok()?;
    Some(parsed.returns.declaration.clone())
}

/// MySQL's checks of `f` where a statement names it, when it calls a stored
/// function; `None` when it does not.
pub(crate) fn check_call(f: &Function) -> Option<Result<()>> {
    let function = of_call(f)?;
    let checked = || {
        let plain = match &f.args {
            FunctionArguments::List(list) => {
                list.duplicate_treatment.is_none() && list.clauses.is_empty()
            }
            _ => false,
        };
        let wildcard = f.args.to_string() == "(*)";
        if f.over.is_some() || f.filter.is_some() || !plain || wildcard {
            return Err(Error::Parse(format!("near '{f}'")));
        }
        function.check_arity(predicate::function_arg_exprs(f)?.len())
    };
    Some(checked())
}

/// Name each call of a function of this database by its database and name in
/// one, `elyra.abs`: what looks at a function's own name would take
/// `elyra.abs(x)` for the built-in one.
pub(crate) fn name_calls(statements: &mut impl sqlparser::ast::VisitMut) {
    if functions().is_none() {
        return;
    }
    let _ = sqlparser::ast::visit_expressions_mut(statements, |e| {
        if let Expr::Function(f) = e {
            if let [database, name] = f.name.0.as_slice() {
                if is_own(&database.value) {
                    let mut both = name.clone();
                    both.value = format!("{}.{}", database.value, name.value);
                    both.quote_style = None;
                    f.name.0 = vec![both];
                }
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

/// Whether `text` has a call of a stored function.
pub(crate) fn text_calls(text: &str) -> bool {
    let Some(functions) = functions() else {
        return false;
    };
    let tokens = spanned_tokens(text);
    let name = |(kind, range): &(SpanTok, std::ops::Range<usize>)| match kind {
        SpanTok::Word => Some(text[range.clone()].to_string()),
        SpanTok::Quoted => Some(text[range.clone()].trim_matches('`').replace("``", "`")),
        _ => None,
    };
    tokens.iter().enumerate().any(|(i, token)| {
        if !matches!(tokens.get(i + 1), Some((SpanTok::Punct(b'('), _))) {
            return false;
        }
        let Some(called) = name(token) else {
            return false;
        };
        let qualified = i >= 2 && matches!(tokens[i - 1], (SpanTok::Punct(b'.'), _));
        (qualified || !exec::is_function_name(&called))
            && functions.by_name.contains_key(&called.to_ascii_lowercase())
    })
}

/// The functions `stmt` itself calls that their callers need EXECUTE on: not
/// one from before definers were recorded.
pub(crate) fn recorded_calls(stmt: &Statement) -> Vec<String> {
    let mut called = Vec::new();
    let Some(functions) = functions() else {
        return called;
    };
    let _ = sqlparser::ast::visit_expressions(stmt, |e| {
        if let Expr::Function(f) = e {
            if let Some(function) = find(&functions, &f.name) {
                let name = &function.source.name;
                if function.source.definer.is_some() && !called.contains(name) {
                    called.push(name.clone());
                }
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    called
}

/// Whether `expr` calls a stored function.
pub(crate) fn calls(expr: &Expr) -> bool {
    functions().is_some_and(|functions| any_call(&functions, expr))
}

fn any_call(functions: &Functions, node: &impl sqlparser::ast::Visit) -> bool {
    sqlparser::ast::visit_expressions(node, |e| match e {
        Expr::Function(f) if find(functions, &f.name).is_some() => std::ops::ControlFlow::Break(()),
        // A functional key part.
        Expr::Identifier(name)
            if crate::indexddl::KeyPart::functional(&name.value).is_some_and(text_calls) =>
        {
            std::ops::ControlFlow::Break(())
        }
        _ => std::ops::ControlFlow::Continue(()),
    })
    .is_break()
}

/// Whether `stmt` calls a stored function, itself or in a view it reads.
pub(crate) async fn called(sess: &Session, stmt: &Statement) -> Result<bool> {
    let Some(functions) = functions() else {
        return Ok(false);
    };
    // A view's text is its own; the calls in it are its readers'.
    if matches!(stmt, Statement::CreateView { .. }) {
        return Ok(false);
    }
    if any_call(&functions, stmt) {
        return Ok(true);
    }
    let relations = |statement: &Statement| {
        let mut names = Vec::new();
        let _ = sqlparser::ast::visit_relations(statement, |name| {
            if let Some(name) = name.0.last() {
                names.push(name.value.clone());
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
        names
    };
    let mut names = relations(stmt);
    let mut seen = std::collections::HashSet::new();
    while let Some(name) = names.pop() {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let Some(text) = catalog::load_view(sess, &name).await? else {
            continue;
        };
        if text_calls(&text) {
            return Ok(true);
        }
        if let Ok(query) = exec::parse_query(&text) {
            names.extend(relations(&Statement::Query(Box::new(query))));
        }
    }
    Ok(false)
}

/// Let the calls of stored functions in `stmt` run, in `sess`, until the
/// guard is dropped.
pub(crate) fn run<'a>(
    sess: &'a Session,
    stmt: &Statement,
    privilege: Privilege,
    user: &str,
) -> RunningGuard<'a> {
    let mut items = HashMap::new();
    if let Statement::Query(query) = stmt {
        if let sqlparser::ast::SetExpr::Select(select) = query.body.as_ref() {
            for item in &select.projection {
                use sqlparser::ast::SelectItem;
                match item {
                    SelectItem::UnnamedExpr(Expr::Function(f)) => {
                        items.insert(f.to_string(), f.to_string());
                    }
                    SelectItem::ExprWithAlias {
                        expr: Expr::Function(f),
                        alias,
                    } => {
                        items.insert(f.to_string(), alias.value.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    let running = Running {
        sess: sess.handle(),
        privilege,
        user: user.to_string(),
        items,
    };
    sess.diagnostics().functions_mut().1.push(Arc::new(running));
    RunningGuard(sess)
}

/// The value of `f` for `row`, when it calls a stored function.
pub(crate) fn eval(f: &Function, schema: &Schema, row: &[Value]) -> Option<Result<Value>> {
    let function = of_call(f)?;
    Some(eval_call(&function, f, schema, row))
}

fn eval_call(
    function: &StoredFunction,
    f: &Function,
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    let args = predicate::function_arg_exprs(f)?;
    function.check_arity(args.len())?;
    let running = diag::current()
        .and_then(|area| area.functions_mut().1.last().cloned())
        .ok_or_else(|| {
            Error::Unsupported(format!(
                "a call of the stored function {} here",
                function.source.name
            ))
        })?;
    let mut values = Vec::with_capacity(args.len());
    for (arg, (_, declared)) in args.into_iter().zip(&function.parsed()?.params) {
        let value = predicate::eval_row(arg, schema, row)?;
        let value = crate::hybrid::temporal_text(value, arg, schema);
        let column = predicate::column_index(arg, schema).and_then(|at| schema.columns.get(at));
        values.push(match (declared.var(), column) {
            (Some(ty), Some(column)) => ty.column_source(value, column),
            _ => (value, Source::of_literal(&arg.to_string())),
        });
    }
    let view = f.name.0.last().and_then(|name| untagged(&name.value).1);
    let name = running
        .items
        .get(&f.to_string())
        .unwrap_or(&function.source.name);
    let call = diag::scope(
        running.sess.diagnostics().clone(),
        function.call(values, name, &running, view),
    );
    // What the statement has read once, and where its `RAND(n)` are, is not
    // the function's.
    let _once = diag::once_scope();
    exec::cpu_bound(|| wait_for(WithStack(Box::pin(call))))
}

/// Run `future` to its end on this thread. What it waits for -- a read or a
/// commit on the storage's threads, another session's lock -- wakes it.
fn wait_for<F: Future + Unpin>(future: F) -> F::Output {
    struct Unpark {
        thread: std::thread::Thread,
        woken: AtomicBool,
    }
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.woken.store(true, Ordering::Release);
            self.thread.unpark();
        }
    }
    let unpark = Arc::new(Unpark {
        thread: std::thread::current(),
        woken: AtomicBool::new(false),
    });
    let waker = std::task::Waker::from(unpark.clone());
    let mut context = std::task::Context::from_waker(&waker);
    // Unconstrained: the runtime's budget of the task around it is not
    // renewed while this thread waits here, and a future that has used it up
    // would never be ready.
    let mut future = std::pin::pin!(tokio::task::unconstrained(future));
    loop {
        if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        while !unpark.woken.swap(false, Ordering::Acquire) {
            std::thread::park();
        }
    }
}

impl StoredFunction {
    /// Run the function with the arguments `values`; its result is called
    /// `name` in an error of its conversion.
    async fn call(
        &self,
        values: Vec<(Value, Source)>,
        name: &str,
        running: &Running,
        view: Option<&str>,
    ) -> Result<Value> {
        let sess = &running.sess;
        let parsed = self.parsed()?;
        sess.cancel_token().check()?;
        // An argument is converted to its parameter's type under the mode of
        // the statement that calls.
        let mut env = HashMap::with_capacity(values.len());
        for ((param, declared), value) in parsed.params.iter().zip(values) {
            let (value, source) = value;
            env.insert(param.clone(), declared.hold(sess, value, &source, param)?);
        }
        let _call = sess.enter_function(&self.source.name)?;
        let caller = Caller {
            privilege: running.privilege,
            user: &running.user,
        };
        let program = runas::routine(
            sess,
            RoutineKind::Function,
            Some(&self.source),
            parsed.invoker,
            caller,
            view,
        )
        .await?;
        let around = Around::new(sess);
        let _sql_mode = sess.switch_sql_mode(self.source.sql_mode());
        // As a trigger's: a warning of its statements is an error when both
        // the statement that calls it and the function are strict writes.
        let _strict = diag::strict_write(diag::in_strict_write() && sess.strict_sql_mode());
        let mut frame = Frame {
            env,
            ctx: proc::ProcCtx {
                var_types: parsed.var_types.clone(),
                ..Default::default()
            },
            row: None,
            returns: Some(Returns {
                declared: &parsed.returns,
                name,
                value: None,
            }),
        };
        let runner = Runner {
            engine: sess.engine(),
            sess,
            privilege: program.privilege,
            user: &program.user,
        };
        let ran = runner.run(&parsed.body, &mut frame).await;
        let result = ran.and_then(|_| {
            let value = frame.returns.and_then(|returns| returns.value);
            value.ok_or_else(|| {
                sp_error(
                    1321,
                    format!("FUNCTION {} ended without RETURN", self.source.name),
                )
            })
        });
        // What RETURN itself raised is the statement's; what the body's
        // other statements raised went with the next one.
        let raised = match &result {
            Ok(_) => sess.diagnostics().conditions(),
            Err(_) => Vec::new(),
        };
        let result = around.end(result);
        for condition in raised {
            sess.diagnostics().push_condition(condition);
        }
        result
    }
}

/// The words MySQL's lexer reads as a function when `(` follows at once: a
/// name of those has to be quoted, or stand apart from its `(`.
const CALL_WORDS: &[&str] = &[
    "adddate",
    "bit_and",
    "bit_or",
    "bit_xor",
    "cast",
    "count",
    "curdate",
    "curtime",
    "date_add",
    "date_sub",
    "extract",
    "group_concat",
    "json_arrayagg",
    "json_objectagg",
    "max",
    "mid",
    "min",
    "now",
    "position",
    "session_user",
    "std",
    "stddev",
    "stddev_pop",
    "stddev_samp",
    "subdate",
    "substr",
    "substring",
    "sum",
    "sysdate",
    "system_user",
    "trim",
    "var_pop",
    "var_samp",
    "variance",
];

/// The function `sql` creates, checked as MySQL checks it, and whether it
/// says `IF NOT EXISTS`.
pub(crate) fn read_create(
    engine: &Engine,
    sess: &Session,
    sql: &str,
) -> Result<(ProcSource, bool)> {
    crate::sqllex::check_limit_operands(sql, true).map_err(crate::limit_operand_error)?;
    let failed = |fail: proc::Fail| fail.into_error(sql);
    let mut t = proc::Tokens::new(sql);
    t.take_word("create");
    t.take_word("function");
    let if_not_exists = t.is_word("if") && {
        t.advance(1);
        t.take_word("not") && t.take_word("exists")
    };
    let name_at = t.at();
    let quoted = t.kind(0) == Some(SpanTok::Quoted);
    let word = t.name().ok_or_else(|| failed(proc::Fail::At(name_at)))?;
    let qualified = t.is_punct(b'.');
    if !quoted
        && !qualified
        && t.is_punct(b'(')
        && t.adjacent(0)
        && CALL_WORDS.contains(&word.to_ascii_lowercase().as_str())
    {
        return Err(failed(proc::Fail::At(name_at)));
    }
    if qualified {
        t.advance(1);
        t.name().ok_or_else(|| failed(proc::Fail::At(t.at())))?;
    }
    let start = t.at();
    let function = proc::Function::parse(&mut t).map_err(failed)?;
    proc::Tokens::at_byte(sql, function.body.end)
        .end_of_statement()
        .map_err(failed)?;
    let object = crate::mysql_named_object(sql, "function")?;
    let name = exec::object_ident(sess, &object)?;
    let params: Vec<String> = function
        .params
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    routine_check::check_function(
        &format!("{}.{name}", sess.database()),
        &params,
        function.body.label.as_deref(),
        &function.body.statements,
    )?;
    crate::routineddl::sql_only(&function.about)?;
    let definition = sql[start..function.body.end].trim().to_string();
    let created = predicate::wall_micros() / 1_000_000 * 1_000_000;
    let source = ProcSource {
        sql_mode: Some(crate::session::canonical_sql_mode(&sess.sql_mode())),
        ..ProcSource::unrecorded(name.clone(), definition, created)
    };
    // A type ElyraSQL does not have is refused now, not when it is called.
    Parsed::of(engine, sess, &source)?;
    Ok((source, if_not_exists))
}

/// The stored functions, by name, for a listing.
pub(crate) fn all() -> Vec<Arc<StoredFunction>> {
    let mut functions: Vec<_> = functions()
        .map(|f| f.by_name.values().cloned().collect())
        .unwrap_or_default();
    functions.sort_by_key(|f: &Arc<StoredFunction>| f.source.name.to_ascii_lowercase());
    functions
}

/// The stored function `name`.
pub(crate) fn named(name: &str) -> Option<Arc<StoredFunction>> {
    functions()?
        .by_name
        .get(&name.to_ascii_lowercase())
        .cloned()
}

impl StoredFunction {
    /// The type it returns and its parameters, as they are declared; `None`
    /// for a text this version cannot read.
    pub(crate) fn types(&self) -> Option<(&Declared, &[(String, Declared)])> {
        let parsed = self.parsed.as_ref().ok()?;
        Some((&parsed.returns, &parsed.params))
    }
}

/// What of a table's definition keeps an expression.
#[derive(Clone, Copy, PartialEq)]
enum Kept {
    Generated,
    Default,
    Check,
}

/// The name MySQL gives the function `name` when it refuses it in `kept`: one
/// that gives another value each time, or depends on the session.
fn disallowed(name: &sqlparser::ast::ObjectName, kept: Kept) -> Option<&'static str> {
    let [name] = name.0.as_slice() else {
        return None;
    };
    Some(match name.value.to_ascii_lowercase().as_str() {
        // Not in a DEFAULT either.
        "sleep" => "sleep",
        "benchmark" => "benchmark",
        "last_insert_id" => "last_insert_id",
        "found_rows" => "found_rows",
        "row_count" => "row_count",
        "version" => "version()",
        _ if kept == Kept::Default => return None,
        "sysdate" if kept == Kept::Generated => "sysdate",
        "random_bytes" if kept == Kept::Generated => "random_bytes",
        "rand" => "rand",
        "uuid" => "uuid",
        "uuid_short" => "uuid_short",
        "now" | "current_timestamp" | "localtime" | "localtimestamp" => "now",
        "curdate" | "current_date" => "curdate",
        "curtime" | "current_time" => "curtime",
        "utc_date" => "utc_date",
        "utc_time" => "utc_time",
        "utc_timestamp" => "utc_timestamp",
        "unix_timestamp" => "unix_timestamp",
        "connection_id" => "connection_id",
        "user" | "session_user" | "system_user" => "user",
        "current_user" => "current_user",
        "current_role" => "current_role",
        "database" | "schema" => "database",
        _ => return None,
    })
}

/// Refuse a call of a stored function, or of one [`disallowed`], in what a
/// table's definition keeps, with MySQL's errors: a generated column, a
/// DEFAULT, a CHECK, an index's expression.
pub(crate) fn refuse_in_definition(stmt: &Statement) -> Result<()> {
    use sqlparser::ast::{AlterTableOperation, ColumnDef, ColumnOption, TableConstraint};
    let functions = functions();
    let call = |expr: &Expr, kept: Kept| {
        let mut found = None;
        let _ = sqlparser::ast::visit_expressions(expr, |e| {
            if let Expr::Function(f) = e {
                let stored = functions
                    .as_ref()
                    .is_some_and(|functions| find(functions, &f.name).is_some());
                found =
                    match stored {
                        true => f.name.0.last().map(|name| {
                            match shown_name(&name.value).split_once('.') {
                                Some((_, name)) => format!("`{name}`"),
                                None => format!("`{}`", name.value),
                            }
                        }),
                        false => disallowed(&f.name, kept).map(str::to_string),
                    };
            }
            match found {
                Some(_) => std::ops::ControlFlow::Break(()),
                None => std::ops::ControlFlow::Continue(()),
            }
        });
        found
    };
    let check = |expr: &Expr, constraint: String| {
        match call(expr, Kept::Check) {
        Some(name) => Err(sp_error(
            3814,
            format!("An expression of a check constraint '{constraint}' contains disallowed function: {name}."),
        )),
        None => Ok(()),
    }
    };
    let option = |column: &str, option: &ColumnOption, table: &str| {
        match option {
        ColumnOption::Default(expr) => match call(expr, Kept::Default) {
            Some(name) => Err(sp_error(
                3770,
                format!("Default value expression of column '{column}' contains a disallowed function: {name}."),
            )),
            None => Ok(()),
        },
        ColumnOption::Generated {
            generation_expr: Some(expr),
            ..
        } => match call(expr, Kept::Generated) {
            Some(name) => Err(sp_error(
                3763,
                format!("Expression of generated column '{column}' contains a disallowed function: {name}."),
            )),
            None => Ok(()),
        },
        ColumnOption::Check(expr) => check(expr, format!("{table}_chk_1")),
        _ => Ok(()),
    }
    };
    let column = |column: &ColumnDef, table: &str| {
        column
            .options
            .iter()
            .try_for_each(|o| option(&column.name.value, &o.option, table))
    };
    let constraint = |c: &TableConstraint, table: &str| match c {
        TableConstraint::Check { name, expr } => check(
            expr,
            name.as_ref()
                .map_or_else(|| format!("{table}_chk_1"), |name| name.value.clone()),
        ),
        _ => Ok(()),
    };
    let last = |name: &sqlparser::ast::ObjectName| {
        name.0.last().map(|i| i.value.clone()).unwrap_or_default()
    };
    match stmt {
        Statement::CreateTable(create) => {
            let table = last(&create.name);
            create.columns.iter().try_for_each(|c| column(c, &table))?;
            create
                .constraints
                .iter()
                .try_for_each(|c| constraint(c, &table))
        }
        Statement::AlterTable {
            name, operations, ..
        } => {
            let table = last(name);
            operations.iter().try_for_each(|operation| match operation {
                AlterTableOperation::AddColumn { column_def, .. } => column(column_def, &table),
                AlterTableOperation::ChangeColumn {
                    new_name, options, ..
                } => options
                    .iter()
                    .try_for_each(|o| option(&new_name.value, o, &table)),
                AlterTableOperation::ModifyColumn {
                    col_name, options, ..
                } => options
                    .iter()
                    .try_for_each(|o| option(&col_name.value, o, &table)),
                AlterTableOperation::AlterColumn {
                    column_name,
                    op: sqlparser::ast::AlterColumnOperation::SetDefault { value },
                } => option(
                    &column_name.value,
                    &ColumnOption::Default(value.clone()),
                    &table,
                ),
                AlterTableOperation::AddConstraint(c) => constraint(c, &table),
                _ => Ok(()),
            })
        }
        Statement::CreateIndex(index) => {
            let calls = |part: &Expr| {
                let Expr::Identifier(name) = part else {
                    return call(part, Kept::Generated).is_some();
                };
                crate::indexddl::KeyPart::functional(&name.value)
                    .and_then(|sql| crate::exec::parse_scalar_expr(sql).ok())
                    .is_some_and(|part| call(&part, Kept::Generated).is_some())
            };
            if index.columns.iter().any(|c| calls(&c.expr)) {
                return Err(sp_error(
                    3758,
                    format!(
                        "Expression of functional index '{}' contains a disallowed function.",
                        index.name.as_ref().map(last).unwrap_or_default()
                    ),
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `DROP FUNCTION [IF EXISTS] name` drops one, as MySQL's grammar has it.
pub(crate) fn check_drop(sql: &str) -> Result<()> {
    let mut t = proc::Tokens::new(sql);
    t.advance(2);
    if t.take_word("if") {
        t.take_word("exists");
    }
    let fail = |t: &proc::Tokens<'_>| proc::Fail::At(t.at()).into_error(sql);
    t.name().ok_or_else(|| fail(&t))?;
    if t.take_punct(b'.') {
        t.name().ok_or_else(|| fail(&t))?;
    }
    t.end_of_statement().map_err(|e| e.into_error(sql))
}

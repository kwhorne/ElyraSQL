//! SQL-level prepared statements -- `PREPARE name FROM 'text' | @var`,
//! `EXECUTE name [USING @a, ...]`, `{DEALLOCATE | DROP} PREPARE name` -- and
//! the budget they share with the binary protocol's prepared statements.
//!
//! A statement prepared this way is the one `COM_STMT_PREPARE` makes: its `?`
//! markers counted, planned once when the engine can (`Engine::prepare_plan`),
//! and run with its parameters -- here the values of user variables -- in its
//! tree, or substituted into its text when it has no plan.

use crate::dialect::MySqlDialect;
use crate::{params, sqllex, Engine, Error, PreparedPlan, Privilege, QueryResult, Result, Session};
use elyra_core::Value;
use sqlparser::tokenizer::{Token, Tokenizer};
use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Server-wide limit on live prepared statements, both kinds together, as
/// MySQL's `max_prepared_stmt_count` (same default, 16382). Global rather
/// than per connection for the same reason MySQL's is: a per-connection cap
/// does not bound memory when connections are themselves unbounded.
/// Configurable via `ELYRASQL_MAX_PREPARED_STMTS`.
pub fn max_prepared_stmts() -> usize {
    use std::sync::OnceLock;
    static CACHE: OnceLock<usize> = OnceLock::new();
    *CACHE.get_or_init(|| {
        std::env::var("ELYRASQL_MAX_PREPARED_STMTS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(16_382)
    })
}

/// Number of prepared statements currently live across all connections.
static PREPARED_LIVE: AtomicUsize = AtomicUsize::new(0);

/// One prepared statement's slot in the budget, released on drop.
pub struct StmtPermit;

impl StmtPermit {
    /// Reserve one slot, or `None` when the server-wide limit is reached.
    pub fn acquire() -> Option<Self> {
        let limit = max_prepared_stmts();
        let mut cur = PREPARED_LIVE.load(Ordering::Relaxed);
        loop {
            if cur >= limit {
                return None;
            }
            match PREPARED_LIVE.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(StmtPermit),
                Err(observed) => cur = observed,
            }
        }
    }

    /// Live count across all connections.
    pub fn live() -> usize {
        PREPARED_LIVE.load(Ordering::Relaxed)
    }
}

impl Drop for StmtPermit {
    fn drop(&mut self) {
        PREPARED_LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `ELYRASQL_PLAN_CACHE=off` runs every query and prepared statement through
/// the text path, as before plans existed: a way back should a plan ever
/// answer differently. On by default.
pub fn plans_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("ELYRASQL_PLAN_CACHE")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "off" | "0" | "false" | "no"
        )
    })
}

/// A statement made by `PREPARE`, held by its session under its name.
pub(crate) struct SqlPrepared {
    sql: String,
    params: usize,
    /// The parameters (0-based) that are `LIMIT` operands, whose values
    /// `EXECUTE` checks as MySQL does.
    limits: Vec<usize>,
    plan: Option<PreparedPlan>,
    group_by: Option<PreparedGroupBy>,
    _permit: StmtPermit,
}

/// A prepared statement's `ONLY_FULL_GROUP_BY` check, made as MySQL 8.4
/// makes it: when the statement is prepared (`PREPARE`, `COM_STMT_PREPARE`),
/// under the sql_mode of then, its `?` markers no constants (`WHERE b = ?`
/// determines no `b`). An `EXECUTE` checks again only when MySQL prepares the
/// statement again -- a table or view it reads was changed since -- and then
/// under the sql_mode of the `EXECUTE`. So a statement prepared without the
/// mode runs after a `SET sql_mode` that turns it on, and one prepared with
/// it runs after one that turns it off, as in MySQL.
pub struct PreparedGroupBy {
    /// The statement as prepared, its markers `?1`..`?N`.
    stmt: Box<sqlparser::ast::Statement>,
    under: std::sync::Mutex<PreparedUnder>,
    /// The names its parameters give its columns; `None` when they give none.
    names: Option<ParameterNames>,
}

/// The name of each select item of a statement that holds a parameter, in
/// the order the statement's queries are visited, `None` for the others.
/// MySQL names it by its text, `?` in it: `SELECT ?` has a column `?`. The
/// values are put into the statement before it runs, and named it (`5`).
pub(crate) type ParameterNames = std::sync::Arc<[Option<String>]>;

/// The [`ParameterNames`] of `stmt`, its parameters numbered `?1`..`?N`.
fn parameter_names(stmt: &mut sqlparser::ast::Statement) -> Option<ParameterNames> {
    use sqlparser::ast::{Expr, Value as SqlValue};
    if !names_columns(stmt) {
        return None;
    }
    let mut names = Vec::new();
    for_each_item(stmt, &mut |item| {
        let sqlparser::ast::SelectItem::UnnamedExpr(expr) = item else {
            names.push(None);
            return;
        };
        let holds = sqlparser::ast::visit_expressions(expr, |e| match e {
            Expr::Value(SqlValue::Placeholder(_)) => std::ops::ControlFlow::Break(()),
            _ => std::ops::ControlFlow::Continue(()),
        })
        .is_break();
        names.push(holds.then(|| {
            // `(?)` is `?` to MySQL.
            let mut expr = &*expr;
            while let Expr::Nested(inner) = expr {
                match &**inner {
                    Expr::Nested(_) | Expr::Value(SqlValue::Placeholder(_)) => expr = inner,
                    _ => break,
                }
            }
            let written = crate::uservar::written(expr);
            let name = written.as_ref().unwrap_or(expr).to_string();
            crate::temporal::bind_name(&name, &|_| Some("?".into()))
        }));
    });
    names.iter().any(Option::is_some).then(|| names.into())
}

/// Whether the columns of `stmt` are named by its expressions.
fn names_columns(stmt: &sqlparser::ast::Statement) -> bool {
    use sqlparser::ast::Statement;
    matches!(stmt, Statement::Query(_))
        || matches!(
            stmt,
            Statement::CreateTable(sqlparser::ast::CreateTable { query: Some(_), .. })
        )
}

/// Give the select items of `statements`, the statement `names` was made of,
/// those names.
pub(crate) fn name_parameter_items(
    statements: &mut [sqlparser::ast::Statement],
    names: &ParameterNames,
) -> elyra_core::Result<()> {
    use sqlparser::ast::{Expr, Ident, SelectItem, Value as SqlValue};
    let [stmt] = statements else { return Ok(()) };
    if !names_columns(stmt) {
        return Ok(());
    }
    let mut names = names.iter();
    let mut typed = Ok(());
    for_each_item(stmt, &mut |item| {
        let Some(Some(name)) = names.next() else {
            return;
        };
        if let SelectItem::UnnamedExpr(expr) = item {
            if name.ends_with(":= ?") && typed.is_ok() {
                typed = crate::uservar::check_parameter(expr);
            }
            let expr = std::mem::replace(expr, Expr::Value(SqlValue::Null));
            *item = SelectItem::ExprWithAlias {
                expr,
                alias: Ident::with_quote('`', name.clone()),
            };
        }
    });
    typed
}

/// Call `with` on each select item of each query of `stmt`, always in the
/// same order.
fn for_each_item(
    stmt: &mut sqlparser::ast::Statement,
    with: &mut dyn FnMut(&mut sqlparser::ast::SelectItem),
) {
    use sqlparser::ast::{Query, SelectItem, SetExpr, VisitMut, VisitorMut};
    struct Items<'a>(&'a mut dyn FnMut(&mut SelectItem));
    impl Items<'_> {
        fn body(&mut self, body: &mut SetExpr) {
            match body {
                SetExpr::Select(select) => {
                    for item in &mut select.projection {
                        (self.0)(item);
                    }
                }
                SetExpr::SetOperation { left, right, .. } => {
                    self.body(left);
                    self.body(right);
                }
                _ => {}
            }
        }
    }
    impl VisitorMut for Items<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, query: &mut Query) -> std::ops::ControlFlow<()> {
            self.body(&mut query.body);
            std::ops::ControlFlow::Continue(())
        }
    }
    let _ = stmt.visit(&mut Items(with));
}

/// What a prepared statement was last (re)prepared against.
struct PreparedUnder {
    /// `None` when the session's reads bypass the caches (a transaction that
    /// wrote schema): then every execution looks.
    tag: Option<PreparedTag>,
    /// `fullgroup::definitions_digest` of the statement, for one that can be
    /// refused (`fullgroup::check_prepared`). `None` for one that could not
    /// be as its relations were (no grouping, no view): when the tag moves it
    /// is checked again outright, for what reading its definitions would
    /// cost -- a table may have been replaced by a view that groups.
    digest: Option<u64>,
}

/// While the catalog's tag, the database and the session's temporary tables
/// are those of now, no definition a statement reads can have changed, nor
/// what its names stand for.
#[derive(PartialEq)]
struct PreparedTag {
    catalog: crate::catalog::CacheTag,
    database: String,
    temp_tables: u64,
}

impl PreparedTag {
    /// Taken before the definitions are read: a change committed while they
    /// are moves the tag on, and the next execution reads again.
    fn now(sess: &Session) -> Option<PreparedTag> {
        sess.schema_cache_ok().then(|| PreparedTag {
            catalog: crate::catalog::cache_tag(),
            database: sess.database(),
            temp_tables: sess.temp_tables_generation(),
        })
    }

    fn holds(&self, sess: &Session) -> bool {
        sess.schema_cache_ok()
            && self.catalog == crate::catalog::cache_tag()
            && self.temp_tables == sess.temp_tables_generation()
            && sess.database_is(&self.database)
    }
}

enum Command {
    Prepare { name: String, source: Source },
    Execute { name: String, using: Vec<String> },
    Deallocate { name: String },
}

enum Source {
    Text(String),
    Var(String),
}

/// Whether `head` (a statement's first characters, lowercased) is one of
/// these commands.
pub(crate) fn is_command(head: &str) -> bool {
    let word = |w: &str| {
        head.strip_prefix(w).is_some_and(|rest| {
            rest.is_empty()
                || !rest.as_bytes()[0].is_ascii_alphanumeric() && rest.as_bytes()[0] != b'_'
        })
    };
    word("prepare")
        || word("execute")
        || word("deallocate")
        || head.strip_prefix("drop").is_some_and(|rest| {
            rest.trim_start().starts_with("prepare") && word_after(rest.trim_start(), "prepare")
        })
}

fn word_after(s: &str, w: &str) -> bool {
    s.strip_prefix(w).is_some_and(|rest| {
        rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphanumeric() && rest.as_bytes()[0] != b'_'
    })
}

fn syntax(sql: &str) -> Error {
    Error::Parse(format!(
        "You have an error in your SQL syntax; check the manual for the right syntax near '{}'",
        sql.trim()
    ))
}

/// The command in `sql`, read with the SQL tokenizer so quotes, escapes and
/// comments are read as everywhere else.
fn parse(sql: &str) -> Result<Command> {
    // `\_` and `\%` keep their backslash inside the statement's text, as in
    // the text path (see `keep_like_escapes`).
    let escaped = crate::sqllex::keep_like_escapes(sql);
    let tokens = Tokenizer::new(&MySqlDialect {}, escaped.as_deref().unwrap_or(sql))
        .tokenize()
        .map_err(|e| Error::Parse(e.to_string()))?;
    let mut t: Vec<Token> = tokens
        .into_iter()
        .filter(|t| !matches!(t, Token::Whitespace(_)))
        .collect();
    while matches!(t.last(), Some(Token::SemiColon)) {
        t.pop();
    }
    let kw = |i: usize, k: &str| matches!(t.get(i), Some(Token::Word(w)) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(k));
    let name = |i: usize| match t.get(i) {
        Some(Token::Word(w)) if !w.value.starts_with('@') => Some(w.value.to_ascii_lowercase()),
        _ => None,
    };
    // `@name`: one word to the MySQL tokenizer, or `@` and a word.
    let var = |i: usize| -> Option<(String, usize)> {
        match (t.get(i), t.get(i + 1)) {
            (Some(Token::Word(w)), _)
                if w.value.len() > 1 && w.value.starts_with('@') && !w.value.starts_with("@@") =>
            {
                Some((w.value[1..].to_ascii_lowercase(), i + 1))
            }
            (Some(Token::AtSign), Some(Token::Word(w))) => {
                Some((w.value.to_ascii_lowercase(), i + 2))
            }
            _ => None,
        }
    };
    if kw(0, "prepare") {
        let (Some(name), true) = (name(1), kw(2, "from")) else {
            return Err(syntax(sql));
        };
        let source = match t.get(3) {
            Some(Token::SingleQuotedString(s) | Token::DoubleQuotedString(s)) if t.len() == 4 => {
                Source::Text(s.clone())
            }
            _ => match var(3) {
                Some((v, end)) if end == t.len() => Source::Var(v),
                _ => return Err(syntax(sql)),
            },
        };
        return Ok(Command::Prepare { name, source });
    }
    if kw(0, "execute") {
        let Some(name) = name(1) else {
            return Err(syntax(sql));
        };
        let mut using = Vec::new();
        if t.len() > 2 {
            if !kw(2, "using") {
                return Err(syntax(sql));
            }
            let mut i = 3;
            loop {
                let Some((v, end)) = var(i) else {
                    return Err(syntax(sql));
                };
                using.push(v);
                i = end;
                match t.get(i) {
                    None => break,
                    Some(Token::Comma) => i += 1,
                    Some(_) => return Err(syntax(sql)),
                }
            }
        }
        return Ok(Command::Execute { name, using });
    }
    if (kw(0, "deallocate") || kw(0, "drop")) && kw(1, "prepare") && t.len() == 3 {
        if let Some(name) = name(2) {
            return Ok(Command::Deallocate { name });
        }
    }
    Err(syntax(sql))
}

/// The words a statement can start with. PREPARE refuses any other at once,
/// as MySQL's parser does (`SELEC 1`); a statement starting with one of these
/// that is not a SELECT, INSERT, REPLACE, UPDATE or DELETE is read when it
/// runs.
const STATEMENT_STARTS: &[&str] = &[
    "select",
    "with",
    "insert",
    "replace",
    "update",
    "delete",
    "values",
    "table",
    "set",
    "show",
    "describe",
    "desc",
    "explain",
    "create",
    "drop",
    "alter",
    "rename",
    "truncate",
    "call",
    "do",
    "begin",
    "start",
    "commit",
    "rollback",
    "savepoint",
    "release",
    "lock",
    "unlock",
    "grant",
    "revoke",
    "flush",
    "analyze",
    "optimize",
    "check",
    "checksum",
    "repair",
    "use",
    "load",
    "backup",
    "refresh",
    "purge",
    "kill",
    "help",
    "xa",
    "install",
    "uninstall",
    "reset",
    "cache",
    "change",
    "handler",
];

/// A user variable's value as the text of a statement to prepare.
fn statement_text(value: Value) -> Result<String> {
    match value {
        Value::Null => Err(syntax("NULL")),
        Value::Text(s) => Ok(s),
        other => other.to_wire_string().ok_or_else(|| syntax("NULL")),
    }
}

/// `fullgroup::check_prepared`, of `stmt` with its names as an execution reads
/// them: `GROUP BY c` is the select item `c` where MySQL reads it so. The
/// warning 1052 of such a name is given here, not again when it runs.
async fn group_check(
    sess: &Session,
    stmt: &sqlparser::ast::Statement,
    enforce: bool,
) -> Result<bool> {
    let mut read = Box::new(stmt.clone());
    if crate::selectref_resolve(sess, &mut read).await.is_err() {
        // MySQL's errors for a name were `Engine::check_prepared`'s to give;
        // another is the execution's.
        return Ok(false);
    }
    Box::pin(crate::fullgroup::check_prepared(sess, &read, enforce)).await
}

/// `sql` as `execute_as` comes to parse it: its version comments code, `1--1`
/// a subtraction, a view's `DEFINER` clause taken out.
fn plain_text(sql: &str) -> Cow<'_, str> {
    let mut text = Cow::Borrowed(sql);
    if let Some(expanded) = sqllex::expand_version_comments(&text, sqllex::mysql_version_id()) {
        text = Cow::Owned(expanded);
    }
    if let Some(spaced) = sqllex::separate_double_minus(&text) {
        text = Cow::Owned(spaced);
    }
    if let Some((rewritten, _)) = crate::definer::strip(&text) {
        text = Cow::Owned(rewritten);
    }
    text
}

/// `error` when MySQL gives it at `PREPARE`, with MySQL's text.
fn prepare_error(error: Error) -> Option<Error> {
    if let Error::Catalog(elyra_core::CatalogError::Missing, text) = &error {
        return text.strip_prefix("no such table: ").map(|table| {
            Error::Raised(
                1146,
                format!(
                    "Table 'elyra.{}' doesn't exist",
                    crate::client_table_names(table)
                ),
            )
        });
    }
    matches!(
        error.mysql_code(),
        // Privileges, and views that lack them.
        1044 | 1045 | 1142 | 1143 | 1227 | 1356 | 1370 | 1449
        // Names: a database, a column (missing, ambiguous), tables, a function.
        | 1049 | 1051 | 1052 | 1054 | 1109 | 1305
        // A row's or a UNION's number of values, a function's arguments.
        | 1136 | 1222 | 1318 | 1582
        // The partitions it names.
        | 1735 | 1747
        // A view it cannot write through.
        | 1288 | 1348 | 1395 | 1471
    )
    .then_some(error)
}

impl Engine {
    /// Run a PREPARE, EXECUTE or DEALLOCATE PREPARE (see [`is_command`]).
    pub(crate) async fn run_sql_prepare(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Vec<QueryResult>> {
        match parse(sql)? {
            Command::Prepare { name, source } => {
                let text = match source {
                    Source::Text(text) => text,
                    Source::Var(var) => statement_text(sess.user_var(&var))?,
                };
                // As in MySQL, a statement of the same name goes first, even
                // when the new one then fails to prepare.
                sess.drop_sql_prepared(&name);
                let mut stmt = self.prepare_sql_text(text, sess)?;
                stmt.group_by = self
                    .prepare_group_check(
                        &params::number_placeholders(&stmt.sql),
                        stmt.plan.as_ref(),
                        privilege,
                        user,
                        sess,
                    )
                    .await?;
                sess.set_sql_prepared(name, std::sync::Arc::new(stmt));
                Ok(vec![QueryResult::Affected(0)])
            }
            Command::Execute { name, using } => {
                let stmt = sess
                    .sql_prepared(&name)
                    .ok_or(Error::UnknownStmtHandler(name, "EXECUTE"))?;
                if using.len() != stmt.params {
                    return Err(Error::WrongArguments("EXECUTE"));
                }
                // A `LIMIT ?` takes an integer: MySQL refuses a string, a
                // decimal or a float (1210) and a negative number (1690);
                // NULL is 0.
                for &at in &stmt.limits {
                    match sess.user_var(&using[at]) {
                        Value::Int(n) if n < 0 => {
                            return Err(Error::ValueOutOfRange(
                                "unsigned integer value is out of range in 'EXECUTE'".into(),
                            ))
                        }
                        Value::Int(_) | Value::UInt(_) | Value::Null => {}
                        _ => return Err(Error::WrongArguments("EXECUTE")),
                    }
                }
                // A `CALL` takes the variables themselves, as MySQL binds
                // them: an OUT or INOUT parameter is written back to its
                // variable. Their values used to be pasted in, so OUT was
                // lost (and is now 1414, a value where a variable belongs).
                if crate::is_call_text(&stmt.sql) {
                    let variables: Vec<String> = using
                        .iter()
                        .map(|v| {
                            let plain = v
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$');
                            if plain {
                                format!("@{v}")
                            } else {
                                format!("@`{}`", v.replace('`', "``"))
                            }
                        })
                        .collect();
                    let bound = params::bind(&stmt.sql, &variables).map_err(Error::Query)?;
                    return Box::pin(self.execute_as(&bound, privilege, user, sess)).await;
                }
                let literals: Vec<String> = using
                    .iter()
                    .enumerate()
                    .map(|(at, v)| match sess.user_var(v) {
                        // NULL in a `LIMIT` is 0.
                        Value::Null if stmt.limits.contains(&at) => "0".to_string(),
                        value => crate::exec::value_sql_literal(&value),
                    })
                    .collect();
                let _checked = match &stmt.group_by {
                    Some(group_by) => {
                        self.prepared_group_check(group_by, privilege, user, sess)
                            .await?
                    }
                    None => None,
                };
                if let Some(plan) = &stmt.plan {
                    if let Some(res) = self
                        .execute_plan(plan, &literals, privilege, user, sess)
                        .await
                    {
                        return res;
                    }
                }
                let bound = params::bind_values(&stmt.sql, &literals).map_err(Error::Query)?;
                Box::pin(self.execute_as(&bound, privilege, user, sess)).await
            }
            Command::Deallocate { name } => {
                if sess.drop_sql_prepared(&name) {
                    Ok(vec![QueryResult::Affected(0)])
                } else {
                    Err(Error::UnknownStmtHandler(name, "DEALLOCATE PREPARE"))
                }
            }
        }
    }

    /// The `ONLY_FULL_GROUP_BY` check of a statement being prepared, as
    /// MySQL makes it then (see [`PreparedGroupBy`]): 1055, 1140 or 3065 now,
    /// under the session's sql_mode. `numbered_sql` is its text with its
    /// markers numbered, `plan` what [`Engine::prepare_plan`] made of it.
    ///
    /// `None` leaves the check to each execution, under the sql_mode of then:
    /// a statement this does not read (a `CALL`, whose routine's statements
    /// are checked when they run, as in MySQL), or one the account may not
    /// read -- its privilege error comes first, at `EXECUTE`, and the 1055
    /// would name columns it may not see.
    pub async fn prepare_group_check(
        &self,
        numbered_sql: &str,
        plan: Option<&PreparedPlan>,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Option<PreparedGroupBy>> {
        use sqlparser::ast::Statement;
        // Of a CALL, whether the account may make it: 1370, now.
        if crate::is_call_text(numbered_sql) {
            let called = Box::pin(self.called_procedure(numbered_sql, user, sess)).await;
            return match called {
                Err(error) if error.mysql_code() == 1370 => Err(error),
                _ => Ok(None),
            };
        }
        let mut into = false;
        let mut order_by = Vec::new();
        let mut extras = crate::stmtform::Extras::default();
        let mut stmt = match plan {
            Some(plan) => match plan.frontend.statements.as_slice() {
                [stmt] => {
                    extras.clone_from(&plan.frontend.extras);
                    if let Some(modifiers) = &plan.frontend.update_modifiers {
                        order_by.clone_from(&modifiers.order_by);
                    }
                    stmt.clone()
                }
                _ => return Ok(None),
            },
            None => {
                let text = plain_text(numbered_sql);
                let text = match crate::split_select_into(&text) {
                    Some(Ok((query, _))) => {
                        into = true;
                        Cow::Owned(query)
                    }
                    _ => text,
                };
                if crate::guard_sql_complexity(&text).is_err() {
                    return Ok(None);
                }
                match self.parse_frontend(&text, sess) {
                    Ok(mut frontend) if frontend.statements.len() == 1 => {
                        if let Some(modifiers) = frontend.update_modifiers {
                            order_by = modifiers.order_by;
                        }
                        extras = frontend.extras;
                        frontend.statements.remove(0)
                    }
                    // What `stmtform` refuses, whatever the values.
                    Err(error @ Error::Raised(1136 | 1221 | 1234 | 3942 | 3943, _)) => {
                        return Err(error)
                    }
                    // A row compared with one of another width (1241) is
                    // refused when it is prepared too, whatever its values.
                    Err(error @ Error::OperandColumns(_)) => return Err(error),
                    _ => return Ok(None),
                }
            }
        };
        // MySQL reads no table when it prepares any other: it takes `DROP
        // TABLE` of a table that is not there, or not the account's.
        if !matches!(
            stmt,
            Statement::Query(_)
                | Statement::Insert(_)
                | Statement::Update { .. }
                | Statement::Delete(_)
                | Statement::CreateTable(_)
                | Statement::CreateView {
                    materialized: false,
                    ..
                }
                | Statement::Explain { .. }
        ) {
            return Ok(None);
        }
        // The columns its parameters name: one a derived table gives is read
        // outside it.
        let names = parameter_names(&mut stmt);
        if let Some(names) = &names {
            let _ = name_parameter_items(std::slice::from_mut(&mut stmt), names);
        }
        let readable = Box::pin(self.check_prepared(
            &stmt,
            &extras,
            &order_by,
            plan.and_then(|plan| plan.columns_checked.as_deref()),
            privilege,
            user,
            sess,
        ))
        .await?;
        if !readable || into {
            return Ok(None);
        }
        let checked = matches!(
            stmt,
            Statement::Query(_)
                | Statement::Insert(_)
                | Statement::Update { .. }
                | Statement::Delete(_)
        ) || matches!(
            &stmt,
            Statement::CreateTable(sqlparser::ast::CreateTable { query: Some(_), .. })
        );
        if !checked {
            return Ok(None);
        }
        // As the statement reaches the check when it runs.
        crate::nestjoin::flatten(&mut stmt);
        // An `INSERT` of another number of values than columns, too. (An
        // account that may not write the table, whose columns it would count,
        // is not `readable` above.)
        if let Statement::Insert(insert) = &stmt {
            Box::pin(crate::exec::check_insert_columns(sess, insert)).await?;
        }
        let tag = PreparedTag::now(sess);
        let refusable = group_check(sess, &stmt, sess.only_full_group_by()).await?;
        let digest = if refusable {
            Some(crate::fullgroup::definitions_digest(sess, &stmt).await)
        } else {
            None
        };
        Ok(Some(PreparedGroupBy {
            stmt: Box::new(stmt),
            under: std::sync::Mutex::new(PreparedUnder { tag, digest }),
            names,
        }))
    }

    /// What MySQL's prepare refuses of `stmt`, a statement being prepared:
    /// 1142 for a table the account may not use, 1146 for one that does not
    /// exist, 1054 for a column no table has, 1305 for a function, and so on
    /// -- the errors its execution would give, given now. They came at the
    /// first `EXECUTE`, so a client that prepares to see whether its statement
    /// is right was told that it was.
    ///
    /// Only an error MySQL gives here too is one; anything else (a form this
    /// does not read, a storage error) is left to the execution. Returns
    /// whether the account may run it: `false` when its refusal is the
    /// execution's to give. Privileges come first, as in MySQL: an error about
    /// a column would tell the account of a table it may not read.
    ///
    /// `columns` is the plan's record of its column check, which the first
    /// execution then does not repeat.
    #[allow(clippy::too_many_arguments)]
    async fn check_prepared(
        &self,
        stmt: &sqlparser::ast::Statement,
        extras: &crate::stmtform::Extras,
        order_by: &[sqlparser::ast::OrderByExpr],
        columns: Option<&crate::ColumnsChecked>,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<bool> {
        let checked = async {
            let privilege = self.login_privilege(privilege, user, sess).await?;
            self.resolve_current_role(user, sess).await?;
            let mut stmt = Box::new(stmt.clone());
            let literals = crate::rewrite_session_functions(
                &mut stmt,
                sess,
                &sess.database(),
                crate::predicate::wall_micros(),
            );
            if literals {
                Box::pin(crate::hexlit::resolve(sess, &mut stmt)).await?;
            }
            let resolved = crate::selectref_resolve(sess, &mut stmt).await;
            if let Err(error) = self.check_privileges(&stmt, privilege, user, sess).await {
                return match prepare_error(error) {
                    Some(error) => Err(error),
                    None => Ok(false),
                };
            }
            if let Err(error) = resolved {
                return prepare_error(error).map_or(Ok(true), Err);
            }
            let mut modifiers = Some(crate::UpdateModifiers {
                base_sql: String::new(),
                order_by: order_by.to_vec(),
                limit: None,
            });
            let through = Box::pin(self.write_through_view(
                &mut stmt,
                &mut modifiers,
                None,
                privilege,
                user,
                sess,
            ))
            .await;
            let order_by = modifiers.map(|m| m.order_by).unwrap_or_default();
            match (through, &*stmt) {
                (Err(error), _) => return prepare_error(error).map_or(Ok(true), Err),
                (Ok(Some(_)), sqlparser::ast::Statement::Insert(insert)) => {
                    Box::pin(crate::exec::check_insert_columns(sess, insert)).await?;
                }
                _ => {}
            }
            crate::exec::check_index_hints(sess, &extras.hints).await?;
            if extras.partitions {
                if let Err(error) = crate::partsel::apply(sess, &mut stmt).await {
                    return prepare_error(error).map_or(Ok(true), Err);
                }
            }
            let tag = crate::catalog::cache_tag();
            match crate::exec::check_statement_names(sess, &stmt, &order_by).await {
                Ok(()) => {
                    if let (Some(columns), sqlparser::ast::Statement::Query(_)) = (columns, &*stmt)
                    {
                        columns.record(tag, sess);
                    }
                    Ok(true)
                }
                Err(error) => {
                    let error = self.hide_function(error, user, sess).await;
                    // Read as the execution reads it, which is refused by the
                    // groups first (see `run_statements`).
                    if error.mysql_code() == 1052 && sess.only_full_group_by() {
                        crate::nestjoin::flatten(&mut stmt);
                        Box::pin(crate::fullgroup::check(sess, &stmt)).await?;
                    }
                    prepare_error(error).map_or(Ok(true), Err)
                }
            }
        };
        // Its warnings are the execution's to raise.
        let diagnostics = crate::diag::Diagnostics::default();
        diagnostics.set_modes(sess.diagnostics().modes());
        crate::storedfn::refresh(self, sess, &diagnostics).await;
        crate::diag::scope(std::sync::Arc::new(diagnostics), checked).await
    }

    /// Whether the account may run `stmt` and read what it reads: what the
    /// statement's privilege checks would let through.
    async fn may_read(
        &self,
        stmt: &sqlparser::ast::Statement,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> bool {
        if self.resolve_current_role(user, sess).await.is_err() {
            return false;
        }
        let need = crate::required_privilege(stmt);
        match self.effective_privilege(privilege, user, stmt, sess).await {
            Ok(effective) => {
                crate::require_privilege(effective, crate::PrivilegedAction::Statement(need))
                    .is_ok()
                    && (user.is_empty() || self.authorize_reads(user, stmt, sess).await.is_ok())
            }
            Err(_) => false,
        }
    }

    /// Before an execution of a statement [`Engine::prepare_group_check`]
    /// took: when a table or view it reads was changed since it was last
    /// prepared, it is prepared again, as MySQL does, and checked under the
    /// sql_mode of now. The guard runs the execution without the check (it
    /// was made); hold it until the execution ends. `None`: the execution
    /// checks, after its privilege checks (the account lost a privilege it
    /// needs since the statement was prepared).
    pub async fn prepared_group_check<'s>(
        &self,
        prepared: &PreparedGroupBy,
        privilege: Privilege,
        user: &str,
        sess: &'s Session,
    ) -> Result<Option<crate::PreparedGroupCheck<'s>>> {
        let under = &prepared.under;
        let holds = under
            .lock()
            .unwrap()
            .tag
            .as_ref()
            .is_some_and(|tag| tag.holds(sess));
        if !holds {
            let tag = PreparedTag::now(sess);
            let digest = under.lock().unwrap().digest;
            let stmt = &prepared.stmt;
            let digest = match digest {
                Some(digest) => {
                    let now = crate::fullgroup::definitions_digest(sess, stmt).await;
                    // Unchanged: another table changed, and the statement
                    // stays as prepared. Changed: prepared again, under the
                    // sql_mode of now.
                    if now != digest {
                        if !self.may_read(stmt, privilege, user, sess).await {
                            return Ok(None);
                        }
                        if sess.only_full_group_by() {
                            group_check(sess, stmt, true).await?;
                        }
                    }
                    Some(now)
                }
                None => {
                    // Nothing it read could be refused; what it reads now
                    // may be (a view that groups, where its table was).
                    let refusable =
                        Box::pin(crate::fullgroup::check_prepared(sess, stmt, false)).await?;
                    if refusable {
                        if !self.may_read(stmt, privilege, user, sess).await {
                            return Ok(None);
                        }
                        if sess.only_full_group_by() {
                            group_check(sess, stmt, true).await?;
                        }
                        Some(crate::fullgroup::definitions_digest(sess, stmt).await)
                    } else {
                        None
                    }
                }
            };
            *under.lock().unwrap() = PreparedUnder { tag, digest };
        }
        Ok(Some(sess.prepared_group_check(prepared.names.clone())))
    }

    /// Prepare `text` as `COM_STMT_PREPARE` does, for `PREPARE`.
    fn prepare_sql_text(&self, text: String, sess: &Session) -> Result<SqlPrepared> {
        let body = text.trim().trim_end_matches(';').trim();
        if body.is_empty() {
            return Err(Error::EmptyQuery);
        }
        // One statement is prepared at a time: MySQL refuses a text of
        // several with a syntax error at the second, whatever it starts with.
        if sqllex::split_statements(&text).is_some() {
            return Err(Error::Parse(sqllex::second_statement_error(&text)));
        }
        let head: String = body
            .chars()
            .take(24)
            .collect::<String>()
            .to_ascii_lowercase();
        if is_command(&head) || crate::signal::is_statement(body) {
            return Err(Error::UnsupportedPs);
        }
        // MySQL's grammar reads a `LIMIT` operand at PREPARE: `LIMIT ?` is
        // one, `LIMIT ?+1` and `LIMIT @v` are not.
        sqllex::check_limit_operands(&text, true).map_err(crate::limit_operand_error)?;
        // A routine from before the types were checked goes on.
        if !sess.in_routine() {
            crate::casttype::check(&text).map_err(Error::Parse)?;
        }
        let count = params::count_placeholders(&text);
        // MySQL parses at PREPARE; so does this for the statements the parser
        // reads, with the markers as values (a number, else a string, for the
        // places that take only one). Anything else is read when it runs.
        let first = if head.starts_with('(') {
            "select"
        } else {
            head.split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("")
        };
        if !STATEMENT_STARTS.contains(&first) {
            return Err(syntax(body));
        }
        // `SELECT ... INTO @v` is read without its `INTO`, which the parser
        // does not take.
        let query = match crate::split_select_into(&text) {
            Some(Ok((query, targets)))
                if targets
                    .iter()
                    .all(|target| matches!(target, crate::IntoTarget::User(_))) =>
            {
                Cow::Owned(query)
            }
            _ => Cow::Borrowed(text.as_str()),
        };
        if matches!(
            first,
            "select" | "with" | "insert" | "replace" | "update" | "delete"
        ) {
            let check = |value: &str| {
                let sql =
                    params::bind(&query, &vec![value.to_string(); count]).map_err(Error::Query)?;
                self.parse_frontend(&sql, sess).map(|f| f.statements.len())
            };
            match check("0") {
                Ok(1) => {}
                Ok(_) => return Err(syntax(body)),
                Err(Error::Parse(error)) => match check("'0'") {
                    Ok(1) => {}
                    Ok(_) => return Err(syntax(body)),
                    Err(Error::Parse(_)) => return Err(Error::Parse(error)),
                    Err(_) => {}
                },
                Err(_) => {}
            }
        }
        let permit =
            StmtPermit::acquire().ok_or_else(|| Error::MaxPreparedStmts(max_prepared_stmts()))?;
        let plan = self.prepare_plan(&params::number_placeholders(&text), count, sess);
        Ok(SqlPrepared {
            limits: sqllex::limit_placeholders(&text),
            sql: text,
            params: count,
            plan,
            group_by: None,
            _permit: permit,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::StmtPermit;
    use crate::{Engine, Privilege, QueryResult, Session};
    use elyra_core::Value;

    /// The budget is the process's: these tests take turns, so that one can
    /// count the slots the others hold.
    pub(crate) static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn engine() -> (Engine, Session) {
        let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
        let s = e.session();
        for sql in [
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(32))",
            "INSERT INTO t (name) VALUES ('one'), ('two'), ('three')",
        ] {
            e.execute(sql, Privilege::Admin, &s).await.unwrap();
        }
        (e, s)
    }

    /// The rows of the first result set (a CALL's comes before its OK), or
    /// the error's MySQL code.
    async fn run(e: &Engine, s: &Session, sql: &str) -> Result<Vec<Vec<Value>>, u16> {
        let results = e
            .execute(sql, Privilege::Admin, s)
            .await
            .map_err(|e| e.mysql_code())?;
        match results
            .into_iter()
            .find(|r| matches!(r, QueryResult::Rows(_)))
        {
            Some(QueryResult::Rows(mut rows)) => {
                let mut all = Vec::new();
                loop {
                    let batch = rows.next_batch(64).await.unwrap();
                    if batch.is_empty() {
                        break;
                    }
                    all.extend(batch);
                }
                Ok(all)
            }
            _ => Ok(Vec::new()),
        }
    }

    async fn one(e: &Engine, s: &Session, sql: &str) -> Value {
        run(e, s, sql)
            .await
            .unwrap_or_else(|c| panic!("{sql}: {c}"))[0][0]
            .clone()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_execute_and_deallocate() {
        let _turn = TURN.lock().await;
        let (e, s) = engine().await;
        run(&e, &s, "PREPARE s FROM 'SELECT ?-?'").await.unwrap();
        run(&e, &s, "SET @a = 3, @b = -2").await.unwrap();
        assert_eq!(one(&e, &s, "EXECUTE s USING @a, @b").await, Value::Int(5));
        assert_eq!(one(&e, &s, "EXECUTE S USING @b, @a").await, Value::Int(-5));

        // From a variable; executed again with a new value.
        run(
            &e,
            &s,
            "SET @sql = 'SELECT name FROM t WHERE id = ?', @id = 2",
        )
        .await
        .unwrap();
        run(&e, &s, "PREPARE q FROM @sql").await.unwrap();
        assert_eq!(
            one(&e, &s, "EXECUTE q USING @id").await,
            Value::Text("two".into())
        );
        run(&e, &s, "SET @id = '3'").await.unwrap();
        assert_eq!(
            one(&e, &s, "EXECUTE q USING @id").await,
            Value::Text("three".into())
        );
        // An unset variable is NULL.
        assert!(run(&e, &s, "EXECUTE q USING @never_set")
            .await
            .unwrap()
            .is_empty());

        // Writes, with a string that needs quoting.
        run(&e, &s, "PREPARE ins FROM 'INSERT INTO t (name) VALUES (?)'")
            .await
            .unwrap();
        run(&e, &s, "SET @n = 'O''Br\\\\ien'").await.unwrap();
        run(&e, &s, "EXECUTE ins USING @n").await.unwrap();
        assert_eq!(one(&e, &s, "SELECT LAST_INSERT_ID()").await, Value::Int(4));
        assert_eq!(
            one(&e, &s, "SELECT name FROM t WHERE id = 4").await,
            Value::Text("O'Br\\ien".into())
        );

        run(&e, &s, "DEALLOCATE PREPARE s").await.unwrap();
        assert_eq!(run(&e, &s, "EXECUTE s USING @a, @b").await, Err(1243));
        run(&e, &s, "DROP PREPARE q;").await.unwrap();
        assert_eq!(run(&e, &s, "DEALLOCATE PREPARE q").await, Err(1243));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn errors_are_mysqls() {
        let _turn = TURN.lock().await;
        let (e, s) = engine().await;
        assert_eq!(run(&e, &s, "EXECUTE nothing").await, Err(1243));
        assert_eq!(run(&e, &s, "DEALLOCATE PREPARE nothing").await, Err(1243));
        run(&e, &s, "PREPARE s FROM 'SELECT ?'").await.unwrap();
        assert_eq!(run(&e, &s, "EXECUTE s").await, Err(1210));
        run(&e, &s, "SET @a = 1").await.unwrap();
        assert_eq!(run(&e, &s, "EXECUTE s USING @a, @a").await, Err(1210));
        assert_eq!(
            run(&e, &s, "PREPARE p FROM 'PREPARE x FROM ''SELECT 1'''").await,
            Err(1295)
        );
        assert_eq!(run(&e, &s, "PREPARE p FROM 'EXECUTE s'").await, Err(1295));
        assert_eq!(run(&e, &s, "PREPARE p FROM ''").await, Err(1065));
        assert_eq!(
            run(&e, &s, "PREPARE p FROM 'SELECT 1; SELECT 2'").await,
            Err(1064)
        );
        assert_eq!(run(&e, &s, "PREPARE p FROM @not_set").await, Err(1064));
        assert_eq!(run(&e, &s, "PREPARE p 'SELECT 1'").await, Err(1064));
        assert_eq!(run(&e, &s, "EXECUTE s USING 1").await, Err(1064));
        // A statement that fails to prepare takes the old one of its name with it.
        run(&e, &s, "PREPARE s FROM 'SELECT 1'").await.unwrap();
        assert_eq!(run(&e, &s, "PREPARE s FROM 'SELEC 1'").await, Err(1064));
        assert_eq!(
            run(&e, &s, "PREPARE s FROM 'SELECT * FROM'").await,
            Err(1064)
        );
        assert_eq!(run(&e, &s, "EXECUTE s").await, Err(1243));
        run(&e, &s, "PREPARE u FROM '(SELECT ?) UNION (SELECT 2)'")
            .await
            .unwrap();
        assert_eq!(run(&e, &s, "EXECUTE u USING @a").await.unwrap().len(), 2);
        // Markers where only a number or only a string goes still prepare.
        run(
            &e,
            &s,
            "PREPARE l FROM 'SELECT id FROM t ORDER BY id LIMIT ?'",
        )
        .await
        .unwrap();
        run(&e, &s, "PREPARE x FROM 'SELECT ''a_b'' LIKE ? ESCAPE ?'")
            .await
            .unwrap();
        run(&e, &s, "SET @two = 2, @p = 'a|_b', @esc = '|'")
            .await
            .unwrap();
        assert_eq!(run(&e, &s, "EXECUTE l USING @two").await.unwrap().len(), 2);
        assert_eq!(
            one(&e, &s, "EXECUTE x USING @p, @esc").await,
            Value::Bool(true)
        );
    }

    /// Statements the plan does not take run through the text path.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn any_statement_prepares() {
        let _turn = TURN.lock().await;
        let (e, s) = engine().await;
        run(&e, &s, "PREPARE st FROM 'SHOW TABLES'").await.unwrap();
        assert_eq!(run(&e, &s, "EXECUTE st").await.unwrap().len(), 1);
        run(&e, &s, "PREPARE sv FROM 'SET @x = ? * 2'")
            .await
            .unwrap();
        run(&e, &s, "SET @a = 21").await.unwrap();
        run(&e, &s, "EXECUTE sv USING @a").await.unwrap();
        assert_eq!(one(&e, &s, "SELECT @x").await, Value::Int(42));
        run(&e, &s, "PREPARE ddl FROM 'CREATE TABLE u (a INT)'")
            .await
            .unwrap();
        run(&e, &s, "EXECUTE ddl").await.unwrap();
        assert_eq!(one(&e, &s, "SELECT COUNT(*) FROM u").await, Value::Int(0));
        // `\_` in the statement's text keeps its backslash, as in a query.
        run(&e, &s, "PREPARE lk FROM 'SELECT ? LIKE ''a\\_b'''")
            .await
            .unwrap();
        run(&e, &s, "SET @u = 'a_b', @x = 'axb'").await.unwrap();
        assert_eq!(one(&e, &s, "EXECUTE lk USING @u").await, Value::Bool(true));
        assert_eq!(one(&e, &s, "EXECUTE lk USING @x").await, Value::Bool(false));
    }

    /// PREPARE and DEALLOCATE PREPARE do not commit, as in MySQL, and DROP
    /// PREPARE is no write in a read-only transaction.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepare_does_not_commit() {
        let _turn = TURN.lock().await;
        let (e, s) = engine().await;
        run(&e, &s, "START TRANSACTION").await.unwrap();
        run(&e, &s, "INSERT INTO t (name) VALUES ('four')")
            .await
            .unwrap();
        run(&e, &s, "PREPARE c FROM 'SELECT COUNT(*) FROM t'")
            .await
            .unwrap();
        assert_eq!(one(&e, &s, "EXECUTE c").await, Value::Int(4));
        run(&e, &s, "DROP PREPARE c").await.unwrap();
        run(&e, &s, "ROLLBACK").await.unwrap();
        assert_eq!(one(&e, &s, "SELECT COUNT(*) FROM t").await, Value::Int(3));
        run(&e, &s, "START TRANSACTION READ ONLY").await.unwrap();
        run(&e, &s, "PREPARE c FROM 'SELECT 1'").await.unwrap();
        run(&e, &s, "DROP PREPARE c").await.unwrap();
        run(&e, &s, "PREPARE w FROM 'INSERT INTO t (name) VALUES (?)'")
            .await
            .unwrap();
        run(&e, &s, "SET @n = 'no'").await.unwrap();
        assert_eq!(run(&e, &s, "EXECUTE w USING @n").await, Err(1792));
        run(&e, &s, "COMMIT").await.unwrap();
    }

    /// Each statement holds a slot in the budget the binary protocol's share,
    /// released when it is deallocated, replaced or its session ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn statements_hold_a_slot_in_the_budget() {
        let _turn = TURN.lock().await;
        // Tests in other files prepare statements too, without a turn: one
        // undisturbed run is asked for.
        let mut seen = Vec::new();
        for _ in 0..50 {
            let before = StmtPermit::live() as i64;
            let held = || StmtPermit::live() as i64 - before;
            let mut counts = Vec::new();
            {
                let (e, s) = engine().await;
                run(&e, &s, "PREPARE a FROM 'SELECT 1'").await.unwrap();
                run(&e, &s, "PREPARE b FROM 'SELECT 2'").await.unwrap();
                run(&e, &s, "PREPARE b FROM 'SELECT 3'").await.unwrap();
                counts.push(held());
                run(&e, &s, "DEALLOCATE PREPARE a").await.unwrap();
                counts.push(held());
            }
            counts.push(held());
            if counts == [2, 1, 0] {
                return;
            }
            seen.push(counts);
        }
        panic!("{seen:?}");
    }

    /// A negative user variable after a minus: `3-@b` was `3--2`, a comment.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_negative_variable_after_a_minus() {
        let _turn = TURN.lock().await;
        let (e, s) = engine().await;
        run(&e, &s, "SET @b = -2, @f = -0.5").await.unwrap();
        assert_eq!(one(&e, &s, "SELECT 3-@b").await, Value::Int(5));
        assert_eq!(one(&e, &s, "SELECT -@b").await, Value::Int(2));
        assert_eq!(
            one(&e, &s, "SELECT 1-@f").await.to_wire_string().as_deref(),
            Some("1.5")
        );
        // A procedure's local variable and a trigger's NEW value, substituted
        // the same way.
        run(
            &e,
            &s,
            "CREATE PROCEDURE p() BEGIN DECLARE b INT DEFAULT -2; SELECT 3-b; END",
        )
        .await
        .unwrap();
        assert_eq!(one(&e, &s, "CALL p()").await, Value::Int(5));
        run(&e, &s, "CREATE TABLE w (a INT, b INT)").await.unwrap();
        run(
            &e,
            &s,
            "CREATE TRIGGER wb BEFORE INSERT ON w FOR EACH ROW SET NEW.b = 3-NEW.a",
        )
        .await
        .unwrap();
        run(&e, &s, "INSERT INTO w (a) VALUES (-2)").await.unwrap();
        assert_eq!(one(&e, &s, "SELECT b FROM w").await, Value::Int(5));
    }
}

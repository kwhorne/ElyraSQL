//! Statement pre-pass that resolves the session-state niladic functions
//! `LAST_INSERT_ID()`, `ROW_COUNT()`, `FOUND_ROWS()` and `DATABASE()` to literals.
//!
//! These depend on per-connection state (the last auto-generated id and the
//! rows changed by the previous statement), which the stateless row evaluator
//! cannot see. Substituting them for literals *before* execution -- like the
//! `ai_embed` pre-pass -- keeps evaluation stateless and works wherever the
//! function appears (projection, `WHERE`, `VALUES`, `SET`, `ORDER BY`).

use sqlparser::ast::{Expr, Query, SetExpr, Statement, Value as SqlValue, VisitMut};

/// Who a connection is: what `USER()`, `CURRENT_USER()` and `CONNECTION_ID()`
/// answer. Set by the server once the client has authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The account the client logged in as: its id
    /// (`elyra_core::users::account_id`), which is its name for an account
    /// at `%`.
    pub user: String,
    /// The client's host, as MySQL reports it in `USER()`: `localhost` for
    /// a loopback client, else its address.
    pub host: String,
    /// The connection's id, as `SHOW PROCESSLIST` lists it.
    pub connection_id: u64,
    /// Whether the account is stored nowhere: one configured at startup, or
    /// any name logged in while the server had no accounts (it stays the
    /// administrator after the first is created). Its tier is the one the
    /// server gave it, and no stored record is looked for. A stored account
    /// is not: once it is dropped, the session holds nothing.
    pub configured: bool,
    /// The instance of the stored account the client logged in as
    /// (`elyra_core::users::account_instance_key`), or `None` for one that is
    /// not bound to an instance (configured, or embedded). Once the stored
    /// account is another instance -- dropped and created again -- the
    /// session holds nothing of it.
    pub instance: Option<u64>,
}

impl Identity {
    /// `CURRENT_USER()`: the account, `name@host`.
    pub fn account(&self) -> String {
        format!(
            "{}@{}",
            elyra_core::users::id_name(&self.user),
            elyra_core::users::id_host(&self.user)
        )
    }

    /// `USER()`: the name the client logged in with, and its host.
    pub fn client(&self) -> String {
        format!("{}@{}", elyra_core::users::id_name(&self.user), self.host)
    }
}

impl Default for Identity {
    /// An embedded session, with no client and no login.
    fn default() -> Self {
        Identity {
            user: "root".into(),
            host: "localhost".into(),
            connection_id: 1,
            configured: true,
            instance: None,
        }
    }
}

/// The account a view, procedure or trigger runs as. Only an administrator can
/// create one, and the definer is not recorded, so this is the account
/// `information_schema` has always reported for them.
pub const DEFINER: &str = "root@%";

/// Resolve the identity functions everywhere in `node` -- every expression, in
/// any clause, subquery, CTE or derived table -- to literals:
///
/// - `USER()`, `SESSION_USER()`, `SYSTEM_USER()`: `user@client-host`, the
///   connection's own, also inside a view or routine;
/// - `CURRENT_USER()` / `CURRENT_USER`: the account, `user@host`; but inside a
///   view, procedure or trigger the definer's (`definer`), as in MySQL;
/// - `CONNECTION_ID()`.
///
/// These used to answer `root@%` and `1` whoever was connected, so a view that
/// filtered rows on `USER()` matched nothing, and an audit column recorded root
/// for every change.
pub fn rewrite_identity<V: sqlparser::ast::VisitMut>(
    node: &mut V,
    id: &Identity,
    definer: Option<&str>,
    current_role: &str,
) {
    let user = id.client();
    let account = id.account();
    let current = definer.unwrap_or(&account);
    let replace = |e: &mut Expr| {
        // `CURRENT_USER` without parentheses is the same function in MySQL
        // (a reserved word, never a column); the parser reads it as a name.
        if let Expr::Identifier(ident) = e {
            if ident.quote_style.is_none() && ident.value.eq_ignore_ascii_case("current_user") {
                *e = str_lit(current);
            }
            return;
        }
        if let Some(name) = niladic_name(e) {
            let lit = match name.as_str() {
                "user" | "session_user" | "system_user" => Some(str_lit(&user)),
                "current_user" => Some(str_lit(current)),
                // `Session::current_role`: the active roles, resolved before
                // the statement, as `` `r1`@`%`,`r2`@`%` `` or `NONE`.
                "current_role" => Some(str_lit(current_role)),
                "connection_id" => Some(Expr::Value(SqlValue::Number(
                    id.connection_id.to_string(),
                    false,
                ))),
                _ => None,
            };
            if let Some(lit) = lit {
                *e = lit;
            }
        }
    };
    let _ = node.visit(&mut Rewrite(replace));
}

/// Write `CURRENT_USER` without parentheses in a view's query as the call it
/// is, for the view to resolve when it is read: left as the parser reads it,
/// a name, `CREATE VIEW v AS SELECT CURRENT_USER` was 1054.
pub fn call_current_user<V: sqlparser::ast::VisitMut>(node: &mut V) {
    use sqlparser::ast::{Function, FunctionArgumentList, FunctionArguments, ObjectName};
    let _ = sqlparser::ast::visit_expressions_mut(node, |e| {
        if let Expr::Identifier(ident) = e {
            if ident.quote_style.is_none() && ident.value.eq_ignore_ascii_case("current_user") {
                *e = Expr::Function(Function {
                    name: ObjectName(vec![ident.clone()]),
                    uses_odbc_syntax: false,
                    parameters: FunctionArguments::None,
                    args: FunctionArguments::List(FunctionArgumentList {
                        duplicate_treatment: None,
                        args: Vec::new(),
                        clauses: Vec::new(),
                    }),
                    filter: None,
                    null_treatment: None,
                    over: None,
                    within_group: Vec::new(),
                });
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

/// Statements whose expressions run now, so identity functions in them are
/// resolved. DDL is left alone: a view, routine, trigger or column default
/// stores its expressions and evaluates them later, as whoever runs them then.
pub fn resolves_identity(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::Query(_)
            | Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete(_)
            | Statement::SetVariable { .. }
            | Statement::Call(_)
    )
}

/// The lowercased name of a call with no arguments (`f()`, or a bare keyword
/// such as `CURRENT_USER`), or `None` for anything else.
fn niladic_name(e: &Expr) -> Option<String> {
    let Expr::Function(f) = e else { return None };
    let empty = matches!(&f.args, sqlparser::ast::FunctionArguments::None)
        || matches!(
            &f.args,
            sqlparser::ast::FunctionArguments::List(l) if l.args.is_empty()
        );
    if !empty {
        return None;
    }
    Some(f.name.0.last()?.value.to_ascii_lowercase())
}

/// `(SELECT RAND())` as `RAND()`: MySQL reads a subquery without a table as
/// what it selects, computed for each row.
pub(crate) fn unwrap_random(node: &mut impl sqlparser::ast::VisitMut) {
    let _ = sqlparser::ast::visit_expressions_mut(node, |e| {
        let selected = match e {
            Expr::Subquery(query) => only_item(query),
            _ => None,
        };
        if let Some(item) = selected.filter(crate::predicate::is_random) {
            *e = Expr::Nested(Box::new(item));
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

/// What `query` selects when that is all it does.
fn only_item(query: &Query) -> Option<Expr> {
    use sqlparser::ast::{GroupByExpr, SelectItem};
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    let plain = query.with.is_none()
        && query.limit.is_none()
        && query.offset.is_none()
        && select.from.is_empty()
        && select.selection.is_none()
        && select.having.is_none()
        && matches!(&select.group_by, GroupByExpr::Expressions(by, _) if by.is_empty());
    match select.projection.as_slice() {
        [SelectItem::UnnamedExpr(item) | SelectItem::ExprWithAlias { expr: item, .. }]
            if plain && !crate::aggregate::contains_aggregate(item) =>
        {
            Some(item.clone())
        }
        _ => None,
    }
}

/// Run `rewrite` over `stmt`, keeping the column names its select lists wrote.
///
/// MySQL names an unaliased select item by its text as written, and a string
/// literal by its value: `SELECT NOW(), 'ok'` has the columns `NOW()` and `ok`.
/// The pre-passes that run before execution -- the session functions above,
/// `||` as `OR`, character-set introducers -- replace expressions, and the
/// executor names a column by the expression it runs, so `NOW()` was named
/// `CAST('2026-12-01 10:00:00' AS DATETIME)` and `DATABASE()` `'shop'`, and a
/// client reading `$row['NOW()']` found nothing. Each item whose name the
/// rewrite would change gets the name it had as an alias. With no rewrite at
/// all it still names string literals by their value, as a view or `CREATE
/// TABLE ... AS SELECT` needs.
pub fn keeping_column_names<V: sqlparser::ast::VisitMut>(
    node: &mut V,
    rewrite: impl FnOnce(&mut V),
) {
    let mut written = Names::Record(Vec::new());
    let _ = node.visit(&mut written);
    let Names::Record(names) = written else {
        unreachable!()
    };
    rewrite(node);
    if names.iter().all(Option::is_none) {
        return;
    }
    let _ = node.visit(&mut Names::Restore(names.into_iter()));
}

/// The two passes of [`keeping_column_names`]: record each select item's
/// written name, then alias the items whose name changed. Both visit the
/// queries in the same order, and the rewrites add or remove no select item,
/// so the n-th item recorded is the n-th restored.
enum Names {
    Record(Vec<Option<String>>),
    Restore(std::vec::IntoIter<Option<String>>),
}

impl sqlparser::ast::VisitorMut for Names {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> std::ops::ControlFlow<()> {
        self.select_items(&mut query.body);
        std::ops::ControlFlow::Continue(())
    }
}

impl Names {
    /// Every select list of a query body, the branches of a `UNION` included;
    /// a nested query is visited on its own.
    fn select_items(&mut self, body: &mut SetExpr) {
        match body {
            SetExpr::Select(select) => {
                for item in &mut select.projection {
                    self.item(item);
                }
            }
            SetExpr::SetOperation { left, right, .. } => {
                self.select_items(left);
                self.select_items(right);
            }
            _ => {}
        }
    }

    fn item(&mut self, item: &mut sqlparser::ast::SelectItem) {
        use sqlparser::ast::{Ident, SelectItem};
        match self {
            Names::Record(names) => names.push(match item {
                SelectItem::UnnamedExpr(e) => written_name(e),
                _ => None,
            }),
            Names::Restore(names) => {
                let Some(Some(name)) = names.next() else {
                    return;
                };
                let SelectItem::UnnamedExpr(e) = item else {
                    return;
                };
                if e.to_string() == name {
                    return;
                }
                let expr = std::mem::replace(e, Expr::Value(SqlValue::Null));
                *item = SelectItem::ExprWithAlias {
                    expr,
                    alias: Ident::with_quote('`', name),
                };
            }
        }
    }
}

/// The name MySQL gives an unaliased select item, or `None` for a column,
/// which keeps the name the executor gives it, and for a number, which the
/// rewrites leave alone.
fn written_name(e: &Expr) -> Option<String> {
    match e {
        // `CURRENT_USER` without parentheses, which `rewrite_identity`
        // replaces, and a bit literal `0b101`; every other bare name is a
        // column.
        Expr::Identifier(ident) => (ident.quote_style.is_none()
            && (ident.value.eq_ignore_ascii_case("current_user")
                || crate::hexlit::is_bit_literal(&ident.value)))
        .then(|| ident.value.clone()),
        Expr::CompoundIdentifier(_) | Expr::Value(SqlValue::Number(..)) => None,
        Expr::Value(
            SqlValue::SingleQuotedString(s)
            | SqlValue::DoubleQuotedString(s)
            | SqlValue::NationalStringLiteral(s),
        )
        | Expr::IntroducedString {
            value: SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s),
            ..
        } => Some(s.clone()),
        e => Some(crate::uservar::written(e).map_or_else(|| e.to_string(), |e| e.to_string())),
    }
}

/// Rewrite session-state functions in `stmt` to literal values.
pub fn rewrite(
    stmt: &mut Statement,
    last_insert_id: i64,
    row_count: i64,
    found_rows: u64,
    database: &str,
    now_micros: i64,
    tz_offset_minutes: i32,
) {
    let ctx = Ctx {
        last_insert_id,
        row_count,
        found_rows,
        database,
        now_micros,
        tz_offset_minutes,
    };
    // Every expression of the statement, wherever it is: a CTE, a derived
    // table, each UNION branch, a JOIN's ON, HAVING, a DELETE's WHERE, an
    // upsert's `ON DUPLICATE KEY UPDATE`. Only the SELECT list, WHERE and
    // ORDER BY of the outer query were rewritten, so elsewhere the evaluator
    // read NOW() in UTC whatever `time_zone` said, LAST_INSERT_ID() as 0, and
    // DATABASE() as its default.
    if matches!(
        stmt,
        Statement::Query(_)
            | Statement::Insert(_)
            | Statement::Update { .. }
            | Statement::Delete(_)
    ) {
        let _ = stmt.visit(&mut Rewrite(|e: &mut Expr| ctx.node(e)));
    }
}

/// [`rewrite`] for an expression that is evaluated by itself, as `sess`: a
/// `SET` value's. `SET @id = LAST_INSERT_ID()` was 0 and `SET @db =
/// DATABASE()` the default's name, as the evaluator knows no session.
pub(crate) fn rewrite_scalar(e: &mut Expr, sess: &crate::Session) {
    let now_micros = match crate::diag::statement_clock() {
        Some((started, _)) if sess.in_trigger() => started,
        _ => crate::predicate::wall_micros(),
    };
    let database = sess.database();
    let ctx = Ctx {
        last_insert_id: sess.last_insert_id(),
        row_count: sess.row_count(),
        found_rows: sess.found_rows(),
        database: &database,
        now_micros,
        tz_offset_minutes: sess.time_zone_offset_minutes(),
    };
    let _ = e.visit(&mut Rewrite(|e: &mut Expr| ctx.node(e)));
}

/// A rewrite of each expression, its arguments first; but `COLLATION(x)` and
/// its kin before their argument, which they describe as it is written.
struct Rewrite<F>(F);

impl<F: FnMut(&mut Expr)> sqlparser::ast::VisitorMut for Rewrite<F> {
    type Break = ();

    fn pre_visit_expr(&mut self, e: &mut Expr) -> std::ops::ControlFlow<()> {
        crate::collationfn::resolve(e);
        std::ops::ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, e: &mut Expr) -> std::ops::ControlFlow<()> {
        (self.0)(e);
        std::ops::ControlFlow::Continue(())
    }
}

struct Ctx<'a> {
    last_insert_id: i64,
    row_count: i64,
    found_rows: u64,
    database: &'a str,
    /// Wall-clock micros captured once for this statement, so every NOW()-family
    /// call in it agrees -- MySQL freezes them to statement start.
    now_micros: i64,
    /// The session offset from UTC in minutes. The *local* now-family
    /// (`NOW()`, `CURDATE()`, `CURTIME()`) is shifted by it; the `UTC_*` forms
    /// are not. `UNIX_TIMESTAMP(x)` / `FROM_UNIXTIME(n)` are wrapped in
    /// `CONVERT_TZ` when it is non-zero so their argument or result is read in
    /// the session zone, matching MySQL.
    tz_offset_minutes: i32,
}

impl Ctx<'_> {
    /// The captured instant shifted into the session zone, for the *local*
    /// now-family. `UTC_*` reads `now_micros` directly instead.
    fn local_micros(&self) -> i64 {
        self.now_micros + self.tz_offset_minutes as i64 * 60_000_000
    }

    /// If `e` is one of the *interpreting* temporal functions, return it
    /// rewritten to honour the session offset; otherwise `None`. Called only
    /// when the offset is non-zero, after the arguments have been resolved.
    ///
    /// The stateless evaluator reads and writes these in UTC, so CONVERT_TZ
    /// bridges the session zone:
    /// - `FROM_UNIXTIME(n)` -> `CONVERT_TZ(FROM_UNIXTIME(n), '+00:00', <off>)`
    ///   (epoch seconds are absolute; the *result* is shown in the session zone).
    /// - `FROM_UNIXTIME(n, fmt)` -> `DATE_FORMAT(CONVERT_TZ(...), fmt)`.
    /// - `UNIX_TIMESTAMP(x)` -> `UNIX_TIMESTAMP(CONVERT_TZ(x, <off>, '+00:00'))`
    ///   (the argument is a session-zone datetime; convert it back to UTC before
    ///   the evaluator reads it as one).
    fn tz_wrap(&self, e: &Expr) -> Option<Expr> {
        let Expr::Function(f) = e else { return None };
        let name = f.name.0.last()?.value.to_ascii_lowercase();
        let args = fn_call_args(f)?;
        let off = render_offset(self.tz_offset_minutes);
        match name.as_str() {
            "from_unixtime" => match args.len() {
                1 => {
                    let inner = call_expr("from_unixtime", args);
                    Some(call_expr(
                        "convert_tz",
                        vec![inner, str_lit("+00:00"), str_lit(&off)],
                    ))
                }
                2 => {
                    let mut it = args.into_iter();
                    let n = it.next()?;
                    let fmt = it.next()?;
                    let local = call_expr(
                        "convert_tz",
                        vec![
                            call_expr("from_unixtime", vec![n]),
                            str_lit("+00:00"),
                            str_lit(&off),
                        ],
                    );
                    Some(call_expr("date_format", vec![local, fmt]))
                }
                _ => None,
            },
            "unix_timestamp" if args.len() == 1 => {
                let x = args.into_iter().next()?;
                let utc = call_expr("convert_tz", vec![x, str_lit(&off), str_lit("+00:00")]);
                Some(call_expr("unix_timestamp", vec![utc]))
            }
            _ => None,
        }
    }

    /// The literal value for a session function, or `None` if `e` is not one.
    fn literal_for(&self, e: &Expr) -> Option<Expr> {
        let Expr::Function(f) = e else { return None };
        // Only the zero-argument forms are session reads; `LAST_INSERT_ID(x)`
        // (the setter form) is left for the evaluator.
        let empty = matches!(&f.args, sqlparser::ast::FunctionArguments::None)
            || matches!(
                &f.args,
                sqlparser::ast::FunctionArguments::List(l) if l.args.is_empty()
            );
        let name = f.name.0.last()?.value.to_ascii_lowercase();
        // `NOW(6)` is as frozen as `NOW()`; it was read anew on every row, and
        // in UTC whatever `time_zone` said. A precision past 6 is left for the
        // evaluator to refuse.
        let digits = if empty { Some(0) } else { clock_precision(f) };
        if !empty && !(digits.is_some() && takes_precision(&name)) {
            return None;
        }
        let digits = digits.unwrap_or(0);
        let precision = (digits > 0).then_some(u64::from(digits));
        let cut = |micros| crate::predicate::cut_fraction(micros, digits);
        let value = match name.as_str() {
            "last_insert_id" => {
                Expr::Value(SqlValue::Number(self.last_insert_id.to_string(), false))
            }
            "row_count" => Expr::Value(SqlValue::Number(self.row_count.to_string(), false)),
            "found_rows" => Expr::Value(SqlValue::Number(self.found_rows.to_string(), false)),
            "database" | "schema" => {
                Expr::Value(SqlValue::SingleQuotedString(self.database.to_string()))
            }
            // The NOW() family is frozen to the statement's captured instant, so
            // two reads agree and an INSERT with several is consistent. Emitted
            // as a typed CAST literal so the result keeps its DATETIME/DATE/TIME
            // type rather than degrading to a string. The *local* forms carry
            // the session offset; the `UTC_*` forms stay in UTC. SYSDATE() is
            // deliberately absent: MySQL leaves it live, so it falls through to
            // the evaluator.
            "now" | "current_timestamp" | "localtime" | "localtimestamp" => frozen_temporal(
                elyra_core::datetime::format_datetime_digits(cut(self.local_micros()), digits),
                sqlparser::ast::DataType::Datetime(precision),
            ),
            "utc_timestamp" => frozen_temporal(
                elyra_core::datetime::format_datetime_digits(cut(self.now_micros), digits),
                sqlparser::ast::DataType::Datetime(precision),
            ),
            "curdate" | "current_date" => {
                let days = self.local_micros().div_euclid(86_400_000_000) as i32;
                frozen_temporal(
                    elyra_core::datetime::format_date(days),
                    sqlparser::ast::DataType::Date,
                )
            }
            "utc_date" => {
                let days = self.now_micros.div_euclid(86_400_000_000) as i32;
                frozen_temporal(
                    elyra_core::datetime::format_date(days),
                    sqlparser::ast::DataType::Date,
                )
            }
            "curtime" | "current_time" => {
                let tod = self.local_micros().rem_euclid(86_400_000_000);
                frozen_temporal(
                    elyra_core::datetime::format_time_digits(cut(tod), digits),
                    sqlparser::ast::DataType::Time(precision, sqlparser::ast::TimezoneInfo::None),
                )
            }
            "utc_time" => {
                let tod = self.now_micros.rem_euclid(86_400_000_000);
                frozen_temporal(
                    elyra_core::datetime::format_time_digits(cut(tod), digits),
                    sqlparser::ast::DataType::Time(precision, sqlparser::ast::TimezoneInfo::None),
                )
            }
            // UNIX_TIMESTAMP() with no argument is the frozen epoch seconds --
            // an absolute instant, independent of the session zone. The
            // one-argument form interprets its value and is left to the
            // evaluator (wrapped in CONVERT_TZ by `tz_wrap` when an offset is
            // set).
            "unix_timestamp" => Expr::Value(SqlValue::Number(
                (self.now_micros / 1_000_000).to_string(),
                false,
            )),
            _ => return None,
        };
        Some(value)
    }

    /// Rewrite one expression whose own operands were rewritten already
    /// (the visit is bottom-up): a session function becomes its value, and
    /// with a session offset an interpreting temporal function reads its
    /// argument or gives its result in the session's zone.
    fn node(&self, e: &mut Expr) {
        if let Some(lit) = self.literal_for(e) {
            *e = lit;
            return;
        }
        if self.tz_offset_minutes != 0 {
            if let Some(wrapped) = self.tz_wrap(e) {
                *e = wrapped;
            }
        }
    }
}

/// The unnamed-expression arguments of a function call, cloned, or `None` if
/// any argument is not a plain positional expression (so we leave it alone).
fn fn_call_args(f: &sqlparser::ast::Function) -> Option<Vec<Expr>> {
    use sqlparser::ast::{FunctionArg, FunctionArgExpr, FunctionArguments};
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    let mut out = Vec::with_capacity(list.args.len());
    for a in &list.args {
        match a {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) => out.push(x.clone()),
            _ => return None,
        }
    }
    Some(out)
}

/// Build a bare `name(args...)` function-call expression.
pub(crate) fn call_expr(name: &str, args: Vec<Expr>) -> Expr {
    use sqlparser::ast::{
        Function, FunctionArg, FunctionArgExpr, FunctionArgumentList, FunctionArguments, Ident,
        ObjectName,
    };
    Expr::Function(Function {
        name: ObjectName(vec![Ident::new(name)]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args: args
                .into_iter()
                .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
                .collect(),
            clauses: vec![],
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: vec![],
    })
}

/// A single-quoted string literal expression.
fn str_lit(s: &str) -> Expr {
    Expr::Value(SqlValue::SingleQuotedString(s.to_string()))
}

/// Render an offset in minutes as MySQL's `[+-]HH:MM` spelling.
fn render_offset(minutes: i32) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let m = minutes.abs();
    format!("{sign}{:02}:{:02}", m / 60, m % 60)
}

/// `DATETIME` target type for a frozen NOW() literal.
/// The now-family functions that take a number of fractional digits.
fn takes_precision(name: &str) -> bool {
    matches!(
        name,
        "now"
            | "current_timestamp"
            | "localtime"
            | "localtimestamp"
            | "utc_timestamp"
            | "curtime"
            | "current_time"
            | "utc_time"
    )
}

/// The `n` of `NOW(n)`, 0 to 6; `None` for anything else.
fn clock_precision(f: &sqlparser::ast::Function) -> Option<u8> {
    match fn_call_args(f)?.as_slice() {
        [Expr::Value(SqlValue::Number(n, _))] => n.parse().ok().filter(|n| *n <= 6),
        _ => None,
    }
}

/// Wrap a rendered temporal string in `CAST(... AS <type>)`, so the evaluator
/// produces a `DateTime`/`Date`/`Time` value (not a string) -- preserving the
/// column type NOW()/CURDATE()/CURTIME() have in MySQL.
fn frozen_temporal(rendered: String, data_type: sqlparser::ast::DataType) -> Expr {
    Expr::Cast {
        kind: sqlparser::ast::CastKind::Cast,
        expr: Box::new(Expr::Value(SqlValue::SingleQuotedString(rendered))),
        data_type,
        format: None,
    }
}

#[cfg(test)]
mod frozen_now_tests {
    use super::rewrite;
    use crate::dialect::MySqlDialect;
    use sqlparser::parser::Parser;

    fn rewritten(sql: &str, now: i64) -> String {
        rewritten_tz(sql, now, 0)
    }

    fn rewritten_tz(sql: &str, now: i64, tz_offset_minutes: i32) -> String {
        let mut stmt = Parser::parse_sql(&MySqlDialect {}, sql).unwrap().remove(0);
        rewrite(&mut stmt, 0, 0, 0, "elyra", now, tz_offset_minutes);
        stmt.to_string()
    }

    /// The NOW() family is replaced by a typed CAST literal built from the one
    /// captured instant, so every call in the statement renders the same time
    /// with its DATETIME/DATE/TIME type intact. SYSDATE() is left live.
    #[test]
    fn now_family_is_substituted_with_the_captured_instant() {
        // 2024-01-01 12:00:00 UTC.
        const NOW: i64 = 1_704_110_400_000_000;
        let out = rewritten("SELECT NOW(), NOW(), CURDATE(), CURTIME()", NOW);
        // Both NOW() become the same DATETIME cast.
        assert_eq!(
            out.matches("CAST('2024-01-01 12:00:00' AS DATETIME)")
                .count(),
            2,
            "{out}"
        );
        assert!(out.contains("CAST('2024-01-01' AS DATE)"), "{out}");
        assert!(out.contains("CAST('12:00:00' AS TIME)"), "{out}");

        // UNIX_TIMESTAMP() with no arg -> the frozen epoch seconds.
        assert!(rewritten("SELECT UNIX_TIMESTAMP()", NOW).contains("1704110400"));

        // SYSDATE() is NOT substituted (stays live for the evaluator).
        assert!(rewritten("SELECT SYSDATE()", NOW)
            .to_uppercase()
            .contains("SYSDATE"));
        // UNIX_TIMESTAMP(x) (the interpreting form) is left alone too.
        let one_arg = rewritten("SELECT UNIX_TIMESTAMP('2024-01-01 00:00:00')", NOW);
        assert!(
            one_arg.to_uppercase().contains("UNIX_TIMESTAMP("),
            "{one_arg}"
        );
    }

    /// A non-UTC offset shifts the *local* now-family by the offset but leaves
    /// the `UTC_*` forms in UTC -- matching MySQL, where `NOW()` follows the
    /// session zone and `UTC_TIMESTAMP()` does not.
    #[test]
    fn local_now_family_carries_the_offset_utc_forms_do_not() {
        // 2024-01-01 12:00:00 UTC; +02:00 -> local 14:00:00, same date.
        const NOW: i64 = 1_704_110_400_000_000;
        let out = rewritten_tz(
            "SELECT NOW(), CURDATE(), CURTIME(), UTC_TIMESTAMP(), UTC_DATE(), UTC_TIME()",
            NOW,
            120,
        );
        assert!(
            out.contains("CAST('2024-01-01 14:00:00' AS DATETIME)"),
            "{out}"
        );
        assert!(out.contains("CAST('2024-01-01' AS DATE)"), "{out}");
        assert!(out.contains("CAST('14:00:00' AS TIME)"), "{out}");
        // UTC forms stay at 12:00.
        assert!(
            out.contains("CAST('2024-01-01 12:00:00' AS DATETIME)"),
            "{out}"
        );
        assert!(out.contains("CAST('12:00:00' AS TIME)"), "{out}");
    }

    /// A negative offset can roll the local date and time-of-day back a day.
    #[test]
    fn a_negative_offset_can_cross_midnight() {
        // 2024-01-01 01:00:00 UTC; -05:30 -> 2023-12-31 19:30:00 local.
        const NOW: i64 = 1_704_070_800_000_000;
        let out = rewritten_tz("SELECT NOW(), CURDATE(), CURTIME()", NOW, -330);
        assert!(
            out.contains("CAST('2023-12-31 19:30:00' AS DATETIME)"),
            "{out}"
        );
        assert!(out.contains("CAST('2023-12-31' AS DATE)"), "{out}");
        assert!(out.contains("CAST('19:30:00' AS TIME)"), "{out}");
    }

    /// UNIX_TIMESTAMP() with no argument is an absolute instant: the offset does
    /// not move it (only its display would differ, and it has none).
    #[test]
    fn niladic_unix_timestamp_ignores_the_offset() {
        const NOW: i64 = 1_704_110_400_000_000;
        assert!(rewritten_tz("SELECT UNIX_TIMESTAMP()", NOW, 120).contains("1704110400"));
    }

    /// With an offset, FROM_UNIXTIME/UNIX_TIMESTAMP(arg) are wrapped in
    /// CONVERT_TZ so the evaluator (which only knows UTC) yields session-zone
    /// results. With no offset they are left untouched.
    #[test]
    fn interpreting_temporal_functions_are_wrapped_only_under_an_offset() {
        const NOW: i64 = 0;
        let fu = rewritten_tz("SELECT FROM_UNIXTIME(0)", NOW, 120);
        assert!(
            fu.contains("convert_tz(from_unixtime(0), '+00:00', '+02:00')"),
            "{fu}"
        );
        let uts = rewritten_tz("SELECT UNIX_TIMESTAMP('1970-01-01 02:00:00')", NOW, 120);
        assert!(
            uts.contains("unix_timestamp(convert_tz('1970-01-01 02:00:00', '+02:00', '+00:00'))"),
            "{uts}"
        );
        // Two-argument FROM_UNIXTIME formats the local datetime.
        let fmt = rewritten_tz("SELECT FROM_UNIXTIME(0, '%Y')", NOW, 120);
        assert!(
            fmt.contains("date_format(convert_tz(from_unixtime(0), '+00:00', '+02:00'), '%Y')"),
            "{fmt}"
        );
        // No offset -> no wrapping.
        let plain = rewritten_tz("SELECT FROM_UNIXTIME(0), UNIX_TIMESTAMP('x')", NOW, 0);
        assert!(!plain.to_uppercase().contains("CONVERT_TZ"), "{plain}");
    }

    /// Substitution reaches expressions everywhere, not just bare projections.
    #[test]
    fn substitution_reaches_where_and_insert() {
        const NOW: i64 = 1_704_110_400_000_000;
        assert!(rewritten("SELECT * FROM t WHERE created >= NOW()", NOW)
            .contains("CAST('2024-01-01 12:00:00' AS DATETIME)"));
        assert_eq!(
            rewritten("INSERT INTO t (a, b) VALUES (NOW(), NOW())", NOW)
                .matches("CAST('2024-01-01 12:00:00' AS DATETIME)")
                .count(),
            2
        );
    }
}

#[cfg(test)]
mod identity_tests {
    use super::{resolves_identity, rewrite_identity, Identity, DEFINER};
    use crate::dialect::MySqlDialect;
    use sqlparser::parser::Parser;

    fn alice() -> Identity {
        Identity {
            user: "alice".into(),
            host: "10.0.0.7".into(),
            connection_id: 42,
            configured: false,
            instance: None,
        }
    }

    fn resolved(sql: &str, definer: Option<&str>) -> String {
        let mut stmt = Parser::parse_sql(&MySqlDialect {}, sql).unwrap().remove(0);
        assert!(resolves_identity(&stmt), "{sql}");
        rewrite_identity(&mut stmt, &alice(), definer, "NONE");
        stmt.to_string()
    }

    /// Every clause and nesting a query can put an expression in is reached,
    /// not only the projection and `WHERE` of the outermost `SELECT`.
    #[test]
    fn identity_functions_are_resolved_wherever_they_appear() {
        for sql in [
            "SELECT USER()",
            "SELECT 1 FROM t WHERE o = USER()",
            "SELECT 1 FROM t JOIN u ON u.o = USER()",
            "SELECT o FROM t GROUP BY o HAVING o = USER()",
            "SELECT 1 UNION ALL SELECT USER()",
            "WITH me AS (SELECT USER() AS u) SELECT u FROM me",
            "SELECT u FROM (SELECT USER() AS u) x",
            "SELECT (SELECT USER())",
            "DELETE FROM t WHERE o = USER()",
            "UPDATE t SET o = USER()",
            "INSERT INTO t SELECT USER()",
            "SET @u = USER()",
        ] {
            let out = resolved(sql, None);
            assert!(out.contains("'alice@10.0.0.7'"), "{sql} -> {out}");
            assert!(!out.to_uppercase().contains("USER()"), "{sql} -> {out}");
        }
    }

    #[test]
    fn each_function_answers_as_mysql_does() {
        let out = resolved(
            "SELECT USER(), SESSION_USER(), SYSTEM_USER(), CURRENT_USER(), CURRENT_USER, CONNECTION_ID()",
            None,
        );
        assert_eq!(
            out,
            "SELECT 'alice@10.0.0.7', 'alice@10.0.0.7', 'alice@10.0.0.7', 'alice@%', 'alice@%', 42"
        );
    }

    /// Inside a view, procedure or trigger `CURRENT_USER()` is the definer's
    /// account; `USER()` is still the connection's.
    #[test]
    fn current_user_is_the_definer_inside_a_definer_context() {
        let out = resolved("SELECT USER(), CURRENT_USER()", Some(DEFINER));
        assert_eq!(out, "SELECT 'alice@10.0.0.7', 'root@%'");
    }

    /// A column called `user` is a column, and `USER(x)` is not the niladic
    /// function.
    #[test]
    fn a_column_named_user_is_left_alone() {
        assert_eq!(resolved("SELECT user FROM t", None), "SELECT user FROM t");
        assert_eq!(
            resolved("SELECT `current_user` FROM t", None),
            "SELECT `current_user` FROM t"
        );
    }

    /// DDL stores its expressions and evaluates them later, as whoever runs
    /// them then: resolving them now would freeze today's user into a view,
    /// a routine or a column default.
    #[test]
    fn ddl_keeps_its_identity_functions() {
        for sql in [
            "CREATE VIEW v AS SELECT * FROM t WHERE o = USER()",
            "CREATE TABLE t (who VARCHAR(100) DEFAULT (CURRENT_USER()))",
        ] {
            let stmt = Parser::parse_sql(&MySqlDialect {}, sql).unwrap().remove(0);
            assert!(!resolves_identity(&stmt), "{sql}");
        }
    }
}

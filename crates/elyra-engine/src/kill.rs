//! `KILL [CONNECTION | QUERY] expr`.
//!
//! The engine reads the statement, works out the id and who asks; the server,
//! which has the connections, finds the one with the id and decides (see
//! [`crate::Engine::with_kill`]). An engine without one -- an embedded one --
//! has no connection to kill: 1094 for every id.
//!
//! A connection is asked to stop through its [`elyra_core::cancel::QueryCancel`],
//! which says when it does.

use std::ops::ControlFlow;
use std::sync::Arc;

use elyra_core::{Error, Privilege, Result, Value};
use sqlparser::ast::{Expr, Query, SetExpr};
use sqlparser::dialect::MySqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::Token;

use crate::{exec, sqllex, storedfn, Engine, Session};

/// A `KILL`, as the server is asked to carry it out.
#[derive(Debug, Clone)]
pub struct Kill {
    /// The connection to kill, as the statement gives its id.
    pub id: u64,
    /// Whether the connection ends; else only the statement it runs.
    pub connection: bool,
    /// The connection the `KILL` runs on.
    pub by: u64,
    /// The account it runs as (`elyra_core::users::account_id`), `None` for one
    /// dropped since it logged in, which owns no other connection.
    pub user: Option<String>,
    /// Whether that account is an administrator, who may kill any connection.
    pub admin: bool,
}

/// What carries out a `KILL`: 1094 for an id no connection has, 1095 for the
/// connection of another account.
pub type KillHandler = Arc<dyn Fn(&Kill) -> Result<()> + Send + Sync>;

/// `(whether the connection ends, the id's expression)` of a `KILL` statement,
/// `None` for any other.
fn parse(sql: &str) -> Option<(bool, String)> {
    // By the first byte, for every other statement: a `KILL`, or a comment.
    if !matches!(
        sql.as_bytes().first(),
        Some(b'k' | b'K' | b'/' | b'#' | b'-')
    ) || sqllex::leading_words(sql, 1) != ["kill"]
    {
        return None;
    }
    let sql = sql.trim_end().trim_end_matches(';');
    let plain = sqllex::plain_code(sql);
    let rest = plain.as_deref().unwrap_or(sql)[4..].trim_start();
    // A word of its own: not `CONNECTION_ID()`.
    let after = |word: &str| {
        let tail = rest.get(word.len()..)?;
        let named = rest[..word.len()].eq_ignore_ascii_case(word)
            && !tail.starts_with(|c: char| c == '_' || c == '$' || c.is_alphanumeric());
        named.then(|| tail.trim_start().to_string())
    };
    Some(match (after("QUERY"), after("CONNECTION")) {
        (Some(expr), _) => (false, expr),
        (_, Some(expr)) => (true, expr),
        _ => (true, rest.to_string()),
    })
}

/// `expr` as one expression and nothing after it.
fn parse_expr(expr: &str) -> Result<Expr> {
    let near = |parser: &Parser| {
        let column = parser.peek_token().span.start.column as usize;
        let rest = match column {
            0 => String::new(),
            column => expr.chars().skip(column - 1).take(80).collect(),
        };
        Error::Parse(sqllex::syntax_error_text(&rest, 1))
    };
    let mut parser = Parser::new(&MySqlDialect {})
        .try_with_sql(expr)
        .map_err(|_| Error::Parse(sqllex::syntax_error_text(expr, 1)))?;
    match parser.parse_expr() {
        Ok(parsed) if parser.peek_token().token == Token::EOF => Ok(parsed),
        _ => Err(near(&parser)),
    }
}

/// Whether `query` reads a table.
fn reads_table(query: &Query) -> bool {
    sqlparser::ast::visit_relations(query, |_| ControlFlow::Break(())).is_break()
}

/// What evaluating the id takes: whether it holds a subquery. One that reads a
/// table, and a stored function, are refused as in MySQL.
fn check_operand(expr: &str) -> Result<bool> {
    let refused = || {
        Error::Raised(
            1235,
            "This version of MySQL doesn't yet support 'Usage of subqueries or stored function \
             calls as part of this statement'"
                .into(),
        )
    };
    if storedfn::text_calls(expr) {
        return Err(refused());
    }
    let parsed = parse_expr(expr)?;
    let mut subquery = false;
    let flow = sqlparser::ast::visit_expressions(&parsed, |e| match e {
        Expr::Subquery(query)
        | Expr::Exists {
            subquery: query, ..
        } => {
            subquery = true;
            match reads_table(query) || matches!(*query.body, SetExpr::Table(_)) {
                true => ControlFlow::Break(refused()),
                false => ControlFlow::Continue(()),
            }
        }
        Expr::InSubquery { .. } => ControlFlow::Break(refused()),
        _ => ControlFlow::Continue(()),
    });
    match flow {
        ControlFlow::Break(error) => Err(error),
        ControlFlow::Continue(()) => Ok(subquery),
    }
}

impl Engine {
    /// Carry out `KILL` with `handler`, for the connections of a server.
    pub fn with_kill(mut self, handler: KillHandler) -> Self {
        self.kill = Some(handler);
        self
    }

    /// Run `sql` if it is a `KILL`; `None` when it is not.
    ///
    /// It writes nothing, so a replica, a cluster follower and a read-only
    /// transaction run it, and it commits no transaction.
    pub(crate) async fn run_kill(
        &self,
        sql: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Option<Result<()>> {
        let (connection, expr) = parse(sql)?;
        Some(Box::pin(self.kill(connection, &expr, privilege, user, sess)).await)
    }

    async fn kill(
        &self,
        connection: bool,
        expr: &str,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<()> {
        let expr = exec::substitute_uvars(expr, &sess.user_vars_snapshot());
        let expr = exec::substitute_system_vars(&expr, |name| sess.system_var(name));
        // The id is read as an integer as `CAST` reads one: `'12abc'` is 12
        // with a warning, 1.5 is 2, and NULL is 0.
        let cast = format!("CAST(({expr}) AS SIGNED)");
        let value = if check_operand(&expr)? {
            let query = format!("SELECT {cast}");
            let row = Box::pin(self.select_into_row(&query, 1, privilege, user, sess)).await?;
            row.1.and_then(|mut row| row.pop()).unwrap_or(Value::Null)
        } else {
            exec::eval_scalar_as(sess, &cast)?
        };
        let id = match value {
            Value::Int(id) => id as u64,
            _ => 0,
        };
        // On a read-only node the server caps what the connection may write;
        // who it is, it stays, so an administrator can kill there too.
        let own = match sess.identity().user == user {
            true => privilege.max(sess.login_privilege()),
            false => privilege,
        };
        let admin = self.account_privilege(own, user, sess).await? >= Privilege::Admin;
        let handler = self.kill.as_ref().ok_or(Error::NoSuchThread(id))?;
        handler(&Kill {
            id,
            connection,
            by: sess.identity().connection_id,
            user: (!sess.account_gone(user)).then(|| user.to_string()),
            admin,
        })?;
        // One that killed itself is interrupted by it, here and now.
        sess.cancel_token().check()?;
        sess.set_row_count(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn kill_is_read_by_its_words() {
        for (sql, connection, expr) in [
            ("KILL 5", true, "5"),
            ("kill connection 5;", true, "5"),
            ("KILL\nQUERY\t5 ;", false, "5"),
            ("/* c */ KILL/**/QUERY/**/@id", false, "@id"),
            ("KILL(5)", true, "(5)"),
            ("KILL QUERY(5)", false, "(5)"),
            ("KILL CONNECTION_ID()", true, "CONNECTION_ID()"),
            ("KILL QUERY CONNECTION_ID()", false, "CONNECTION_ID()"),
            ("KILL", true, ""),
            ("KILL QUERY", false, ""),
        ] {
            assert_eq!(parse(sql), Some((connection, expr.into())), "{sql}");
        }
        for sql in [
            "SELECT 1",
            "KILLED 5",
            "/* KILL */ SELECT 1",
            "",
            "-- KILL 5",
        ] {
            assert_eq!(parse(sql), None, "{sql}");
        }
    }
}

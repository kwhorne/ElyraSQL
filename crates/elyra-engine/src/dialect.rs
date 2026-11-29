//! The MySQL dialect ElyraSQL parses with: sqlparser's own, with MySQL's
//! precedence for the JSON operators `->` and `->>`.
//!
//! sqlparser 0.53 gives `->` and `->>` the precedence of PostgreSQL's "other"
//! operators, below `=`, `+` and every comparison. `a->'$.n' = 1` was parsed as
//! `a -> ('$.n' = 1)` and `a->'$.n' + 1` as `a -> ('$.n' + 1)`, so the path
//! became a number and the statement failed with 1366 -- in `WHERE`, which is
//! where the operator is used most. In MySQL, `column->path` is a primary: it
//! binds more tightly than any operator around it.
//!
//! Every other behaviour is MySQL's dialect, delegated. [`Dialect::dialect`]
//! reports sqlparser's `MySqlDialect`, so the parser's `dialect_of!` checks
//! take the MySQL branches exactly as before.

use std::any::TypeId;

use sqlparser::ast::{Expr, Statement};
use sqlparser::dialect::{Dialect, Precedence};
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

/// sqlparser's MySQL dialect with `->` and `->>` binding as in MySQL. Named
/// like the dialect it wraps so `MySqlDialect {}` reads the same everywhere.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MySqlDialect {}

const BASE: sqlparser::dialect::MySqlDialect = sqlparser::dialect::MySqlDialect {};

impl Dialect for MySqlDialect {
    fn dialect(&self) -> TypeId {
        TypeId::of::<sqlparser::dialect::MySqlDialect>()
    }

    fn is_identifier_start(&self, ch: char) -> bool {
        BASE.is_identifier_start(ch)
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        BASE.is_identifier_part(ch)
    }

    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        BASE.is_delimited_identifier_start(ch)
    }

    fn identifier_quote_style(&self, identifier: &str) -> Option<char> {
        BASE.identifier_quote_style(identifier)
    }

    fn supports_string_literal_backslash_escape(&self) -> bool {
        BASE.supports_string_literal_backslash_escape()
    }

    fn supports_numeric_prefix(&self) -> bool {
        BASE.supports_numeric_prefix()
    }

    fn parse_infix(
        &self,
        parser: &mut Parser,
        expr: &Expr,
        precedence: u8,
    ) -> Option<Result<Expr, ParserError>> {
        BASE.parse_infix(parser, expr, precedence)
    }

    fn parse_statement(&self, parser: &mut Parser) -> Option<Result<Statement, ParserError>> {
        BASE.parse_statement(parser)
    }

    fn require_interval_qualifier(&self) -> bool {
        BASE.require_interval_qualifier()
    }

    fn supports_limit_comma(&self) -> bool {
        BASE.supports_limit_comma()
    }

    fn supports_create_table_select(&self) -> bool {
        BASE.supports_create_table_select()
    }

    fn get_next_precedence(&self, parser: &Parser) -> Option<Result<u8, ParserError>> {
        match parser.peek_token().token {
            // Above multiplication (and unary minus): `column->path` is a
            // primary, so nothing on either side can take its operands.
            Token::Arrow | Token::LongArrow => Some(Ok(self.prec_value(Precedence::DoubleColon))),
            _ => BASE.get_next_precedence(parser),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MySqlDialect;
    use sqlparser::ast::{BinaryOperator, Expr, SelectItem, SetExpr, Statement};
    use sqlparser::parser::Parser;

    fn expr(sql: &str) -> Expr {
        let Statement::Query(q) = Parser::parse_sql(&MySqlDialect {}, &format!("SELECT {sql}"))
            .unwrap()
            .remove(0)
        else {
            panic!("not a query")
        };
        let SetExpr::Select(s) = *q.body else {
            panic!("not a select")
        };
        match s.projection.into_iter().next() {
            Some(SelectItem::UnnamedExpr(e)) => e,
            other => panic!("{other:?}"),
        }
    }

    fn op(e: &Expr) -> &BinaryOperator {
        match e {
            Expr::BinaryOp { op, .. } => op,
            other => panic!("not a binary op: {other:?}"),
        }
    }

    #[test]
    fn json_arrows_bind_more_tightly_than_any_operator() {
        for (sql, outer) in [
            ("a->'$.n' = 1", BinaryOperator::Eq),
            ("a->>'$.s' = 'x'", BinaryOperator::Eq),
            ("a->'$.n' + 1", BinaryOperator::Plus),
            ("a->'$.n' * 2", BinaryOperator::Multiply),
            ("1 < a->'$.n'", BinaryOperator::Lt),
            ("a->'$.n' = 1 AND b->>'$.m' <> 'y'", BinaryOperator::And),
        ] {
            assert_eq!(op(&expr(sql)), &outer, "{sql}");
        }
        let Expr::BinaryOp { left, right, .. } = expr("a->'$.n' = b->>'$.m'") else {
            panic!()
        };
        assert_eq!(op(&left), &BinaryOperator::Arrow);
        assert_eq!(op(&right), &BinaryOperator::LongArrow);
    }

    #[test]
    fn mysql_behaviour_is_unchanged() {
        // `dialect_of!(MySqlDialect)` branches: backticks, LIMIT a, b, DIV.
        Parser::parse_sql(&MySqlDialect {}, "SELECT `x` FROM t LIMIT 1, 2").unwrap();
        Parser::parse_sql(&MySqlDialect {}, "LOCK TABLES t READ").unwrap();
        assert_eq!(op(&expr("7 DIV 2")), &BinaryOperator::MyIntegerDivide);
    }
}

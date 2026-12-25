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
//! It also parses MySQL 8's `v MEMBER OF (doc)` and `JSON_VALUE(... RETURNING
//! ...)`, which sqlparser does not know (see [`crate::jsonvalue`]), the
//! functions with a form of their own (see [`crate::callform`]), MySQL's
//! `!x`, the compound interval units (see [`crate::interval`]) and the ODBC
//! escape `{d '2024-01-15'}` (see [`crate::temporal`]).
//!
//! Every other behaviour is MySQL's dialect, delegated. [`Dialect::dialect`]
//! reports sqlparser's `MySqlDialect`, so the parser's `dialect_of!` checks
//! take the MySQL branches exactly as before.

use std::any::TypeId;

use sqlparser::ast::{BinaryOperator, Expr, Statement};
use sqlparser::dialect::{Dialect, Precedence};
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

use crate::jsonvalue;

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

    fn parse_prefix(&self, parser: &mut Parser) -> Option<Result<Expr, ParserError>> {
        prefix(parser).or_else(|| BASE.parse_prefix(parser))
    }

    fn parse_infix(
        &self,
        parser: &mut Parser,
        expr: &Expr,
        precedence: u8,
    ) -> Option<Result<Expr, ParserError>> {
        infix(parser, expr, precedence).or_else(|| BASE.parse_infix(parser, expr, precedence))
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
        precedence(self, parser).or_else(|| BASE.get_next_precedence(parser))
    }
}

/// What binds as `^` does in MySQL: above `*` and below the signs, where
/// sqlparser has it under `&` (`6 & 5 ^ 3` is 6).
const XOR_BITS: u8 = 45;

/// The expressions ElyraSQL parses that sqlparser does not: `JSON_VALUE(...
/// RETURNING ...)` and MySQL's `!x`.
fn prefix(parser: &mut Parser) -> Option<Result<Expr, ParserError>> {
    if let Some(parsed) = crate::uservar::parse_prefix(parser) {
        return Some(parsed);
    }
    if jsonvalue::at_json_value(parser) {
        return Some(jsonvalue::parse_json_value(parser));
    }
    if let Some(parsed) = crate::callform::parse_prefix(parser) {
        return Some(parsed);
    }
    // `INTERVAL '1:30' MINUTE_SECOND` and `EXTRACT(DAY_HOUR FROM d)`: MySQL's
    // compound units, which sqlparser does not know.
    if let Some(parsed) = crate::interval::parse_prefix(parser) {
        return Some(parsed);
    }
    if let Some(parsed) = crate::temporal::parse_odbc(parser) {
        return Some(parsed);
    }
    // `-a ^ b` is `(-a) ^ b`.
    if parser.peek_token().token == Token::Minus {
        parser.next_token();
        let operand = parser.parse_subexpr(XOR_BITS);
        return Some(operand.map(|operand| Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr: Box::new(operand),
        }));
    }
    // `~x`, and `~~x` and `!~x`, whose signs are one token.
    use sqlparser::ast::UnaryOperator::{BangNot, PGBitwiseNot};
    let outer = match parser.peek_token().token {
        Token::Tilde => Some(None),
        Token::DoubleTilde => Some(Some(PGBitwiseNot)),
        Token::ExclamationMarkTilde => Some(Some(BangNot)),
        _ => None,
    };
    if let Some(outer) = outer {
        parser.next_token();
        let of = |op, operand| Expr::UnaryOp {
            op,
            expr: Box::new(operand),
        };
        return Some(
            parser
                .parse_subexpr(XOR_BITS)
                .map(|operand| of(PGBitwiseNot, operand))
                .map(|not| match outer {
                    Some(op) => of(op, not),
                    None => not,
                }),
        );
    }
    // MySQL's `!x`: logical NOT, binding as tightly as unary minus, so
    // `!a = b` is `(!a) = b`, not `NOT (a = b)`, and `!-1` and `SUM(!b)`
    // parse. MySQL's lexer reads `!!` as one `!` (`!!1` is 0), so it is one
    // here too; `! !1` is two. This was a text rewrite into `(NOT (x))`,
    // which gave up on an operand it could not bound -- a string, `-1`, or
    // anything inside parentheses -- and read `!!1` as 1.
    if matches!(
        parser.peek_token().token,
        Token::ExclamationMark | Token::DoubleExclamationMark
    ) {
        parser.next_token();
        return Some(parser.parse_subexpr(XOR_BITS).map(|operand| {
            // `! !x` prints as `!!x`, which reads back as one `!`;
            // `!(!x)` reads back as written, as a view's text must.
            let operand = match operand {
                inner @ Expr::UnaryOp {
                    op: sqlparser::ast::UnaryOperator::BangNot,
                    ..
                } => Expr::Nested(Box::new(inner)),
                other => other,
            };
            Expr::UnaryOp {
                op: sqlparser::ast::UnaryOperator::BangNot,
                expr: Box::new(operand),
            }
        }));
    }
    None
}

/// What binds as `<<` and `>>` do in MySQL: below `+` and above `&`, where
/// sqlparser has them under `&` (`4 & 1 << 2` is 4).
const SHIFT: u8 = 27;

/// `v MEMBER OF (doc)`, `a SOUNDS LIKE b`, `a << b` and `a >> b`.
fn infix(parser: &mut Parser, expr: &Expr, precedence: u8) -> Option<Result<Expr, ParserError>> {
    if crate::callform::at_sounds_like(parser) {
        return Some(crate::callform::parse_sounds_like(parser, expr, precedence));
    }
    if jsonvalue::at_member_of(parser) {
        return Some(jsonvalue::parse_member_of(parser, expr));
    }
    let op = match parser.peek_token().token {
        Token::ShiftLeft => BinaryOperator::PGBitwiseShiftLeft,
        Token::ShiftRight => BinaryOperator::PGBitwiseShiftRight,
        _ => return None,
    };
    parser.next_token();
    Some(parser.parse_subexpr(SHIFT).map(|right| Expr::BinaryOp {
        left: Box::new(expr.clone()),
        op,
        right: Box::new(right),
    }))
}

/// MySQL's precedence for `->`, `->>`, `^`, `<<`, `>>`, `MEMBER OF` and
/// `SOUNDS LIKE`.
fn precedence(dialect: &dyn Dialect, parser: &Parser) -> Option<Result<u8, ParserError>> {
    match parser.peek_token().token {
        // Above multiplication (and unary minus): `column->path` is a
        // primary, so nothing on either side can take its operands.
        Token::Arrow | Token::LongArrow => Some(Ok(dialect.prec_value(Precedence::DoubleColon))),
        Token::Caret => Some(Ok(XOR_BITS)),
        // A predicate on a bit expression, as `IN` is in MySQL: above `=`
        // (`a = b MEMBER OF (d)` is `a = (b MEMBER OF (d))`), below `|`
        // and arithmetic (`a + 1 MEMBER OF (d)` tests `a + 1`).
        Token::ShiftLeft | Token::ShiftRight => Some(Ok(SHIFT)),
        _ if jsonvalue::at_member_of(parser) || crate::callform::at_sounds_like(parser) => {
            Some(Ok(dialect.prec_value(Precedence::Pipe)))
        }
        _ => None,
    }
}

/// sqlparser's generic dialect with the same additions as [`MySqlDialect`].
/// A statement the MySQL dialect refuses -- `GROUP BY ... WITH ROLLUP` -- is
/// parsed again with this one, and without the
/// additions `!x`, `->` next to an operator, `MEMBER OF` and `JSON_VALUE`
/// failed or parsed wrongly there.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct GenericDialect {}

const GENERIC: sqlparser::dialect::GenericDialect = sqlparser::dialect::GenericDialect {};

impl Dialect for GenericDialect {
    fn dialect(&self) -> TypeId {
        TypeId::of::<sqlparser::dialect::GenericDialect>()
    }

    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        GENERIC.is_delimited_identifier_start(ch)
    }

    fn is_identifier_start(&self, ch: char) -> bool {
        GENERIC.is_identifier_start(ch)
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        GENERIC.is_identifier_part(ch)
    }

    fn supports_unicode_string_literal(&self) -> bool {
        GENERIC.supports_unicode_string_literal()
    }

    fn supports_group_by_expr(&self) -> bool {
        GENERIC.supports_group_by_expr()
    }

    fn supports_connect_by(&self) -> bool {
        GENERIC.supports_connect_by()
    }

    fn supports_match_recognize(&self) -> bool {
        GENERIC.supports_match_recognize()
    }

    fn supports_start_transaction_modifier(&self) -> bool {
        GENERIC.supports_start_transaction_modifier()
    }

    fn supports_window_function_null_treatment_arg(&self) -> bool {
        GENERIC.supports_window_function_null_treatment_arg()
    }

    fn supports_dictionary_syntax(&self) -> bool {
        GENERIC.supports_dictionary_syntax()
    }

    fn supports_window_clause_named_window_reference(&self) -> bool {
        GENERIC.supports_window_clause_named_window_reference()
    }

    fn supports_parenthesized_set_variables(&self) -> bool {
        GENERIC.supports_parenthesized_set_variables()
    }

    fn supports_select_wildcard_except(&self) -> bool {
        GENERIC.supports_select_wildcard_except()
    }

    fn support_map_literal_syntax(&self) -> bool {
        GENERIC.support_map_literal_syntax()
    }

    fn allow_extract_custom(&self) -> bool {
        GENERIC.allow_extract_custom()
    }

    fn allow_extract_single_quotes(&self) -> bool {
        GENERIC.allow_extract_single_quotes()
    }

    fn supports_create_index_with_clause(&self) -> bool {
        GENERIC.supports_create_index_with_clause()
    }

    fn supports_explain_with_utility_options(&self) -> bool {
        GENERIC.supports_explain_with_utility_options()
    }

    fn supports_limit_comma(&self) -> bool {
        GENERIC.supports_limit_comma()
    }

    fn supports_asc_desc_in_column_definition(&self) -> bool {
        GENERIC.supports_asc_desc_in_column_definition()
    }

    fn supports_try_convert(&self) -> bool {
        GENERIC.supports_try_convert()
    }

    fn supports_comment_on(&self) -> bool {
        GENERIC.supports_comment_on()
    }

    fn supports_load_extension(&self) -> bool {
        GENERIC.supports_load_extension()
    }

    fn supports_named_fn_args_with_assignment_operator(&self) -> bool {
        GENERIC.supports_named_fn_args_with_assignment_operator()
    }

    fn supports_struct_literal(&self) -> bool {
        GENERIC.supports_struct_literal()
    }

    fn parse_prefix(&self, parser: &mut Parser) -> Option<Result<Expr, ParserError>> {
        prefix(parser).or_else(|| GENERIC.parse_prefix(parser))
    }

    fn parse_infix(
        &self,
        parser: &mut Parser,
        expr: &Expr,
        precedence: u8,
    ) -> Option<Result<Expr, ParserError>> {
        infix(parser, expr, precedence).or_else(|| GENERIC.parse_infix(parser, expr, precedence))
    }

    fn get_next_precedence(&self, parser: &Parser) -> Option<Result<u8, ParserError>> {
        precedence(self, parser).or_else(|| GENERIC.get_next_precedence(parser))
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
    fn bang_binds_like_unary_minus() {
        // `!a = b` is `(!a) = b`; `!!` is one `!`, as MySQL's lexer reads it.
        for (sql, want) in [
            ("!a = b", "!a = b"),
            ("!a + 1", "!a + 1"),
            ("!(a = b)", "!(a = b)"),
            ("!-1", "!-1"),
            ("!!1", "!1"),
            ("! !1", "!(!1)"),
            ("!!!1", "!(!1)"),
            ("!a->'$.k'", "!a -> '$.k'"),
        ] {
            assert_eq!(expr(sql).to_string(), want, "{sql}");
        }
        match expr("!a = b") {
            Expr::BinaryOp { left, .. } => assert!(matches!(*left, Expr::UnaryOp { .. })),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn member_of_binds_like_in() {
        let member_of = BinaryOperator::Custom(crate::jsonvalue::MEMBER_OF.into());
        assert_eq!(op(&expr("a MEMBER OF (d)")), &member_of);
        assert_eq!(op(&expr("a + 1 member of(d)")), &member_of);
        assert_eq!(op(&expr("a | b MEMBER OF (d)")), &member_of);
        assert_eq!(op(&expr("a = b MEMBER OF (d)")), &BinaryOperator::Eq);
        assert_eq!(op(&expr("a MEMBER OF (d) AND b")), &BinaryOperator::And);
        // `member` is still a name.
        Parser::parse_sql(&MySqlDialect {}, "SELECT member FROM t").unwrap();
        Parser::parse_sql(&MySqlDialect {}, "SELECT a member FROM t").unwrap();
        Parser::parse_sql(&MySqlDialect {}, "SELECT json_value FROM t").unwrap();
    }

    #[test]
    fn mysql_behaviour_is_unchanged() {
        // `dialect_of!(MySqlDialect)` branches: backticks, LIMIT a, b, DIV.
        Parser::parse_sql(&MySqlDialect {}, "SELECT `x` FROM t LIMIT 1, 2").unwrap();
        Parser::parse_sql(&MySqlDialect {}, "LOCK TABLES t READ").unwrap();
        assert_eq!(op(&expr("7 DIV 2")), &BinaryOperator::MyIntegerDivide);
    }
}

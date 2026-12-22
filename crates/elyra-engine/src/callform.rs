//! Built-in functions MySQL's grammar gives a form of their own, which
//! sqlparser does not know: `INTERVAL(n, a, b, ...)`, `CHAR(... USING cs)`,
//! `GET_FORMAT(DATE, ...)`, `a SOUNDS LIKE b`, and a character set in front
//! of a bit literal (`_binary b'101'`).

use std::ops::ControlFlow;

use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Ident, ObjectName, Query, SetExpr, Statement, TableFactor,
    Value as SqlValue, VisitMut, VisitorMut,
};
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

/// A call of the built-in function `name`.
pub(crate) fn call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Function(function(name, args))
}

pub(crate) fn function(name: &str, args: Vec<Expr>) -> Function {
    Function {
        name: ObjectName(vec![Ident::new(name)]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args: args
                .into_iter()
                .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
                .collect(),
            clauses: Vec::new(),
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: Vec::new(),
    }
}

/// `FROM DUAL` is no FROM at all.
pub(crate) fn drop_dual(statements: &mut Vec<Statement>) {
    struct Dual;
    fn body(expr: &mut SetExpr) {
        match expr {
            SetExpr::Select(select) => {
                let dual = matches!(select.from.as_slice(), [table] if table.joins.is_empty()
                    && matches!(&table.relation, TableFactor::Table { name, alias: None, .. }
                        if matches!(name.0.as_slice(), [n] if n.quote_style.is_none()
                            && n.value.eq_ignore_ascii_case("dual"))));
                if dual {
                    select.from.clear();
                }
            }
            SetExpr::SetOperation { left, right, .. } => {
                body(left);
                body(right);
            }
            _ => {}
        }
    }
    impl VisitorMut for Dual {
        type Break = ();
        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            body(&mut query.body);
            ControlFlow::Continue(())
        }
    }
    let _ = statements.visit(&mut Dual);
}

/// One of these forms at the parser; `None` when it is at none.
pub(crate) fn parse_prefix(parser: &mut Parser) -> Option<Result<Expr, ParserError>> {
    let Token::Word(word) = parser.peek_token().token else {
        return None;
    };
    if word.quote_style.is_some() {
        return None;
    }
    let next = parser.peek_nth_token(1).token;
    match next {
        Token::LParen if word.keyword == Keyword::INTERVAL => {
            parser.maybe_parse(interval).transpose()
        }
        Token::LParen if word.keyword == Keyword::CHAR => {
            parser.maybe_parse(char_using).transpose()
        }
        Token::LParen if word.value.eq_ignore_ascii_case("get_format") => {
            parser.maybe_parse(get_format).transpose()
        }
        Token::SingleQuotedByteStringLiteral(bits) if word.value.starts_with('_') => {
            introduced(parser, &word.value, &bits)
        }
        Token::Word(bits) if word.value.starts_with('_') && bits.quote_style.is_none() => {
            introduced(parser, &word.value, bits.value.strip_prefix("0b")?)
        }
        _ => None,
    }
}

/// `INTERVAL(n, a, ...)`. With one value in the parentheses it is the start
/// of an interval, `INTERVAL (1) DAY`.
fn interval(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.expect_keyword(Keyword::INTERVAL)?;
    parser.expect_token(&Token::LParen)?;
    let args = parser.parse_comma_separated(Parser::parse_expr)?;
    parser.expect_token(&Token::RParen)?;
    match args.len() {
        1 => parser.expected("a list", parser.peek_token()),
        _ => Ok(call("INTERVAL", args)),
    }
}

/// `CHAR(n, ... USING cs)`, which is the bytes read in that character set.
fn char_using(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.expect_keyword(Keyword::CHAR)?;
    parser.expect_token(&Token::LParen)?;
    let args = parser.parse_comma_separated(Parser::parse_expr)?;
    parser.expect_keyword(Keyword::USING)?;
    let charset = parser.parse_object_name(false)?;
    parser.expect_token(&Token::RParen)?;
    Ok(Expr::Convert {
        is_try: false,
        expr: Box::new(call("CHAR", args)),
        data_type: None,
        charset: Some(charset),
        target_before_value: false,
        styles: Vec::new(),
    })
}

/// `GET_FORMAT(DATE | TIME | DATETIME | TIMESTAMP, standard)`: the type as a
/// string, which reads back as the same call.
fn get_format(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.next_token();
    parser.expect_token(&Token::LParen)?;
    let kind = match parser.next_token().token {
        Token::Word(w)
            if matches!(
                w.keyword,
                Keyword::DATE | Keyword::TIME | Keyword::DATETIME | Keyword::TIMESTAMP
            ) =>
        {
            w.value.to_ascii_uppercase()
        }
        _ => return parser.expected("DATE, TIME or DATETIME", parser.peek_token()),
    };
    parser.expect_token(&Token::Comma)?;
    let standard = parser.parse_expr()?;
    parser.expect_token(&Token::RParen)?;
    let kind = Expr::Value(SqlValue::SingleQuotedString(kind));
    Ok(call("GET_FORMAT", vec![kind, standard]))
}

/// A bit literal in the character set `charset` names.
fn introduced(
    parser: &mut Parser,
    charset: &str,
    bits: &str,
) -> Option<Result<Expr, ParserError>> {
    let hex = crate::hexlit::bits_to_hex(bits)?;
    parser.next_token();
    parser.next_token();
    Some(Ok(Expr::IntroducedString {
        introducer: charset.to_string(),
        value: SqlValue::HexStringLiteral(hex),
    }))
}

pub(crate) fn at_sounds_like(parser: &Parser) -> bool {
    matches!(
        &parser.peek_token().token,
        Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("sounds")
    ) && matches!(
        &parser.peek_nth_token(1).token,
        Token::Word(w) if w.keyword == Keyword::LIKE
    )
}

/// `left SOUNDS LIKE right`, which is `SOUNDEX(left) = SOUNDEX(right)`.
pub(crate) fn parse_sounds_like(
    parser: &mut Parser,
    left: &Expr,
    precedence: u8,
) -> Result<Expr, ParserError> {
    parser.next_token();
    parser.next_token();
    let right = parser.parse_subexpr(precedence)?;
    // In parentheses, so it reads back as it is beside another comparison.
    Ok(Expr::Nested(Box::new(Expr::BinaryOp {
        left: Box::new(call("SOUNDEX", vec![left.clone()])),
        op: BinaryOperator::Eq,
        right: Box::new(call("SOUNDEX", vec![right])),
    })))
}

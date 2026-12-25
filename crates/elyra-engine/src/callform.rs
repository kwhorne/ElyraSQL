//! Built-in functions MySQL's grammar gives a form of their own, which
//! sqlparser does not know: `INTERVAL(n, a, b, ...)`, `CHAR(... USING cs)`,
//! `GET_FORMAT(DATE, ...)`, `a SOUNDS LIKE b`, and a character set in front
//! of a bit literal (`_binary b'101'`).

use std::ops::ControlFlow;

use sqlparser::ast::{
    BinaryOperator, CastKind, DataType, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArgumentList, FunctionArguments, Ident, ObjectName, Query, SelectItem, SetExpr,
    Statement, TableFactor, Value as SqlValue, VisitMut, VisitorMut,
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
        // `EXISTS (SELECT * FROM DUAL)` reads no column.
        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            let Expr::Exists { subquery, .. } = expr else {
                return ControlFlow::Continue(());
            };
            if let SetExpr::Select(select) = subquery.body.as_mut() {
                let star = matches!(select.projection.as_slice(), [SelectItem::Wildcard(_)]);
                if select.from.is_empty() && star {
                    let one = Expr::Value(SqlValue::Number("1".into(), false));
                    select.projection = vec![SelectItem::UnnamedExpr(one)];
                }
            }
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
    if !matches!(next, Token::LParen | Token::Period)
        && ["utc_date", "utc_time", "utc_timestamp"]
            .iter()
            .any(|name| word.value.eq_ignore_ascii_case(name))
    {
        parser.next_token();
        let mut clock = function(&word.value, Vec::new());
        clock.args = sqlparser::ast::FunctionArguments::None;
        return Some(Ok(Expr::Function(clock)));
    }
    match next {
        Token::LParen if word.keyword == Keyword::CHAR => Some(char_using(parser, &word.value)),
        Token::LParen if word.keyword == Keyword::CAST => Some(cast(parser)),
        Token::LParen if word.keyword == Keyword::CONVERT => Some(convert(parser)),
        Token::LParen if word.value.eq_ignore_ascii_case("get_format") => {
            get_format(parser, &word.value)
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

/// `INTERVAL(n, a, ...)` after the word. With one value in the parentheses it
/// is the start of an interval, `INTERVAL (1) + 1 DAY`, whose whole value is
/// `Err`.
pub(crate) fn parse_interval(parser: &mut Parser) -> Result<Result<Expr, Expr>, ParserError> {
    if matches!(
        &parser.peek_nth_token(1).token,
        Token::Word(w) if matches!(w.keyword, Keyword::SELECT | Keyword::WITH)
    ) || parser.peek_token().token != Token::LParen
    {
        return Ok(Err(parser.parse_expr()?));
    }
    parser.expect_token(&Token::LParen)?;
    let mut args = parser.parse_comma_separated(Parser::parse_expr)?;
    parser.expect_token(&Token::RParen)?;
    if args.len() > 1 {
        return Ok(Ok(call("INTERVAL", args)));
    }
    let mut value = Expr::Nested(Box::new(args.remove(0)));
    loop {
        let precedence = parser.get_next_precedence()?;
        if precedence == 0 {
            return Ok(Err(value));
        }
        value = parser.parse_infix(value, precedence)?;
    }
}

/// `CHAR(n, ...)`, and `CHAR(n, ... USING charset)`, which is the bytes read
/// in that character set.
fn char_using(parser: &mut Parser, name: &str) -> Result<Expr, ParserError> {
    parser.next_token();
    parser.expect_token(&Token::LParen)?;
    let args = parser.parse_comma_separated(Parser::parse_expr)?;
    let charset = match parser.parse_keyword(Keyword::USING) {
        true => Some(parser.parse_object_name(false)?),
        false => None,
    };
    parser.expect_token(&Token::RParen)?;
    let bytes = call(name, args);
    Ok(match charset {
        Some(charset) => Expr::Convert {
            is_try: false,
            expr: Box::new(bytes),
            data_type: None,
            charset: Some(charset),
            target_before_value: false,
            styles: Vec::new(),
        },
        None => bytes,
    })
}

/// `CAST(x AS type)`, and `CAST(x AS CHAR(n) CHARACTER SET charset)`, which is
/// `CONVERT(x, CHAR(n) CHARACTER SET charset)`.
fn cast(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.next_token();
    parser.expect_token(&Token::LParen)?;
    let expr = Box::new(parser.parse_expr()?);
    parser.expect_keyword(Keyword::AS)?;
    let (data_type, charset) = cast_type(parser)?;
    Ok(match charset {
        Some(_) => Expr::Convert {
            is_try: false,
            expr,
            data_type: Some(data_type),
            charset,
            target_before_value: false,
            styles: Vec::new(),
        },
        None => Expr::Cast {
            kind: CastKind::Cast,
            expr,
            data_type,
            format: None,
        },
    })
}

/// `CONVERT(x, type)`, and `CONVERT(x USING charset)`.
fn convert(parser: &mut Parser) -> Result<Expr, ParserError> {
    parser.next_token();
    parser.expect_token(&Token::LParen)?;
    let expr = Box::new(parser.parse_expr()?);
    let (data_type, charset) = if parser.parse_keyword(Keyword::USING) {
        let charset = parser.parse_object_name(false)?;
        parser.expect_token(&Token::RParen)?;
        (None, Some(charset))
    } else {
        parser.expect_token(&Token::Comma)?;
        let (data_type, charset) = cast_type(parser)?;
        (Some(data_type), charset)
    };
    Ok(Expr::Convert {
        is_try: false,
        expr,
        data_type,
        charset,
        target_before_value: false,
        styles: Vec::new(),
    })
}

/// The type of a cast and its character set, to the closing parenthesis.
fn cast_type(parser: &mut Parser) -> Result<(DataType, Option<ObjectName>), ParserError> {
    // `NATIONAL CHAR(3)`.
    if let Token::Word(word) = parser.peek_token().token {
        let national = word.quote_style.is_none() && word.value.eq_ignore_ascii_case("national");
        if national {
            parser.next_token();
        }
    }
    let data_type = parser.parse_data_type()?;
    let charset = parser.parse_keywords(&[Keyword::CHARACTER, Keyword::SET])
        || parser.parse_keyword(Keyword::CHARSET);
    let charset = match charset {
        true => Some(parser.parse_object_name(false)?),
        false => None,
    };
    parser.expect_token(&Token::RParen)?;
    Ok((data_type, charset))
}

/// `GET_FORMAT(DATE | TIME | DATETIME | TIMESTAMP, standard)`: the type as a
/// string. `None` when the first argument is no such word.
fn get_format(parser: &mut Parser, name: &str) -> Option<Result<Expr, ParserError>> {
    let Token::Word(kind) = parser.peek_nth_token(2).token else {
        return None;
    };
    if parser.peek_nth_token(3).token != Token::Comma
        || !matches!(
            kind.keyword,
            Keyword::DATE | Keyword::TIME | Keyword::DATETIME | Keyword::TIMESTAMP
        )
    {
        return None;
    }
    for _ in 0..4 {
        parser.next_token();
    }
    let kind = Expr::Value(SqlValue::SingleQuotedString(kind.value));
    let standard = parser.parse_expr().and_then(|standard| {
        parser.expect_token(&Token::RParen)?;
        Ok(call(name, vec![kind, standard]))
    });
    Some(standard)
}

/// A bit literal in the character set `charset` names.
fn introduced(parser: &mut Parser, charset: &str, bits: &str) -> Option<Result<Expr, ParserError>> {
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

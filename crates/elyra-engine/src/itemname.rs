//! The names of unaliased select items: their text, as the query wrote it.
//!
//! MySQL names `SELECT concat(a,'x'), a+1` as `concat(a,'x')` and `a+1`. The
//! parser keeps no text, and its rendering is another one (`concat(a, 'x')`,
//! `a + 1`), so a client reading `$row["concat(a,'x')"]` found nothing. What
//! runs before the query does worse: the column of `(SELECT MAX(a) FROM t)`
//! was named by the result.
//!
//! [`name`] takes the select lists out of the text and gives each item its
//! text as an alias, as MySQL does for the query's own columns, a derived
//! table's, a CTE's, a view's and those of `CREATE TABLE ... SELECT`. The
//! texts are matched with the parsed lists by the order of the `SELECT`s. A
//! pass over the text that adds or removes one leaves the counts different,
//! and the names as they were.

use std::ops::ControlFlow;

use sqlparser::ast::{
    Expr, Ident, Query, Select, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins,
    UnaryOperator, Value, Visitor,
};

use crate::sqllex::{self, code_bytes, keyword_at};

/// The longest name MySQL gives a column, in bytes.
const MAX_NAME: usize = 255;

/// Words between `SELECT` and its list.
const MODIFIERS: &[&str] = &[
    "ALL",
    "DISTINCT",
    "DISTINCTROW",
    "HIGH_PRIORITY",
    "STRAIGHT_JOIN",
    "SQL_SMALL_RESULT",
    "SQL_BIG_RESULT",
    "SQL_BUFFER_RESULT",
    "SQL_NO_CACHE",
    "SQL_CACHE",
    "SQL_CALC_FOUND_ROWS",
];

/// Words that end a select list.
const ENDS: &[&str] = &[
    "FROM",
    "INTO",
    "WHERE",
    "GROUP",
    "HAVING",
    "WINDOW",
    "ORDER",
    "LIMIT",
    "FOR",
    "LOCK",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "ON",
];

/// The select lists of `sql`, in the order of their `SELECT`s, each as the
/// texts of its items.
fn select_lists(sql: &str) -> Vec<Vec<&str>> {
    let code: Vec<_> = code_bytes(sql).collect();
    let word_at = |k: usize, word: &str| {
        let at = code[k].index;
        keyword_at(sql, at, word) && !matches!(sql.as_bytes()[..at].last(), Some(b'.' | b'@'))
    };
    let mut lists = Vec::new();
    for (k, select) in code.iter().enumerate() {
        if !word_at(k, "SELECT") {
            continue;
        }
        let mut items = Vec::new();
        let mut start = select.index + "SELECT".len();
        let mut end = sql.len();
        // Before the first item, where a modifier may stand.
        let mut head = true;
        for (k, c) in code.iter().enumerate().skip(k + "SELECT".len()) {
            if c.index < start {
                continue;
            }
            if c.depth < select.depth || (c.depth == select.depth && matches!(c.byte, b')' | b';'))
            {
                end = c.index;
                break;
            }
            // `(` reports the depth inside it.
            if c.depth != select.depth {
                head = false;
                continue;
            }
            if head && !c.byte.is_ascii_whitespace() {
                if let Some(word) = MODIFIERS.iter().find(|word| word_at(k, word)) {
                    start = c.index + word.len();
                    continue;
                }
                head = false;
            }
            if c.byte == b',' {
                items.push(&sql[start..c.index]);
                start = c.index + 1;
            } else if c.byte.is_ascii_alphabetic() && ENDS.iter().any(|word| word_at(k, word)) {
                end = c.index;
                break;
            }
        }
        items.push(&sql[start..end.max(start)]);
        lists.push(items);
    }
    lists
}

/// `item` without the blanks and comments around it.
fn trimmed(item: &str) -> &str {
    let start = sqllex::skip_blank(item, 0);
    let item = &item[start.min(item.len())..];
    // The end of the last code byte or quoted part: what follows it is blank
    // or a comment.
    let bytes = item.as_bytes();
    let last = code_bytes(item)
        .filter(|c| !c.byte.is_ascii_whitespace())
        .last()
        .map_or(0, |c| c.index + 1);
    let mut end = last;
    let mut at = last;
    while at < bytes.len() {
        at = sqllex::skip_blank(item, at);
        match bytes.get(at) {
            Some(quote @ (b'\'' | b'"' | b'`')) => {
                at = quoted_end(bytes, at, *quote);
                end = at;
            }
            _ => break,
        }
    }
    &item[..end]
}

/// One past the quote that closes the one at `start`, or the text's end.
fn quoted_end(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && quote != b'`' {
            i += 2;
        } else if bytes[i] != quote {
            i += 1;
        } else if bytes.get(i + 1) == Some(&quote) {
            i += 2;
        } else {
            return i + 1;
        }
    }
    bytes.len()
}

/// Strings written one after the other are one, `'a' 'b'` is `'ab'`: `sql`
/// with them joined, if it has any. The parser takes the second for an alias.
pub(crate) fn join_strings(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i = quoted_end(bytes, i, b'`'),
            quote @ (b'\'' | b'"') => {
                // `x'41' 'b'` and `b'1' 'b'` are a number and an alias.
                let number = i > 0
                    && matches!(bytes[i - 1] | 0x20, b'x' | b'b')
                    && !(i > 1 && (bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_'));
                i = quoted_end(bytes, i, quote);
                let next = sqllex::skip_blank(sql, i);
                if !number && next > i && bytes.get(next) == Some(&quote) {
                    out.push_str(&sql[copied..i - 1]);
                    copied = next + 1;
                    // Go on inside the joined string, for a third.
                    i = next;
                }
            }
            b'#' | b'-' | b'/' => {
                let next = sqllex::skip_blank(sql, i);
                i = next.max(i + 1);
            }
            _ => i += 1,
        }
    }
    (copied > 0).then(|| out + &sql[copied..])
}

/// Give the unaliased select items of `statements`, parsed from a rewriting
/// of `sql`, their text in `sql` as their names. Returns the names given.
pub(crate) fn name(statements: &mut [Statement], sql: &str) -> Vec<String> {
    struct Selects(Vec<(u64, u64)>);
    impl Visitor for Selects {
        type Break = ();
        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            self.body(&query.body);
            ControlFlow::Continue(())
        }
    }
    impl Selects {
        fn body(&mut self, body: &SetExpr) {
            match body {
                SetExpr::Select(select) => self.0.push(position(select)),
                SetExpr::SetOperation { left, right, .. } => {
                    self.body(left);
                    self.body(right);
                }
                _ => {}
            }
        }
    }
    let mut given = Vec::new();
    if !statements.iter().any(|s| query_of(s).is_some()) {
        return given;
    }
    let lists = select_lists(sql);
    let mut selects = Selects(Vec::new());
    for statement in statements.iter() {
        let _ = sqlparser::ast::Visit::visit(statement, &mut selects);
    }
    let mut positions = selects.0;
    positions.sort_unstable();
    positions.dedup();
    if positions.len() != lists.len() {
        return given;
    }
    let mut namer = Namer {
        positions,
        lists,
        given: &mut given,
    };
    for statement in statements {
        if let Some(query) = query_of_mut(statement) {
            namer.query(query);
        }
    }
    given
}

/// The query whose columns `statement` returns, stores or defines.
fn query_of(statement: &Statement) -> Option<&Query> {
    match statement {
        Statement::Query(query) => Some(query),
        Statement::CreateView { query, .. } => Some(query),
        Statement::CreateTable(table) => table.query.as_deref(),
        Statement::Insert(insert) => insert.source.as_deref(),
        _ => None,
    }
}

fn query_of_mut(statement: &mut Statement) -> Option<&mut Query> {
    match statement {
        Statement::Query(query) => Some(query),
        Statement::CreateView { query, .. } => Some(query),
        Statement::CreateTable(table) => table.query.as_deref_mut(),
        Statement::Insert(insert) => insert.source.as_deref_mut(),
        _ => None,
    }
}

/// Where the parsed text has `select`'s `SELECT`.
fn position(select: &Select) -> (u64, u64) {
    let start = select.select_token.0.span.start;
    (start.line, start.column)
}

struct Namer<'a> {
    positions: Vec<(u64, u64)>,
    lists: Vec<Vec<&'a str>>,
    given: &'a mut Vec<String>,
}

impl Namer<'_> {
    fn query(&mut self, query: &mut Query) {
        if let Some(with) = &mut query.with {
            for cte in &mut with.cte_tables {
                self.query(&mut cte.query);
            }
        }
        self.body(&mut query.body);
    }

    fn body(&mut self, body: &mut SetExpr) {
        match body {
            SetExpr::Select(select) => self.select(select),
            SetExpr::Query(query) => self.query(query),
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left);
                self.body(right);
            }
            _ => {}
        }
    }

    fn select(&mut self, select: &mut Select) {
        for table in &mut select.from {
            self.joined(table);
        }
        let Ok(at) = self.positions.binary_search(&position(select)) else {
            return;
        };
        if self.lists[at].len() != select.projection.len() {
            return;
        }
        for (i, item) in select.projection.iter_mut().enumerate() {
            let text = trimmed(self.lists[at][i]);
            if let Some(name) = name_item(item, text) {
                self.given.push(name);
            }
        }
    }

    fn joined(&mut self, table: &mut TableWithJoins) {
        self.factor(&mut table.relation);
        for join in &mut table.joins {
            self.factor(&mut join.relation);
        }
    }

    fn factor(&mut self, factor: &mut TableFactor) {
        match factor {
            TableFactor::Derived { subquery, .. } => self.query(subquery),
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => self.joined(table_with_joins),
            _ => {}
        }
    }
}

/// Name `item`, written as `text`. Returns the name if it is not the one the
/// item has anyway.
fn name_item(item: &mut SelectItem, text: &str) -> Option<String> {
    let expr = match item {
        SelectItem::UnnamedExpr(expr) => expr,
        // An item named by its rendering, see `temporal`.
        SelectItem::ExprWithAlias { alias, .. }
            if alias.quote_style == Some('`') && !text.ends_with('`') =>
        {
            if same_text(&alias.value, text) && alias.value != text {
                alias.value = cut(text).to_string();
                return Some(alias.value.clone());
            }
            return None;
        }
        _ => return None,
    };
    // `@v` and `@@v` have their values in the parsed text.
    if text.trim_start_matches(['(', '+', ' ']).starts_with('@') {
        return alias(item, text);
    }
    // `(a)`, `('x')` and `+a` are named as `a` and `'x'` are.
    while let Expr::Nested(inner)
    | Expr::UnaryOp {
        op: UnaryOperator::Plus,
        expr: inner,
    } = expr
    {
        if !names_itself(inner) {
            break;
        }
        *expr = std::mem::replace(inner, Expr::Value(Value::Null));
    }
    match expr {
        // `'a' 'b'` is named by its first string.
        Expr::Value(Value::SingleQuotedString(value) | Value::DoubleQuotedString(value)) => {
            let quote = *text.as_bytes().first()?;
            if !matches!(quote, b'\'' | b'"') {
                return None;
            }
            let end = quoted_end(text.as_bytes(), 0, quote);
            if text[end..].trim_end_matches(')').is_empty() {
                return None;
            }
            let first = sqllex::string_literal_text(&text[..end]);
            if first == *value {
                return None;
            }
            return alias(item, &first);
        }
        // `null` is `NULL`.
        Expr::Value(Value::Null) => return None,
        expr if names_itself(expr) => return None,
        _ => {}
    }
    // One with a placeholder would be named by the value it is bound to.
    let same = || expr.to_string() == text && !text.contains('?') && !holds_query(expr);
    if text.is_empty() || same() {
        return None;
    }
    alias(item, text)
}

/// Whether `expr` is a column, a number or a string, which MySQL names
/// without what is around it.
fn names_itself(expr: &Expr) -> bool {
    match expr {
        Expr::Identifier(name) => {
            name.quote_style.is_some() || !crate::hexlit::is_bit_literal(&name.value)
        }
        Expr::CompoundIdentifier(_) => true,
        Expr::Value(value) => matches!(
            value,
            Value::Number(..)
                // A literal taken out of the text, or a parameter.
                | Value::Placeholder(_)
                | Value::SingleQuotedString(_)
                | Value::DoubleQuotedString(_)
                | Value::NationalStringLiteral(_)
        ),
        Expr::IntroducedString { .. } => true,
        Expr::Nested(inner)
        | Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr: inner,
        } => names_itself(inner),
        _ => false,
    }
}

/// Whether a subquery is in `expr`. It may run before the query does, and the
/// item would be named by its result.
fn holds_query(expr: &Expr) -> bool {
    struct Find;
    impl Visitor for Find {
        type Break = ();
        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            ControlFlow::Break(())
        }
    }
    sqlparser::ast::Visit::visit(expr, &mut Find).is_break()
}

fn alias(item: &mut SelectItem, name: &str) -> Option<String> {
    let SelectItem::UnnamedExpr(expr) = item else {
        return None;
    };
    let name = cut(name).to_string();
    *item = SelectItem::ExprWithAlias {
        expr: std::mem::replace(expr, Expr::Value(Value::Null)),
        alias: Ident::with_quote('`', name.clone()),
    };
    Some(name)
}

/// `name` cut to MySQL's length, at a character.
pub(crate) fn cut(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Whether two texts are the same but for blanks and letter case.
fn same_text(a: &str, b: &str) -> bool {
    let letters = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    letters(a) == letters(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_lists_are_found() {
        let lists = |sql| {
            select_lists(sql)
                .into_iter()
                .map(|l| l.into_iter().map(trimmed).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lists("SELECT DISTINCT a+1 , f( a,'x, from' ) FROM t"),
            [vec!["a+1", "f( a,'x, from' )"]]
        );
        assert_eq!(
            lists("(SELECT (select max( a ) from t), extract(year from d)) UNION SELECT 1 -- x"),
            [
                vec!["(select max( a ) from t)", "extract(year from d)"],
                vec!["max( a )"],
                vec!["1"]
            ]
        );
        assert_eq!(lists("SELECT /* a */ 'x' /* b */, `f`"), [["'x'", "`f`"]]);
        assert_eq!(lists("SELECT"), [[""]]);
        assert_eq!(lists("SELECT t.from, 1"), [["t.from", "1"]]);
    }

    #[test]
    fn strings_are_joined() {
        let joined = |sql: &str| join_strings(sql).unwrap_or_else(|| sql.into());
        assert_eq!(joined("SELECT 'a' 'b'  'c', 'd'"), "SELECT 'abc', 'd'");
        assert_eq!(
            joined("SELECT 'a''b', x'41' 'b'"),
            "SELECT 'a''b', x'41' 'b'"
        );
        assert_eq!(joined("SELECT `a ' 'b`, a 'b'"), "SELECT `a ' 'b`, a 'b'");
        assert_eq!(joined("SELECT 1 -- ' '\n, 'a'"), "SELECT 1 -- ' '\n, 'a'");
        assert_eq!(joined("SELECT 'a\\' 'b'"), "SELECT 'a\\' 'b'");
    }
}

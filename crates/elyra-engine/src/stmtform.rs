//! Statement forms MySQL has and sqlparser 0.53 does not read, or reads into
//! something the executor has no use for:
//!
//! - index hints, `t USE|FORCE|IGNORE {INDEX|KEY} [FOR ...] (i, ...)`. They
//!   change no plan here; the indexes they name must exist (1176);
//! - `a STRAIGHT_JOIN b [ON ...]`, an inner join;
//! - the modifiers of a `SELECT`: `HIGH_PRIORITY`, `STRAIGHT_JOIN`, `SQL_*`
//!   and `DISTINCTROW`, in any order. Only `SQL_CALC_FOUND_ROWS` does
//!   anything here;
//! - `TABLE t`, which is `SELECT * FROM t`;
//! - `VALUES ROW(...), ...` as a query, which is a `UNION ALL` of its rows
//!   with the columns `column_0`, `column_1`, ...
//! - `INSERT INTO t (WITH ...)`, whose parentheses the parser takes for a list
//!   of columns;
//! - `DELETE a.*, b.* FROM ...`, which is `DELETE a, b FROM ...`;
//! - `INSERT INTO t VALUE (...)`, which is `VALUES (...)`;
//! - ODBC's `{OJ a LEFT JOIN b ON ...}`, which is the join in it.
//!
//! [`rewrite`] does what can be done to the text before the parse, and
//! [`finish`] the rest to the tree.

use std::ops::ControlFlow;

use elyra_core::{Error, Result};
use sqlparser::ast::{
    Expr, GroupByExpr, Ident, ObjectName, Query, Select, SelectItem, SetExpr, SetOperator,
    SetQuantifier, Statement, TableFactor, TableWithJoins, Value, VisitMut, VisitorMut,
};

use crate::{spanned_tokens, sqllex, SpanTok};

/// The first item of the `WITH (...)` a table's index hints are written as
/// for the parser, which reads that (SQL Server's) form after the alias, where
/// MySQL has its hints.
const HINT_MARK: &str = "__elyra_index_hint";

/// The name of the `WITH` a `VALUES ROW(...)` in parentheses is written after
/// for the parser, which reads `IN (WITH` as a query but `IN (VALUES` as a
/// list of expressions.
const ROWS_MARK: &str = "__elyra_rows";

/// The indexes a statement's hints name for one table.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IndexHint {
    pub(crate) relation: ObjectName,
    pub(crate) alias: Option<Ident>,
    pub(crate) indexes: Vec<String>,
}

/// What a statement says beside its tree.
#[derive(Debug, Clone, Default)]
pub(crate) struct Extras {
    pub(crate) hints: Vec<IndexHint>,
    /// `SELECT SQL_CALC_FOUND_ROWS`.
    pub(crate) calc_found_rows: bool,
    /// `t PARTITION (...)`, for `partsel` to see to.
    pub(crate) partitions: bool,
}

/// A text through [`rewrite`], and what [`finish`] has left to do.
#[derive(Debug, Default)]
pub(crate) struct Rewritten {
    /// `None`: the text is as it was.
    pub(crate) sql: Option<String>,
    /// It has index hints: what MySQL says of them where it reads none.
    hints: Option<String>,
    rows: bool,
    partitions: bool,
    calc_found_rows: bool,
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

/// Whether `sql` may have one of the forms: one look at each word, so that a
/// statement without them -- nearly every one -- costs no more. What is in a
/// literal counts too; [`rewrite`] knows the difference.
fn may_have_forms(sql: &str) -> bool {
    let b = sql.as_bytes();
    let blank = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let mut i = 0;
    while i < b.len() {
        if !is_word(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && is_word(b[i]) {
            i += 1;
        }
        let word = &b[start..i];
        let is = |kw: &str| word.eq_ignore_ascii_case(kw.as_bytes());
        let found = match word[0] | 0x20 {
            b'u' => is("use"),
            b'f' => is("force"),
            b'i' => is("ignore"),
            // `SELECT ALL DISTINCT`, `SELECT DISTINCT DISTINCT`.
            b'a' | b'd' if is("all") || is("distinct") => {
                let next = &b[blank(i)..];
                let again = |kw: &str| {
                    next.len() > kw.len()
                        && next[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
                        && !is_word(next[kw.len()])
                };
                again("all") || again("distinct")
            }
            b's' => {
                is("straight_join") || (word.len() > 9 && word[..4].eq_ignore_ascii_case(b"sql_"))
            }
            b'h' => is("high_priority"),
            b'o' => is("oj") && sql[..start].trim_end().ends_with('{'),
            b'd' => is("distinctrow") || (is("delete") && sql.contains(".*")),
            b't' => is("table"),
            b'r' => is("row") && b.get(blank(i)) == Some(&b'('),
            b'v' => is("value") && b.get(blank(i)) == Some(&b'('),
            b'w' => is("with") && sql[..start].trim_end().ends_with('('),
            b'p' => is("partition") && b.get(blank(i)) == Some(&b'('),
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}

const MODIFIERS: [&str; 10] = [
    "ALL",
    "DISTINCT",
    "DISTINCTROW",
    "HIGH_PRIORITY",
    "STRAIGHT_JOIN",
    "SQL_SMALL_RESULT",
    "SQL_BIG_RESULT",
    "SQL_BUFFER_RESULT",
    "SQL_CALC_FOUND_ROWS",
    "SQL_NO_CACHE",
];

/// The tokens of a statement, and the edits to make to its text.
struct Text<'a> {
    sql: &'a str,
    tokens: Vec<(SpanTok, std::ops::Range<usize>)>,
    edits: Vec<(std::ops::Range<usize>, String)>,
}

impl Text<'_> {
    fn text(&self, i: usize) -> &str {
        &self.sql[self.tokens[i].1.clone()]
    }

    fn word(&self, i: usize, kw: &str) -> bool {
        matches!(self.tokens.get(i), Some((SpanTok::Word, _)))
            && self.text(i).eq_ignore_ascii_case(kw)
    }

    fn any_word(&self, i: usize, kws: &[&str]) -> bool {
        kws.iter().any(|kw| self.word(i, kw))
    }

    fn punct(&self, i: usize, c: u8) -> bool {
        matches!(self.tokens.get(i), Some((SpanTok::Punct(p), _)) if *p == c)
    }

    fn name(&self, i: usize) -> bool {
        matches!(
            self.tokens.get(i),
            Some((SpanTok::Word | SpanTok::Quoted, _))
        )
    }

    /// MySQL's 1064 at token `i`, or at the end of the statement.
    fn syntax_error(&self, i: usize) -> Error {
        let at = self.tokens.get(i).map_or(self.sql.len(), |t| t.1.start);
        Error::Parse(sqllex::syntax_error_at(self.sql, at))
    }

    /// Whether the query operand at `i` follows `UNION`, `EXCEPT` or
    /// `INTERSECT`, with or without `ALL`.
    fn after_set_operator(&self, i: usize) -> bool {
        const OPERATORS: [&str; 3] = ["UNION", "EXCEPT", "INTERSECT"];
        i > 0
            && (self.any_word(i - 1, &OPERATORS)
                || (i > 1
                    && self.any_word(i - 1, &["ALL", "DISTINCT"])
                    && self.any_word(i - 2, &OPERATORS)))
    }

    /// The hints of one table, `USE INDEX (a) IGNORE KEY FOR JOIN (b)`, from
    /// token `i`: the token after them.
    fn index_hints(&mut self, i: usize) -> Result<usize> {
        let mut names = Vec::new();
        let (mut uses, mut forces) = (false, false);
        let mut at = i;
        while self.any_word(at, &["USE", "FORCE", "IGNORE"])
            && self.any_word(at + 1, &["INDEX", "KEY"])
        {
            let using = self.word(at, "USE");
            uses |= using;
            forces |= self.word(at, "FORCE");
            at += 2;
            if self.word(at, "FOR") {
                at += 1;
                if self.word(at, "JOIN") {
                    at += 1;
                } else if self.any_word(at, &["ORDER", "GROUP"]) && self.word(at + 1, "BY") {
                    at += 2;
                } else {
                    return Err(self.syntax_error(at));
                }
            }
            if !self.punct(at, b'(') {
                return Err(self.syntax_error(at));
            }
            at += 1;
            // `USE INDEX ()`: use none.
            if using && self.punct(at, b')') {
                at += 1;
                continue;
            }
            loop {
                if !self.name(at) {
                    return Err(self.syntax_error(at));
                }
                names.push(unquoted(self.text(at)));
                at += 1;
                if self.punct(at, b',') {
                    at += 1;
                } else if self.punct(at, b')') {
                    at += 1;
                    break;
                } else {
                    return Err(self.syntax_error(at));
                }
            }
        }
        if uses && forces {
            return Err(Error::Raised(
                1221,
                "Incorrect usage of USE INDEX and FORCE INDEX".into(),
            ));
        }
        let mut with = format!("WITH ('{HINT_MARK}'");
        for name in names {
            with.push_str(", '");
            with.push_str(&name.replace('\\', "\\\\").replace('\'', "''"));
            with.push('\'');
        }
        with.push(')');
        self.edits
            .push((self.tokens[i].1.start..self.tokens[at - 1].1.end, with));
        Ok(at)
    }

    /// The modifiers after the `SELECT` at `i`: the token after them, and
    /// whether `SQL_CALC_FOUND_ROWS` is one. `first`: this is the statement's
    /// first `SELECT`, which some of them are for.
    fn select_modifiers(&mut self, i: usize, first: bool) -> Result<(usize, bool)> {
        let from = i + 1;
        let mut at = from;
        let (mut all, mut distinct, mut calc) = (false, false, false);
        while let Some(modifier) = MODIFIERS.iter().find(|m| self.word(at, m)) {
            match *modifier {
                "ALL" => all = true,
                "DISTINCT" | "DISTINCTROW" => distinct = true,
                "SQL_CALC_FOUND_ROWS" => calc = true,
                _ => {}
            }
            if !first
                && matches!(
                    *modifier,
                    "HIGH_PRIORITY" | "SQL_BUFFER_RESULT" | "SQL_CALC_FOUND_ROWS"
                )
            {
                return Err(Error::Raised(
                    1234,
                    format!("Incorrect usage/placement of '{modifier}'"),
                ));
            }
            at += 1;
        }
        if all && distinct {
            return Err(Error::Raised(
                1221,
                "Incorrect usage of ALL and DISTINCT".into(),
            ));
        }
        let plain = at == from || (at == from + 1 && self.any_word(from, &["ALL", "DISTINCT"]));
        if !plain {
            let with = if distinct { "DISTINCT" } else { "" };
            self.edits.push((
                self.tokens[from].1.start..self.tokens[at - 1].1.end,
                with.to_string(),
            ));
        }
        Ok((at, calc))
    }

    /// Whether the query at `i` is a `CREATE TABLE`'s, without the `AS` the
    /// parser wants.
    fn needs_as(&self, i: usize) -> bool {
        i > 1 && self.word(0, "CREATE") && self.punct(i - 1, b')')
            || i > 2
                && self.word(0, "CREATE")
                && self.name(i - 1)
                && !self.word(i - 1, "AS")
                && !self.after_set_operator(i)
    }

    /// The `TABLE t` at `i`, which starts a query: the token after it.
    fn table_query(&mut self, i: usize, inserts: bool) -> Result<usize> {
        let mut at = i + 1;
        if !self.name(at) {
            return Err(self.syntax_error(at));
        }
        at += 1;
        if self.punct(at, b'.') {
            at += 1;
            if !self.name(at) {
                return Err(self.syntax_error(at));
            }
            at += 1;
        }
        const AFTER: [&str; 8] = [
            "ORDER",
            "LIMIT",
            "UNION",
            "EXCEPT",
            "INTERSECT",
            "INTO",
            "FOR",
            "LOCK",
        ];
        let ends = at == self.tokens.len()
            || self.punct(at, b')')
            || self.punct(at, b';')
            || self.any_word(at, &AFTER)
            || (inserts && self.word(at, "ON"));
        if !ends {
            return Err(self.syntax_error(at));
        }
        let with = match self.needs_as(i) {
            true => "AS SELECT * FROM",
            false => "SELECT * FROM",
        };
        self.edits.push((self.tokens[i].1.clone(), with.into()));
        Ok(at)
    }

    /// The token after the parenthesis closing the one at `i`.
    fn after_group(&self, i: usize) -> usize {
        let mut depth = 0;
        for at in i..self.tokens.len() {
            if self.punct(at, b'(') {
                depth += 1;
            } else if self.punct(at, b')') {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
        }
        self.tokens.len()
    }

    /// The `PARTITION (p) (a, b)` of an INSERT at `i`, whose list of columns
    /// the parser reads before the partitions: the token after them.
    fn insert_partitions(&mut self, i: usize) -> usize {
        let columns = self.after_group(i + 1);
        let is_list = self.punct(columns, b'(')
            && !self.punct(columns + 1, b'(')
            && !self.any_word(columns + 1, &["SELECT", "WITH", "TABLE", "VALUES"]);
        if !is_list {
            return columns;
        }
        let end = self.after_group(columns);
        let from = self.tokens[i].1.start;
        let middle = self.tokens[columns].1.start;
        let to = self.tokens[end - 1].1.end;
        let swapped = format!("{} {}", &self.sql[middle..to], &self.sql[from..middle]);
        self.edits.push((from..to, swapped));
        end
    }

    /// Take the `.*` off the tables a DELETE names.
    fn delete_targets(&mut self) {
        const AFTER: [&str; 5] = ["WHERE", "JOIN", "USING", "ORDER", "LIMIT"];
        let mut at = 1;
        while at + 1 < self.tokens.len() && !self.any_word(at, &AFTER) {
            if self.name(at - 1) && self.punct(at, b'.') && self.punct(at + 1, b'*') {
                let all = self.tokens[at].1.start..self.tokens[at + 1].1.end;
                self.edits.push((all, String::new()));
            }
            at += 1;
        }
    }

    /// Every row of the list at `i`, the first `ROW` of `VALUES ROW(...)`,
    /// is written `ROW(...)`: MySQL does not mix the two spellings.
    fn check_rows(&self, i: usize) -> Result<()> {
        let mut at = i;
        loop {
            if !self.word(at, "ROW") || !self.punct(at + 1, b'(') {
                return Err(self.syntax_error(at));
            }
            at = self.after_group(at + 1);
            if !self.punct(at, b',') {
                return Ok(());
            }
            at += 1;
        }
    }
}

/// `text`, a name, without the backticks around it.
fn unquoted(text: &str) -> String {
    match text.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
        Some(inner) => inner.replace("``", "`"),
        None => text.to_string(),
    }
}

/// Write the forms in `sql` (see the module) as the parser reads them, and
/// refuse those MySQL refuses.
pub(crate) fn rewrite(sql: &str) -> Result<Rewritten> {
    let mut out = Rewritten::default();
    if !may_have_forms(sql) {
        return Ok(out);
    }
    let mut text = Text {
        sql,
        tokens: spanned_tokens(sql),
        edits: Vec::new(),
    };
    let inserts = text.any_word(0, &["INSERT", "REPLACE"]);
    let creates = text.word(0, "CREATE");
    if text.word(0, "DELETE") {
        text.delete_targets();
    }
    let explains = text.any_word(0, &["EXPLAIN", "DESCRIBE", "DESC"]);
    let with = text.word(0, "WITH");
    // For each open parenthesis, whether what is in it may be the statement's
    // own query, `(SELECT ...) UNION ...`, and not a subquery.
    let mut open: Vec<bool> = Vec::new();
    // The statement's own first SELECT, TABLE or VALUES was read.
    let mut begun = false;
    let mut table_at_top = 0;
    // `VALUES (...)`, whose rows are not to be written `ROW(...)`.
    let mut plain_rows = false;
    // The `{OJ` that are open.
    let mut escapes = 0;
    let mut i = 0;
    while i < text.tokens.len() {
        let after_dot = i > 0 && text.punct(i - 1, b'.');
        let own = open.iter().all(|own| *own);
        match text.tokens[i].0 {
            SpanTok::Punct(b'(') => {
                if inserts && !begun && open.is_empty() && text.word(i + 1, "WITH") {
                    let end = text.after_group(i);
                    if end == text.tokens.len() || text.word(end, "ON") || text.punct(end, b';') {
                        for at in [i, end - 1] {
                            let at = text.tokens[at].1.clone();
                            text.edits.push((at, " ".into()));
                        }
                    }
                }
                open.push(
                    i == 0
                        || text.punct(i - 1, b'(')
                        || (open.is_empty()
                            && ((with && text.punct(i - 1, b')')) || inserts && !begun)),
                );
            }
            SpanTok::Punct(b')') => {
                open.pop();
            }
            SpanTok::Punct(b'{') if text.word(i + 1, "OJ") => {
                let at = text.tokens[i].1.start..text.tokens[i + 1].1.end;
                text.edits.push((at, String::new()));
                escapes += 1;
            }
            SpanTok::Punct(b'}') if escapes > 0 => {
                let at = text.tokens[i].1.clone();
                text.edits.push((at, " ".into()));
                escapes -= 1;
            }
            SpanTok::Word if !after_dot => {
                if text.word(i, "SELECT") {
                    let (next, calc) = text.select_modifiers(i, own && !begun)?;
                    out.calc_found_rows |= calc;
                    begun |= own;
                    i = next;
                    continue;
                }
                if text.any_word(i, &["USE", "FORCE", "IGNORE"])
                    && text.any_word(i + 1, &["INDEX", "KEY"])
                {
                    let at = text.tokens[i].1.start;
                    out.hints
                        .get_or_insert_with(|| sqllex::syntax_error_at(sql, at));
                    i = text.index_hints(i)?;
                    // The hints of one table have no comma between them.
                    if text.punct(i, b',') && text.any_word(i + 1, &["USE", "FORCE", "IGNORE"]) {
                        return Err(text.syntax_error(i + 1));
                    }
                    continue;
                }
                // Reserved: no alias, as the parser would have it.
                if i > 0
                    && text.any_word(i, &["USE", "FORCE"])
                    && text.name(i - 1)
                    && text.punct(i + 1, b'(')
                {
                    return Err(text.syntax_error(i + 1));
                }
                if text.word(i, "PARTITION") && text.punct(i + 1, b'(') {
                    out.partitions = true;
                    if inserts && !begun && open.is_empty() {
                        i = text.insert_partitions(i);
                        continue;
                    }
                }
                if text.word(i, "STRAIGHT_JOIN") {
                    let at = text.tokens[i].1.clone();
                    text.edits.push((at, "INNER JOIN".into()));
                }
                if text.word(i, "VALUES") {
                    begun |= own;
                    if text.word(i + 1, "ROW") && text.punct(i + 2, b'(') {
                        out.rows = true;
                        text.check_rows(i + 1)?;
                        if i > 0 && text.punct(i - 1, b'(') {
                            let at = text.tokens[i].1.start;
                            text.edits
                                .push((at..at, format!("WITH {ROWS_MARK} AS (SELECT 1) ")));
                        } else if open.is_empty() && text.needs_as(i) {
                            let at = text.tokens[i].1.start;
                            text.edits.push((at..at, "AS ".into()));
                        }
                    } else if text.punct(i + 1, b'(') && open.is_empty() {
                        plain_rows = true;
                    }
                }
                if inserts
                    && !begun
                    && open.is_empty()
                    && text.word(i, "VALUE")
                    && text.punct(i + 1, b'(')
                    // The table, if not a keyword before its name.
                    && !text.any_word(i - 1, &["INSERT", "REPLACE", "INTO", "IGNORE"])
                    && !text.any_word(i - 1, &["LOW_PRIORITY", "HIGH_PRIORITY", "DELAYED"])
                {
                    let at = text.tokens[i].1.clone();
                    text.edits.push((at, "VALUES".into()));
                    begun = true;
                    plain_rows = true;
                }
                if plain_rows
                    && open.is_empty()
                    && text.word(i, "ROW")
                    && text.punct(i - 1, b',')
                    && text.punct(i + 1, b'(')
                {
                    return Err(text.syntax_error(i));
                }
                if text.word(i, "TABLE") {
                    if open.is_empty() {
                        table_at_top += 1;
                    }
                    let query = i == 0
                        || text.punct(i - 1, b'(')
                        || text.after_set_operator(i)
                        || (open.is_empty()
                            && ((inserts && !text.word(i - 1, "INTO"))
                                || (with && text.punct(i - 1, b')'))
                                || explains
                                || (creates && (table_at_top > 1 || text.word(i - 1, "AS")))));
                    if query {
                        begun |= own;
                        i = text.table_query(i, inserts)?;
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    if text.edits.is_empty() {
        return Ok(out);
    }
    // Some were found before others that stand further on.
    text.edits.sort_by_key(|(at, _)| at.start);
    let mut written = String::with_capacity(sql.len() + 32);
    let mut last = 0;
    for (at, with) in &text.edits {
        written.push_str(&sql[last..at.start]);
        written.push_str(with);
        last = at.end;
    }
    written.push_str(&sql[last..]);
    out.sql = Some(written);
    Ok(out)
}

/// What [`rewrite`] left for the tree: the hints are taken out of it, and
/// each `VALUES ROW(...)` that is a query becomes one.
pub(crate) fn finish(statements: &mut [Statement], rewritten: &Rewritten) -> Result<Extras> {
    let mut extras = Extras {
        hints: Vec::new(),
        calc_found_rows: rewritten.calc_found_rows,
        partitions: rewritten.partitions,
    };
    if rewritten.hints.is_none() && !rewritten.rows {
        return Ok(extras);
    }
    let mut forms = Forms::default();
    for statement in statements {
        // MySQL has no hints in a DELETE of one table without a list of them.
        if let Statement::Delete(delete) = &*statement {
            let (sqlparser::ast::FromTable::WithFromKeyword(from)
            | sqlparser::ast::FromTable::WithoutKeyword(from)) = &delete.from;
            let hinted = delete.tables.is_empty()
                && delete.using.is_none()
                && matches!(from.as_slice(), [only]
                    if matches!(&only.relation, TableFactor::Table { with_hints, .. }
                        if !with_hints.is_empty()));
            if let (true, Some(message)) = (hinted, &rewritten.hints) {
                return Err(Error::Parse(message.clone()));
            }
        }
        // An INSERT's own rows are its values, and no query.
        let own = match statement {
            Statement::Insert(insert) => match insert.source.as_mut().map(|s| s.body.as_mut()) {
                Some(SetExpr::Values(values)) => Some(std::mem::take(&mut values.rows)),
                _ => None,
            },
            _ => None,
        };
        let _ = statement.visit(&mut forms);
        if let Some(mut rows) = own {
            let _ = rows.visit(&mut forms);
            if let Statement::Insert(insert) = statement {
                if let Some(SetExpr::Values(values)) =
                    insert.source.as_mut().map(|s| s.body.as_mut())
                {
                    values.rows = rows;
                }
            }
        }
    }
    if let Some(error) = forms.error {
        return Err(error);
    }
    extras.hints = forms.hints;
    Ok(extras)
}

#[derive(Default)]
struct Forms {
    hints: Vec<IndexHint>,
    error: Option<Error>,
}

impl VisitorMut for Forms {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        let marked = query.with.as_ref().is_some_and(
            |with| matches!(with.cte_tables.as_slice(), [only] if only.alias.name.value == ROWS_MARK),
        );
        if marked {
            query.with = None;
        }
        match rows_as_queries(&mut query.body, false) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                self.error = Some(error);
                ControlFlow::Break(())
            }
        }
    }

    fn pre_visit_table_factor(&mut self, factor: &mut TableFactor) -> ControlFlow<()> {
        if let TableFactor::Table {
            name,
            alias,
            with_hints,
            ..
        } = factor
        {
            let ours = matches!(with_hints.first(),
                Some(Expr::Value(Value::SingleQuotedString(mark))) if mark == HINT_MARK);
            if ours {
                let indexes = std::mem::take(with_hints)
                    .into_iter()
                    .skip(1)
                    .filter_map(|e| match e {
                        Expr::Value(Value::SingleQuotedString(index)) => Some(index),
                        _ => None,
                    })
                    .collect();
                self.hints.push(IndexHint {
                    relation: name.clone(),
                    alias: alias.as_ref().map(|a| a.name.clone()),
                    indexes,
                });
            }
        }
        ControlFlow::Continue(())
    }
}

/// Each `VALUES ROW(...), ...` of a query's body as `SELECT ... UNION ALL
/// SELECT ...`. `operand`: `body` is one of a set operation's, whose own rows
/// are kept together.
fn rows_as_queries(body: &mut SetExpr, operand: bool) -> Result<()> {
    match body {
        SetExpr::SetOperation { left, right, .. } => {
            rows_as_queries(left, true)?;
            rows_as_queries(right, true)
        }
        SetExpr::Values(values) if values.explicit_row && !values.rows.is_empty() => {
            let rows = std::mem::take(&mut values.rows);
            let width = rows[0].len();
            for (at, row) in rows.iter().enumerate() {
                if row.is_empty() {
                    return Err(Error::Raised(
                        3942,
                        "Each row of a VALUES clause must have at least one column, unless \
                         when used as source in an INSERT statement."
                            .into(),
                    ));
                }
                if row.len() != width {
                    return Err(Error::Raised(
                        1136,
                        format!("Column count doesn't match value count at row {}", at + 1),
                    ));
                }
                let default = |e: &Expr| {
                    matches!(e, Expr::Identifier(name)
                        if name.quote_style.is_none() && name.value.eq_ignore_ascii_case("default"))
                };
                if row.iter().any(default) {
                    return Err(Error::Raised(
                        3943,
                        "A VALUES clause cannot use DEFAULT values, unless used as a source \
                         in an INSERT statement."
                            .into(),
                    ));
                }
            }
            let count = rows.len();
            let union = union_all(&mut rows.into_iter(), count);
            *body = if operand && count > 1 {
                SetExpr::Query(Box::new(query(union)))
            } else {
                union
            };
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The next `count` rows as one query, halved rather than chained: a list may
/// have more rows than a chain of UNIONs may be deep.
fn union_all(rows: &mut std::vec::IntoIter<Vec<Expr>>, count: usize) -> SetExpr {
    if count > 1 {
        let left = Box::new(union_all(rows, count / 2));
        let right = Box::new(union_all(rows, count - count / 2));
        return SetExpr::SetOperation {
            op: SetOperator::Union,
            set_quantifier: SetQuantifier::All,
            left,
            right,
        };
    }
    let row = rows.next().expect("`count` rows are left");
    let projection = row
        .into_iter()
        .enumerate()
        .map(|(column, expr)| SelectItem::ExprWithAlias {
            expr,
            alias: Ident::new(format!("column_{column}")),
        })
        .collect();
    SetExpr::Select(Box::new(select(projection)))
}

fn select(projection: Vec<SelectItem>) -> Select {
    Select {
        select_token: sqlparser::ast::helpers::attached_token::AttachedToken::empty(),
        distinct: None,
        top: None,
        top_before_distinct: false,
        projection,
        into: None,
        from: Vec::new(),
        lateral_views: Vec::new(),
        prewhere: None,
        selection: None,
        group_by: GroupByExpr::Expressions(Vec::new(), Vec::new()),
        cluster_by: Vec::new(),
        distribute_by: Vec::new(),
        sort_by: Vec::new(),
        having: None,
        named_window: Vec::new(),
        qualify: None,
        window_before_qualify: false,
        value_table_mode: None,
        connect_by: None,
    }
}

/// `SELECT * FROM table WHERE selection`.
pub(crate) fn select_all(table: TableWithJoins, selection: Option<Expr>) -> Select {
    let all = SelectItem::Wildcard(sqlparser::ast::WildcardAdditionalOptions::default());
    Select {
        from: vec![table],
        selection,
        ..select(vec![all])
    }
}

/// `body` as a query of its own.
pub(crate) fn query(body: SetExpr) -> Query {
    Query {
        with: None,
        body: Box::new(body),
        order_by: None,
        limit: None,
        limit_by: Vec::new(),
        offset: None,
        fetch: None,
        locks: Vec::new(),
        for_clause: None,
        settings: None,
        format_clause: None,
    }
}

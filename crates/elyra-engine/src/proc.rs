//! The language of stored-program bodies: declarations, `SET`, `IF`, `CASE`,
//! the loops, blocks, cursors, handlers, `SIGNAL`, `GET DIAGNOSTICS` and plain
//! SQL statements, parsed into [`ProcStmt`]s that `crate::procrun` runs.
//! Parameters and local variables are held in an environment and spliced into
//! expressions and SQL as literals.
//!
//! A body is read from its tokens. When a routine is created it has to be as
//! MySQL's grammar has it, and an error says where it is not, as MySQL's does;
//! a body stored by an earlier version, which was not checked, is read as
//! leniently as that version read it (see [`parse`]). The text of a plain SQL
//! statement is not parsed here: only what is certain to be wrong in one is
//! an error (see [`Parser::check_sql`]), since ElyraSQL does not parse every
//! statement MySQL does.

use std::collections::HashMap;

use elyra_core::{Error, Result, Value};
use serde::{Deserialize, Serialize};

use crate::diag::{Condition, Level};
use crate::signal::{GetDiagnostics, Signal, Stacked};
use crate::vartype::VarType;
use crate::{spanned_tokens, SpanTok};

/// Parameter passing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParamMode {
    In,
    Out,
    Inout,
}

/// A stored procedure: its parameters (name + mode, in order) and body text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcDef {
    pub params: Vec<(String, ParamMode)>,
    pub body: String,
}

/// Control-flow signal returned by executing a procedural statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flow {
    Normal,
    Leave(String),
    Iterate(String),
    /// An EXIT handler declared in the block at this depth fired: unwind to
    /// the end of that block (0, the procedure's own, ends the procedure).
    Exit(usize),
    /// `RETURN` ran: the function is done (see `procrun::Returns`).
    Return,
}

/// A condition a handler responds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cond {
    NotFound,
    SqlException,
    SqlWarning,
    SqlState(String),
    Code(u64),
    /// A condition declared by name (`DECLARE c CONDITION FOR ...`).
    Named(String),
}

impl Cond {
    /// The condition value, for comparing handlers of one block: `NOT FOUND`
    /// is SQLSTATE `02000`, as MySQL compares them.
    pub(crate) fn value(&self) -> Cond {
        match self {
            Cond::NotFound => Cond::SqlState("02000".into()),
            other => other.clone(),
        }
    }

    /// The SQLSTATE, of a condition that is one.
    pub(crate) fn sqlstate(&self) -> Option<[u8; 5]> {
        match self {
            Cond::SqlState(state) => state.as_bytes().try_into().ok(),
            _ => None,
        }
    }

    /// How closely this condition value names `raised`, or `None` when it
    /// does not: its error code before its SQLSTATE before its class.
    fn matches(&self, raised: &Condition) -> Option<Closeness> {
        let class = &raised.sqlstate[..2];
        match self {
            Cond::Code(code) => (*code == u64::from(raised.code)).then_some(Closeness::Code),
            Cond::SqlState(state) => {
                (state.as_bytes() == raised.sqlstate).then_some(Closeness::SqlState)
            }
            Cond::SqlWarning => {
                (class == b"01" || raised.level == Level::Warning).then_some(Closeness::Class)
            }
            Cond::NotFound => (class == b"02").then_some(Closeness::Class),
            Cond::SqlException => (raised.level == Level::Error
                && !matches!(class, b"00" | b"01" | b"02"))
            .then_some(Closeness::Class),
            // Resolved when its handler was declared.
            Cond::Named(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Closeness {
    Class,
    SqlState,
    Code,
}

/// The handler of `handlers` that takes `raised`, as MySQL picks it: in the
/// innermost block that has one for it, the one that names it most closely,
/// and of several as close the one declared first.
pub(crate) fn find_handler(handlers: &[Handler], raised: &Condition) -> Option<usize> {
    let mut found: Option<(usize, Closeness)> = None;
    for (i, handler) in handlers.iter().enumerate().rev() {
        if found.is_some_and(|(f, _)| handlers[f].depth != handler.depth) {
            break;
        }
        let close = handler.conds.iter().filter_map(|c| c.matches(raised)).max();
        if let Some(close) = close {
            // Backwards, so one as close is one declared earlier.
            if found.is_none_or(|(_, best)| close >= best) {
                found = Some((i, close));
            }
        }
    }
    found.map(|(i, _)| i)
}

/// What a handler does after running its action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerKind {
    Continue,
    Exit,
}

/// A declared condition handler.
#[derive(Debug, Clone)]
pub struct Handler {
    pub kind: HandlerKind,
    pub conds: Vec<Cond>,
    pub action: std::sync::Arc<ProcStmt>,
    /// The depth of the block it is declared in, once declared (0 for the
    /// procedure's own block).
    pub depth: usize,
}

impl Handler {
    /// This handler with every named condition replaced by what it was
    /// declared for; a name not declared matches nothing.
    pub fn resolved(&self, conditions: &HashMap<String, Cond>) -> Handler {
        let mut handler = self.clone();
        for cond in &mut handler.conds {
            if let Cond::Named(name) = cond {
                if let Some(value) = conditions.get(&name.to_ascii_lowercase()) {
                    *cond = value.clone();
                }
            }
        }
        handler
    }
}

/// An open cursor's materialized result set and read position.
pub struct Cursor {
    pub rows: Vec<Vec<Value>>,
    pub pos: usize,
}

/// Mutable procedure runtime context: declared cursors and handlers, and what
/// the `CALL` returns.
#[derive(Default)]
pub struct ProcCtx {
    pub cursor_defs: HashMap<String, String>,
    /// Declared conditions, by lowercased name.
    pub conditions: HashMap<String, Cond>,
    pub cursors: HashMap<String, Cursor>,
    pub handlers: Vec<Handler>,
    /// How many `BEGIN ... END` blocks deep the running statement is: 0 in
    /// the procedure's own.
    pub depth: usize,
    /// The result set of every `SELECT` the body ran, in order -- including
    /// those of nested `CALL`s -- which the `CALL` sends to the client, as
    /// MySQL does. Read when the `SELECT` runs, so later statements in the
    /// body cannot change them.
    pub results: Vec<(elyra_core::Schema, Vec<Vec<Value>>)>,
    /// Rows affected by the last statement the body ran (0 for a `SELECT`):
    /// what MySQL reports in the `CALL`'s final OK.
    pub last_affected: u64,
    /// The variables the running blocks' declarations hide, innermost
    /// last: put back at a block's end, and while a handler of an outer
    /// block runs, so that its action sees the variables of its own scope.
    pub shadowed: Vec<Shadowed>,
    /// The declared types of the variables and parameters, by name: a value
    /// set to one is converted to its type (see [`VarType::store`]). One
    /// without a type here keeps its values as they are.
    pub var_types: HashMap<String, VarType>,
    /// What each active handler of the procedure was activated with,
    /// innermost last.
    pub(crate) stacked: Vec<Stacked>,
}

/// A variable a block's `DECLARE` hides (see [`ProcCtx::shadowed`]).
pub struct Shadowed {
    /// The depth of the block that declares it.
    pub depth: usize,
    /// Its name, lowercased.
    pub name: String,
    /// The value of the variable it hides, or `None` when it hides none.
    pub hidden: Option<elyra_core::Value>,
    /// The declared type of the variable it hides, if known.
    pub hidden_type: Option<VarType>,
}

/// What a `SET` assigns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetTarget {
    /// `@name`
    User(String),
    /// A system variable, by its `@@` or its scope: the target as written.
    System(String),
    /// A bare name: a local variable or parameter, or else a system variable.
    Name(String),
    /// `NEW.col` in a trigger, by the column.
    New(String),
    /// Any other qualified name: a component's variable
    /// (`validate_password.policy`), or none at all.
    Qualified(String),
}

/// A parsed procedural statement.
#[derive(Debug, Clone)]
pub enum ProcStmt {
    Declare {
        name: String,
        default: Option<String>,
        /// Its type; `None` for one whose values are kept as they are (see
        /// [`VarType::parse`]).
        ty: Option<VarType>,
    },
    Set {
        target: SetTarget,
        expr: String,
    },
    /// `CASE [operand] WHEN ... THEN ... [ELSE ...] END CASE`
    Case {
        operand: Option<String>,
        whens: Vec<(String, Vec<ProcStmt>)>,
        els: Option<Vec<ProcStmt>>,
    },
    /// `SIGNAL` or `RESIGNAL`
    Signal(Box<Signal>),
    /// `GET DIAGNOSTICS`
    GetDiagnostics(Box<GetDiagnostics>),
    If {
        branches: Vec<(String, Vec<ProcStmt>)>,
        els: Option<Vec<ProcStmt>>,
    },
    While {
        label: Option<String>,
        cond: String,
        body: Vec<ProcStmt>,
    },
    Loop {
        label: Option<String>,
        body: Vec<ProcStmt>,
    },
    Repeat {
        label: Option<String>,
        body: Vec<ProcStmt>,
        until: String,
    },
    Leave(String),
    Iterate(String),
    /// `RETURN expression`, in a function
    Return(String),
    /// A nested `[label:] BEGIN ... END [label]` block, or a handler's.
    Block {
        label: Option<String>,
        body: Vec<ProcStmt>,
    },
    /// `DECLARE cur CURSOR FOR <select>`
    DeclareCursor {
        name: String,
        query: String,
    },
    /// `OPEN cur`
    OpenCursor(String),
    /// `FETCH cur INTO a, b`
    Fetch {
        cursor: String,
        vars: Vec<String>,
    },
    /// `CLOSE cur`
    CloseCursor(String),
    /// `DECLARE {CONTINUE|EXIT} HANDLER FOR <cond>[, ...] <action>`
    DeclareHandler(Handler),
    /// `DECLARE name CONDITION FOR {SQLSTATE [VALUE] 'xxxxx' | error_code}`
    DeclareCondition {
        name: String,
        value: Cond,
    },
    Sql(String),
}

/// Why a text could not be parsed.
#[derive(Debug)]
pub(crate) enum Fail {
    /// MySQL's grammar has nothing that goes on with what is at this byte.
    At(usize),
    Raise(Error),
}

impl Fail {
    /// The error, for a client that sent `sql`.
    pub(crate) fn into_error(self, sql: &str) -> Error {
        match self {
            Fail::At(at) => Error::Raised(1064, crate::sqllex::syntax_error_at(sql, at)),
            Fail::Raise(error) => error,
        }
    }
}

type Parsed<T> = std::result::Result<T, Fail>;

/// The tokens of a statement (see [`spanned_tokens`]), read from the front.
#[derive(Clone)]
pub(crate) struct Tokens<'a> {
    sql: &'a str,
    toks: std::rc::Rc<[(SpanTok, std::ops::Range<usize>)]>,
    pos: usize,
}

impl<'a> Tokens<'a> {
    pub(crate) fn new(sql: &'a str) -> Tokens<'a> {
        Tokens {
            sql,
            toks: spanned_tokens(sql).into(),
            pos: 0,
        }
    }

    /// The tokens from byte `at` on.
    pub(crate) fn at_byte(sql: &'a str, at: usize) -> Tokens<'a> {
        let mut t = Tokens::new(sql);
        t.pos = t.toks.partition_point(|(_, range)| range.start < at);
        t
    }

    /// Whether the token before the next is a `.`.
    pub(crate) fn follows_dot(&self) -> bool {
        self.previous() == Some(SpanTok::Punct(b'.'))
    }

    fn previous(&self) -> Option<SpanTok> {
        let before = self.pos.checked_sub(1)?;
        self.toks.get(before).map(|(kind, _)| *kind)
    }

    /// Whether the word before the next token is `SET`.
    pub(crate) fn follows_set(&self) -> bool {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.toks.get(i))
            .is_some_and(|(_, r)| self.sql[r.clone()].eq_ignore_ascii_case("set"))
    }

    fn get(&self, ahead: usize) -> Option<&(SpanTok, std::ops::Range<usize>)> {
        self.toks.get(self.pos.checked_add(ahead)?)
    }

    pub(crate) fn kind(&self, ahead: usize) -> Option<SpanTok> {
        self.get(ahead).map(|(kind, _)| *kind)
    }

    /// The text of the token `ahead`; empty past the last.
    pub(crate) fn text(&self, ahead: usize) -> &'a str {
        self.get(ahead)
            .map_or("", |(_, range)| &self.sql[range.clone()])
    }

    /// The token `ahead` when it is a word: a keyword, a plain name or a
    /// number.
    pub(crate) fn word(&self, ahead: usize) -> Option<&'a str> {
        (self.kind(ahead) == Some(SpanTok::Word)).then(|| self.text(ahead))
    }

    fn word_is(&self, ahead: usize, kw: &str) -> bool {
        self.word(ahead).is_some_and(|w| w.eq_ignore_ascii_case(kw))
    }

    pub(crate) fn is_word(&self, kw: &str) -> bool {
        self.word_is(0, kw)
    }

    pub(crate) fn take_word(&mut self, kw: &str) -> bool {
        let found = self.is_word(kw);
        if found {
            self.pos += 1;
        }
        found
    }

    pub(crate) fn is_punct(&self, byte: u8) -> bool {
        self.kind(0) == Some(SpanTok::Punct(byte))
    }

    pub(crate) fn take_punct(&mut self, byte: u8) -> bool {
        let found = self.is_punct(byte);
        if found {
            self.pos += 1;
        }
        found
    }

    pub(crate) fn expect_punct(&mut self, byte: u8) -> Parsed<()> {
        if self.take_punct(byte) {
            Ok(())
        } else {
            Err(Fail::At(self.at()))
        }
    }

    pub(crate) fn advance(&mut self, by: usize) {
        self.pos = (self.pos + by).min(self.toks.len());
    }

    /// The byte the next token starts at; the end of the text past the last.
    pub(crate) fn at(&self) -> usize {
        self.get(0).map_or(self.sql.len(), |(_, r)| r.start)
    }

    /// The byte the last token read ends at.
    fn end(&self) -> usize {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.toks.get(i))
            .map_or(0, |(_, r)| r.end)
    }

    /// Whether the token `ahead` starts where the one before it ends.
    pub(crate) fn adjacent(&self, ahead: usize) -> bool {
        match (
            (self.pos + ahead)
                .checked_sub(1)
                .and_then(|i| self.toks.get(i)),
            self.get(ahead),
        ) {
            (Some((_, before)), Some((_, token))) => before.end == token.start,
            _ => false,
        }
    }

    /// Whether anything stands between the last token read and the next.
    pub(crate) fn after_space(&self) -> bool {
        !self.adjacent(0)
    }

    fn eof(&self) -> bool {
        self.pos >= self.toks.len()
    }

    /// At a `;` or the end of the text.
    pub(crate) fn at_statement_end(&self) -> bool {
        self.eof() || self.is_punct(b';')
    }

    /// Nothing but `;` may follow.
    pub(crate) fn end_of_statement(&mut self) -> Parsed<()> {
        while self.take_punct(b';') {}
        if self.eof() {
            Ok(())
        } else {
            Err(Fail::At(self.at()))
        }
    }

    /// A name, plain or quoted, without its quotes.
    pub(crate) fn name(&mut self) -> Option<String> {
        let text = self.text(0);
        let name = match self.kind(0)? {
            SpanTok::Word => text.to_string(),
            SpanTok::Quoted => text
                .strip_prefix('`')
                .and_then(|t| t.strip_suffix('`'))
                .unwrap_or(text)
                .replace("``", "`"),
            _ => return None,
        };
        self.pos += 1;
        Some(name)
    }

    /// The value of a plain string token, with no escapes read: an SQLSTATE.
    pub(crate) fn string(&mut self) -> String {
        let text = self.text(0);
        self.pos += 1;
        let quote = text.chars().next().unwrap_or('\'');
        text.strip_prefix(quote)
            .map(|t| t.strip_suffix(quote).unwrap_or(t))
            .unwrap_or(text)
            .to_string()
    }

    /// A number literal, `12`, `1.5`, `.5` or `1e-3`, which is several
    /// tokens.
    pub(crate) fn take_number(&mut self) -> Option<String> {
        let start = self.at();
        let b = self.sql.as_bytes();
        let word = self.word(0).unwrap_or_default();
        let mut end = start;
        if word.starts_with("0x") || word.starts_with("0b") {
            end += word.len();
        } else {
            let digits = |mut i: usize| {
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                i
            };
            end = digits(end);
            if b.get(end) == Some(&b'.') {
                end = digits(end + 1);
            }
            if matches!(b.get(end), Some(b'e' | b'E')) {
                let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
                let exponent = digits(end + 1 + sign);
                if exponent > end + 1 + sign {
                    end = exponent;
                }
            }
        }
        while self.get(0).is_some_and(|(_, r)| r.start < end) {
            self.pos += 1;
        }
        // A word that goes on past the number (`12abc`) is no number.
        (end > start && self.end() == end).then(|| self.sql[start..end].to_string())
    }
}

/// The text of `sql` in `range` for a statement or an expression: comments
/// are dropped, a space in their place, but for `/*! ... */`, which is SQL
/// MySQL runs, and the hint `/*+ ... */`.
fn text_without_comments(sql: &str, range: std::ops::Range<usize>) -> String {
    let text = sql.get(range).unwrap_or_default().trim();
    if !(text.contains("/*") || text.contains("--") || text.contains('#')) {
        return text.to_string();
    }
    let cs: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < cs.len() {
        match quoted_or_comment(&cs, i) {
            Some((end, comment)) => {
                if comment {
                    out.push(' ');
                } else {
                    out.extend(&cs[i..end]);
                }
                i = end;
            }
            None => {
                out.push(cs[i]);
                i += 1;
            }
        }
    }
    out.trim().to_string()
}

/// The end (one past) of the string, quoted identifier or comment that starts
/// at `i`, and whether it is a comment to drop; `None` when none starts there.
///
/// As MySQL lexes them: a string in `'` or `"` takes a backslash escape
/// (`'a\';b'` is one string) and a doubled quote, a `` ` `` identifier only
/// the doubled quote; a comment is `#` or `-- ` to the end of the line, or
/// `/* ... */`. A `/*! ... */` is SQL MySQL runs and `/*+ ... */` a hint, so
/// those are kept, whole.
fn quoted_or_comment(cs: &[char], i: usize) -> Option<(usize, bool)> {
    let line_end = || {
        cs[i..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(cs.len(), |n| i + n)
    };
    match cs[i] {
        q @ ('\'' | '"' | '`') => {
            let mut j = i + 1;
            while j < cs.len() {
                let escaped = cs[j] == '\\' && q != '`';
                if escaped || (cs[j] == q && cs.get(j + 1) == Some(&q)) {
                    j += 2;
                } else if cs[j] == q {
                    return Some((j + 1, false));
                } else {
                    j += 1;
                }
            }
            Some((cs.len(), false))
        }
        '#' => Some((line_end(), true)),
        // As MySQL reads it: before a space, a control character or the end.
        '-' if cs.get(i + 1) == Some(&'-')
            && cs
                .get(i + 2)
                .is_none_or(|&c| c == ' ' || c.is_ascii_control()) =>
        {
            Some((line_end(), true))
        }
        '/' if cs.get(i + 1) == Some(&'*') => {
            let end = cs[i + 2..]
                .windows(2)
                .position(|w| w == ['*', '/'])
                .map_or(cs.len(), |n| i + 2 + n + 2);
            let kept = matches!(cs.get(i + 2), Some('!' | '+'));
            Some((end, !kept))
        }
        _ => None,
    }
}

/// How deep statements may be nested in one another. Running one is a few
/// calls deep for each, so the depth is bounded; no program written by hand
/// or by a tool comes near.
const MAX_NESTING: usize = 64;

/// The words a statement can start with, ElyraSQL's own included. MySQL has
/// no statement that starts with any other.
const STATEMENT_WORDS: &[&str] = &[
    "alter",
    "analyze",
    "backup",
    "begin",
    "binlog",
    "cache",
    "call",
    "case",
    "change",
    "check",
    "checksum",
    "clone",
    "close",
    "commit",
    "create",
    "deallocate",
    "declare",
    "delete",
    "desc",
    "describe",
    "do",
    "drop",
    "execute",
    "explain",
    "fetch",
    "flush",
    "get",
    "grant",
    "handler",
    "help",
    "if",
    "import",
    "insert",
    "install",
    "iterate",
    "kill",
    "leave",
    "load",
    "lock",
    "loop",
    "open",
    "optimize",
    "prepare",
    "purge",
    "refresh",
    "release",
    "rename",
    "repair",
    "repeat",
    "replace",
    "reset",
    "resignal",
    "restart",
    "restore",
    "return",
    "revoke",
    "rollback",
    "savepoint",
    "select",
    "set",
    "show",
    "shutdown",
    "signal",
    "start",
    "stop",
    "table",
    "truncate",
    "uninstall",
    "unlock",
    "update",
    "use",
    "values",
    "vacuum",
    "while",
    "with",
    "xa",
];

/// Reserved words no statement or expression can end with, and the ones that
/// start no statement, not even as the label of one.
const NEVER_LAST: &[&str] = &[
    "and", "as", "between", "by", "from", "group", "having", "in", "into", "join", "like", "limit",
    "not", "on", "or", "order", "select", "union", "where", "xor",
];

struct Parser<'a> {
    t: Tokens<'a>,
    /// Read as MySQL's grammar has it; otherwise as earlier versions read a
    /// body (see [`parse`]).
    strict: bool,
    /// The variables in scope, innermost block last, and whether each is of
    /// an integer type, when the types of a routine being created are
    /// checked. A stored one is read without: earlier versions took any type.
    types: Option<Vec<HashMap<String, bool>>>,
    depth: usize,
}

impl Parser<'_> {
    fn here<T>(&self) -> Parsed<T> {
        Err(Fail::At(self.t.at()))
    }

    fn slice(&self, range: std::ops::Range<usize>) -> String {
        text_without_comments(self.t.sql, range)
    }

    /// Whether the next token is the word `kw` as a keyword: not a column
    /// (`t.end`) nor a variable (`@end`).
    fn keyword(&self, kw: &str) -> bool {
        self.t.is_word(kw) && !self.is_part_of_name()
    }

    fn is_part_of_name(&self) -> bool {
        self.t.adjacent(0) && matches!(self.t.previous(), Some(SpanTok::Punct(b'.' | b'@')))
    }

    fn expect_word(&mut self, kw: &str) -> Parsed<()> {
        if self.t.take_word(kw) {
            Ok(())
        } else {
            self.here()
        }
    }

    /// The end of one statement among others.
    fn separator(&mut self) -> Parsed<()> {
        if self.t.take_punct(b';') || !self.strict {
            Ok(())
        } else {
            self.here()
        }
    }

    /// The statements of a branch or a loop, up to one of the words `until`,
    /// which is left. MySQL's grammar wants one at least.
    fn statements(&mut self, until: &[&str]) -> Parsed<Vec<ProcStmt>> {
        let mut out = Vec::new();
        loop {
            if !self.strict {
                while self.t.take_punct(b';') {}
            }
            let ends = self.t.eof() || until.iter().any(|kw| self.t.is_word(kw));
            if ends {
                if self.t.eof() || (self.strict && out.is_empty()) {
                    return self.here();
                }
                return Ok(out);
            }
            self.statement(&mut out)?;
            self.separator()?;
        }
    }

    /// The declarations and statements of a block up to its `END`, which is
    /// left -- or, `whole`, up to the end of the text.
    fn block_body(&mut self, whole: bool) -> Parsed<Vec<ProcStmt>> {
        if let Some(scopes) = &mut self.types {
            scopes.push(HashMap::new());
        }
        let body = self.block_statements(whole);
        if let Some(scopes) = &mut self.types {
            scopes.pop();
        }
        body
    }

    fn block_statements(&mut self, whole: bool) -> Parsed<Vec<ProcStmt>> {
        let mut out = Vec::new();
        let mut declarations = true;
        loop {
            if !self.strict {
                while self.t.take_punct(b';') {}
            }
            if self.t.eof() {
                return if whole { Ok(out) } else { self.here() };
            }
            if !whole && self.t.is_word("end") {
                return Ok(out);
            }
            if self.t.is_word("declare") && (declarations || !self.strict) {
                self.declaration(&mut out)?;
            } else {
                declarations = false;
                self.statement(&mut out)?;
            }
            if !(whole && self.t.eof()) {
                self.separator()?;
            }
        }
    }

    /// One statement; `SET a = 1, b = 2` is several.
    fn statement(&mut self, out: &mut Vec<ProcStmt>) -> Parsed<()> {
        if self.depth >= MAX_NESTING {
            return Err(Fail::Raise(Error::Query(format!(
                "a stored program's statements may be nested {MAX_NESTING} deep at most"
            ))));
        }
        self.depth += 1;
        let start = (self.t.pos, out.len());
        let mut parsed = self.statement_inner(out);
        if !self.strict && matches!(parsed, Err(Fail::At(_))) {
            // Left to fail when it is reached, as it did.
            if ["signal", "resignal", "get", "open", "close", "fetch", "set"]
                .iter()
                .any(|kw| {
                    self.t
                        .toks
                        .get(start.0)
                        .is_some_and(|(_, r)| self.t.sql[r.clone()].eq_ignore_ascii_case(kw))
                })
            {
                self.t.pos = start.0;
                out.truncate(start.1);
                parsed = self.sql().map(|sql| out.push(ProcStmt::Sql(sql)));
            }
        }
        self.depth -= 1;
        parsed
    }

    fn statement_inner(&mut self, out: &mut Vec<ProcStmt>) -> Parsed<()> {
        // `label: BEGIN|LOOP|WHILE|REPEAT ...`
        let labelled = matches!(self.t.kind(0), Some(SpanTok::Word | SpanTok::Quoted))
            && self.t.kind(1) == Some(SpanTok::Punct(b':'))
            && self.t.kind(2) != Some(SpanTok::Punct(b'='));
        let opens = |t: &Tokens<'_>, ahead: usize| {
            ["begin", "loop", "while", "repeat"]
                .iter()
                .any(|kw| t.word_is(ahead, kw))
        };
        let mut label = None;
        if labelled && opens(&self.t, 2) {
            label = self.t.name();
            self.t.advance(1);
        } else if labelled && self.strict {
            self.t.advance(2);
            return self.here();
        }
        let word = self.t.word(0).unwrap_or_default().to_ascii_lowercase();
        match word.as_str() {
            "begin" => {
                self.t.advance(1);
                let body = self.block_body(false)?;
                self.t.advance(1);
                self.end_label(&label)?;
                out.push(ProcStmt::Block { label, body });
            }
            "loop" => {
                self.t.advance(1);
                let body = self.statements(&["end"])?;
                self.closing(&["end", "loop"], &label)?;
                out.push(ProcStmt::Loop { label, body });
            }
            "while" => {
                self.t.advance(1);
                let cond = self.expression(&["do"])?;
                self.t.advance(1);
                let body = self.statements(&["end"])?;
                self.closing(&["end", "while"], &label)?;
                out.push(ProcStmt::While { label, cond, body });
            }
            "repeat" => {
                self.t.advance(1);
                let body = self.statements(&["until"])?;
                self.t.advance(1);
                let until = self.expression(&["end"])?;
                self.closing(&["end", "repeat"], &label)?;
                out.push(ProcStmt::Repeat { label, body, until });
            }
            "if" => {
                let mut branches = Vec::new();
                let mut els = None;
                loop {
                    // IF or ELSEIF
                    self.t.advance(1);
                    let cond = self.expression(&["then"])?;
                    self.t.advance(1);
                    let body = self.statements(&["elseif", "else", "end"])?;
                    branches.push((cond, body));
                    if !self.t.is_word("elseif") {
                        break;
                    }
                }
                if self.t.take_word("else") {
                    els = Some(self.statements(&["end"])?);
                }
                self.closing(&["end", "if"], &None)?;
                out.push(ProcStmt::If { branches, els });
            }
            "case" => {
                self.t.advance(1);
                let operand = match self.t.is_word("when") {
                    true => None,
                    false => Some(self.expression(&["when"])?),
                };
                let mut whens = Vec::new();
                let mut els = None;
                while self.t.take_word("when") {
                    let when = self.expression(&["then"])?;
                    self.t.advance(1);
                    whens.push((when, self.statements(&["when", "else", "end"])?));
                }
                if self.t.take_word("else") {
                    els = Some(self.statements(&["end"])?);
                }
                self.closing(&["end", "case"], &None)?;
                out.push(ProcStmt::Case {
                    operand,
                    whens,
                    els,
                });
            }
            "leave" | "iterate" => {
                self.t.advance(1);
                let Some(target) = self.t.name() else {
                    return self.here();
                };
                out.push(match word.as_str() {
                    "leave" => ProcStmt::Leave(target),
                    _ => ProcStmt::Iterate(target),
                });
            }
            "return" => {
                self.t.advance(1);
                let (first, start) = (self.t.pos, self.t.at());
                while !self.t.at_statement_end() {
                    self.t.advance(1);
                }
                if self.t.pos == first {
                    return self.here();
                }
                self.check_end(first, false)?;
                out.push(ProcStmt::Return(self.slice(start..self.t.end())));
            }
            "open" => {
                self.t.advance(1);
                let name = self.cursor_name()?;
                out.push(ProcStmt::OpenCursor(name));
            }
            "close" => {
                self.t.advance(1);
                let name = self.cursor_name()?;
                out.push(ProcStmt::CloseCursor(name));
            }
            "fetch" => {
                self.t.advance(1);
                if self.t.is_word("next") && self.t.word_is(1, "from") {
                    self.t.advance(1);
                }
                self.t.take_word("from");
                let Some(cursor) = self.t.name() else {
                    return self.here();
                };
                self.expect_word("into")?;
                let mut vars = Vec::new();
                loop {
                    // A user variable is no target in MySQL; an older body
                    // that has one reads into a local of the name.
                    if !self.strict {
                        self.t.take_punct(b'@');
                    }
                    let Some(var) = self.t.name() else {
                        return self.here();
                    };
                    vars.push(var);
                    if !self.t.take_punct(b',') {
                        break;
                    }
                }
                self.end_of_simple()?;
                out.push(ProcStmt::Fetch { cursor, vars });
            }
            "set" if !self.sets_no_variable() => self.set(out)?,
            "signal" | "resignal" => {
                let signal = Signal::parse(&mut self.t)?;
                self.end_of_simple()?;
                out.push(ProcStmt::Signal(Box::new(signal)));
            }
            "get" if crate::signal::is_get_diagnostics("get", self.t.text(1)) => {
                let get = GetDiagnostics::parse(&mut self.t)?;
                self.end_of_simple()?;
                out.push(ProcStmt::GetDiagnostics(Box::new(get)));
            }
            "declare" if self.strict => return self.here(),
            "declare" => self.declaration(out)?,
            _ => {
                let sql = self.sql()?;
                out.push(ProcStmt::Sql(sql));
            }
        }
        Ok(())
    }

    /// A statement read to its last token is followed by nothing.
    fn end_of_simple(&self) -> Parsed<()> {
        if self.t.at_statement_end() {
            Ok(())
        } else {
            self.here()
        }
    }

    fn cursor_name(&mut self) -> Parsed<String> {
        let Some(name) = self.t.name() else {
            return self.here();
        };
        self.end_of_simple()?;
        Ok(name)
    }

    /// `END LOOP [label]` and the like.
    fn closing(&mut self, words: &[&str], label: &Option<String>) -> Parsed<()> {
        for word in words {
            self.expect_word(word)?;
        }
        // IF and CASE have no label, and none after their END.
        if matches!(words, [_, "if" | "case"]) {
            return Ok(());
        }
        self.end_label(label)
    }

    /// The label after an `END`, if any, has to be the block's or loop's:
    /// MySQL's 1310 otherwise.
    fn end_label(&mut self, label: &Option<String>) -> Parsed<()> {
        if !matches!(self.t.kind(0), Some(SpanTok::Word | SpanTok::Quoted)) {
            return Ok(());
        }
        let (before, start) = (self.t.pos, self.t.at());
        let end = self.t.name().unwrap_or_default();
        if label
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(&end))
        {
            return Ok(());
        }
        // `END END`: a keyword is no label -- and in a body of an earlier
        // version, what follows an `END` without its `;`.
        let word = end.to_ascii_lowercase();
        let keyword = ["end", "else", "elseif", "until", "when"].contains(&word.as_str())
            || STATEMENT_WORDS.contains(&word.as_str());
        if keyword && self.strict {
            return Err(Fail::At(start));
        }
        if keyword {
            self.t.pos = before;
            return Ok(());
        }
        Err(Fail::Raise(Error::Raised(
            1310,
            format!("End-label {end} without match"),
        )))
    }

    /// An expression up to one of the keywords `until`, which is left: not
    /// one inside parentheses or a CASE expression.
    fn expression(&mut self, until: &[&str]) -> Parsed<String> {
        let first = self.t.pos;
        let start = self.t.at();
        let (mut parens, mut cases) = (0usize, 0usize);
        loop {
            if self.t.at_statement_end() {
                return self.here();
            }
            if parens == 0 && cases == 0 && until.iter().any(|kw| self.keyword(kw)) {
                if self.t.pos == first {
                    return self.here();
                }
                self.check_end(first, false)?;
                return Ok(self.slice(start..self.t.end()));
            }
            if self.keyword("case") {
                cases += 1;
            } else if self.keyword("end") {
                if cases == 0 && self.strict {
                    return self.here();
                }
                cases = cases.saturating_sub(1);
            } else if self.t.is_punct(b'(') {
                parens += 1;
            } else if self.t.is_punct(b')') {
                if parens == 0 && self.strict {
                    return self.here();
                }
                parens = parens.saturating_sub(1);
            }
            self.t.advance(1);
        }
    }

    /// The text of an SQL statement, up to its `;`.
    fn sql(&mut self) -> Parsed<String> {
        let first = self.t.pos;
        let start = self.t.at();
        let mut cases = 0usize;
        while !self.t.at_statement_end() {
            // Earlier versions ended a statement at a block's keyword too.
            if !self.strict {
                let case = self.keyword("case");
                let end = self.keyword("end");
                if cases == 0
                    && self.t.pos > first
                    && (end
                        || ["else", "elseif", "until"]
                            .iter()
                            .any(|kw| self.keyword(kw)))
                {
                    break;
                }
                if case {
                    cases += 1;
                } else if end {
                    cases = cases.saturating_sub(1);
                }
            }
            self.t.advance(1);
        }
        if self.strict {
            self.check_sql(first)?;
        } else if self.t.pos == first {
            return self.here();
        }
        self.check_limits(start..self.t.end())?;
        Ok(self.slice(start..self.t.end()))
    }

    /// A variable that is a `LIMIT` operand in the text in `range` has to be
    /// of an integer type, as in MySQL.
    fn check_limits(&self, range: std::ops::Range<usize>) -> Parsed<()> {
        let Some(scopes) = &self.types else {
            return Ok(());
        };
        let text = &self.t.sql[range.clone()];
        // The offsets are those of the text with such a comment opened.
        if text.contains("/*!") {
            return Ok(());
        }
        for at in crate::sqllex::limit_operand_names(text) {
            let end = text[at..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .map_or(text.len(), |length| at + length);
            let name = &text[at..end];
            let integer = scopes
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name.to_ascii_lowercase()));
            if integer == Some(&false) {
                return Err(Fail::Raise(Error::Raised(
                    1064,
                    crate::sqllex::error_at(
                        self.t.sql,
                        range.start + at,
                        &format!("The variable \"{name}\" has a non-integer based type"),
                    ),
                )));
            }
        }
        Ok(())
    }

    /// Refuse what is certain not to be a statement of MySQL's in the tokens
    /// from `first` on: a first word no statement has, parentheses that do
    /// not match, a string without its end, and an end where the grammar has
    /// to go on. Anything else is taken, though ElyraSQL may not run it: a
    /// dump may define routines with statements ElyraSQL does not have.
    fn check_sql(&self, first: usize) -> Parsed<()> {
        let at = |i: usize| {
            Fail::At(
                self.t
                    .toks
                    .get(i)
                    .map_or(self.t.sql.len(), |(_, r)| r.start),
            )
        };
        let Some((kind, range)) = self.t.toks.get(first) else {
            return Err(at(first));
        };
        match kind {
            SpanTok::Word => {
                let word = self.t.sql[range.clone()].to_ascii_lowercase();
                let number = word.starts_with(|c: char| c.is_ascii_digit());
                if number || NEVER_LAST.contains(&word.as_str()) && word != "select" {
                    return Err(at(first));
                }
                if !STATEMENT_WORDS.contains(&word.as_str()) {
                    // It may be the label of a statement, for the grammar:
                    // what follows it is what cannot be.
                    let keyword =
                        ["then", "else", "elseif", "end", "when", "until"].contains(&word.as_str());
                    return Err(at(if keyword { first } else { first + 1 }));
                }
            }
            SpanTok::Quoted => return Err(at(first + 1)),
            // `(SELECT ...) UNION ...`
            SpanTok::Punct(b'(') => {}
            _ => return Err(at(first)),
        }
        self.check_end(first, true)
    }

    /// The part of [`check_sql`](Self::check_sql) that holds for an
    /// expression too: the tokens from `first` up to the next one.
    fn check_end(&self, first: usize, statement: bool) -> Parsed<()> {
        if !self.strict {
            return Ok(());
        }
        let mut open = 0usize;
        for (kind, range) in &self.t.toks[first..self.t.pos] {
            match kind {
                SpanTok::Punct(b'(') => open += 1,
                SpanTok::Punct(b')') => {
                    open = open.checked_sub(1).ok_or(Fail::At(range.start))?;
                }
                SpanTok::Str | SpanTok::Quoted if !is_closed(&self.t.sql[range.clone()]) => {
                    return Err(Fail::At(range.start));
                }
                _ => {}
            }
        }
        if open > 0 {
            return self.here();
        }
        let Some((kind, range)) = self.t.toks[first..self.t.pos].last() else {
            return self.here();
        };
        let named = self.t.pos >= first + 2
            && matches!(
                self.t.toks[self.t.pos - 2],
                (SpanTok::Punct(b'.' | b'@'), _)
            );
        let unfinished = match kind {
            SpanTok::Word => {
                let word = self.t.sql[range.clone()].to_ascii_lowercase();
                !named && NEVER_LAST.contains(&word.as_str()) && (statement || word != "select")
            }
            SpanTok::Punct(b'+' | b'-' | b'/' | b'%' | b',' | b'=' | b'<' | b'>' | b'|' | b'&') => {
                true
            }
            _ => false,
        };
        if unfinished {
            return self.here();
        }
        if !statement {
            self.check_limits(self.t.toks[first].1.start..self.t.end())?;
        }
        Ok(())
    }

    /// Whether the `SET` here assigns no variable: `SET NAMES`, `SET
    /// TRANSACTION` and the rest are SQL statements like any other.
    fn sets_no_variable(&self) -> bool {
        let other = |ahead: usize| {
            [
                "names",
                "character",
                "charset",
                "transaction",
                "password",
                "role",
                "default",
                "resource",
            ]
            .iter()
            .any(|kw| self.t.word_is(ahead, kw))
                && !matches!(
                    self.t.kind(ahead + 1),
                    Some(SpanTok::Punct(b'=' | b':' | b'.'))
                )
        };
        let scoped = ["session", "global", "local"]
            .iter()
            .any(|kw| self.t.word_is(1, kw));
        // `SET PASSWORD = '...'` too: there is no such variable.
        self.t.word_is(1, "password") || other(1) || (scoped && self.t.word_is(2, "transaction"))
    }

    /// `SET target = expression [, ...]`, each its own statement: they run
    /// in turn, as in MySQL.
    fn set(&mut self, out: &mut Vec<ProcStmt>) -> Parsed<()> {
        self.t.advance(1);
        loop {
            let target = self.set_target()?;
            // `=` or `:=`
            if self.t.is_punct(b':') && self.t.kind(1) == Some(SpanTok::Punct(b'=')) {
                self.t.advance(1);
            }
            if !self.t.take_punct(b'=') {
                return self.here();
            }
            let first = self.t.pos;
            let start = self.t.at();
            let (mut parens, mut cases) = (0usize, 0usize);
            while !self.t.at_statement_end() {
                if self.t.is_punct(b',') && parens == 0 {
                    break;
                }
                if !self.strict
                    && parens == 0
                    && cases == 0
                    && ["end", "else", "elseif", "until"]
                        .iter()
                        .any(|kw| self.keyword(kw))
                {
                    break;
                }
                if self.keyword("case") {
                    cases += 1;
                } else if self.keyword("end") {
                    cases = cases.saturating_sub(1);
                } else if self.t.is_punct(b'(') {
                    parens += 1;
                } else if self.t.is_punct(b')') {
                    parens = parens.saturating_sub(1);
                }
                self.t.advance(1);
            }
            if self.t.pos == first {
                return self.here();
            }
            // `SET x = ON` is a value of a system variable.
            let last_on = self.t.pos == first + 1
                && self.t.sql[start..self.t.end()].eq_ignore_ascii_case("on");
            if !last_on {
                self.check_end(first, false)?;
            }
            out.push(ProcStmt::Set {
                target,
                expr: self.slice(start..self.t.end()),
            });
            if !self.t.take_punct(b',') {
                return Ok(());
            }
        }
    }

    fn set_target(&mut self) -> Parsed<SetTarget> {
        let start = self.t.at();
        if self.t.is_punct(b'@') {
            return match crate::signal::Operand::parse(&mut self.t)? {
                crate::signal::Operand::User(name) => Ok(SetTarget::User(name)),
                _ => Ok(SetTarget::System(self.slice(start..self.t.end()))),
            };
        }
        let scope = ["session", "global", "local", "persist", "persist_only"]
            .iter()
            .any(|kw| self.t.is_word(kw))
            && matches!(self.t.kind(1), Some(SpanTok::Word | SpanTok::Quoted));
        if scope {
            self.t.advance(1);
        }
        let Some(first) = self.t.name() else {
            return self.here();
        };
        let mut names = vec![first];
        while self.t.take_punct(b'.') {
            let Some(name) = self.t.name() else {
                return self.here();
            };
            names.push(name);
        }
        if scope {
            return Ok(SetTarget::System(self.slice(start..self.t.end())));
        }
        Ok(match names.as_slice() {
            [name] => SetTarget::Name(name.clone()),
            [new, column] if new.eq_ignore_ascii_case("new") => SetTarget::New(column.clone()),
            _ => SetTarget::Qualified(names.join(".")),
        })
    }

    /// `DECLARE ...`
    fn declaration(&mut self, out: &mut Vec<ProcStmt>) -> Parsed<()> {
        self.t.advance(1);
        if self.t.word_is(1, "handler") {
            return self.handler(out);
        }
        if self.t.is_word("cursor") && self.t.word_is(1, "for") {
            if self.strict {
                return self.here();
            }
            return Err(Fail::Raise(Error::Parse(
                "DECLARE ... CURSOR needs a cursor name".into(),
            )));
        }
        let Some(name) = self.t.name() else {
            return self.here();
        };
        if self.t.is_word("cursor") {
            self.t.advance(1);
            if !self.t.take_word("for") && self.strict {
                return self.here();
            }
            if self.strict
                && !self.t.is_punct(b'(')
                && !["select", "with", "table", "values"]
                    .iter()
                    .any(|kw| self.t.is_word(kw))
            {
                return self.here();
            }
            let query = self.sql()?;
            out.push(ProcStmt::DeclareCursor { name, query });
            return Ok(());
        }
        if self.t.is_word("condition") {
            self.t.advance(1);
            self.expect_word("for")?;
            let start = self.t.at();
            let value = self.condition_value()?;
            if !matches!(value, Cond::SqlState(_) | Cond::Code(_)) {
                return Err(Fail::At(start));
            }
            out.push(ProcStmt::DeclareCondition { name, value });
            return Ok(());
        }
        let mut names = vec![name];
        while self.t.take_punct(b',') {
            let Some(name) = self.t.name() else {
                return self.here();
            };
            names.push(name);
        }
        // The type, then any DEFAULT.
        if self.t.kind(0) != Some(SpanTok::Word) && self.strict {
            return self.here();
        }
        let ty = if self.types.is_some() {
            let ty = VarType::parse(&mut self.t)?;
            if !self.t.at_statement_end() && !self.t.is_word("default") {
                return self.here();
            }
            ty
        } else {
            let ty = VarType::parse(&mut self.t.clone()).ok().flatten();
            let mut parens = 0usize;
            while !self.t.at_statement_end() && !(parens == 0 && self.t.is_word("default")) {
                if self.t.is_punct(b'(') {
                    parens += 1;
                } else if self.t.is_punct(b')') {
                    parens = parens.saturating_sub(1);
                }
                self.t.advance(1);
            }
            ty
        };
        let default = if self.t.take_word("default") {
            let first = self.t.pos;
            let start = self.t.at();
            while !self.t.at_statement_end() {
                self.t.advance(1);
            }
            if self.t.pos == first {
                return self.here();
            }
            self.check_end(first, false)?;
            Some(self.slice(start..self.t.end()))
        } else {
            None
        };
        for name in names {
            if let Some(scope) = self.types.as_mut().and_then(|scopes| scopes.last_mut()) {
                let integer = ty.as_ref().is_some_and(VarType::is_integer);
                scope.insert(name.to_ascii_lowercase(), integer);
            }
            out.push(ProcStmt::Declare {
                name,
                default: default.clone(),
                ty: ty.clone(),
            });
        }
        Ok(())
    }

    /// `CONTINUE|EXIT HANDLER FOR condition [, ...] statement`
    fn handler(&mut self, out: &mut Vec<ProcStmt>) -> Parsed<()> {
        let kind = if self.t.is_word("exit") {
            HandlerKind::Exit
        } else if self.t.is_word("continue") {
            HandlerKind::Continue
        } else if self.t.is_word("undo") {
            return Err(Fail::Raise(Error::Unsupported("UNDO HANDLER".into())));
        } else {
            return self.here();
        };
        self.t.advance(2);
        self.expect_word("for")?;
        let mut conds = Vec::new();
        loop {
            conds.push(self.condition_value()?);
            if !self.t.take_punct(b',') {
                break;
            }
        }
        let mut action = Vec::new();
        if self.t.at_statement_end() {
            return self.here();
        }
        self.statement(&mut action)?;
        out.push(ProcStmt::DeclareHandler(Handler {
            kind,
            conds,
            action: std::sync::Arc::new(one_statement(action)),
            depth: 0,
        }));
        Ok(())
    }

    /// `SQLSTATE [VALUE] 'xxxxx'`, an error code, `SQLWARNING`, `NOT FOUND`,
    /// `SQLEXCEPTION` or a declared condition's name.
    fn condition_value(&mut self) -> Parsed<Cond> {
        if self.t.take_word("sqlstate") {
            self.t.take_word("value");
            if self.t.kind(0) != Some(SpanTok::Str) {
                return self.here();
            }
            return Ok(Cond::SqlState(self.t.string()));
        }
        if self.t.take_word("sqlwarning") {
            return Ok(Cond::SqlWarning);
        }
        if self.t.take_word("sqlexception") {
            return Ok(Cond::SqlException);
        }
        if self.t.is_word("not") && self.t.word_is(1, "found") {
            self.t.advance(2);
            return Ok(Cond::NotFound);
        }
        if let Some(word) = self.t.word(0) {
            if word.starts_with(|c: char| c.is_ascii_digit()) {
                let Ok(code) = word.parse() else {
                    return self.here();
                };
                self.t.advance(1);
                return Ok(Cond::Code(code));
            }
        }
        match self.t.name() {
            Some(name) => Ok(Cond::Named(name)),
            None => self.here(),
        }
    }
}

/// Whether a quoted token has its closing quote.
fn is_closed(text: &str) -> bool {
    let cs: Vec<char> = text.chars().collect();
    let Some(&quote) = cs.first() else {
        return false;
    };
    let mut i = 1;
    while i < cs.len() {
        let escape = cs[i] == '\\' && quote != '`';
        if escape || (cs[i] == quote && cs.get(i + 1) == Some(&quote)) {
            i += 2;
        } else if cs[i] == quote {
            return i + 1 == cs.len();
        } else {
            i += 1;
        }
    }
    false
}

/// `stmts` as one statement, for where the grammar has one: several
/// assignments of a `SET` in a block of their own.
fn one_statement(mut stmts: Vec<ProcStmt>) -> ProcStmt {
    if stmts.len() == 1 {
        return stmts.remove(0);
    }
    ProcStmt::Block {
        label: None,
        body: stmts,
    }
}

/// Parse a stored body -- the text of a block between its `BEGIN` and `END`,
/// or one statement -- into its statements.
///
/// One that MySQL's grammar has is read as that. Any other was stored by an
/// earlier version, which did not check it, and is read as that version did:
/// a `;` may be missing before a block's keyword, a block may be empty, and
/// a statement that is none fails when it is reached.
pub fn parse(body: &str) -> Result<Vec<ProcStmt>> {
    let parser = |strict| Parser {
        t: Tokens::new(body),
        strict,
        types: None,
        depth: 0,
    };
    parser(true).block_body(true).or_else(|_| {
        parser(false)
            .block_body(true)
            .map_err(|fail| fail.into_error(body))
    })
}

/// A routine's body, read from the statement that creates it.
pub(crate) struct Body {
    /// The label of its block, which LEAVE may name.
    pub(crate) label: Option<String>,
    pub(crate) statements: Vec<ProcStmt>,
    /// What is stored of it: the text between BEGIN and END, or the whole
    /// of any other statement.
    pub(crate) stored: std::ops::Range<usize>,
    /// The byte its last token ends at.
    pub(crate) end: usize,
}

/// Parse the body that starts at byte `start` of `sql`, the statement that
/// creates a routine with `params`: one statement, a block or any other, as
/// MySQL's grammar has it.
pub(crate) fn parse_body(
    sql: &str,
    start: usize,
    params: &[Parameter],
) -> std::result::Result<Body, Fail> {
    let params = params
        .iter()
        .map(|p| {
            (
                p.name.clone(),
                p.ty.as_ref().is_some_and(VarType::is_integer),
            )
        })
        .collect();
    body_of(Tokens::at_byte(sql, start), Some(vec![params]))
}

/// Parse a stored body whose block's `BEGIN` and `END` are stored too, as
/// [`parse_body`] does but for the types: an earlier version took any.
pub(crate) fn parse_stored_body(sql: &str) -> std::result::Result<Body, Fail> {
    body_of(Tokens::new(sql), None)
}

/// A routine's parameter.
#[derive(Debug, Clone)]
pub(crate) struct Parameter {
    /// Lowercased.
    pub(crate) name: String,
    pub(crate) mode: ParamMode,
    pub(crate) ty: Option<VarType>,
    /// The type as written.
    pub(crate) text: String,
}

impl Parameter {
    /// The parameters of a routine being created: `(`, which is next, up to
    /// and with its `)`.
    pub(crate) fn parse_all(t: &mut Tokens<'_>) -> std::result::Result<Vec<Parameter>, Fail> {
        let mut params = Vec::new();
        t.expect_punct(b'(')?;
        if t.take_punct(b')') {
            return Ok(params);
        }
        loop {
            let (name, mode) = Parameter::name(t).ok_or_else(|| Fail::At(t.at()))?;
            // One without a type is what SHOW CREATE PROCEDURE has for a
            // routine of a version that did not keep them: a dump of it loads.
            let Typed { text, ty } = match t.is_punct(b',') || t.is_punct(b')') {
                true => Typed::default(),
                false => Typed::parse(t)?,
            };
            params.push(Parameter {
                name,
                mode,
                ty,
                text,
            });
            if !t.take_punct(b',') {
                break;
            }
        }
        t.expect_punct(b')')?;
        Ok(params)
    }

    /// `[IN|OUT|INOUT] name`
    fn name(t: &mut Tokens<'_>) -> Option<(String, ParamMode)> {
        let named = matches!(t.kind(1), Some(SpanTok::Word | SpanTok::Quoted));
        let mode = match t.word(0).filter(|_| named) {
            Some(w) if w.eq_ignore_ascii_case("in") => Some(ParamMode::In),
            Some(w) if w.eq_ignore_ascii_case("out") => Some(ParamMode::Out),
            Some(w) if w.eq_ignore_ascii_case("inout") => Some(ParamMode::Inout),
            _ => None,
        };
        if mode.is_some() {
            t.advance(1);
        }
        let name = t.name()?.to_ascii_lowercase();
        Some((name, mode.unwrap_or(ParamMode::In)))
    }

    /// The parameters in the list that starts `definition` (at its first
    /// `(`), of a routine any version stored: a type that is none is `None`.
    pub(crate) fn stored(definition: &str) -> Vec<Parameter> {
        let Some(open) = definition.find('(') else {
            return Vec::new();
        };
        let Some(close) = crate::sqllex::matching_paren_end(definition, open) else {
            return Vec::new();
        };
        // The commas between parameters only: a type such as
        // `DECIMAL(10,2)` has its own.
        crate::sqllex::split_top_level(&definition[open + 1..close - 1], ',')
            .iter()
            .filter_map(|p| {
                let mut t = Tokens::new(p);
                let (name, mode) = Parameter::name(&mut t)?;
                let text = text_without_comments(t.sql, t.at()..t.sql.len());
                let ty = VarType::parse(&mut t).ok().flatten();
                Some(Parameter {
                    name,
                    mode,
                    ty,
                    text,
                })
            })
            .collect()
    }
}

fn body_of(
    t: Tokens<'_>,
    types: Option<Vec<HashMap<String, bool>>>,
) -> std::result::Result<Body, Fail> {
    let first = t.at();
    let mut parser = Parser {
        t,
        strict: true,
        types,
        depth: 0,
    };
    if parser.t.eof() {
        return parser.here();
    }
    let mut statements = Vec::new();
    parser.statement(&mut statements)?;
    let sql = parser.t.sql;
    let end = parser.t.end();
    if let [ProcStmt::Block { .. }] = statements.as_slice() {
        let toks = &parser.t.toks[..parser.t.pos];
        let word = |kw: &str, (kind, range): &(SpanTok, std::ops::Range<usize>)| {
            *kind == SpanTok::Word && sql[range.clone()].eq_ignore_ascii_case(kw)
        };
        let begin = toks
            .iter()
            .position(|tok| tok.1.start >= first && word("begin", tok));
        let close = toks.iter().rposition(|tok| word("end", tok));
        if let (Some(begin), Some(close), Some(ProcStmt::Block { label, body })) =
            (begin, close, statements.pop())
        {
            return Ok(Body {
                label,
                statements: body,
                stored: toks[begin].1.end..toks[close].1.start,
                end,
            });
        }
    }
    Ok(Body {
        label: None,
        statements,
        stored: first..end,
        end,
    })
}

/// What a `CREATE PROCEDURE` says between its parameters and its body.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Characteristics {
    /// The COMMENT, as written: a string literal.
    pub(crate) comment: Option<String>,
    /// `CONTAINS SQL` when none is given.
    pub(crate) data_access: Option<&'static str>,
    pub(crate) deterministic: bool,
    /// The byte `[NOT] DETERMINISTIC` is at, when it is said.
    pub(crate) determinism: Option<usize>,
    /// `SQL SECURITY INVOKER`, or `DEFINER`; `None` when neither is said,
    /// which is `DEFINER`.
    pub(crate) invoker: Option<bool>,
    /// `LANGUAGE name`
    pub(crate) language: Option<String>,
}

impl Characteristics {
    /// Those `t` is at, up to the body.
    pub(crate) fn parse(t: &mut Tokens<'_>) -> std::result::Result<Characteristics, Fail> {
        const ACCESS: [(&[&str], &str); 4] = [
            (&["contains", "sql"], "CONTAINS SQL"),
            (&["no", "sql"], "NO SQL"),
            (&["reads", "sql", "data"], "READS SQL DATA"),
            (&["modifies", "sql", "data"], "MODIFIES SQL DATA"),
        ];
        let mut found = Characteristics::default();
        loop {
            let words = |t: &Tokens<'_>, words: &[&str]| {
                words.iter().enumerate().all(|(i, kw)| t.word_is(i, kw))
            };
            if t.is_word("comment") && t.kind(1) == Some(SpanTok::Str) {
                found.comment = Some(t.text(1).to_string());
                t.advance(2);
            } else if t.is_word("language") {
                t.advance(1);
                found.language = Some(t.name().ok_or(Fail::At(t.at()))?);
            } else if t.is_word("deterministic") {
                found.determinism = Some(found.determinism.unwrap_or(t.at()));
                found.deterministic = true;
                t.advance(1);
            } else if words(t, &["not", "deterministic"]) {
                found.determinism = Some(found.determinism.unwrap_or(t.at()));
                found.deterministic = false;
                t.advance(2);
            } else if let Some((access, name)) = ACCESS.iter().find(|(access, _)| words(t, access))
            {
                found.data_access = Some(name);
                t.advance(access.len());
            } else if words(t, &["sql", "security"]) {
                let invoker = t.word_is(2, "invoker");
                if !invoker && !t.word_is(2, "definer") {
                    t.advance(2);
                    return Err(Fail::At(t.at()));
                }
                found.invoker = Some(invoker);
                t.advance(3);
            } else {
                return Ok(found);
            }
        }
    }
}

/// The byte the parameter list `t` is at, `(...)`, ends at; `t` is past it.
/// `None` when `t` is at no list, or it has no end.
fn skip_parens(t: &mut Tokens<'_>) -> Option<usize> {
    if !t.is_punct(b'(') {
        return None;
    }
    let mut open = 0usize;
    while !t.eof() {
        if t.is_punct(b'(') {
            open += 1;
        } else if t.is_punct(b')') {
            open -= 1;
        }
        t.advance(1);
        if open == 0 {
            return Some(t.end());
        }
    }
    None
}

/// A stored procedure's parameter list, `(...)`, its characteristics and its
/// body, from its definition: the text after its name (see
/// `catalog::ProcSource`).
pub(crate) fn definition_parts(definition: &str) -> Option<(&str, Characteristics, &str)> {
    let mut t = Tokens::new(definition);
    let params = skip_parens(&mut t)?;
    let characteristics = Characteristics::parse(&mut t).ok()?;
    Some((
        definition.get(..params)?.trim(),
        characteristics,
        definition.get(t.at()..)?.trim(),
    ))
}

/// What a `CREATE FUNCTION` says after the function's name.
pub(crate) struct Function {
    /// Each parameter's name and type.
    pub(crate) params: Vec<(String, Typed)>,
    /// The parameter list, `(...)`, in the text.
    pub(crate) list: std::ops::Range<usize>,
    /// The type it returns.
    pub(crate) returns: Typed,
    pub(crate) about: Characteristics,
    /// The byte the body starts at.
    pub(crate) body_start: usize,
    pub(crate) body: Body,
}

impl Function {
    /// The one `t` is at the parameter list of, as MySQL's grammar has it.
    pub(crate) fn parse(t: &mut Tokens<'_>) -> std::result::Result<Function, Fail> {
        // `CREATE FUNCTION name RETURNS INTEGER SONAME ...`, a loadable one,
        // is what the grammar reads without a parameter list.
        if t.is_word("returns") {
            t.advance(1);
            VarType::parse(t)?;
            return Err(Fail::At(t.at()));
        }
        let open = t.at();
        t.expect_punct(b'(')?;
        let mut params = Vec::new();
        while !t.is_punct(b')') {
            if !params.is_empty() {
                t.expect_punct(b',')?;
            }
            // A function's parameters are all IN, and say so with no word.
            if t.is_word("in") || t.is_word("out") || t.is_word("inout") {
                return Err(Fail::At(t.at()));
            }
            let name = t.name().ok_or(Fail::At(t.at()))?;
            params.push((name, Typed::parse(t)?));
        }
        t.expect_punct(b')')?;
        let list = open..t.end();
        if !t.take_word("returns") {
            return Err(Fail::At(t.at()));
        }
        let returns = Typed::parse(t)?;
        let about = Characteristics::parse(t)?;
        let body_start = t.at();
        let types = params
            .iter()
            .map(|(name, typed)| {
                let integer = typed.ty.as_ref().is_some_and(VarType::is_integer);
                (name.to_ascii_lowercase(), integer)
            })
            .collect();
        Ok(Function {
            params,
            list,
            returns,
            about,
            body_start,
            body: body_of(t.clone(), Some(vec![types]))?,
        })
    }
}

/// A type a routine's text names.
#[derive(Default)]
pub(crate) struct Typed {
    /// As written, without comments.
    pub(crate) text: String,
    /// `None` for a type whose values are kept as they are.
    pub(crate) ty: Option<VarType>,
}

impl Typed {
    /// The type `t` is at; `t` is past it then.
    fn parse(t: &mut Tokens<'_>) -> std::result::Result<Typed, Fail> {
        let start = t.at();
        let ty = VarType::parse(t)?;
        let text = text_without_comments(t.sql, start..t.end());
        Ok(Typed { text, ty })
    }
}

/// Finds where the routines a text of several statements defines end: each
/// at the end of its body, whose `;` do not end the statement.
pub(crate) struct RoutineEnds<'a>(Tokens<'a>);

impl<'a> RoutineEnds<'a> {
    pub(crate) fn new(sql: &'a str) -> RoutineEnds<'a> {
        RoutineEnds(Tokens::new(sql))
    }

    /// Where the `CREATE PROCEDURE`, `FUNCTION` or `TRIGGER` at byte `start` ends;
    /// `None` when that is not known: its body is not as the grammar has it,
    /// or it is another kind of routine.
    pub(crate) fn end_of(&self, start: usize) -> Option<usize> {
        let mut t = self.0.clone();
        t.pos = t.toks.partition_point(|(_, range)| range.start < start);
        while !t.is_word("procedure") && !t.is_word("trigger") && !t.is_word("function") {
            if t.at_statement_end() || t.is_word("event") {
                return None;
            }
            t.advance(1);
        }
        if t.is_word("function") {
            while !t.is_punct(b'(') {
                if t.at_statement_end() {
                    return None;
                }
                t.advance(1);
            }
            return Function::parse(&mut t).ok().map(|f| f.body.end);
        }
        if t.is_word("procedure") {
            while !t.is_punct(b'(') {
                if t.at_statement_end() {
                    return None;
                }
                t.advance(1);
            }
            skip_parens(&mut t)?;
            Characteristics::parse(&mut t).ok()?;
        } else {
            trigger_header(&mut t).ok()?;
        }
        body_of(t, None).ok().map(|body| body.end)
    }
}

/// What a `CREATE TRIGGER` says before its body.
pub(crate) struct TriggerHeader {
    pub(crate) before: bool,
    pub(crate) event: crate::catalog::TrigEvent,
    /// `FOLLOWS name` (true) or `PRECEDES name`.
    pub(crate) beside: Option<(bool, String)>,
    /// The byte its body starts at.
    pub(crate) body: usize,
}

/// Read the `CREATE TRIGGER` statement `t` is in as far as its body: the
/// timing and the event are the words after its name, whatever the name is.
pub(crate) fn trigger_header(t: &mut Tokens<'_>) -> Parsed<TriggerHeader> {
    use crate::catalog::TrigEvent;
    fn expect(t: &mut Tokens<'_>, words: &[&str]) -> Parsed<()> {
        for word in words {
            if !t.take_word(word) {
                return Err(Fail::At(t.at()));
            }
        }
        Ok(())
    }
    fn name(t: &mut Tokens<'_>) -> Parsed<()> {
        t.name().ok_or(Fail::At(t.at()))?;
        if t.is_punct(b'.') {
            t.advance(1);
            t.name().ok_or(Fail::At(t.at()))?;
        }
        Ok(())
    }
    while !t.take_word("trigger") {
        if t.at_statement_end() {
            return Err(Fail::At(t.at()));
        }
        t.advance(1);
    }
    if t.is_word("if") && t.word_is(1, "not") && t.word_is(2, "exists") {
        t.advance(3);
    }
    name(t)?;
    let before = t.take_word("before");
    if !before {
        expect(t, &["after"])?;
    }
    let event = if t.take_word("insert") {
        TrigEvent::Insert
    } else if t.take_word("update") {
        TrigEvent::Update
    } else {
        expect(t, &["delete"])?;
        TrigEvent::Delete
    };
    expect(t, &["on"])?;
    name(t)?;
    expect(t, &["for", "each", "row"])?;
    let follows = t.is_word("follows");
    let beside = if follows || t.is_word("precedes") {
        t.advance(1);
        // The body's first word is no name.
        if ["set", "insert", "update", "delete", "replace", "call", "if"]
            .iter()
            .any(|word| t.is_word(word))
        {
            return Err(Fail::At(t.at()));
        }
        let other = t.name().ok_or(Fail::At(t.at()))?;
        // One place: not after one and before another.
        if t.is_word("follows") || t.is_word("precedes") {
            return Err(Fail::At(t.at()));
        }
        Some((follows, other))
    } else {
        None
    };
    Ok(TriggerHeader {
        before,
        event,
        beside,
        body: t.at(),
    })
}

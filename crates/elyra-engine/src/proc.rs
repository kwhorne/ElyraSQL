//! A small procedural interpreter for stored-procedure bodies: `DECLARE`, `SET`,
//! `IF ... THEN ... [ELSEIF ...] [ELSE ...] END IF`, `WHILE ... DO ... END
//! WHILE`, and plain SQL statements. Parameters and local variables are held in
//! an environment and spliced into expressions and SQL as literals.
//!
//! This is a pragmatic subset, not full SQL/PSM: variables are referenced by
//! bare name (avoid names that clash with column names), and control-flow
//! keywords are matched case-insensitively.

use std::collections::HashMap;

use elyra_core::{Error, Result, Value};
use serde::{Deserialize, Serialize};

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
    /// Whether this condition matches `raised`. A warning raises no
    /// condition here, so `SQLWARNING` matches nothing; `NOT FOUND` is
    /// SQLSTATE `02000`, as is MySQL's 1329. A named condition has to be
    /// resolved (see [`Handler::resolved`]) before it matches.
    pub fn matches(&self, raised: Raised<'_>) -> bool {
        match (self, raised) {
            (Cond::NotFound, Raised::NotFound) => true,
            (Cond::SqlState(s), Raised::NotFound) => s == "02000",
            (Cond::Code(c), Raised::NotFound) => *c == 1329,
            (Cond::SqlException, Raised::Error(_)) => true,
            (Cond::SqlState(s), Raised::Error(e)) => s.as_bytes() == e.sqlstate(),
            (Cond::Code(c), Raised::Error(e)) => *c == u64::from(e.mysql_code()),
            _ => false,
        }
    }

    /// The condition value, for comparing handlers of one block: `NOT FOUND`
    /// is SQLSTATE `02000`, as MySQL compares them.
    pub(crate) fn value(&self) -> Cond {
        match self {
            Cond::NotFound => Cond::SqlState("02000".into()),
            other => other.clone(),
        }
    }
}

/// What a handler is asked to handle: no row (`NOT FOUND`), or an error.
#[derive(Debug, Clone, Copy)]
pub enum Raised<'a> {
    NotFound,
    Error(&'a Error),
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
    pub action: Box<ProcStmt>,
    /// The depth of the block it is declared in, once declared (0 for the
    /// procedure's own block).
    pub depth: usize,
}

impl Handler {
    /// Whether this handler responds to `raised`.
    pub fn matches(&self, raised: Raised<'_>) -> bool {
        self.conds.iter().any(|c| c.matches(raised))
    }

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
    /// The variables and parameters declared as a date or time, by name: a
    /// value set to one is converted to its type (see [`temporal_type`]).
    pub var_types: HashMap<String, VarType>,
}

/// A variable a block's `DECLARE` hides (see [`ProcCtx::shadowed`]).
pub struct Shadowed {
    /// The depth of the block that declares it.
    pub depth: usize,
    /// Its name, lowercased.
    pub name: String,
    /// The value of the variable it hides, or `None` when it hides none.
    pub hidden: Option<elyra_core::Value>,
    /// The declared date or time type of the variable it hides, if any.
    pub hidden_type: Option<VarType>,
}

/// A date or time type a variable or parameter is declared with: its column
/// type and fractional-second digits.
pub type VarType = (elyra_core::ColumnType, u8);

/// The type `declared` -- the text after a variable's or parameter's name,
/// `DATE`, `DATETIME(3) DEFAULT ...` -- when it is a date or time. MySQL
/// keeps such a variable's value a date or time, as a column of the type
/// keeps it: `d + 0` is `20240131`, and an interval over it a DATE.
pub fn temporal_type(declared: &str) -> Option<VarType> {
    let declared = declared.trim_start();
    let word: String = declared
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_lowercase();
    let after = &declared[word.len()..];
    // Followed by nothing a type name goes on with: `DATE_X` is no DATE.
    if after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let rest = after.trim_start();
    let digits = || -> Option<u8> {
        let Some(inner) = rest.strip_prefix('(') else {
            return Some(0);
        };
        inner
            .split(')')
            .next()?
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|d| *d <= 6)
    };
    Some(match word.as_str() {
        "date" => (elyra_core::ColumnType::Date, 0),
        "datetime" | "timestamp" => (elyra_core::ColumnType::DateTime, digits()?),
        "time" => (elyra_core::ColumnType::Time, digits()?),
        _ => return None,
    })
}

/// A parsed procedural statement.
#[derive(Debug, Clone)]
pub enum ProcStmt {
    Declare {
        name: String,
        default: Option<String>,
        /// Its type when it is a date or time (see [`temporal_type`]).
        ty: Option<VarType>,
    },
    Set {
        name: String,
        expr: String,
    },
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

/// Split `body` into `;`-separated parts, outside strings, quoted
/// identifiers and kept comments (see [`quoted_or_comment`]).
fn split_parts(body: &str) -> Vec<String> {
    let cs: Vec<char> = body.chars().collect();
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < cs.len() {
        if let Some((end, _)) = quoted_or_comment(&cs, i) {
            cur.extend(&cs[i..end]);
            i = end;
            continue;
        }
        if cs[i] == ';' {
            let t = cur.trim().to_string();
            if !t.is_empty() {
                parts.push(t);
            }
            cur.clear();
        } else {
            cur.push(cs[i]);
        }
        i += 1;
    }
    let t = cur.trim().to_string();
    if !t.is_empty() {
        parts.push(t);
    }
    parts
}

/// The end (one past) of the string, quoted identifier or comment that starts
/// at `i`, and whether it is a comment to drop; `None` when none starts there.
///
/// As MySQL lexes them: a string in `'` or `"` takes a backslash escape
/// (`'a\';b'` is one string) and a doubled quote, a `` ` `` identifier only
/// the doubled quote; a comment is `#` or `-- ` to the end of the line, or
/// `/* ... */`. A `/*! ... */` is SQL MySQL runs and `/*+ ... */` a hint, so
/// those are kept, whole. Only `'...'` was skipped, so a `;` or a keyword in
/// any of the others split the body: `SELECT "a;b"` ran as `SELECT "a`.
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

fn kw_at(s: &str, kw: &str) -> bool {
    // Byte comparison rather than `s[..kw.len()]`, which panics when that offset falls
    // inside a multi-byte character -- reachable from any statement containing
    // non-ASCII text.
    let (sb, kb) = (s.as_bytes(), kw.as_bytes());
    sb.len() >= kb.len() && sb[..kb.len()].eq_ignore_ascii_case(kb)
}

/// Classify an inline statement (after THEN/ELSE/DO/LOOP) into a ProcStmt.
/// The assignments of `SET a = 1, b = a + 1` (after `SET `), each its own
/// statement, run in turn as in MySQL; `None` when one has no `=`. Only the
/// first used to be made, with the rest read into its value.
fn set_assignments(rest: &str) -> Option<Vec<ProcStmt>> {
    crate::sqllex::split_top_level(rest, ',')
        .iter()
        .map(|assignment| {
            let eq = assignment.find('=')?;
            Some(ProcStmt::Set {
                name: assignment[..eq]
                    .trim()
                    .trim_end_matches(':')
                    .trim()
                    .to_string(),
                expr: assignment[eq + 1..].trim().to_string(),
            })
        })
        .collect()
}

fn inline_stmt(s: &str) -> ProcStmt {
    let low = s.to_ascii_lowercase();
    if low.starts_with("leave ") {
        ProcStmt::Leave(s[6..].trim().to_string())
    } else if low.starts_with("iterate ") {
        ProcStmt::Iterate(s[8..].trim().to_string())
    } else if low.starts_with("set ") {
        match set_assignments(&s[4..]) {
            Some(mut sets) if sets.len() == 1 => sets.remove(0),
            // Several assignments, run in turn.
            Some(sets) => ProcStmt::Block {
                label: None,
                body: sets,
            },
            None => ProcStmt::Sql(s.to_string()),
        }
    } else {
        ProcStmt::Sql(s.to_string())
    }
}

/// Parse `DECLARE {CONTINUE|EXIT} HANDLER FOR <cond>[, ...] <action>`.
fn parse_handler(part: &str) -> Result<ProcStmt> {
    let rest = part["declare".len()..].trim();
    let low = rest.to_ascii_lowercase();
    let kind = if low.starts_with("exit") {
        HandlerKind::Exit
    } else {
        HandlerKind::Continue
    };
    let for_pos = low
        .find(" for ")
        .ok_or_else(|| Error::Parse("HANDLER requires FOR".into()))?;
    let mut after = rest[for_pos + " for ".len()..].trim_start();
    // A comma-separated list of conditions; what follows the last is the
    // action. A name that is no condition keyword is a declared condition.
    let mut conds = Vec::new();
    loop {
        let (cond, rest) = parse_condition(after)
            .ok_or_else(|| Error::Parse("HANDLER requires a condition".into()))?;
        conds.push(cond);
        after = rest.trim_start();
        match after.strip_prefix(',') {
            Some(more) => after = more.trim_start(),
            None => break,
        }
    }
    let action_text = after.trim();
    if action_text.is_empty() {
        return Err(Error::Parse("HANDLER requires an action".into()));
    }
    Ok(ProcStmt::DeclareHandler(Handler {
        kind,
        conds,
        action: Box::new(inline_stmt(action_text)),
        depth: 0,
    }))
}

/// One condition value at the start of `text` -- `SQLSTATE [VALUE] 'xxxxx'`,
/// an error code, `SQLWARNING`, `NOT FOUND`, `SQLEXCEPTION` or a declared
/// condition's name -- and the text after it.
fn parse_condition(text: &str) -> Option<(Cond, &str)> {
    let word_end = |t: &str| {
        t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(t.len())
    };
    let end = word_end(text);
    let (word, rest) = text.split_at(end);
    let lower = word.to_ascii_lowercase();
    match lower.as_str() {
        "" => {
            // A quoted condition name.
            let quote = text.chars().next().filter(|c| *c == '`')?;
            let close = text[1..].find(quote)? + 1;
            Some((Cond::Named(text[1..close].to_string()), &text[close + 1..]))
        }
        "sqlstate" => {
            let mut rest = rest.trim_start();
            if rest
                .get(..5)
                .is_some_and(|w| w.eq_ignore_ascii_case("value"))
            {
                rest = rest[5..].trim_start();
            }
            let quote = rest.chars().next().filter(|c| *c == '\'' || *c == '"')?;
            let close = rest[1..].find(quote)? + 1;
            Some((
                Cond::SqlState(rest[1..close].to_string()),
                &rest[close + 1..],
            ))
        }
        "sqlwarning" => Some((Cond::SqlWarning, rest)),
        "sqlexception" => Some((Cond::SqlException, rest)),
        "not" => {
            let rest = rest.trim_start();
            let found = word_end(rest);
            rest[..found]
                .eq_ignore_ascii_case("found")
                .then(|| (Cond::NotFound, &rest[found..]))
        }
        _ if lower.bytes().all(|b| b.is_ascii_digit()) => {
            Some((Cond::Code(lower.parse().ok()?), rest))
        }
        _ => Some((Cond::Named(word.to_string()), rest)),
    }
}

/// Parse `DECLARE name CONDITION FOR <value>`, or `None` when `part` is no
/// condition declaration.
fn parse_declare_condition(part: &str) -> Option<Result<ProcStmt>> {
    let rest = part["declare".len()..].trim_start();
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    let after = after.trim_start();
    let keyword = after.get(..9)?;
    if !keyword.eq_ignore_ascii_case("condition") || !after[9..].starts_with(char::is_whitespace) {
        return None;
    }
    let after = after[9..].trim_start();
    let Some(value) = after
        .get(..3)
        .filter(|f| f.eq_ignore_ascii_case("for"))
        .map(|_| after[3..].trim_start())
    else {
        return Some(Err(Error::Parse("CONDITION requires FOR".into())));
    };
    Some(match parse_condition(value) {
        Some((value @ (Cond::SqlState(_) | Cond::Code(_)), rest)) if rest.trim().is_empty() => {
            Ok(ProcStmt::DeclareCondition {
                name: name.trim_matches('`').to_string(),
                value,
            })
        }
        _ => Err(Error::Parse(
            "CONDITION FOR takes SQLSTATE 'xxxxx' or an error code".into(),
        )),
    })
}

/// The names of `DECLARE a, b, c type ...` (after `DECLARE `), and the text
/// after them.
fn declared_names(rest: &str) -> (Vec<String>, &str) {
    let mut names = Vec::new();
    let mut rest = rest.trim_start();
    loop {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ',')
            .unwrap_or(rest.len());
        if end == 0 {
            break;
        }
        names.push(rest[..end].trim_matches('`').to_string());
        rest = rest[end..].trim_start();
        match rest.strip_prefix(',') {
            Some(more) => rest = more.trim_start(),
            None => break,
        }
    }
    (names, rest)
}

/// Insert `;` boundaries around control-flow keywords so that block headers and
/// their first inner statement are separate parts (outside strings, quoted
/// names and comments; comments are dropped).
fn normalize(body: &str) -> String {
    // Keyword lists (lowercase, whole-word).
    const AFTER: &[&str] = &["then", "do", "begin", "loop", "else"];
    const BEFORE: &[&str] = &["elseif", "until", "end", "else"];
    let cs: Vec<char> = body.chars().collect();
    let mut out = String::with_capacity(body.len() + 16);
    let ensure_semi = |out: &mut String| {
        let t = out.trim_end();
        if !t.is_empty() && !t.ends_with(';') {
            out.truncate(t.len());
            out.push(';');
        }
    };
    let mut i = 0;
    let mut prev = String::new();
    // How many CASE expressions (`SELECT CASE WHEN a THEN b ELSE c END`) are
    // open: their WHEN, THEN, ELSE and END are not the statements'. A CASE
    // that starts a statement is the CASE statement.
    let mut case_depth = 0usize;
    while i < cs.len() {
        let c = cs[i];
        // A keyword in a string, a quoted name or a comment is no keyword: a
        // comment goes (a space in its place), the others are copied whole.
        if let Some((end, comment)) = quoted_or_comment(&cs, i) {
            if comment {
                out.push(' ');
            } else {
                out.extend(&cs[i..end]);
                prev.clear();
            }
            i = end;
            continue;
        }
        if c.is_ascii_alphabetic() {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            let word: String = cs[start..i].iter().collect();
            let low = word.to_ascii_lowercase();
            if case_depth > 0 {
                match low.as_str() {
                    "case" => case_depth += 1,
                    "end" => case_depth -= 1,
                    _ => {}
                }
                out.push_str(&word);
                prev = low;
                continue;
            }
            if low == "case" && prev != "end" {
                let before = out.trim_end();
                let starts_statement =
                    before.is_empty() || before.ends_with(';') || before.ends_with(':');
                if !starts_statement {
                    case_depth = 1;
                    out.push_str(&word);
                    prev = low;
                    continue;
                }
            }
            if BEFORE.contains(&low.as_str()) && prev != "end" {
                ensure_semi(&mut out);
                out.push(' ');
            }
            out.push_str(&word);
            // Don't break `END LOOP`/`END REPEAT` (a closing keyword after END).
            if AFTER.contains(&low.as_str()) && prev != "end" {
                out.push(';');
            }
            prev = low;
            continue;
        }
        if !c.is_whitespace() {
            prev.clear();
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The label after a loop's `END LOOP|WHILE|REPEAT`, if any, has to be the
/// loop's: MySQL's 1310 otherwise.
fn end_label(after: &str, label: &Option<String>) -> Result<()> {
    let end = after.trim();
    if end.is_empty()
        || label
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(end))
    {
        return Ok(());
    }
    Err(Error::Raised(
        1310,
        format!("End-label {end} without match"),
    ))
}

/// Parse a procedure body into procedural statements.
pub fn parse(body: &str) -> Result<Vec<ProcStmt>> {
    let parts = split_parts(&normalize(body));
    let mut i = 0;
    parse_block(&parts, &mut i, &[])
}

/// Parse statements until one of `terminators` (e.g. `END IF`) is reached; the
/// cursor is left on the terminator part.
/// The terminator of [`parse_block`] that is a block's `END [label]`, which
/// `END IF`, `END LOOP` and the like are not.
const BLOCK_END: &str = "\0end";

/// Whether `sql` opens a block -- `BEGIN`, or `label: BEGIN` -- and its label
/// as written.
pub(crate) fn block_start(sql: &str) -> Option<Option<&str>> {
    let sql = sql.trim();
    if sql.eq_ignore_ascii_case("begin") {
        return Some(None);
    }
    let (label, rest) = sql.split_once(':')?;
    let label = label.trim().trim_matches('`');
    let is_name = !label.is_empty()
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$');
    (is_name && rest.trim().eq_ignore_ascii_case("begin")).then_some(Some(label))
}

/// Whether `sql` closes a block: `END`, or `END label`.
pub(crate) fn is_block_end(sql: &str) -> bool {
    let mut words = sql.split_whitespace();
    words.next().is_some_and(|w| w.eq_ignore_ascii_case("end"))
        && words.next().is_none_or(|label| {
            let keyword = ["if", "loop", "while", "repeat", "case"]
                .iter()
                .any(|k| label.eq_ignore_ascii_case(k));
            !keyword
                && label
                    .trim_matches('`')
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        })
        && words.next().is_none()
}

/// The statements of a block whose `BEGIN` is the part before `*i`, up to
/// its `END [label]`, which is consumed.
fn parse_nested_block(parts: &[String], i: &mut usize, label: Option<String>) -> Result<ProcStmt> {
    let body = parse_block(parts, i, &[BLOCK_END])?;
    let Some(end) = parts.get(*i) else {
        return Err(Error::Parse("BEGIN without END".into()));
    };
    end_label(end.trim()["end".len()..].trim().trim_matches('`'), &label)?;
    *i += 1;
    Ok(ProcStmt::Block { label, body })
}

fn parse_block(parts: &[String], i: &mut usize, terminators: &[&str]) -> Result<Vec<ProcStmt>> {
    let mut out = Vec::new();
    while *i < parts.len() {
        let part = parts[*i].clone();
        let low = part.to_ascii_lowercase();
        if terminators.iter().any(|t| {
            if *t == BLOCK_END {
                is_block_end(&part)
            } else {
                low.starts_with(t)
            }
        }) {
            return Ok(out);
        }
        // A nested `[label:] BEGIN ... END [label]`: a block of its own. It
        // used to run as the statements `BEGIN` and `END` -- a transaction
        // started and committed in the middle of the procedure.
        if let Some(label) = block_start(&part) {
            let label = label.map(str::to_string);
            *i += 1;
            out.push(parse_nested_block(parts, i, label)?);
            continue;
        }
        // Optional statement label: `name: WHILE|LOOP|REPEAT ...`.
        let (label, part) = match part.find(':') {
            Some(cp)
                if !part[..cp].trim().is_empty()
                    && part[..cp]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && {
                        let after = part[cp + 1..].trim_start().to_ascii_lowercase();
                        after.starts_with("while")
                            || after.starts_with("loop")
                            || after.starts_with("repeat")
                    } =>
            {
                (
                    Some(part[..cp].trim().to_string()),
                    part[cp + 1..].trim_start().to_string(),
                )
            }
            _ => (None, part),
        };
        if kw_at(&part, "loop") && (part.len() == 4 || part[4..].starts_with(char::is_whitespace)) {
            let inline = part[4..].trim().to_string();
            *i += 1;
            let mut body = Vec::new();
            if !inline.is_empty() {
                body.push(inline_stmt(&inline));
            }
            let mut rest = parse_block(parts, i, &["end loop"])?;
            body.append(&mut rest);
            if *i >= parts.len() {
                return Err(Error::Parse("LOOP without END LOOP".into()));
            }
            end_label(&parts[*i]["end loop".len()..], &label)?;
            *i += 1;
            out.push(ProcStmt::Loop { label, body });
        } else if kw_at(&part, "repeat") {
            *i += 1;
            // REPEAT may have an inline first statement after the keyword.
            let mut body = Vec::new();
            let inline = part[6..].trim();
            if !inline.is_empty() {
                body.push(inline_stmt(inline));
            }
            let mut rest = parse_block(parts, i, &["until"])?;
            body.append(&mut rest);
            if *i >= parts.len() || !parts[*i].to_ascii_lowercase().starts_with("until") {
                return Err(Error::Parse("REPEAT without UNTIL".into()));
            }
            // `UNTIL <cond> END REPEAT` may be one part.
            let up = &parts[*i];
            let ulow = up.to_ascii_lowercase();
            let until = match ulow.find("end repeat") {
                Some(e) => up[5..e].trim().to_string(),
                None => up[5..].trim().to_string(),
            };
            if let Some(e) = ulow.find("end repeat") {
                end_label(&up[e + "end repeat".len()..], &label)?;
                *i += 1;
            } else {
                *i += 1;
                if *i < parts.len() && parts[*i].to_ascii_lowercase().starts_with("end repeat") {
                    end_label(&parts[*i]["end repeat".len()..], &label)?;
                    *i += 1;
                }
            }
            out.push(ProcStmt::Repeat { label, body, until });
        } else if kw_at(&part, "while ") {
            out.push(parse_while(parts, i, label, &part)?);
        } else if kw_at(&part, "leave ") {
            out.push(ProcStmt::Leave(part[6..].trim().to_string()));
            *i += 1;
        } else if kw_at(&part, "iterate ") {
            out.push(ProcStmt::Iterate(part[8..].trim().to_string()));
            *i += 1;
        } else if kw_at(&part, "declare ") && low.contains(" cursor ") {
            // DECLARE <name> CURSOR FOR <select>
            let rest = part[8..].trim();
            // The `contains` above ran on the whole part; after trimming
            // `DECLARE ` off, a cursor with no name -- `DECLARE  CURSOR FOR` --
            // has nothing left in front of the keyword, and the search fails. It
            // used to unwrap here, which under `panic = "abort"` took the whole
            // server down for one typo in a stored procedure.
            let Some(cpos) = rest.to_ascii_lowercase().find(" cursor ") else {
                return Err(elyra_core::Error::Parse(
                    "DECLARE ... CURSOR needs a cursor name".into(),
                ));
            };
            let name = rest[..cpos].trim().to_string();
            if name.is_empty() {
                return Err(elyra_core::Error::Parse(
                    "DECLARE ... CURSOR needs a cursor name".into(),
                ));
            }
            let after = rest[cpos + " cursor ".len()..].trim();
            let query = match after.to_ascii_lowercase().strip_prefix("for ") {
                Some(_) => after[4..].trim().to_string(),
                None => after.to_string(),
            };
            out.push(ProcStmt::DeclareCursor { name, query });
            *i += 1;
        } else if kw_at(&part, "declare ") && low.contains(" handler ") {
            let mut handler = parse_handler(&part)?;
            *i += 1;
            // An action `BEGIN ... END` is the handler's block: the parts up
            // to its END. They used to run where the handler was declared,
            // and the action was the statement `BEGIN`.
            if let ProcStmt::DeclareHandler(h) = &mut handler {
                if let ProcStmt::Sql(action) = &*h.action {
                    if let Some(label) = block_start(action) {
                        let label = label.map(str::to_string);
                        *h.action = parse_nested_block(parts, i, label)?;
                    }
                }
            }
            out.push(handler);
        } else if kw_at(&part, "open ") {
            out.push(ProcStmt::OpenCursor(part[5..].trim().to_string()));
            *i += 1;
        } else if kw_at(&part, "close ") {
            out.push(ProcStmt::CloseCursor(part[6..].trim().to_string()));
            *i += 1;
        } else if kw_at(&part, "fetch ") {
            // FETCH [NEXT FROM] cur INTO a, b
            let rest = part[6..].trim();
            let into = rest
                .to_ascii_lowercase()
                .find(" into ")
                .ok_or_else(|| Error::Parse("FETCH requires INTO".into()))?;
            let head = rest[..into].trim();
            let cursor = head
                .split_whitespace()
                .last()
                .unwrap_or(head)
                .trim_matches(['`', '"'])
                .to_string();
            let vars = rest[into + " into ".len()..]
                .split(',')
                .map(|v| v.trim().trim_start_matches('@').to_string())
                .filter(|v| !v.is_empty())
                .collect();
            out.push(ProcStmt::Fetch { cursor, vars });
            *i += 1;
        } else if let Some(condition) = kw_at(&part, "declare ")
            .then(|| parse_declare_condition(&part))
            .flatten()
        {
            out.push(condition?);
            *i += 1;
        } else if kw_at(&part, "declare ") {
            // name [, name ...] type [DEFAULT expr]: each name a variable.
            // Only the first used to be declared, named `a,`.
            let (names, after) = declared_names(&part[8..]);
            if names.is_empty() {
                return Err(Error::Parse("DECLARE needs a name".into()));
            }
            let default = low
                .find("default")
                .map(|p| part[p + "default".len()..].trim().to_string());
            // The type, between the names and any DEFAULT.
            let end = after
                .to_ascii_lowercase()
                .find("default")
                .unwrap_or(after.len());
            let ty = after.get(..end).and_then(temporal_type);
            for name in names {
                out.push(ProcStmt::Declare {
                    name,
                    default: default.clone(),
                    ty: ty.clone(),
                });
            }
            *i += 1;
        } else if kw_at(&part, "set ") {
            out.extend(
                set_assignments(&part[4..]).ok_or_else(|| Error::Parse("SET needs '='".into()))?,
            );
            *i += 1;
        } else if kw_at(&part, "if ") {
            out.push(parse_if(parts, i)?);
        } else {
            out.push(ProcStmt::Sql(part));
            *i += 1;
        }
    }
    Ok(out)
}

/// Split `IF <cond> THEN <maybe first stmt>` -> (cond, optional inline stmt).
fn split_header(part: &str, kw: &str, sep: &str) -> Result<(String, Option<String>)> {
    let after = part[kw.len()..].to_string();
    let low = after.to_ascii_lowercase();
    // The last: the header ends its part (see `normalize`), and a CASE
    // expression in the condition has a THEN of its own.
    let sp = low
        .rfind(sep)
        .ok_or_else(|| Error::Parse(format!("expected {} in {}", sep.to_uppercase(), kw.trim())))?;
    let cond = after[..sp].trim().to_string();
    let inline = after[sp + sep.len()..].trim().to_string();
    Ok((cond, (!inline.is_empty()).then_some(inline)))
}

fn parse_if(parts: &[String], i: &mut usize) -> Result<ProcStmt> {
    let mut branches: Vec<(String, Vec<ProcStmt>)> = Vec::new();
    let mut els: Option<Vec<ProcStmt>> = None;
    // First IF ... THEN
    let (cond, inline) = split_header(&parts[*i], "if ", " then")?;
    *i += 1;
    let mut cur_cond = cond;
    let mut cur_body: Vec<ProcStmt> = Vec::new();
    if let Some(s) = inline {
        cur_body.push(inline_stmt(&s));
    }
    loop {
        let mut body = parse_block(parts, i, &["elseif ", "elseif", "else", "end if"])?;
        cur_body.append(&mut body);
        if *i >= parts.len() {
            return Err(Error::Parse("IF without END IF".into()));
        }
        let low = parts[*i].to_ascii_lowercase();
        if low.starts_with("elseif") {
            branches.push((std::mem::take(&mut cur_cond), std::mem::take(&mut cur_body)));
            let (c, inline) = split_header(&parts[*i], "elseif ", " then")?;
            cur_cond = c;
            if let Some(s) = inline {
                cur_body.push(inline_stmt(&s));
            }
            *i += 1;
        } else if low.starts_with("else") && !low.starts_with("elseif") {
            branches.push((std::mem::take(&mut cur_cond), std::mem::take(&mut cur_body)));
            // ELSE may have an inline first statement.
            let after = parts[*i][4..].trim().to_string();
            *i += 1;
            let mut eb = Vec::new();
            if !after.is_empty() {
                eb.push(inline_stmt(&after));
            }
            let mut rest = parse_block(parts, i, &["end if"])?;
            eb.append(&mut rest);
            els = Some(eb);
            break;
        } else {
            // end if
            branches.push((cur_cond, cur_body));
            break;
        }
    }
    // consume END IF
    *i += 1;
    Ok(ProcStmt::If { branches, els })
}

fn parse_while(
    parts: &[String],
    i: &mut usize,
    label: Option<String>,
    header: &str,
) -> Result<ProcStmt> {
    let (cond, inline) = split_header(header, "while ", " do")?;
    *i += 1;
    let mut body = Vec::new();
    if let Some(s) = inline {
        body.push(inline_stmt(&s));
    }
    let mut rest = parse_block(parts, i, &["end while"])?;
    body.append(&mut rest);
    if *i >= parts.len() {
        return Err(Error::Parse("WHILE without END WHILE".into()));
    }
    end_label(&parts[*i]["end while".len()..], &label)?;
    *i += 1; // consume END WHILE
    Ok(ProcStmt::While { label, cond, body })
}

#[cfg(test)]
mod cursor_parse_tests {
    use super::parse;

    /// A cursor with no name used to `unwrap()` a failed `find`, which under the
    /// release profile's `panic = "abort"` killed the whole server -- and since
    /// the body was only parsed at `CALL`, an admin's typo detonated later, for
    /// whoever called it, on every restart.
    #[test]
    fn a_cursor_without_a_name_is_an_error_not_a_panic() {
        for body in [
            "DECLARE  cursor FOR SELECT 1;",
            "declare  CURSOR for select 1;",
            "DECLARE \t cursor FOR SELECT 1;",
        ] {
            let err = parse(body).expect_err(body);
            assert!(
                err.to_string().contains("cursor name"),
                "{body}: unexpected error {err}"
            );
        }
    }

    #[test]
    fn a_named_cursor_still_parses() {
        let stmts = parse("DECLARE cur CURSOR FOR SELECT 1;").unwrap();
        assert_eq!(stmts.len(), 1);
    }
}

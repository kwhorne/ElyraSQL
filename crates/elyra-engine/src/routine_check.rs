//! The checks MySQL makes of a stored procedure when it is created, with its
//! error codes: what the body declares and in which order, the cursors,
//! conditions, variables and labels it names, and the statements a routine
//! may not run. A body that fails one is refused at `CREATE PROCEDURE`, as in
//! MySQL, and not first when it is called -- or, where ElyraSQL used to take
//! it, never, as a duplicate handler.
//!
//! The procedural parser ([`crate::proc`]) keeps a nested `BEGIN ... END` as
//! the statements `BEGIN` and `END` among the others; they open and close a
//! block here.

use std::collections::{HashMap, HashSet};

use elyra_core::{Error, Result};

use crate::proc::{Cond, ParamMode, ProcStmt};

/// A stored-routine error: MySQL's code and its whole text.
pub(crate) fn sp_error(code: u16, message: String) -> Error {
    Error::Raised(code, message)
}

/// Check a procedure `body` with `params`, whose outermost block is labelled
/// `label` (`l1: BEGIN ... END`), as MySQL does when creating it.
pub(crate) fn check_procedure(
    params: &[(String, ParamMode)],
    label: Option<&str>,
    body: &[ProcStmt],
) -> Result<()> {
    let mut seen = HashSet::new();
    for (name, _) in params {
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(sp_error(1330, format!("Duplicate parameter: {name}")));
        }
    }
    let mut checker = Checker {
        params: seen,
        scopes: vec![Scope {
            label: label.map(str::to_ascii_lowercase),
            ..Scope::default()
        }],
        loops: Vec::new(),
    };
    checker.block(body)
}

/// What a block has declared, and how far into its declarations it is.
#[derive(Default)]
struct Scope {
    label: Option<String>,
    variables: HashSet<String>,
    conditions: HashMap<String, Cond>,
    cursors: HashSet<String>,
    /// The condition values of the block's handlers.
    handled: Vec<Cond>,
    phase: Phase,
}

/// MySQL's order of declarations in a block: variables and conditions,
/// cursors, handlers; then the statements.
#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    #[default]
    Variables,
    Cursors,
    Handlers,
    Statements,
}

struct Checker {
    params: HashSet<String>,
    scopes: Vec<Scope>,
    /// The labels of the loops being checked, innermost last.
    loops: Vec<String>,
}

impl Checker {
    fn scope(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("the routine's block")
    }

    fn block(&mut self, stmts: &[ProcStmt]) -> Result<()> {
        stmts.iter().try_for_each(|stmt| self.stmt(stmt))
    }

    fn statement_starts(&mut self) {
        self.scope().phase = Phase::Statements;
    }

    fn declare(&mut self, phase: Phase) -> Result<()> {
        let current = self.scope().phase;
        if current == Phase::Statements {
            // MySQL's grammar has declarations only at the start of a block.
            return Err(Error::Parse(
                "DECLARE is only allowed at the start of a BEGIN ... END block".into(),
            ));
        }
        match phase {
            Phase::Variables if current > Phase::Variables => Err(sp_error(
                1337,
                "Variable or condition declaration after cursor or handler declaration".into(),
            )),
            Phase::Cursors if current > Phase::Cursors => Err(sp_error(
                1338,
                "Cursor declaration after handler declaration".into(),
            )),
            _ => {
                if current < phase {
                    self.scope().phase = phase;
                }
                Ok(())
            }
        }
    }

    fn variable_declared(&self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.params.contains(&name) || self.scopes.iter().any(|s| s.variables.contains(&name))
    }

    fn cursor(&self, name: &str) -> Result<()> {
        let key = name.to_ascii_lowercase();
        if self.scopes.iter().any(|s| s.cursors.contains(&key)) {
            Ok(())
        } else {
            Err(sp_error(1324, format!("Undefined CURSOR: {name}")))
        }
    }

    fn label_in_use(&self, label: &str) -> bool {
        self.loops.iter().any(|l| l == label)
            || self
                .scopes
                .iter()
                .any(|s| s.label.as_deref() == Some(label))
    }

    fn stmt(&mut self, stmt: &ProcStmt) -> Result<()> {
        match stmt {
            ProcStmt::Declare { name, .. } => {
                self.declare(Phase::Variables)?;
                if !self.scope().variables.insert(name.to_ascii_lowercase()) {
                    return Err(sp_error(1331, format!("Duplicate variable: {name}")));
                }
            }
            ProcStmt::DeclareCondition { name, value } => {
                self.declare(Phase::Variables)?;
                check_condition_value(value)?;
                let key = name.to_ascii_lowercase();
                if self.scope().conditions.insert(key, value.clone()).is_some() {
                    return Err(sp_error(1332, format!("Duplicate condition: {name}")));
                }
            }
            ProcStmt::DeclareCursor { name, .. } => {
                self.declare(Phase::Cursors)?;
                if !self.scope().cursors.insert(name.to_ascii_lowercase()) {
                    return Err(sp_error(1333, format!("Duplicate cursor: {name}")));
                }
            }
            ProcStmt::DeclareHandler(handler) => {
                self.declare(Phase::Handlers)?;
                let mut values: Vec<Cond> = Vec::new();
                for cond in &handler.conds {
                    let value = match cond {
                        Cond::Named(name) => {
                            let key = name.to_ascii_lowercase();
                            self.scopes
                                .iter()
                                .rev()
                                .find_map(|s| s.conditions.get(&key).cloned())
                                .ok_or_else(|| {
                                    sp_error(1319, format!("Undefined CONDITION: {name}"))
                                })?
                        }
                        other => {
                            check_condition_value(other)?;
                            other.clone()
                        }
                    };
                    let value = value.value();
                    // A value twice in one handler counts for an error code
                    // or SQLSTATE only, as MySQL counts it.
                    let twice_here = matches!(value, Cond::SqlState(_) | Cond::Code(_))
                        && values.contains(&value);
                    if twice_here || self.scope().handled.contains(&value) {
                        return Err(sp_error(
                            1413,
                            "Duplicate handler declared in the same block".into(),
                        ));
                    }
                    values.push(value);
                }
                self.scope().handled.extend(values);
                // The action is a statement of its own; a `BEGIN` there opens
                // the handler's block.
                self.action(&handler.action)?;
            }
            ProcStmt::Sql(sql) => self.sql(sql)?,
            ProcStmt::Set { .. } => self.statement_starts(),
            ProcStmt::If { branches, els } => {
                self.statement_starts();
                for (_, body) in branches {
                    self.block(body)?;
                }
                if let Some(body) = els {
                    self.block(body)?;
                }
            }
            ProcStmt::While { label, body, .. }
            | ProcStmt::Loop { label, body }
            | ProcStmt::Repeat { label, body, .. } => {
                self.statement_starts();
                let written = label.as_deref();
                let label = written.map(str::to_ascii_lowercase);
                if let (Some(l), Some(written)) = (&label, written) {
                    if self.label_in_use(l) {
                        return Err(sp_error(1309, format!("Redefining label {written}")));
                    }
                    self.loops.push(l.clone());
                }
                let checked = self.block(body);
                if label.is_some() {
                    self.loops.pop();
                }
                checked?;
            }
            ProcStmt::Leave(label) => {
                self.statement_starts();
                if !self.label_in_use(&label.to_ascii_lowercase()) {
                    return Err(sp_error(
                        1308,
                        format!("LEAVE with no matching label: {label}"),
                    ));
                }
            }
            ProcStmt::Iterate(label) => {
                self.statement_starts();
                let key = label.to_ascii_lowercase();
                if !self.loops.contains(&key) {
                    return Err(sp_error(
                        1308,
                        format!("ITERATE with no matching label: {label}"),
                    ));
                }
            }
            ProcStmt::OpenCursor(name) | ProcStmt::CloseCursor(name) => {
                self.statement_starts();
                self.cursor(name)?;
            }
            ProcStmt::Fetch { cursor, vars } => {
                self.statement_starts();
                self.cursor(cursor)?;
                if let Some(var) = vars.iter().find(|v| !self.variable_declared(v)) {
                    return Err(Error::UndeclaredVariable(var.clone()));
                }
            }
        }
        Ok(())
    }

    /// A handler's action: one statement, in no block of its own unless it
    /// is one.
    fn action(&mut self, action: &ProcStmt) -> Result<()> {
        match action {
            ProcStmt::Sql(sql) if block_start(sql).is_some() => {
                self.open_block(block_start(sql).flatten())
            }
            other => {
                // Not a statement of the block the handler is declared in.
                let phase = self.scope().phase;
                self.stmt(other)?;
                self.scope().phase = phase;
                Ok(())
            }
        }
    }

    fn open_block(&mut self, written: Option<&str>) -> Result<()> {
        let label = written.map(str::to_ascii_lowercase);
        if let (Some(l), Some(written)) = (&label, written) {
            if self.label_in_use(l) {
                return Err(sp_error(1309, format!("Redefining label {written}")));
            }
        }
        self.scopes.push(Scope {
            label,
            ..Scope::default()
        });
        Ok(())
    }

    fn sql(&mut self, sql: &str) -> Result<()> {
        if let Some(label) = block_start(sql) {
            self.statement_starts();
            return self.open_block(label);
        }
        if is_block_end(sql) {
            if self.scopes.len() > 1 {
                self.scopes.pop();
            }
            return Ok(());
        }
        self.statement_starts();
        restricted_statement(sql)?;
        // `SIGNAL name` / `RESIGNAL name`: a declared condition (1319).
        let mut words = sql.split_whitespace();
        if words
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("signal") || w.eq_ignore_ascii_case("resignal"))
        {
            if let Some(name) = words.next().filter(|w| !w.eq_ignore_ascii_case("sqlstate")) {
                let name = name.trim_matches('`');
                let key = name.to_ascii_lowercase();
                if !name.eq_ignore_ascii_case("set")
                    && !self.scopes.iter().any(|s| s.conditions.contains_key(&key))
                {
                    return Err(sp_error(1319, format!("Undefined CONDITION: {name}")));
                }
            }
        }
        if let Some(Ok((_, targets))) = crate::split_select_into(sql) {
            for target in targets {
                if let crate::IntoTarget::Local(name) = target {
                    if !self.variable_declared(&name) {
                        return Err(Error::UndeclaredVariable(name));
                    }
                }
            }
        }
        Ok(())
    }
}

/// MySQL's checks of a condition value: an SQLSTATE of five digits or
/// capital letters, not of class `00`, and an error code other than 0.
fn check_condition_value(cond: &Cond) -> Result<()> {
    match cond {
        Cond::SqlState(state) => {
            let valid = state.len() == 5
                && state
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
                && !state.starts_with("00");
            if valid {
                Ok(())
            } else {
                Err(sp_error(1407, format!("Bad SQLSTATE: '{state}'")))
            }
        }
        Cond::Code(0) => Err(Error::WrongValue("Incorrect CONDITION value: '0'".into())),
        _ => Ok(()),
    }
}

/// Whether `sql` opens a block -- `BEGIN`, or `label: BEGIN` -- and its label.
fn block_start(sql: &str) -> Option<Option<&str>> {
    let sql = sql.trim();
    if sql.eq_ignore_ascii_case("begin") {
        return Some(None);
    }
    let (label, rest) = sql.split_once(':')?;
    let label = label.trim();
    let is_name = !label.is_empty()
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$');
    (is_name && rest.trim().eq_ignore_ascii_case("begin")).then_some(Some(label))
}

/// Whether `sql` closes a block: `END`, or `END label`.
fn is_block_end(sql: &str) -> bool {
    let mut words = sql.split_whitespace();
    words.next().is_some_and(|w| w.eq_ignore_ascii_case("end"))
        && words.next().is_none_or(|label| {
            let keyword = ["if", "loop", "while", "repeat", "case"]
                .iter()
                .any(|k| label.eq_ignore_ascii_case(k));
            !keyword
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        })
        && words.next().is_none()
}

/// The statements MySQL refuses in a stored procedure, with its codes:
/// `RETURN` (1313), `LOCK`/`UNLOCK TABLES`, `USE` and `LOAD DATA` (1314),
/// creating a routine or trigger (1303), dropping or altering a routine
/// (1357).
fn restricted_statement(sql: &str) -> Result<()> {
    let words: Vec<String> = sql
        .split_whitespace()
        .take(8)
        .map(str::to_ascii_lowercase)
        .collect();
    let word = |i: usize| words.get(i).map(String::as_str).unwrap_or("");
    let bad_statement = |what: &str| {
        Err(sp_error(
            1314,
            format!("{what} is not allowed in stored procedures"),
        ))
    };
    match word(0) {
        "return" if words.len() > 1 || sql.trim().len() > "return".len() => {
            return Err(sp_error(
                1313,
                "RETURN is only allowed in a FUNCTION".into(),
            ));
        }
        "lock" if matches!(word(1), "table" | "tables") => return bad_statement("LOCK"),
        "unlock" if matches!(word(1), "table" | "tables") => return bad_statement("UNLOCK"),
        "use" => return bad_statement("USE"),
        "load" if word(1) == "data" => return bad_statement("LOAD DATA"),
        "load" if word(1) == "xml" => return bad_statement("LOAD XML"),
        "create" => {
            for w in &words[1..] {
                match w.as_str() {
                    "procedure" | "function" | "trigger" => {
                        return Err(sp_error(
                            1303,
                            format!(
                                "Can't create a {} from within another stored routine",
                                w.to_ascii_uppercase()
                            ),
                        ));
                    }
                    "or" | "replace" | "=" | "aggregate" => {}
                    w if w.starts_with("definer") || w.contains('@') => {}
                    _ => break,
                }
            }
        }
        "drop" | "alter" if matches!(word(1), "procedure" | "function") => {
            return Err(sp_error(
                1357,
                format!(
                    "Can't drop or alter a {} from within another stored routine",
                    word(1).to_ascii_uppercase()
                ),
            ));
        }
        _ => {}
    }
    Ok(())
}

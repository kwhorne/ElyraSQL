//! The checks MySQL makes of a stored procedure when it is created, with its
//! error codes: what the body declares and in which order, the cursors,
//! conditions, variables and labels it names, and the statements a routine
//! may not run. A body that fails one is refused at `CREATE PROCEDURE`, as in
//! MySQL, and not first when it is called -- or, where ElyraSQL used to take
//! it, never, as a duplicate handler.
//!

use std::collections::{HashMap, HashSet};

use elyra_core::{Error, Result};

use crate::proc::{Cond, ParamMode, ProcStmt, SetTarget};
use crate::signal::{self, Target};
use crate::sysvars;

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
        trigger: None,
        function: false,
        returns: false,
        params: seen,
        scopes: vec![Scope {
            label: label.map(str::to_ascii_lowercase),
            ..Scope::default()
        }],
        loops: Vec::new(),
    };
    checker.block(body)
}

/// Check the body of a trigger, one that runs `before` its event or not, as
/// [`check_procedure`] checks a procedure's.
pub(crate) fn check_trigger(before: bool, label: Option<&str>, body: &[ProcStmt]) -> Result<()> {
    Checker {
        trigger: Some(before),
        function: false,
        returns: false,
        params: HashSet::new(),
        scopes: vec![Scope {
            label: label.map(str::to_ascii_lowercase),
            ..Scope::default()
        }],
        loops: Vec::new(),
    }
    .block(body)
}

/// Check the body of the function `name`, with the parameters `params`, as
/// [`check_procedure`] checks a procedure's.
pub(crate) fn check_function(
    name: &str,
    params: &[String],
    label: Option<&str>,
    body: &[ProcStmt],
) -> Result<()> {
    let mut seen = HashSet::new();
    for name in params {
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(sp_error(1330, format!("Duplicate parameter: {name}")));
        }
    }
    let mut checker = Checker {
        trigger: None,
        function: true,
        returns: false,
        params: seen,
        scopes: vec![Scope {
            label: label.map(str::to_ascii_lowercase),
            ..Scope::default()
        }],
        loops: Vec::new(),
    };
    checker.block(body)?;
    if !checker.returns {
        return Err(sp_error(
            1320,
            format!("No RETURN found in FUNCTION {name}"),
        ));
    }
    Ok(())
}

/// `RETURN` in a procedure or a trigger.
pub(crate) fn return_outside_function() -> Error {
    sp_error(1313, "RETURN is only allowed in a FUNCTION".into())
}

/// `SET OLD.col`
pub(crate) fn old_not_changeable() -> Error {
    sp_error(1362, "Updating of OLD row is not allowed in trigger".into())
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
    /// Whether the trigger being checked is a BEFORE one; `None` for a
    /// procedure.
    trigger: Option<bool>,
    /// A function is.
    function: bool,
    /// It has a RETURN.
    returns: bool,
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
                        Cond::Named(name) => self
                            .condition(name)
                            .ok_or_else(|| signal::undefined_condition(name))?,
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
            ProcStmt::Block { label, body } => {
                self.statement_starts();
                self.nested_block(label.as_deref(), body)?;
            }
            ProcStmt::Sql(sql) => self.sql(sql)?,
            ProcStmt::Set { target, .. } => {
                self.statement_starts();
                self.set_target(target)?;
            }
            ProcStmt::Signal(signal) => {
                self.statement_starts();
                if let Some(Cond::Named(name)) = &signal.condition {
                    let value = self
                        .condition(name)
                        .ok_or_else(|| signal::undefined_condition(name))?;
                    if value.sqlstate().is_none() {
                        return Err(signal::condition_of_code());
                    }
                }
            }
            ProcStmt::GetDiagnostics(get) => {
                self.statement_starts();
                for target in get.targets() {
                    if let Target::Local(name) = target {
                        if !self.variable_declared(name) {
                            return Err(Error::UndeclaredVariable(name.clone()));
                        }
                    }
                }
            }
            ProcStmt::Case { whens, els, .. } => {
                self.statement_starts();
                for (_, body) in whens {
                    self.block(body)?;
                }
                if let Some(body) = els {
                    self.block(body)?;
                }
            }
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
            ProcStmt::Return(_) => {
                self.statement_starts();
                if !self.function {
                    return Err(return_outside_function());
                }
                self.returns = true;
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
            ProcStmt::Block { label, body } => self.nested_block(label.as_deref(), body),
            other => {
                // Not a statement of the block the handler is declared in.
                let phase = self.scope().phase;
                self.stmt(other)?;
                self.scope().phase = phase;
                Ok(())
            }
        }
    }

    /// A `BEGIN ... END` block, `written` its label: a scope of its own.
    fn nested_block(&mut self, written: Option<&str>, body: &[ProcStmt]) -> Result<()> {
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
        let checked = self.block(body);
        self.scopes.pop();
        checked
    }

    /// What the condition `name` was declared for, in the innermost block
    /// that declares it.
    fn condition(&self, name: &str) -> Option<Cond> {
        let key = name.to_ascii_lowercase();
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.conditions.get(&key).cloned())
    }

    /// What `SET` assigns has to be declared, or be a system variable: 1193
    /// otherwise.
    fn set_target(&self, target: &SetTarget) -> Result<()> {
        let system = |name: &str| {
            if sysvars::is_system_variable(name) {
                Ok(())
            } else {
                Err(sysvars::unknown(name))
            }
        };
        match target {
            SetTarget::User(_) => Ok(()),
            SetTarget::Name(name) if self.variable_declared(name) => Ok(()),
            SetTarget::Name(name) | SetTarget::System(name)
                if (self.trigger.is_some() || self.function)
                    && system_name(name).eq_ignore_ascii_case("autocommit") =>
            {
                Err(sp_error(
                    1445,
                    "Not allowed to set autocommit from a stored function or trigger".into(),
                ))
            }
            SetTarget::Name(name) => system(name),
            SetTarget::System(written) => system(system_name(written)),
            SetTarget::New(column) => match self.trigger {
                Some(true) => Ok(()),
                Some(false) => Err(crate::procrun::new_not_changeable()),
                None => Err(sysvars::unknown(&format!("NEW.{column}"))),
            },
            SetTarget::Qualified(name) => {
                let old = name
                    .split_once('.')
                    .is_some_and(|(row, _)| row.eq_ignore_ascii_case("old"));
                if old && self.trigger.is_some() {
                    return Err(old_not_changeable());
                }
                system(name)
            }
        }
    }

    fn sql(&mut self, sql: &str) -> Result<()> {
        self.statement_starts();
        restricted_statement(sql)?;
        if self.trigger.is_some() || self.function {
            restricted_in_trigger(sql)?;
        }
        let into = crate::split_select_into(sql);
        if (self.trigger.is_some() || self.function) && into.is_none() && returns_rows(sql) {
            return Err(result_set_in(if self.function {
                "function"
            } else {
                "trigger"
            }));
        }
        if let Some(Ok((_, targets))) = into {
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

/// The variable `SET SESSION name` or `SET @@session.name` names, without
/// its scope.
fn system_name(written: &str) -> &str {
    let name = written.trim_start_matches('@').trim();
    let end = name
        .find(|c: char| c == '.' || c.is_whitespace())
        .unwrap_or(name.len());
    let scope = ["session", "global", "local", "persist", "persist_only"]
        .iter()
        .any(|scope| name[..end].eq_ignore_ascii_case(scope));
    let name = if scope && end < name.len() {
        name[end + 1..].trim()
    } else {
        name
    };
    name.trim_matches('`')
}

/// A `SELECT` without `INTO` in a trigger or function, as `routine` says.
pub(crate) fn result_set_in(routine: &str) -> Error {
    sp_error(
        1415,
        format!("Not allowed to return a result set from a {routine}"),
    )
}

/// Whether `sql` returns rows to the client by its first word.
fn returns_rows(sql: &str) -> bool {
    let sql = sql.trim_start_matches(|c: char| c == '(' || c.is_whitespace());
    let word = sql
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default();
    [
        "select", "show", "table", "values", "explain", "describe", "desc", "analyze", "optimize",
    ]
    .iter()
    .any(|kw| word.eq_ignore_ascii_case(kw))
}

/// MySQL's checks of a condition value: an SQLSTATE of five digits or
/// capital letters, not of class `00`, and an error code other than 0.
pub(crate) fn check_condition_value(cond: &Cond) -> Result<()> {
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

/// The statements MySQL refuses in a trigger besides: what ends the
/// transaction, on which undoing the statement depends (1422), `FLUSH` and
/// prepared statements (1336).
pub(crate) fn restricted_in_trigger(sql: &str) -> Result<()> {
    let words = crate::sqllex::leading_words(sql, 3);
    let word = |i: usize| {
        words
            .get(i)
            .map(|w| w.to_ascii_lowercase())
            .unwrap_or_default()
    };
    let not_allowed = |what: &str| {
        Err(sp_error(
            1336,
            format!("{what} is not allowed in stored function or trigger"),
        ))
    };
    let (first, second) = (word(0), word(1));
    let commits = match first.as_str() {
        "commit" | "alter" | "truncate" | "rename" | "grant" | "revoke" => true,
        "rollback" => second != "to" && word(2) != "to",
        "start" => second == "transaction",
        "create" | "drop" => second != "temporary",
        "flush" => return not_allowed("FLUSH"),
        "prepare" | "execute" | "deallocate" => return not_allowed("Dynamic SQL"),
        _ => false,
    };
    if commits {
        return Err(sp_error(
            1422,
            "Explicit or implicit commit is not allowed in stored function or trigger.".into(),
        ));
    }
    Ok(())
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
        "check" if matches!(word(1), "table" | "tables") => return bad_statement("CHECK"),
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

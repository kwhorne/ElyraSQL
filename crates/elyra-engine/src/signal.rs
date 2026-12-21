//! `SIGNAL`, `RESIGNAL` and `GET DIAGNOSTICS`: their syntax, and what they do
//! to the diagnostics area (see `crate::diag`).
//!
//! They run in a stored program and outside one. A stored program's local
//! variables, and a trigger's `NEW.col` and `OLD.col`, are read through the
//! `lookup` the caller gives; there are none outside.

use elyra_core::{ConditionItems, Error, Result, Value};

use crate::diag::{self, Area, Condition, Diagnostics, Level};
use crate::proc::{Cond, Fail, Tokens};
use crate::routine_check::sp_error;
use crate::{Session, SpanTok};

/// A condition information item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Item {
    ClassOrigin,
    SubclassOrigin,
    ConstraintCatalog,
    ConstraintSchema,
    ConstraintName,
    CatalogName,
    SchemaName,
    TableName,
    ColumnName,
    CursorName,
    MessageText,
    MysqlErrno,
    /// Read by `GET DIAGNOSTICS` only.
    ReturnedSqlstate,
}

const ITEMS: [(Item, &str); 13] = [
    (Item::ClassOrigin, "CLASS_ORIGIN"),
    (Item::SubclassOrigin, "SUBCLASS_ORIGIN"),
    (Item::ConstraintCatalog, "CONSTRAINT_CATALOG"),
    (Item::ConstraintSchema, "CONSTRAINT_SCHEMA"),
    (Item::ConstraintName, "CONSTRAINT_NAME"),
    (Item::CatalogName, "CATALOG_NAME"),
    (Item::SchemaName, "SCHEMA_NAME"),
    (Item::TableName, "TABLE_NAME"),
    (Item::ColumnName, "COLUMN_NAME"),
    (Item::CursorName, "CURSOR_NAME"),
    (Item::MessageText, "MESSAGE_TEXT"),
    (Item::MysqlErrno, "MYSQL_ERRNO"),
    (Item::ReturnedSqlstate, "RETURNED_SQLSTATE"),
];

impl Item {
    fn named(word: &str) -> Option<Item> {
        ITEMS
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(word))
            .map(|(item, _)| *item)
    }

    fn name(self) -> &'static str {
        ITEMS
            .iter()
            .find(|(item, _)| *item == self)
            .map_or("", |(_, name)| name)
    }

    /// Where `items` holds this item, for those kept there.
    fn slot(self, items: &mut ConditionItems) -> Option<&mut Option<String>> {
        Some(match self {
            Item::ClassOrigin => &mut items.class_origin,
            Item::SubclassOrigin => &mut items.subclass_origin,
            Item::ConstraintCatalog => &mut items.constraint_catalog,
            Item::ConstraintSchema => &mut items.constraint_schema,
            Item::ConstraintName => &mut items.constraint_name,
            Item::CatalogName => &mut items.catalog_name,
            Item::SchemaName => &mut items.schema_name,
            Item::TableName => &mut items.table_name,
            Item::ColumnName => &mut items.column_name,
            Item::CursorName => &mut items.cursor_name,
            Item::MessageText | Item::MysqlErrno | Item::ReturnedSqlstate => return None,
        })
    }

    /// What `GET DIAGNOSTICS` reads of it from `condition`.
    fn of(self, condition: &Condition) -> Value {
        match self {
            Item::MessageText => Value::Text(condition.message.clone()),
            Item::MysqlErrno => Value::UInt(u64::from(condition.code)),
            Item::ReturnedSqlstate => {
                Value::Text(String::from_utf8_lossy(&condition.sqlstate).into_owned())
            }
            other => {
                let mut items = condition.items_set();
                let text = other.slot(&mut items).and_then(Option::take);
                Value::Text(text.unwrap_or_default())
            }
        }
    }
}

/// A value MySQL's grammar takes in these statements: a literal or a
/// variable, no expression.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Operand {
    /// `@name`
    User(String),
    /// `@@name`
    System(String),
    /// A local variable or parameter.
    Local(String),
    /// `NEW.col`, `OLD.col`, or any other qualified name.
    Qualified(Vec<String>),
    /// A literal, as SQL text.
    Literal(String),
}

impl Operand {
    pub(crate) fn parse(t: &mut Tokens<'_>) -> std::result::Result<Operand, Fail> {
        if t.is_punct(b'@') {
            let at = t.at();
            let system = t.adjacent(1) && matches!(t.kind(1), Some(SpanTok::Punct(b'@')));
            t.advance(if system { 2 } else { 1 });
            let named = matches!(
                t.kind(0),
                Some(SpanTok::Word | SpanTok::Quoted | SpanTok::Str)
            );
            if !named || t.after_space() {
                return Err(Fail::At(at));
            }
            let mut name = crate::user_var_name(t.text(0));
            t.advance(1);
            while t.is_punct(b'.')
                && !t.after_space()
                && t.adjacent(1)
                && matches!(t.kind(1), Some(SpanTok::Word | SpanTok::Quoted))
            {
                name.push('.');
                name.push_str(&crate::user_var_name(t.text(1)));
                t.advance(2);
            }
            return Ok(if system {
                Operand::System(name)
            } else {
                Operand::User(name)
            });
        }
        if t.kind(0) == Some(SpanTok::Str) {
            // Strings side by side are one, as in MySQL.
            let mut parts = Vec::new();
            while t.kind(0) == Some(SpanTok::Str) {
                parts.push(t.text(0));
                t.advance(1);
            }
            return Ok(Operand::Literal(match parts.as_slice() {
                [one] => one.to_string(),
                several => format!("CONCAT({})", several.join(", ")),
            }));
        }
        let word = t.word(0).unwrap_or_default().to_string();
        let number = word.starts_with(|c: char| c.is_ascii_digit())
            || (t.is_punct(b'.')
                && t.adjacent(1)
                && t.word(1)
                    .is_some_and(|w| w.starts_with(|c: char| c.is_ascii_digit())));
        if number {
            let text = t.take_number().ok_or(Fail::At(t.at()))?;
            return Ok(Operand::Literal(text));
        }
        if !word.is_empty() && t.kind(1) == Some(SpanTok::Str) {
            let lower = word.to_ascii_lowercase();
            let introduced = t.adjacent(1) && matches!(lower.as_str(), "x" | "b" | "n")
                || lower.starts_with('_')
                || matches!(lower.as_str(), "date" | "time" | "timestamp");
            if introduced {
                let literal = if lower == "n" {
                    t.text(1).to_string()
                } else {
                    format!(
                        "{word}{}{}",
                        if lower.len() > 1 { " " } else { "" },
                        t.text(1)
                    )
                };
                t.advance(2);
                return Ok(Operand::Literal(literal));
            }
        }
        if ["true", "false", "null"]
            .iter()
            .any(|kw| word.eq_ignore_ascii_case(kw))
        {
            t.advance(1);
            return Ok(Operand::Literal(word));
        }
        let mut names = vec![t.name().ok_or(Fail::At(t.at()))?];
        while t.is_punct(b'.') {
            t.advance(1);
            names.push(t.name().ok_or(Fail::At(t.at()))?);
        }
        Ok(match names.len() {
            1 => Operand::Local(names.remove(0)),
            _ => Operand::Qualified(names),
        })
    }

    /// Its value: a local's or a trigger row's from `lookup`.
    fn value(&self, sess: &Session, lookup: Lookup<'_>) -> Result<Value> {
        let unknown =
            |name: String| Error::Raised(1054, format!("Unknown column '{name}' in 'field list'"));
        match self {
            Operand::User(name) => Ok(sess.user_var(name)),
            Operand::System(name) => {
                if !crate::sysvars::is_system_variable(name) {
                    return Err(crate::sysvars::unknown(name));
                }
                Ok(sess.system_var(&format!("@@{name}")))
            }
            Operand::Local(name) => lookup(self)?.ok_or_else(|| unknown(name.clone())),
            Operand::Qualified(names) => lookup(self)?.ok_or_else(|| unknown(names.join("."))),
            Operand::Literal(text) => crate::exec::eval_scalar_as(sess, text),
        }
    }
}

/// Reads a [`Operand::Local`] or [`Operand::Qualified`]: `None` when there is
/// no such variable.
pub(crate) type Lookup<'a> = &'a dyn Fn(&Operand) -> Result<Option<Value>>;

/// `SIGNAL condition [SET ...]` or `RESIGNAL [condition] [SET ...]`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Signal {
    pub(crate) resignal: bool,
    /// The SQLSTATE, or the name of a declared condition.
    pub(crate) condition: Option<Cond>,
    items: Vec<(Item, Operand)>,
}

impl Signal {
    /// Parse from the first word, `SIGNAL` or `RESIGNAL`, on.
    pub(crate) fn parse(t: &mut Tokens<'_>) -> std::result::Result<Signal, Fail> {
        let resignal = t.is_word("resignal");
        t.advance(1);
        let condition = if t.take_word("sqlstate") {
            t.take_word("value");
            let Some(SpanTok::Str) = t.kind(0) else {
                return Err(Fail::At(t.at()));
            };
            let state = Cond::SqlState(t.string());
            crate::routine_check::check_condition_value(&state).map_err(Fail::Raise)?;
            Some(state)
        } else if t.is_word("set") || (resignal && t.at_statement_end()) {
            None
        } else {
            Some(Cond::Named(t.name().ok_or(Fail::At(t.at()))?))
        };
        if condition.is_none() && !resignal {
            return Err(Fail::At(t.at()));
        }
        let mut items: Vec<(Item, Operand)> = Vec::new();
        if t.take_word("set") {
            loop {
                let item = t
                    .word(0)
                    .and_then(Item::named)
                    .filter(|item| *item != Item::ReturnedSqlstate)
                    .ok_or(Fail::At(t.at()))?;
                if items.iter().any(|(set, _)| *set == item) {
                    return Err(Fail::Raise(sp_error(
                        1641,
                        format!("Duplicate condition information item '{}'", item.name()),
                    )));
                }
                t.advance(1);
                t.expect_punct(b'=')?;
                items.push((item, Operand::parse(t)?));
                if !t.take_punct(b',') {
                    break;
                }
            }
        }
        Ok(Signal {
            resignal,
            condition,
            items,
        })
    }

    /// Run it: put its condition in the area, and fail with it unless it is
    /// a warning (SQLSTATE class `01`). `stacked` is the active handler's,
    /// and `sqlstate` the value of `self.condition`.
    pub(crate) fn run(
        &self,
        area: &Diagnostics,
        sess: &Session,
        sqlstate: Option<[u8; 5]>,
        stacked: Option<&Stacked>,
        lookup: Lookup<'_>,
    ) -> Result<()> {
        let mut raised = if self.resignal {
            let Some(stacked) = stacked else {
                return Err(resignal_without_handler());
            };
            // The area is again the one the handler was activated with.
            area.restore(stacked.area.clone());
            area.mark_new();
            stacked.raised.clone()
        } else {
            area.clear();
            Condition::signalled()
        };
        if let Some(sqlstate) = sqlstate {
            let (level, code, text) = match &sqlstate[..2] {
                b"01" => (
                    Level::Warning,
                    1642,
                    "Unhandled user-defined warning condition",
                ),
                b"02" => (
                    Level::Error,
                    1643,
                    "Unhandled user-defined not found condition",
                ),
                _ => (
                    Level::Error,
                    1644,
                    "Unhandled user-defined exception condition",
                ),
            };
            raised.level = level;
            raised.code = code;
            raised.sqlstate = sqlstate;
            if self.resignal {
                // A new condition: only the text is the old one's.
                raised.items = Some(Box::new(ConditionItems {
                    class_origin: Some("ISO 9075".into()),
                    subclass_origin: Some("ISO 9075".into()),
                    ..ConditionItems::default()
                }));
            } else {
                raised.message = text.into();
            }
        }
        if !self.items.is_empty() || self.condition.is_some() {
            // What the server had of its own condition goes on as it was.
            raised.items = Some(Box::new(raised.items_set()));
        }
        for (item, operand) in &self.items {
            let value = operand.value(sess, lookup)?;
            set_item(&mut raised, *item, value, sess)?;
        }
        match stacked.filter(|_| self.resignal && self.condition.is_none()) {
            // The condition that activated the handler, changed in place.
            Some(stacked) => {
                let mut changed = stacked.area.clone();
                if let Some(condition) = changed.conditions.get_mut(stacked.index) {
                    *condition = raised.clone();
                }
                area.restore(changed);
                area.mark_new();
            }
            None => area.push_condition(raised.clone()),
        }
        if raised.level == Level::Error {
            return Err(raised.as_error());
        }
        Ok(())
    }
}

/// The code of `RESIGNAL when handler not active`.
pub(crate) const RESIGNAL_WITHOUT_HANDLER: u16 = 1645;

fn resignal_without_handler() -> Error {
    sp_error(
        RESIGNAL_WITHOUT_HANDLER,
        "RESIGNAL when handler not active".into(),
    )
}

/// Set `item` of `condition` to `value`, checked as MySQL checks it: no NULL
/// (1231), an error code of 1 to 65535 (1231), and a text of at most 128
/// characters for the message and 64 for the others -- cut with warning 1647
/// outside strict mode, error 1648 in it.
fn set_item(condition: &mut Condition, item: Item, value: Value, sess: &Session) -> Result<()> {
    let refused = |value: &str| {
        sp_error(
            1231,
            format!(
                "Variable '{}' can't be set to the value of '{value}'",
                item.name()
            ),
        )
    };
    let Some(mut text) = value.to_wire_string() else {
        return Err(refused("NULL"));
    };
    if item == Item::MysqlErrno {
        condition.code = errno(&value, &text)
            .filter(|code| *code != 0)
            .ok_or_else(|| refused(&text))?;
        return Ok(());
    }
    let max = if item == Item::MessageText { 128 } else { 64 };
    if let Some((cut, _)) = text.char_indices().nth(max) {
        if sess.strict_sql_mode() {
            return Err(sp_error(
                1648,
                format!("Data too long for condition item '{}'", item.name()),
            ));
        }
        diag::warning(1647, || {
            format!("Data truncated for condition item '{}'", item.name())
        });
        text.truncate(cut);
    }
    match item.slot(condition.items.get_or_insert_with(Default::default)) {
        Some(slot) => *slot = Some(text),
        None => condition.message = text,
    }
    Ok(())
}

/// `value`, written `text`, as an error code: a number rounded, a string by
/// the number it starts with (warning 1292 when that is not all of it).
fn errno(value: &Value, text: &str) -> Option<u16> {
    let whole = match value {
        Value::Text(_) | Value::Bytes(_) | Value::Json(_) => {
            let trimmed = text.trim_start();
            let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 || digits != trimmed.trim_end().len() {
                diag::warning(1292, || {
                    format!("Truncated incorrect INTEGER value: '{text}'")
                });
            }
            trimmed[..digits].parse::<u16>().ok()?
        }
        number => {
            let rounded = number.as_f64()?.round();
            if !(0.0..=65535.0).contains(&rounded) {
                return None;
            }
            rounded as u16
        }
    };
    Some(whole)
}

/// What an active handler was activated with.
#[derive(Debug, Clone)]
pub(crate) struct Stacked {
    /// The diagnostics area then: `GET STACKED DIAGNOSTICS`.
    pub(crate) area: Area,
    /// The condition that activated it, and where in the area it is.
    pub(crate) raised: Condition,
    pub(crate) index: usize,
    pub(crate) row_count: i64,
}

/// Where `GET DIAGNOSTICS` puts a value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    User(String),
    Local(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatementItem {
    Number,
    RowCount,
}

/// `GET [CURRENT | STACKED] DIAGNOSTICS ...`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GetDiagnostics {
    pub(crate) stacked: bool,
    what: What,
}

#[derive(Debug, Clone, PartialEq)]
enum What {
    Statement(Vec<(Target, StatementItem)>),
    Condition(Operand, Vec<(Target, Item)>),
}

impl GetDiagnostics {
    /// Parse from the first word, `GET`, on.
    pub(crate) fn parse(t: &mut Tokens<'_>) -> std::result::Result<GetDiagnostics, Fail> {
        t.advance(1);
        let stacked = t.take_word("stacked");
        if !stacked {
            t.take_word("current");
        }
        if !t.take_word("diagnostics") {
            return Err(Fail::At(t.at()));
        }
        let what = if t.is_word("condition") && !matches!(t.kind(1), Some(SpanTok::Punct(b'='))) {
            t.advance(1);
            let number = Operand::parse(t)?;
            What::Condition(number, assignments(t, Item::named)?)
        } else {
            What::Statement(assignments(t, |word| {
                if word.eq_ignore_ascii_case("number") {
                    Some(StatementItem::Number)
                } else if word.eq_ignore_ascii_case("row_count") {
                    Some(StatementItem::RowCount)
                } else {
                    None
                }
            })?)
        };
        Ok(GetDiagnostics { stacked, what })
    }

    pub(crate) fn targets(&self) -> Vec<&Target> {
        match &self.what {
            What::Statement(items) => items.iter().map(|(target, _)| target).collect(),
            What::Condition(_, items) => items.iter().map(|(target, _)| target).collect(),
        }
    }

    /// The values it reads, with where each goes: from `stacked`, the active
    /// handler's, or from the area. The area is left as it is, but for a
    /// condition number there is no condition for: error 1758 is added to it
    /// and nothing is assigned -- and the statement succeeds, as in MySQL.
    pub(crate) fn run(
        &self,
        area: &Diagnostics,
        sess: &Session,
        stacked: Option<&Stacked>,
        lookup: Lookup<'_>,
    ) -> Result<Vec<(Target, Value)>> {
        let (conditions, row_count) = if self.stacked {
            let stacked = stacked.ok_or_else(|| {
                sp_error(
                    diag::GET_STACKED_WITHOUT_HANDLER,
                    "GET STACKED DIAGNOSTICS when handler not active".into(),
                )
            })?;
            (stacked.area.conditions.clone(), stacked.row_count)
        } else {
            (area.conditions(), sess.row_count())
        };
        match &self.what {
            What::Statement(items) => Ok(items
                .iter()
                .map(|(target, item)| {
                    let value = match item {
                        StatementItem::Number => Value::UInt(conditions.len() as u64),
                        StatementItem::RowCount => Value::Int(row_count),
                    };
                    (target.clone(), value)
                })
                .collect()),
            What::Condition(number, items) => {
                let number = condition_number(&number.value(sess, lookup)?);
                let condition = number.and_then(|n| conditions.get(n.checked_sub(1)?));
                let Some(condition) = condition else {
                    area.push(Level::Error, 1758, "Invalid condition number".into());
                    return Ok(Vec::new());
                };
                Ok(items
                    .iter()
                    .map(|(target, item)| (target.clone(), item.of(condition)))
                    .collect())
            }
        }
    }
}

fn condition_number(value: &Value) -> Option<usize> {
    let number = match value {
        Value::Null => return None,
        Value::Text(text) => text.trim().parse::<f64>().ok()?,
        other => other.as_f64()?,
    }
    .round();
    (1.0..=65535.0).contains(&number).then_some(number as usize)
}

/// `target = ITEM [, ...]`.
fn assignments<T>(
    t: &mut Tokens<'_>,
    item: impl Fn(&str) -> Option<T>,
) -> std::result::Result<Vec<(Target, T)>, Fail> {
    let mut out = Vec::new();
    loop {
        let start = t.at();
        let target = match t.kind(0) {
            Some(SpanTok::Punct(b'@')) => match Operand::parse(t)? {
                Operand::User(name) => Target::User(name),
                _ => return Err(Fail::At(start)),
            },
            _ => {
                let name = t.name().ok_or(Fail::At(start))?;
                if t.is_punct(b'.') {
                    // A trigger's `NEW.col` is no target, in MySQL either.
                    return Err(Fail::Raise(Error::UndeclaredVariable(name)));
                }
                Target::Local(name)
            }
        };
        t.expect_punct(b'=')?;
        let value = t.word(0).and_then(&item).ok_or(Fail::At(t.at()))?;
        t.advance(1);
        out.push((target, value));
        if !t.take_punct(b',') {
            return Ok(out);
        }
    }
}

/// Whether `sql` is a `RESIGNAL` or a `GET DIAGNOSTICS`, which start with the
/// diagnostics area as the statement before left it.
pub(crate) fn keeps_area(sql: &str) -> bool {
    is_statement(sql)
        && crate::sqllex::leading_words(sql, 1)
            .first()
            .is_some_and(|word| !word.eq_ignore_ascii_case("signal"))
}

/// Whether `sql` is one of these statements, by its first words: `SIGNAL`,
/// `RESIGNAL`, or `GET` followed by `CURRENT`, `STACKED` or `DIAGNOSTICS`.
/// Every statement is asked, so it looks at no more than those words.
pub(crate) fn is_statement(sql: &str) -> bool {
    let sql = sql.trim_start();
    let starts = |kw: &str| {
        sql.get(..kw.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(kw))
    };
    // A comment may stand before them.
    if !(starts("signal")
        || starts("resignal")
        || starts("get")
        || sql.starts_with(['/', '-', '#']))
    {
        return false;
    }
    let words = crate::sqllex::leading_words(sql, 2);
    let word = |i: usize| words.get(i).map(String::as_str).unwrap_or_default();
    is_signal_word(word(0)) || is_get_diagnostics(word(0), word(1))
}

pub(crate) fn is_signal_word(word: &str) -> bool {
    word.eq_ignore_ascii_case("signal") || word.eq_ignore_ascii_case("resignal")
}

pub(crate) fn is_get_diagnostics(first: &str, second: &str) -> bool {
    first.eq_ignore_ascii_case("get")
        && ["diagnostics", "current", "stacked"]
            .iter()
            .any(|kw| second.eq_ignore_ascii_case(kw))
}

/// Run `sql`, one of these statements, outside a stored program.
pub(crate) fn run_statement(sql: &str, sess: &Session) -> Result<()> {
    let area = sess.diagnostics();
    let no_locals: Lookup<'_> = &|_| Ok(None);
    let mut t = Tokens::new(sql);
    let failed = |fail: Fail| fail.into_error(sql);
    if t.word(0).is_some_and(|w| w.eq_ignore_ascii_case("get")) {
        let get = GetDiagnostics::parse(&mut t).map_err(failed)?;
        t.end_of_statement().map_err(failed)?;
        for target in get.targets() {
            if let Target::Local(name) = target {
                return Err(Error::UndeclaredVariable(name.clone()));
            }
        }
        for (target, value) in get.run(area, sess, None, no_locals)? {
            if let Target::User(name) = target {
                sess.set_user_var(&name, value);
            }
        }
        return Ok(());
    }
    let signal = Signal::parse(&mut t).map_err(failed)?;
    t.end_of_statement().map_err(failed)?;
    let sqlstate = match &signal.condition {
        Some(Cond::Named(name)) => return Err(undefined_condition(name)),
        other => other.as_ref().and_then(Cond::sqlstate),
    };
    signal.run(area, sess, sqlstate, None, no_locals)
}

pub(crate) fn undefined_condition(name: &str) -> Error {
    sp_error(1319, format!("Undefined CONDITION: {name}"))
}

/// `SIGNAL` of a condition declared for an error code.
pub(crate) fn condition_of_code() -> Error {
    sp_error(
        1646,
        "SIGNAL/RESIGNAL can only use a CONDITION defined with SQLSTATE".into(),
    )
}

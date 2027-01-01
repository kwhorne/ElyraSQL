//! What a table definition or an `ALTER TABLE` says that sqlparser does not
//! read, in a form it does.
//!
//! A clause of an `ALTER TABLE` becomes the name of a `DROP CONSTRAINT`, as
//! `DROP INDEX` does (see `indexddl`), and `NOT ENFORCED` a term of the CHECK.

use elyra_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sqlparser::ast::{AlterTableOperation, BinaryOperator, Expr, Value};

use crate::indexddl::{quoted, tokens, unquoted, Tok};

/// A clause of an `ALTER TABLE` of MySQL's own.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Clause {
    /// Every `RENAME {INDEX | KEY} a TO b` of the statement: they are read
    /// against the indexes as they were, so that two can swap names.
    RenameIndexes(Vec<(String, String)>),
    /// `ALTER INDEX i {VISIBLE | INVISIBLE}`.
    IndexVisible { index: String, visible: bool },
    /// `ALTER {CHECK | CONSTRAINT} c [NOT] ENFORCED`.
    Enforced {
        check: String,
        /// Said as `CONSTRAINT`, which has errors of its own.
        constraint: bool,
        enforced: bool,
    },
}

/// What the name of a `DROP CONSTRAINT` that is a [`Clause`] starts with. No
/// name a client gives starts with a control character.
const CLAUSE: &str = "\u{1}clause ";

impl Clause {
    fn written(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        format!(" DROP CONSTRAINT {}", quoted(&format!("{CLAUSE}{json}")))
    }

    /// The clause `name` stands for, if it does for one.
    pub(crate) fn read(name: &str) -> Option<Clause> {
        serde_json::from_str(name.strip_prefix(CLAUSE)?).ok()
    }

    pub(crate) fn of(op: &AlterTableOperation) -> Option<Clause> {
        match op {
            AlterTableOperation::DropConstraint { name, .. } => Clause::read(&name.value),
            _ => None,
        }
    }
}

/// The words of `spec`, if it has nothing else.
fn words(spec: &str) -> Option<Vec<String>> {
    let text = spec.trim_end().trim_end_matches(';');
    let word = |t: Tok| match t {
        Tok::Word(w) => Some(w.text),
        _ => None,
    };
    tokens(text).into_iter().map(word).collect()
}

/// `specs`, the clauses of an `ALTER TABLE`, with those [`Clause`] has written
/// as one the parser reads; `None` when there is none.
pub(crate) fn rewrite(specs: &[String]) -> Option<Vec<String>> {
    let mut out = Vec::with_capacity(specs.len());
    let mut renames = Vec::new();
    for spec in specs {
        let words = words(spec).unwrap_or_default();
        let is = |i: usize, kw: &str| words.get(i).is_some_and(|w| w.eq_ignore_ascii_case(kw));
        let name = |i: usize| unquoted(&words[i]);
        if words.len() == 5
            && is(0, "rename")
            && (is(1, "index") || is(1, "key"))
            && is(3, "to")
            && !is(2, "primary")
            && !is(4, "primary")
        {
            renames.push((name(2), name(4)));
            continue;
        }
        let clause = if words.len() == 4
            && is(0, "alter")
            && is(1, "index")
            && (is(3, "visible") || is(3, "invisible"))
        {
            Clause::IndexVisible {
                index: name(2),
                visible: is(3, "visible"),
            }
        } else if is(0, "alter")
            && (is(1, "check") || is(1, "constraint"))
            && (words.len() == 4 && is(3, "enforced")
                || words.len() == 5 && is(3, "not") && is(4, "enforced"))
        {
            Clause::Enforced {
                check: name(2),
                constraint: is(1, "constraint"),
                enforced: words.len() == 4,
            }
        } else {
            out.push(spec.clone());
            continue;
        };
        out.push(clause.written());
    }
    if !renames.is_empty() {
        out.push(Clause::RenameIndexes(renames).written());
    } else if out == specs {
        return None;
    }
    Some(out)
}

/// The text that, ANDed to a CHECK, says it is `NOT ENFORCED`.
const NOT_ENFORCED: &str = "\u{1}not enforced";

/// `item`, a column or a CHECK of a definition, with the `[NOT] ENFORCED`
/// after each `CHECK (...)` taken out or written into it; `None` without one.
pub(crate) fn enforcement(item: &str) -> Option<String> {
    let tokens = tokens(item);
    let word = |i: usize, kw: &str| matches!(tokens.get(i), Some(Tok::Word(w)) if w.text.eq_ignore_ascii_case(kw));
    let mut out = item.to_string();
    let mut changed = false;
    // Back to front, so earlier offsets stay valid.
    for i in (0..tokens.len()).rev().filter(|&i| word(i, "check")) {
        let Some(Tok::Other(open, _)) = tokens.get(i + 1) else {
            continue;
        };
        if item.as_bytes()[*open] != b'(' {
            continue;
        }
        let Some(end) = crate::sqllex::matching_paren_end(item, *open) else {
            continue;
        };
        let starts = |t: &Tok| match t {
            Tok::Word(w) => w.start >= end,
            Tok::Other(start, _) => *start >= end,
            Tok::Eq => false,
        };
        let Some(next) = tokens.iter().position(starts) else {
            continue;
        };
        let not = word(next, "not");
        let last = next + usize::from(not);
        if !word(last, "enforced") {
            continue;
        }
        let expr = &item[*open..end];
        let check = match not {
            true => format!("({expr} AND '{NOT_ENFORCED}')"),
            false => expr.to_string(),
        };
        out.replace_range(*open..tokens[last].end(), &check);
        changed = true;
    }
    changed.then_some(out)
}

/// The expression of a CHECK and whether it is enforced (see [`enforcement`]).
pub(crate) fn read_check(expr: &Expr) -> (&Expr, bool) {
    if let Expr::BinaryOp {
        left,
        op: BinaryOperator::And,
        right,
    } = expr
    {
        if matches!(right.as_ref(), Expr::Value(Value::SingleQuotedString(s)) if s == NOT_ENFORCED)
        {
            return match left.as_ref() {
                Expr::Nested(inner) => (inner, false),
                other => (other, false),
            };
        }
    }
    (expr, true)
}

/// `item`, whose column is called by its word number `name`, with the
/// standard's names for a character type written as MySQL's `CHAR` and
/// `VARCHAR`: `NATIONAL CHAR VARYING(8)`, `NCHAR(3)`, `CHARACTER VARYING(7)`.
/// `None` if its type is none of them.
pub(crate) fn character_type(item: &str, name: usize) -> Option<String> {
    let tokens = tokens(item);
    let word = |i: usize| match tokens.get(i) {
        Some(Tok::Word(w)) => w.text.to_ascii_lowercase(),
        _ => String::new(),
    };
    let first = name + 1;
    let (is, after) = (word(first), word(first + 1));
    let varies = |w: &str| w == "varying";
    let (ty, count) = match (is.as_str(), after.as_str()) {
        ("national", "varchar") => ("VARCHAR", 2),
        ("national", "char" | "character") => match varies(&word(first + 2)) {
            true => ("VARCHAR", 3),
            false => ("CHAR", 2),
        },
        ("nchar", "varying" | "varchar") => ("VARCHAR", 2),
        ("nchar", _) => ("CHAR", 1),
        ("nvarchar", _) => ("VARCHAR", 1),
        ("char" | "character", "varying") => ("VARCHAR", 2),
        _ => return None,
    };
    let (Tok::Word(start), end) = (&tokens[first], tokens[first + count - 1].end()) else {
        return None;
    };
    Some(format!("{}{ty}{}", &item[..start.start], &item[end..]))
}

/// The end of a `DROP INDEX i ON t` before its `ALGORITHM [=] a` and `LOCK [=]
/// l`, which change nothing here; `words` are the statement's.
pub(crate) fn drop_index_options(words: &[Option<&str>]) -> Result<usize> {
    let mut end = words.len();
    let (mut algorithm, mut lock) = (None, None);
    // `words` has `None` for the `=`.
    while end > 5 {
        let value = words[end - 1];
        let at = match words[end - 2] {
            None => end - 3,
            Some(_) => end - 2,
        };
        let (Some(value), Some(Some(key))) = (value, words.get(at)) else {
            break;
        };
        let slot = match key.to_ascii_lowercase().as_str() {
            "algorithm" => &mut algorithm,
            "lock" => &mut lock,
            _ => break,
        };
        slot.get_or_insert(value.to_ascii_uppercase());
        end = at;
    }
    if let Some(a) = &algorithm {
        if !["DEFAULT", "INSTANT", "INPLACE", "COPY"].contains(&a.as_str()) {
            return Err(Error::Raised(1800, format!("Unknown ALGORITHM '{a}'")));
        }
    }
    if let Some(l) = &lock {
        if !["DEFAULT", "NONE", "SHARED", "EXCLUSIVE"].contains(&l.as_str()) {
            return Err(Error::Raised(1801, format!("Unknown LOCK type '{l}'")));
        }
    }
    if (algorithm.as_deref(), lock.as_deref()) == (Some("COPY"), Some("NONE")) {
        return Err(Error::Raised(
            1846,
            "LOCK=NONE is not supported. Reason: COPY algorithm requires a lock. Try LOCK=SHARED."
                .into(),
        ));
    }
    Ok(end)
}

/// What a `CREATE TABLE` says that the parser does not read, held for the
/// statement while the rest of it runs.
#[derive(Debug, Clone, Default)]
pub(crate) struct CreateExtras {
    /// Its `PARTITION BY`.
    pub partitioning: Option<crate::catalog::PartitionSpec>,
    pub duplicates: Option<Duplicates>,
}

/// What becomes of a row of a `CREATE TABLE ... SELECT` whose key is taken,
/// if it is not an error.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Duplicates {
    Ignore,
    Replace,
}

/// A `CREATE TABLE ... {IGNORE | REPLACE} [AS] SELECT` without the word.
pub(crate) fn split_duplicates(sql: &str) -> Option<(String, Duplicates)> {
    if !crate::contains_ci(sql, "ignore") && !crate::contains_ci(sql, "replace") {
        return None;
    }
    let tokens = crate::spanned_tokens(sql);
    let word = |i: usize, kw: &str| {
        tokens.get(i).is_some_and(|(kind, range)| {
            *kind == crate::SpanTok::Word && sql[range.clone()].eq_ignore_ascii_case(kw)
        })
    };
    let mut depth = 0i32;
    for (i, (kind, range)) in tokens.iter().enumerate() {
        match kind {
            crate::SpanTok::Punct(b'(') => depth += 1,
            crate::SpanTok::Punct(b')') => depth -= 1,
            _ if depth > 0 || i < 3 => {}
            _ if word(i, "select") || word(i, "with") => return None,
            _ if word(i, "ignore") || word(i, "replace") => {
                let duplicates = match word(i, "ignore") {
                    true => Duplicates::Ignore,
                    false => Duplicates::Replace,
                };
                let rest = format!("{} {}", &sql[..range.start], &sql[range.end..]);
                return Some((rest, duplicates));
            }
            _ => {}
        }
    }
    None
}

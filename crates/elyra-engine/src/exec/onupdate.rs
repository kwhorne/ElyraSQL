//! `ON UPDATE CURRENT_TIMESTAMP`: a DATETIME or TIMESTAMP column set to the
//! time of the statement in every row an UPDATE changes, unless the statement
//! assigns the column itself.

use super::*;

/// The clause of a column of type `data_type` as it is stored: MySQL's 1294
/// for one that is no date with a time, whose fraction has other digits, or
/// that names anything but the current time.
pub(super) fn clause(column: &str, data_type: &DataType, expr: &Expr) -> Result<String> {
    let invalid = || {
        Error::Raised(
            1294,
            format!("Invalid ON UPDATE clause for '{column}' column"),
        )
    };
    let declared = match data_type {
        DataType::Datetime(digits) | DataType::Timestamp(digits, _) => digits.unwrap_or(0),
        _ => return Err(invalid()),
    };
    let text = expr.to_string().to_ascii_uppercase();
    let (name, digits) = match text.split_once('(') {
        Some((name, rest)) => {
            let digits = rest.strip_suffix(')').ok_or_else(invalid)?.trim();
            let digits = match digits {
                "" => 0,
                digits => digits.parse::<u64>().map_err(|_| invalid())?,
            };
            (name, digits)
        }
        None => (text.as_str(), 0),
    };
    if !matches!(
        name,
        "CURRENT_TIMESTAMP" | "NOW" | "LOCALTIME" | "LOCALTIMESTAMP"
    ) || digits != declared
    {
        return Err(invalid());
    }
    Ok(match digits {
        0 => "CURRENT_TIMESTAMP".into(),
        n => format!("CURRENT_TIMESTAMP({n})"),
    })
}

/// The columns of one table a statement stamps, with the time it does.
#[derive(Default)]
pub(super) struct OnUpdate(Vec<(usize, Value)>);

impl OnUpdate {
    /// The columns of `def` with the clause that `assigned` is false for.
    pub(super) fn of(def: &TableDef, assigned: impl Fn(usize) -> bool) -> Result<OnUpdate> {
        if def.extras.columns.is_empty() {
            return Ok(OnUpdate::default());
        }
        let mut stamps = Vec::new();
        for (at, column) in def.schema.columns.iter().enumerate() {
            let clause = def
                .extras
                .column(&column.name)
                .and_then(|extra| extra.on_update.as_deref());
            if let Some(clause) = clause.filter(|_| !assigned(at)) {
                let now = eval_expr(&parse_scalar_expr(clause)?)?;
                stamps.push((at, coerce_into(now, column)?));
            }
        }
        Ok(OnUpdate(stamps))
    }

    /// Stamp `new`, the row `old` becomes, if it is another; whether it did.
    pub(super) fn stamp(&self, old: &[Value], new: &mut [Value]) -> bool {
        if self.0.is_empty() || *old == *new {
            return false;
        }
        for (at, now) in &self.0 {
            new[*at] = now.clone();
        }
        true
    }
}

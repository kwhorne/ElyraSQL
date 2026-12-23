//! `JSON_TABLE(doc, path COLUMNS (...)) alias`: the rows of one document.
//!
//! The parser reads it into a table factor of its own. Its document is an
//! expression over the tables before it in the FROM, so `exec::build_from`
//! evaluates that once for each row joined so far and asks [`Table::rows`]
//! for what it gives.
//!
//! The paths are read here and not by `elyra_core::json`, which has no
//! wildcards: `$`, `.key`, `."key"`, `.*`, `[n]`, `[last]`, `[last-n]`,
//! `[n to m]`, `[*]` and `**`.

use elyra_core::json::{self, Json};
use elyra_core::{ColumnDef, ColumnType, Error, JsonError, Result, Schema, Value};
use sqlparser::ast::{
    DataType, JsonTableColumn, JsonTableColumnErrorHandling as Handling, JsonTableNamedColumn,
    Value as SqlValue,
};

use crate::exec;
use crate::jsonvalue::{self, Ret};

/// How many `NESTED PATH`s one `JSON_TABLE` may have, as in MySQL.
const MAX_NESTED: usize = 16;

/// What a `JSON_TABLE`'s path and `COLUMNS` say.
pub(crate) struct Table {
    pub(crate) schema: Schema,
    path: Path,
    level: Level,
}

/// The columns of one `COLUMNS (...)`, each with its place in the row.
#[derive(Default)]
struct Level {
    ordinals: Vec<usize>,
    columns: Vec<Column>,
    nested: Vec<(Path, Level)>,
    /// The places of its columns and of those nested in it.
    places: std::ops::Range<usize>,
}

struct Column {
    place: usize,
    path: Path,
    exists: bool,
    kind: Kind,
    on_empty: On,
    on_error: On,
}

enum On {
    Null,
    Error,
    Value(Value),
}

/// What a value is converted to.
struct Kind {
    def: ColumnDef,
    /// The bounds of an integer.
    bounds: Option<(i128, i128)>,
    /// MySQL's name for it in 3156.
    cast: &'static str,
}

/// Why a value is not one of a column's type.
enum Unfit {
    /// An array or an object for a scalar.
    Structure,
    Value,
    Range,
}

impl Unfit {
    fn error(self, kind: &Kind) -> Error {
        let name = &kind.def.name;
        match self {
            Unfit::Structure => Error::Raised(
                3666,
                format!(
                    "Can't store an array or an object in the scalar JSON_TABLE column '{name}'"
                ),
            ),
            Unfit::Value => Error::Raised(
                3156,
                format!(
                    "Invalid JSON value for CAST to {} from column {name} at row 1",
                    kind.cast
                ),
            ),
            Unfit::Range => Error::Raised(
                3669,
                format!("Value is out of range for JSON_TABLE's column '{name}'"),
            ),
        }
    }
}

impl Table {
    /// `alias` is for MySQL's errors.
    pub(crate) fn new(path: &SqlValue, columns: &[JsonTableColumn], alias: &str) -> Result<Table> {
        let mut defs = Vec::new();
        let mut nested = 0;
        let level = level(columns, &mut defs, &mut nested, alias)?;
        for (i, def) in defs.iter().enumerate() {
            let named = |other: &ColumnDef| other.name.eq_ignore_ascii_case(&def.name);
            if defs[..i].iter().any(named) {
                return Err(Error::Raised(
                    1060,
                    format!("Duplicate column name '{}'", def.name),
                ));
            }
        }
        Ok(Table {
            schema: Schema::new(defs),
            path: path_of(path)?,
            level,
        })
    }

    /// The rows of `doc`, given to `row` one at a time.
    pub(crate) fn rows(
        &self,
        doc: &Value,
        row: &mut dyn FnMut(Vec<Value>) -> Result<()>,
    ) -> Result<()> {
        let parsed = match doc {
            Value::Null => return Ok(()),
            Value::Json(text) => json::parse(text),
            Value::Text(text) => json::parse_text(text),
            _ => {
                return Err(Error::Json(
                    JsonError::Type,
                    "Invalid data type for JSON data in argument 1 to function json_table; \
                     a JSON string or JSON type is required."
                        .into(),
                ))
            }
        };
        let doc = parsed.ok_or_else(|| invalid_text("json_table"))?;
        let mut values = vec![Value::Null; self.schema.columns.len()];
        for (i, node) in self.path.find(&doc).into_iter().enumerate() {
            self.level.emit(node, i + 1, &mut values, row)?;
        }
        Ok(())
    }
}

fn invalid_text(function: &str) -> Error {
    Error::Json(
        JsonError::Text,
        format!("Invalid JSON text in argument 1 to function {function}: \"Invalid value.\""),
    )
}

fn level(
    columns: &[JsonTableColumn],
    defs: &mut Vec<ColumnDef>,
    nested: &mut usize,
    alias: &str,
) -> Result<Level> {
    let start = defs.len();
    let mut level = Level::default();
    for column in columns {
        match column {
            JsonTableColumn::ForOrdinality(name) => {
                level.ordinals.push(defs.len());
                defs.push(exec::declared_column(&name.value, &DataType::BigInt(None))?);
            }
            JsonTableColumn::Named(named) => {
                let column = Column::new(named, defs.len())?;
                defs.push(column.kind.def.clone());
                level.columns.push(column);
            }
            JsonTableColumn::Nested(inner) => {
                *nested += 1;
                if *nested > MAX_NESTED {
                    return Err(Error::Raised(
                        3670,
                        format!(
                            "More than supported {MAX_NESTED} NESTED PATHs were found in \
                             JSON_TABLE '{alias}'"
                        ),
                    ));
                }
                let path = path_of(&inner.path)?;
                let inner = self::level(&inner.columns, defs, nested, alias)?;
                level.nested.push((path, inner));
            }
        }
    }
    level.places = start..defs.len();
    Ok(level)
}

impl Level {
    /// The rows of `node`, the `ordinal`th its path found: one for each row
    /// of each nested path, whose siblings are NULL there, or one with them
    /// all NULL.
    fn emit(
        &self,
        node: &Json,
        ordinal: usize,
        values: &mut [Value],
        row: &mut dyn FnMut(Vec<Value>) -> Result<()>,
    ) -> Result<()> {
        for place in &self.ordinals {
            values[*place] = Value::Int(ordinal as i64);
        }
        for column in &self.columns {
            values[column.place] = column.value(node)?;
        }
        let mut found = false;
        for (path, level) in &self.nested {
            for (i, node) in path.find(node).into_iter().enumerate() {
                found = true;
                level.emit(node, i + 1, values, row)?;
            }
            values[level.places.clone()].fill(Value::Null);
        }
        if found {
            return Ok(());
        }
        row(values.to_vec())
    }
}

impl Column {
    fn new(named: &JsonTableNamedColumn, place: usize) -> Result<Column> {
        let kind = Kind::new(&named.name.value, &named.r#type)?;
        if named.exists && (named.on_empty.is_some() || named.on_error.is_some()) {
            return Err(Error::Parse(
                "an EXISTS PATH column has no ON EMPTY and no ON ERROR".into(),
            ));
        }
        let on = |handling: &Option<Handling>| -> Result<On> {
            Ok(match handling {
                None | Some(Handling::Null) => On::Null,
                Some(Handling::Error) => On::Error,
                // Converted whether or not it is needed, as in MySQL.
                Some(Handling::Default(default)) => On::Value(kind.default_value(default)?),
            })
        };
        Ok(Column {
            place,
            path: path_of(&named.path)?,
            exists: named.exists,
            on_empty: on(&named.on_empty)?,
            on_error: on(&named.on_error)?,
            kind,
        })
    }

    fn value(&self, node: &Json) -> Result<Value> {
        let found = self.path.find(node);
        if self.exists {
            let exists = Json::Num(u8::from(!found.is_empty()).to_string());
            return self
                .kind
                .convert(&exists)
                .map_err(|unfit| unfit.error(&self.kind));
        }
        let converted = match found.as_slice() {
            [] => {
                return match &self.on_empty {
                    On::Null => Ok(Value::Null),
                    On::Value(value) => Ok(value.clone()),
                    On::Error => Err(Error::Raised(
                        3665,
                        format!(
                            "Missing value for JSON_TABLE column '{}'",
                            self.kind.def.name
                        ),
                    )),
                }
            }
            [Json::Null] => return Ok(Value::Null),
            [one] => self.kind.convert(one),
            // Several are an array of them.
            several => match self.kind.def.ty {
                ColumnType::Json => {
                    let all = several.iter().map(|&json| json.clone()).collect();
                    self.kind.convert(&Json::Arr(all))
                }
                _ => Err(Unfit::Structure),
            },
        };
        converted.or_else(|unfit| match &self.on_error {
            On::Null => Ok(Value::Null),
            On::Value(value) => Ok(value.clone()),
            On::Error => Err(unfit.error(&self.kind)),
        })
    }
}

impl Kind {
    fn new(name: &str, data_type: &DataType) -> Result<Kind> {
        let def = exec::declared_column(name, data_type)?;
        let declared = exec::declaration_from_data_type(data_type)?.data_type;
        let bits = match declared.as_str() {
            "tinyint" => Some(8),
            "smallint" => Some(16),
            "mediumint" => Some(24),
            "int" => Some(32),
            "bigint" => Some(64),
            _ => None,
        };
        let cast = match declared.as_str() {
            _ if matches!(data_type, DataType::Bit(_) | DataType::BitVarying(_)) => "",
            _ if bits.is_some() => "INTEGER",
            "year" => "INTEGER",
            "decimal" => "DECIMAL",
            "float" | "double" => "DOUBLE",
            "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "varbinary"
            | "tinyblob" | "blob" | "mediumblob" | "longblob" | "json" | "date" | "datetime"
            | "timestamp" | "time" => "CHAR",
            _ => "",
        };
        if cast.is_empty() {
            return Err(Error::Unsupported(format!(
                "a JSON_TABLE column of type {data_type}"
            )));
        }
        Ok(Kind {
            bounds: bits.map(|bits| exec::int_bounds(bits, def.ty == ColumnType::UInt)),
            def,
            cast,
        })
    }

    /// `DEFAULT 'json' ON ...`: the text is JSON, of the column's type.
    fn default_value(&self, default: &SqlValue) -> Result<Value> {
        let (SqlValue::SingleQuotedString(text) | SqlValue::DoubleQuotedString(text)) = default
        else {
            return Err(Error::Unsupported(
                "non-string DEFAULT value for a column in a JSON_TABLE expression".into(),
            ));
        };
        let json = json::parse_text(text).ok_or_else(|| invalid_text("JSON_TABLE"))?;
        self.convert(&json).map_err(|unfit| match unfit {
            Unfit::Structure => Error::InvalidDefault(self.def.name.clone()),
            unfit => unfit.error(self),
        })
    }

    fn convert(&self, json: &Json) -> std::result::Result<Value, Unfit> {
        let ty = &self.def.ty;
        if *ty == ColumnType::Json {
            return Ok(Value::Json(json.to_json_string()));
        }
        if matches!(json, Json::Arr(_) | Json::Obj(_)) {
            return Err(Unfit::Structure);
        }
        let limit = self.def.result_metadata.character_max_length;
        let value = if let Some((low, high)) = self.bounds {
            let whole = jsonvalue::whole(json).ok_or(Unfit::Value)?;
            if whole < low || whole > high {
                return Err(Unfit::Range);
            }
            match ty {
                ColumnType::UInt => Value::UInt(whole as u64),
                _ => Value::Int(whole as i64),
            }
        } else {
            match ty {
                ColumnType::Text => {
                    let mut text = json.to_unquoted();
                    if let Some(limit) = limit {
                        // Spaces past the end are no loss.
                        if let Some((end, _)) = text.char_indices().nth(limit as usize) {
                            if !text[end..].bytes().all(|b| b == b' ') {
                                return Err(Unfit::Range);
                            }
                            text.truncate(end);
                        }
                    }
                    Value::Text(text)
                }
                ColumnType::Bytes => {
                    let bytes = json.to_unquoted().into_bytes();
                    if limit.is_some_and(|limit| bytes.len() > limit as usize) {
                        return Err(Unfit::Range);
                    }
                    Value::Bytes(bytes)
                }
                ColumnType::Decimal(..) => match jsonvalue::convert(json, Ret::Double) {
                    _ if matches!(json, Json::Null) => return Err(Unfit::Value),
                    number => {
                        let ColumnType::Decimal(m, d) = *ty else {
                            unreachable!("matched above")
                        };
                        match (jsonvalue::convert(json, Ret::Decimal(m, d)), number) {
                            (Some(value), _) => value,
                            (None, Some(_)) => return Err(Unfit::Range),
                            (None, None) => return Err(Unfit::Value),
                        }
                    }
                },
                ColumnType::Float => jsonvalue::convert(json, Ret::Double).ok_or(Unfit::Value)?,
                // A YEAR.
                ColumnType::Int => {
                    let year = jsonvalue::whole(json).ok_or(Unfit::Value)?;
                    Value::Int(i64::try_from(year).map_err(|_| Unfit::Range)?)
                }
                _ if matches!(json, Json::Null) => return Err(Unfit::Range),
                _ => Value::Text(json.to_unquoted()),
            }
        };
        exec::coerce_into(value, &self.def).map_err(|_| Unfit::Range)
    }
}

/// One step of a path.
#[derive(Debug, PartialEq)]
enum Leg {
    Key(String),
    AnyKey,
    Items(At, At),
    AnyItem,
    /// `**`: the value and all in it.
    Within,
}

/// A place in an array.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    Start(usize),
    /// `last-n`.
    Last(usize),
}

impl At {
    fn index(self, len: usize) -> Option<usize> {
        match self {
            At::Start(n) => Some(n),
            At::Last(n) => len.checked_sub(n + 1),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Path(Vec<Leg>);

fn path_of(value: &SqlValue) -> Result<Path> {
    let (SqlValue::SingleQuotedString(text) | SqlValue::DoubleQuotedString(text)) = value else {
        return Err(Error::Parse("a JSON_TABLE path is a string".into()));
    };
    parse_path(text).ok_or_else(|| {
        Error::Json(
            JsonError::Path,
            format!("Invalid JSON path expression: '{text}'."),
        )
    })
}

fn parse_path(text: &str) -> Option<Path> {
    let mut rest = text.trim().strip_prefix('$')?.trim_start();
    let mut legs = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            legs.push(Leg::Within);
            rest = after;
        } else if let Some(after) = rest.strip_prefix('[') {
            let (inside, after) = after.split_once(']')?;
            legs.push(match inside.trim() {
                "*" => Leg::AnyItem,
                inside => match inside.split_once(" to ") {
                    Some((from, to)) => Leg::Items(at(from)?, at(to)?),
                    None => {
                        let at = at(inside)?;
                        Leg::Items(at, at)
                    }
                },
            });
            rest = after;
        } else {
            let after = rest.strip_prefix('.')?.trim_start();
            if let Some(after) = after.strip_prefix('*') {
                legs.push(Leg::AnyKey);
                rest = after;
            } else if after.starts_with('"') {
                let bytes = after.as_bytes();
                let mut end = 1;
                while *bytes.get(end)? != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                let Json::Str(key) = json::parse(&after[..=end])? else {
                    return None;
                };
                legs.push(Leg::Key(key));
                rest = &after[end + 1..];
            } else {
                let end = after
                    .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                    .unwrap_or(after.len());
                let key = &after[..end];
                if key.is_empty() || key.starts_with(|c: char| c.is_numeric()) {
                    return None;
                }
                legs.push(Leg::Key(key.into()));
                rest = &after[end..];
            }
        }
        rest = rest.trim_start();
    }
    // A path does not end in `**`.
    (legs.last() != Some(&Leg::Within)).then_some(Path(legs))
}

fn at(text: &str) -> Option<At> {
    let number = |text: &str| -> Option<usize> {
        let text = text.trim();
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        digits
            .then(|| text.parse::<u32>().ok())?
            .map(|n| n as usize)
    };
    match text.trim().strip_prefix("last") {
        Some("") => Some(At::Last(0)),
        Some(rest) => number(rest.trim_start().strip_prefix('-')?).map(At::Last),
        None => number(text).map(At::Start),
    }
}

impl Path {
    /// What the path leads to in `doc`, each value once.
    fn find<'a>(&self, doc: &'a Json) -> Vec<&'a Json> {
        let mut found = vec![doc];
        for leg in &self.0 {
            let mut next = Vec::new();
            for json in found {
                match (leg, json) {
                    (Leg::Key(key), Json::Obj(pairs)) => {
                        next.extend(pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v));
                    }
                    (Leg::AnyKey, Json::Obj(pairs)) => {
                        next.extend(json::mysql_key_order(pairs).into_iter().map(|(_, v)| v));
                    }
                    (Leg::AnyItem, Json::Arr(items)) => next.extend(items),
                    (Leg::Items(from, to), Json::Arr(items)) => {
                        // `last-9` of a shorter array: a range starts at its
                        // first item, one place is nowhere.
                        let first = from.index(items.len());
                        let first = if from == to { first } else { first.or(Some(0)) };
                        if let (Some(first), Some(last)) = (first, to.index(items.len())) {
                            next.extend(items.iter().take(last.saturating_add(1)).skip(first));
                        }
                    }
                    // Any other value is an array of itself.
                    (Leg::Items(from, to), json) => {
                        let first = from.index(1).unwrap_or(0);
                        let missed = from == to && from.index(1).is_none();
                        if !missed && first == 0 && to.index(1).is_some() {
                            next.push(json);
                        }
                    }
                    (Leg::Within, json) => within(json, &mut next),
                    _ => {}
                }
            }
            found = next;
            // Two values can lead to one only after a `**`.
            if self.0.contains(&Leg::Within) {
                let mut seen = std::collections::HashSet::new();
                found.retain(|json| seen.insert(std::ptr::from_ref::<Json>(json)));
            }
        }
        found
    }
}

/// `json` and all in it. A document's depth is bounded by its parser.
fn within<'a>(json: &'a Json, out: &mut Vec<&'a Json>) {
    out.push(json);
    match json {
        Json::Arr(items) => items.iter().for_each(|item| within(item, out)),
        Json::Obj(pairs) => {
            for (_, value) in json::mysql_key_order(pairs) {
                within(value, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        let found = |doc: &str, path: &str| -> Option<String> {
            let doc = json::parse(doc).unwrap();
            let path = parse_path(path)?;
            let found = path.find(&doc);
            Some(
                found
                    .iter()
                    .map(|json| json.to_json_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        let doc = r#"{"a": {"b": [1, 2, 3]}, "b c": 4, "é": 5}"#;
        for (path, want) in [
            ("$.a.b[0]", Some("1")),
            ("$ . a . b [ last - 1 ]", Some("2")),
            ("$.a.b[1 to last]", Some("2 3")),
            ("$.a.b[last-9 to 0]", Some("1")),
            ("$.a.b[last-9]", Some("")),
            ("$.a.b[2 to 1]", Some("")),
            ("$.a.b[*]", Some("1 2 3")),
            ("$.a[*]", Some("")),
            ("$[0].a[last].b[1][0][0]", Some("2")),
            ("$[1]", Some("")),
            ("$.\"b c\"", Some("4")),
            ("$.é", Some("5")),
            ("$**.b", Some("[1, 2, 3]")),
            ("$**[0]", Some("{\"a\": {\"b\": [1, 2, 3]}, \"é\": 5, \"b c\": 4} {\"b\": [1, 2, 3]} 1 2 3 5 4")),
            ("", None),
            ("a", None),
            ("$.", None),
            ("$.1", None),
            ("$[", None),
            ("$[-1]", None),
            ("$[a]", None),
            ("$.\"a", None),
            ("$.\"a\\", None),
            ("$**", None),
        ] {
            assert_eq!(found(doc, path).as_deref(), want, "{path}");
        }
    }
}

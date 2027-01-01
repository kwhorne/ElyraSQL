//! `JSON_TABLE(doc, path COLUMNS (...)) alias`: the rows of one document.
//!
//! The parser reads it into a table factor of its own. Its document is an
//! expression over the tables before it in the FROM, so `exec::build_from`
//! evaluates that once for each row joined so far and asks [`Table::rows`]
//! for what it gives.
//!
//! Its paths are those of every JSON function (`elyra_core::jsonpath`).

use elyra_core::json::{self, Json};
use elyra_core::jsonpath::Path;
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

fn path_of(value: &SqlValue) -> Result<Path> {
    let (SqlValue::SingleQuotedString(text) | SqlValue::DoubleQuotedString(text)) = value else {
        return Err(Error::Parse("a JSON_TABLE path is a string".into()));
    };
    Path::parse(text).ok_or_else(|| {
        Error::Json(
            JsonError::Path,
            format!("Invalid JSON path expression: '{text}'."),
        )
    })
}

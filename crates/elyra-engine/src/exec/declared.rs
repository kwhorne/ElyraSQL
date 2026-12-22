//! A value held to a declared type outside a table: a stored function's
//! argument or its result, converted as a column of the type converts what
//! is written to it.

use super::*;

/// A declared type, read from its text once.
#[derive(Debug)]
pub(crate) struct Declared {
    /// A column of the type, without a name.
    column: ColumnDef,
    pub(crate) declaration: catalog::ColumnDeclaration,
    limit: Option<StringLimit>,
    bits: Option<u8>,
    padded: Option<usize>,
}

impl Declared {
    /// The type of the one column of `create`, a `CREATE TABLE`.
    pub(crate) fn of(create: &CreateTable) -> Result<Declared> {
        let col = create
            .columns
            .first()
            .ok_or_else(|| Error::Parse("a data type is missing".into()))?;
        crate::convert::check_decimal_column(&col.name.value, &col.data_type)?;
        let ty = map_type(&col.data_type)?;
        let declaration = declaration_from_data_type(&col.data_type)?;
        let options: Vec<ColumnOption> = col.options.iter().map(|o| o.option.clone()).collect();
        let table = create
            .collation
            .as_deref()
            .map(elyra_core::Collation::from_name)
            .unwrap_or_default();
        let collation = column_collation(
            col.collation.as_ref().map(map_collation),
            &options,
            &ty,
            table,
        );
        let mut column = ColumnDef::new(String::new(), ty, true);
        column.collation = collation;
        declaration.describe(&mut column, true);
        Ok(Declared {
            column,
            limit: declared_string_limit(&declaration),
            bits: declared_int_bits(&col.data_type),
            padded: binary_width(&declaration),
            declaration,
        })
    }

    /// A column of the type, without a name.
    pub(crate) fn column(&self) -> &ColumnDef {
        &self.column
    }

    /// `value` converted to the type, as an INSERT writes it to the column
    /// `name` of its first row: what does not fit is an error in strict SQL
    /// mode, and is cut to what does, with a warning, without it.
    pub(crate) fn hold(&self, sess: &Session, value: Value, name: &str) -> Result<Value> {
        if value.is_null() {
            return Ok(value);
        }
        let strict = sess.strict_sql_mode();
        let mut column = self.column.clone();
        column.name = name.to_string();
        // An ENUM's member by its number.
        let value = match (&column.result_metadata.members, value) {
            (Some(members), Value::Int(n)) if !members.set => {
                let member = usize::try_from(n)
                    .ok()
                    .and_then(|n| members.names.get(n.checked_sub(1)?));
                match member {
                    Some(member) => return Ok(Value::Text(member.to_string())),
                    None => return self.no_member(strict, name),
                }
            }
            (_, value) => value,
        };
        let mut value = coerce_assigned(sess, value.clone(), &column, false, 1)
            .map_err(|error| refused(error, &value, &column))?;
        if let Some(limit) = self.limit {
            fit_declared_string_noting(limit, &mut value, !strict, name, 1);
            check_declared_character_length(&self.declaration, &value, name, 1)?;
        }
        if let (Value::Text(text), "char") = (&mut value, self.declaration.data_type.as_str()) {
            text.truncate(text.trim_end_matches(' ').len());
        }
        if let Some(width) = self.padded {
            pad_binary(&mut value, width);
        }
        if let Some(bits) = self.bits {
            let unsigned = self.column.ty == ColumnType::UInt;
            let n = match value {
                Value::Int(v) => Some(i128::from(v)),
                Value::UInt(v) => Some(i128::from(v)),
                _ => None,
            };
            let (lo, hi) = int_bounds(bits, unsigned);
            if let Some(n) = n.filter(|n| !(lo..=hi).contains(n)) {
                out_of_range(strict, name)?;
                let n = n.clamp(lo, hi);
                value = if unsigned {
                    Value::UInt(n as u64)
                } else {
                    Value::Int(n as i64)
                };
            }
        }
        if let (Value::Decimal(units, _), ColumnType::Decimal(precision, _)) =
            (&mut value, &column.ty)
        {
            let (clamped, out) = crate::convert::clamp_decimal(*units, *precision);
            if out {
                out_of_range(strict, name)?;
            }
            *units = clamped;
        }
        if let (Some(members), Value::Text(text)) = (&column.result_metadata.members, &value) {
            let member = |text: &str| {
                members
                    .names
                    .iter()
                    .find(|name| name.eq_ignore_ascii_case(text))
            };
            if members.set {
                let mut found = Vec::new();
                for part in text.split(',').filter(|part| !part.is_empty()) {
                    match member(part) {
                        Some(name) => found.push(*name),
                        None => return self.no_member(strict, name),
                    }
                }
                // In the order they are declared, each once.
                let names: Vec<&str> = members
                    .names
                    .iter()
                    .copied()
                    .filter(|name| found.contains(name))
                    .collect();
                value = Value::Text(names.join(","));
            } else {
                match member(text) {
                    Some(name) => value = Value::Text(name.to_string()),
                    None => return self.no_member(strict, name),
                }
            }
        }
        Ok(value)
    }

    /// What is no member of the ENUM or SET: MySQL's 1265, `''` without
    /// strict mode.
    fn no_member(&self, strict: bool, name: &str) -> Result<Value> {
        let error = Error::DataTruncated(name.to_string(), 1);
        if strict {
            return Err(error);
        }
        diag::warning(1265, || error.to_string());
        Ok(Value::Text(String::new()))
    }
}

/// A number the type does not hold: 1264, a warning outside strict mode.
fn out_of_range(strict: bool, name: &str) -> Result<()> {
    let message = || format!("Out of range value for column '{name}' at row 1");
    if strict {
        return Err(crate::routine_check::sp_error(1264, message()));
    }
    diag::warning(1264, message);
    Ok(())
}

/// What `error` is for `value` in `column`, as MySQL says it: `Incorrect
/// integer value: 'abc' for column 'a' at row 1`.
fn refused(error: Error, value: &Value, column: &ColumnDef) -> Error {
    let (code, message) = match (error.mysql_code(), value) {
        (1366, Value::Text(text)) if is_numeric_column(&column.ty) => {
            numeric_text_condition(column, text, 1)
        }
        // As every invalid document is refused, without where it is wrong.
        (1366, Value::Text(_)) if column.ty == ColumnType::Json => (
            3140,
            format!(
                "Invalid JSON text: \"Invalid value.\" in value for column '.{}'.",
                column.name
            ),
        ),
        (1264, _) => (
            1264,
            format!("Out of range value for column '{}' at row 1", column.name),
        ),
        (code @ (1265 | 1292 | 1366), _) => (code, column_condition_text(&error, 1)),
        _ => return error,
    };
    crate::routine_check::sp_error(code, message)
}

impl Declared {
    /// The type as `SHOW CREATE FUNCTION` writes it: `varchar(20) CHARSET
    /// utf8mb4`.
    pub(crate) fn text(&self) -> String {
        let mut text = self.declaration.column_type.clone();
        if self.column.ty == ColumnType::Text && self.column.collation == elyra_core::Collation::Bin
        {
            text.push_str(" CHARSET utf8mb4 COLLATE utf8mb4_bin");
        } else if self.column.ty == ColumnType::Text {
            text.push_str(" CHARSET utf8mb4");
        }
        text
    }
}

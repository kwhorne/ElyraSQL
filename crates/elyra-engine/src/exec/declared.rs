//! A value held to a declared type outside a table: a stored function's
//! argument or its result, converted as a local variable of the type is
//! assigned, and what a result set and the catalog say of it.

use super::*;
use crate::vartype::{Source, VarType};

/// A declared type, read from its text once.
#[derive(Debug)]
pub(crate) struct Declared {
    /// A column of the type, without a name.
    column: ColumnDef,
    pub(crate) declaration: catalog::ColumnDeclaration,
    var: Option<VarType>,
}

impl Declared {
    /// The type of the one column of `create`, a `CREATE TABLE`, which is
    /// `var` for a variable.
    pub(crate) fn of(create: &CreateTable, var: Option<VarType>) -> Result<Declared> {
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
            var,
            declaration,
        })
    }

    /// A column of the type, without a name.
    pub(crate) fn column(&self) -> &ColumnDef {
        &self.column
    }

    /// The type as a local variable's.
    pub(crate) fn var(&self) -> Option<&VarType> {
        self.var.as_ref()
    }

    /// `value` converted to the type, as a local variable `name` of it is
    /// assigned (see [`VarType::store`]), under the session's SQL mode.
    pub(crate) fn hold(
        &self,
        sess: &Session,
        value: Value,
        source: &Source,
        name: &str,
    ) -> Result<Value> {
        match &self.var {
            Some(ty) => ty.store(name, value, source, sess.strict_sql_mode()),
            None => Ok(value),
        }
    }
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

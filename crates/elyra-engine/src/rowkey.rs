//! What tells the rows of `COUNT(DISTINCT a, b)` apart: a function of the
//! engine's own over the arguments, which no statement can name.

use elyra_core::{Collation, Result, Schema, Value};
use sqlparser::ast::{Expr, Value as SqlValue};

/// The name of the function.
pub(crate) const NAME: &str = "\u{1}rowkey";

/// The key of the values of `args`, each under the collation it has over rows
/// of `schema`.
pub(crate) fn call(args: &[&Expr], schema: &Schema) -> Expr {
    let collations = args
        .iter()
        .map(|e| match crate::collationfn::of(e, schema) {
            Collation::Ci => 'c',
            Collation::Bin => 'b',
            Collation::AsCi => 'a',
            Collation::UnicodeCi => 'u',
        })
        .collect();
    let collations = Expr::Value(SqlValue::SingleQuotedString(collations));
    let args = args.iter().map(|e| (*e).clone());
    crate::callform::call(NAME, std::iter::once(collations).chain(args).collect())
}

/// Bytes equal for equal rows; NULL when any of the values is.
pub(crate) fn eval(args: &[&Expr], schema: &Schema, row: &[Value]) -> Result<Value> {
    let Some((Expr::Value(SqlValue::SingleQuotedString(collations)), args)) = args.split_first()
    else {
        return Ok(Value::Null);
    };
    let mut key = Vec::new();
    for (e, collation) in args.iter().zip(collations.bytes()) {
        let value = crate::predicate::eval_row(e, schema, row)?;
        if value.is_null() {
            return Ok(Value::Null);
        }
        let collation = match collation {
            b'b' => Collation::Bin,
            b'a' => Collation::AsCi,
            b'u' => Collation::UnicodeCi,
            _ => Collation::Ci,
        };
        value.push_collation_key_coll(&mut key, collation);
    }
    Ok(Value::Bytes(key))
}

//! Row-aware expression evaluation for `WHERE` predicates.
//!
//! Unlike [`crate::eval`] (literals only), this evaluates expressions that
//! reference columns, resolved against a row + its schema.

use elyra_core::{CatalogError, Collation, ColumnDef, Error, Result, Schema, Value};
use sqlparser::ast::{BinaryOperator, Expr, UnaryOperator, Value as SqlValue};

use crate::collationfn::cmp_collation;

enum IdentifierLowercase {
    Standard(std::char::ToLowercase),
    One(std::option::IntoIter<char>),
}

impl Iterator for IdentifierLowercase {
    type Item = char;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Standard(chars) => chars.next(),
            Self::One(chars) => chars.next(),
        }
    }
}

fn identifier_lowercase(character: char) -> IdentifierLowercase {
    match character {
        // Match MySQL's identifier folding rather than Rust's combining-dot
        // expansion for LATIN CAPITAL I WITH DOT ABOVE.
        '\u{0130}' => IdentifierLowercase::One(Some('i').into_iter()),
        // MySQL keeps capital sharp S distinct from the older small sharp S.
        '\u{1E9E}' => IdentifierLowercase::One(Some(character).into_iter()),
        _ => IdentifierLowercase::Standard(character.to_lowercase()),
    }
}

/// Compare column and projection-alias identifiers using MySQL's
/// case-insensitive identifier rules. Relation qualifiers deliberately do not
/// use this comparator: their spelling is case-sensitive on MySQL/Linux.
pub(crate) fn identifier_eq(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        left.eq_ignore_ascii_case(right)
    } else {
        left.chars()
            .flat_map(identifier_lowercase)
            .eq(right.chars().flat_map(identifier_lowercase))
    }
}

/// Apply a unary operator to an evaluated operand. Shared by the row evaluator
/// and compiled expressions (`crate::cexpr`), so both agree exactly.
pub(crate) fn unary_value(op: &UnaryOperator, v: Value) -> Result<Value> {
    match (op, v) {
        (UnaryOperator::Not | UnaryOperator::BangNot, v) => Ok(if v.is_null() {
            Value::Null // NOT NULL = NULL (three-valued logic)
        } else if matches!(v, Value::Json(_)) {
            // MySQL evaluates `NOT doc` as `doc = 0` compared as JSON: only a
            // JSON zero is true; `true`, `false` and `"a"` all give 0.
            Value::Bool(
                v.compare_sql(&Value::Int(0), Collation::Ci) == Some(std::cmp::Ordering::Equal),
            )
        } else {
            Value::Bool(!truthy(&v))
        }),
        // Same reason as in `arith`: `-!0` is -1, not -1.0.
        (UnaryOperator::Minus, Value::Bool(b)) => Ok(Value::Int(-i64::from(b))),
        (UnaryOperator::Minus, Value::Int(i)) => i.checked_neg().map(Value::Int).ok_or_else(|| {
            Error::ValueOutOfRange(format!("BIGINT value is out of range in '-({i})'"))
        }),
        (UnaryOperator::Minus, Value::Float(f)) => Ok(Value::Float(-f)),
        (UnaryOperator::Minus, Value::Decimal(units, scale)) => units
            .checked_neg()
            .map(|units| Value::Decimal(units, scale))
            .ok_or_else(|| Error::OutOfRange("DECIMAL value is out of range".into())),
        // Negating a large unsigned literal (e.g. `-9223372036854775808`,
        // parsed as UInt because it exceeds i64::MAX): valid iff it fits
        // the signed range once negated, else out of range like MySQL.
        (UnaryOperator::Minus, Value::UInt(u)) => {
            if u <= (i64::MAX as u64) + 1 {
                Ok(Value::Int((u as i128).wrapping_neg() as i64))
            } else {
                Err(Error::ValueOutOfRange(format!(
                    "BIGINT value is out of range in '-({u})'"
                )))
            }
        }
        (UnaryOperator::Minus, v) => Ok({
            crate::convert::check_double(&v)?;
            v
        }
        .as_mysql_f64()
        .map(|n| Value::Float(-n))
        .unwrap_or(Value::Null)),
        (UnaryOperator::Plus, v) => Ok(v),
        (UnaryOperator::PGBitwiseNot, v) => Ok(crate::bits::not(&v)),
        _ => Err(Error::Unsupported("unsupported unary operator".into())),
    }
}

/// `-c` for a constant `c` whose negation does not fit a BIGINT, as MySQL
/// reads it: a DECIMAL. `-9223372036854775809` is that number, and
/// `WHERE a > -18446744073709551615` compares with it, where only a column's
/// value is out of range (1690) when negated. The compiled predicate
/// (`cpred`) already read such a literal exactly, so `SELECT COUNT(*)` answered
/// where `SELECT *` refused. `None` for every other negation.
pub(crate) fn negated_constant(op: &UnaryOperator, operand: &Expr, v: &Value) -> Option<Value> {
    match (op, v) {
        (UnaryOperator::Minus, Value::UInt(u))
            if *u > (i64::MAX as u64) + 1 && is_constant(operand) =>
        {
            Some(Value::Decimal(-i128::from(*u), 0))
        }
        _ => None,
    }
}

/// Evaluate `expr` against a row. Column identifiers resolve via `schema`.
pub fn eval_row(expr: &Expr, schema: &Schema, row: &[Value]) -> Result<Value> {
    let expr_root = expr;
    match expr {
        Expr::Value(v) => literal(v),
        // A temporal literal the parse left is one MySQL refuses (see
        // `temporal`); `check` normally reports it first.
        Expr::TypedString { data_type, value }
            if crate::temporal::error(data_type, value).is_some() =>
        {
            Err(crate::temporal::error(data_type, value)
                .unwrap_or_else(|| Error::Parse(value.clone())))
        }
        Expr::Nested(e) => eval_row(e, schema, row),
        // `COLLATE` changes how a value compares, not the value; the comparison
        // finds it through `cmp_collation`.
        Expr::Collate { expr: e, .. } => {
            let value = eval_row(e, schema, row)?;
            Ok(match value {
                Value::Int(bits) if is_bit_field(expr) => Value::UInt(bits as u64),
                value => value,
            })
        }
        Expr::Identifier(id) => {
            // System variables: `@@var`, `@@session.var`, `@@global.var`.
            if id.value.starts_with("@@") {
                return Ok(system_var(&id.value));
            }
            // One allocation-free pass: whether any column's stored name matches
            // (which rules out a niladic function such as CURRENT_TIMESTAMP, which
            // appears as a bare identifier), and the unique visible column the
            // name resolves to. This runs for every column reference on every
            // row; it used to scan the schema twice and collect the matches
            // into a fresh Vec each time.
            let (raw_hit, found) = resolve_bare(&id.value, schema);
            if !raw_hit {
                if let Some(v) = niladic_fn(&id.value) {
                    return Ok(v);
                }
            }
            found.map(|idx| row.get(idx).cloned().unwrap_or(Value::Null))
        }
        Expr::CompoundIdentifier(parts) => {
            // `@@session.var` / `@@global.var` arrive as a compound identifier.
            if parts.first().is_some_and(|p| p.value.starts_with("@@")) {
                return Ok(system_var(
                    &parts.last().map(|p| p.value.clone()).unwrap_or_default(),
                ));
            }
            // Qualified reference like `t.col` -> match a combined-schema
            // column named "t.col". Resolved without joining the parts into a
            // String: this runs once per row.
            let idx = resolve_index_parts(parts, schema)?;
            Ok(row.get(idx).cloned().unwrap_or(Value::Null))
        }
        Expr::Function(f) => eval_function(f, schema, row),
        Expr::InList {
            expr,
            list,
            negated,
        } => {
            // Of no values -- a subquery's that found no row -- nothing is IN,
            // not even NULL: `NULL NOT IN (SELECT ... no rows)` is 1.
            if list.is_empty() {
                return Ok(Value::Bool(*negated));
            }
            // Row/tuple form: `(a, b) IN ((x, y), (...))` -> element-wise
            // equality, three-valued as MySQL compares rows: a row whose
            // elements are all equal matches; one where none differs but an
            // element is NULL is unknown; and with no match, one unknown row
            // makes the whole IN NULL. `(1, 9) NOT IN ((1, NULL))` is NULL --
            // it was 1, so `WHERE (a, b) NOT IN (...)` kept rows MySQL drops.
            if let Expr::Tuple(le) = expr.as_ref() {
                let lhs: Vec<Value> = le
                    .iter()
                    .map(|e| eval_row(e, schema, row))
                    .collect::<Result<_>>()?;
                // A row of another width is an error in MySQL (1241), not a
                // row that never matches -- whether or not one before it does.
                let rows = list
                    .iter()
                    .map(|item| match item {
                        Expr::Tuple(re) if re.len() == lhs.len() => Ok(re),
                        _ => Err(Error::OperandColumns(lhs.len())),
                    })
                    .collect::<Result<Vec<_>>>()?;
                // Each column's collation, against a constant.
                let null = Expr::Value(sqlparser::ast::Value::Null);
                let collations: Vec<Collation> =
                    le.iter().map(|e| cmp_collation(e, &null, schema)).collect();
                let mut unknown = false;
                for re in rows {
                    let (mut differs, mut has_null) = (false, false);
                    for (i, (lv, re_e)) in lhs.iter().zip(re).enumerate() {
                        let rv = eval_row(re_e, schema, row)?;
                        let rv = against_date_column(&le[i], lv, re_e, rv);
                        let collation = match re_e {
                            Expr::Value(_) => collations[i],
                            _ => cmp_collation(&le[i], re_e, schema),
                        };
                        // A string read as a number warns, as in MySQL.
                        if matches!(lv, Value::Text(_)) != matches!(rv, Value::Text(_))
                            && !compared_with_constant(&le[i], lv, re_e, &rv)?
                        {
                            crate::convert::check_comparison(lv, &rv)?;
                        }
                        if lv.is_null() || rv.is_null() {
                            has_null = true;
                        } else if lv.compare_sql(&rv, collation) != Some(std::cmp::Ordering::Equal)
                        {
                            differs = true;
                            break;
                        }
                    }
                    if !differs && !has_null {
                        return Ok(Value::Bool(!*negated));
                    }
                    unknown |= !differs;
                }
                return Ok(if unknown {
                    Value::Null
                } else {
                    Value::Bool(*negated)
                });
            }
            let v = eval_row(expr, schema, row)?;
            if v.is_null() {
                return Ok(Value::Null);
            }
            // Three-valued: if no element equals `v` but the list contains a NULL,
            // the result is NULL (UNKNOWN), not FALSE -- e.g. `1 IN (NULL, 2)`.
            let mut found = false;
            let mut saw_null = false;
            let of_list = std::cell::OnceCell::new();
            let coll = || *of_list.get_or_init(|| in_list_collation(expr, list, schema));
            // A string is read as a number once for the whole list.
            let mut read = false;
            let dates =
                matches!(v, Value::Date(_) | Value::DateTime(_)) && are_date_numbers(list, schema);
            for item in list {
                let rv = against_integer_column(expr, &v, item, eval_row(item, schema, row)?);
                if rv.is_null() {
                    saw_null = true;
                    continue;
                }
                // An ENUM or SET against a number is its index.
                if matches!(v, Value::Text(_)) && is_number(&rv) && is_member_column(expr, schema) {
                    let n = member_number(expr, v.clone(), &rv, schema);
                    if n.compare_sql(&rv, Collation::Ci) == Some(std::cmp::Ordering::Equal) {
                        found = true;
                        break;
                    }
                    continue;
                }
                let text;
                let v = if matches!(rv, Value::Text(_))
                    && matches!(v, Value::Date(_) | Value::DateTime(_))
                {
                    text = interval_text_against_text(expr, v.clone(), &rv, schema);
                    &text
                } else {
                    &v
                };
                temporal_against_constant(expr, v, item, &rv)?;
                let rv = match dates {
                    true => against_date_column(expr, v, item, rv),
                    false => rv,
                };
                let again = matches!(v, Value::Text(_) | Value::Bytes(_))
                    && is_number(&rv)
                    && std::mem::replace(&mut read, true);
                if !again && !compared_with_constant(expr, v, item, &rv)? {
                    crate::convert::check_comparison(v, &rv)?;
                }
                if compare_sql_under(v, &rv, coll) == Some(std::cmp::Ordering::Equal) {
                    found = true;
                    break;
                }
            }
            if found {
                return Ok(Value::Bool(!*negated));
            }
            if saw_null {
                return Ok(Value::Null);
            }
            Ok(Value::Bool(*negated))
        }
        Expr::IsNull(e) => Ok(Value::Bool(eval_row(e, schema, row)?.is_null())),
        Expr::IsNotNull(e) => Ok(Value::Bool(!eval_row(e, schema, row)?.is_null())),
        // `x IS [NOT] TRUE/FALSE/UNKNOWN` (NULL is UNKNOWN, never TRUE/FALSE).
        Expr::IsTrue(e) => Ok(Value::Bool(matches(e, schema, row)?)),
        Expr::IsNotTrue(e) => Ok(Value::Bool(!matches(e, schema, row)?)),
        Expr::IsFalse(e) => {
            let v = number_of(eval_row(e, schema, row)?, e, schema);
            Ok(Value::Bool(!v.is_null() && !truthy(&v)))
        }
        Expr::IsNotFalse(e) => {
            let v = number_of(eval_row(e, schema, row)?, e, schema);
            Ok(Value::Bool(v.is_null() || truthy(&v)))
        }
        Expr::IsUnknown(e) => Ok(Value::Bool(eval_row(e, schema, row)?.is_null())),
        Expr::IsNotUnknown(e) => Ok(Value::Bool(!eval_row(e, schema, row)?.is_null())),
        Expr::UnaryOp { op, expr } => {
            let v = eval_row(expr, schema, row)?;
            // `-e` of an ENUM is its index negated, as `e + 0` is its index.
            let v = match op {
                UnaryOperator::Minus
                | UnaryOperator::PGBitwiseNot
                | UnaryOperator::Not
                | UnaryOperator::BangNot
                    if is_member_column(expr, schema) =>
                {
                    member_number(expr, v, &Value::Int(0), schema)
                }
                _ => v,
            };
            match negated_constant(op, expr, &v) {
                Some(negated) => Ok(negated),
                None => unary_value(op, v),
            }
        }
        Expr::Between {
            expr,
            negated,
            low,
            high,
        } => {
            let v = eval_row(expr, schema, row)?;
            let lo = against_integer_column(expr, &v, low, eval_row(low, schema, row)?);
            let hi = against_integer_column(expr, &v, high, eval_row(high, schema, row)?);
            let lo = against_date_column(expr, &v, low, lo);
            let hi = against_date_column(expr, &v, high, hi);
            // An ENUM or SET between numbers is its index.
            let v = match (is_number(&lo), is_number(&hi)) {
                (true, _) => member_number(expr, v, &lo, schema),
                (false, true) => member_number(expr, v, &hi, schema),
                // An interval's text between strings is compared as text.
                _ if matches!(hi, Value::Text(_)) => {
                    interval_text_against_text(expr, v, &lo, schema)
                }
                _ => v,
            };
            // With a number among the three, two strings are numbers as well.
            let number = is_number(&v) || is_number(&lo) || is_number(&hi);
            let as_number = |value: &Value| match value {
                Value::Text(_) | Value::Bytes(_) if number => value.as_mysql_f64(),
                _ => None,
            };
            let against = |bound: &Value| {
                if let (Some(v), Some(bound)) = (as_number(&v), as_number(bound)) {
                    return v.partial_cmp(&bound);
                }
                compare_under(&v, bound, || {
                    crate::collationfn::among([&**expr, &**low, &**high], schema)
                })
            };
            // `x BETWEEN a AND b` is `x >= a AND x <= b` with three-valued logic:
            // a NULL bound yields NULL unless the other test already forces FALSE.
            // Not `cmp`: MySQL's BETWEEN does not convert a bound to JSON, so
            // `doc BETWEEN 'a' AND 'c'` compares the document's text.
            // A string operand is read once, as MySQL reads it.
            if number && !matches!(v, Value::Date(_) | Value::DateTime(_) | Value::Time(_)) {
                // Nothing is read for a NULL.
                for value in [&v, &lo, &hi].into_iter().take_while(|_| !v.is_null()) {
                    crate::convert::check_double(value)?;
                }
            } else if !compared_with_constant(expr, &v, low, &lo)? {
                crate::convert::check_comparison(&v, &lo)?;
            }
            if !number
                && (!matches!(v, Value::Text(_)) || matches!(lo, Value::Text(_)))
                && !compared_with_constant(expr, &v, high, &hi)?
            {
                crate::convert::check_comparison(&v, &hi)?;
            }
            let ge = against(&lo).map(|o| o.is_ge());
            let le = against(&hi).map(|o| o.is_le());
            let inside = match (ge, le) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            Ok(match inside {
                None => Value::Null,
                Some(b) => Value::Bool(if *negated { !b } else { b }),
            })
        }
        Expr::BinaryOp { left, op, right } => match op {
            op if crate::jsonvalue::is_member_of(op) => {
                // A BOOLEAN column is a number to MySQL's JSON comparator; TRUE
                // and a comparison's result are JSON true.
                let v = match eval_row(left, schema, row)? {
                    Value::Bool(b) if is_column_ref(left) => Value::Int(i64::from(b)),
                    v => v,
                };
                crate::jsonvalue::member_of(v, eval_row(right, schema, row)?)
            }
            BinaryOperator::Arrow => {
                json_path(eval_row(left, schema, row)?, right, schema, row, false)
            }
            BinaryOperator::LongArrow => {
                json_path(eval_row(left, schema, row)?, right, schema, row, true)
            }
            // Date +/- INTERVAL, and INTERVAL + Date.
            BinaryOperator::Plus | BinaryOperator::Minus
                if matches!(right.as_ref(), Expr::Interval(_)) =>
            {
                let Expr::Interval(iv) = right.as_ref() else {
                    unreachable!()
                };
                let base = eval_row(left, schema, row)?;
                Ok(match interval_step(iv, schema, row)? {
                    Some(step) if matches!(op, BinaryOperator::Minus) => {
                        apply_interval(base, step.negated())?
                    }
                    Some(step) => apply_interval(base, step)?,
                    None => Value::Null,
                })
            }
            BinaryOperator::Plus if matches!(left.as_ref(), Expr::Interval(_)) => {
                let Expr::Interval(iv) = left.as_ref() else {
                    unreachable!()
                };
                let base = eval_row(right, schema, row)?;
                Ok(match interval_step(iv, schema, row)? {
                    Some(step) => apply_interval(base, step)?,
                    None => Value::Null,
                })
            }
            BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq
            | BinaryOperator::Spaceship => eval_comparison(left, op, right, schema, row),
            _ if crate::bits::is_bitwise(op)
                && (is_member_column(left, schema) || is_member_column(right, schema)) =>
            {
                let index = |e: &Expr| -> Result<Value> {
                    let v = eval_row(e, schema, row)?;
                    Ok(member_number(e, v, &Value::Int(0), schema))
                };
                crate::bits::binary(index(left)?, op, index(right)?)
            }
            _ if is_arithmetic(op)
                && (is_quiet_string_function(left)
                    || is_quiet_string_function(right)
                    || is_member_column(left, schema)
                    || is_member_column(right, schema)) =>
            {
                eval_quiet_arithmetic(left, op, right, schema, row)
            }
            BinaryOperator::And | BinaryOperator::Or | BinaryOperator::Xor => {
                eval_logical(left, op, right, schema, row)
            }
            _ => binary(
                eval_operand(left, op, right, schema, row)?,
                op,
                || eval_operand(right, op, left, schema, row),
                || cmp_collation(left, right, schema),
            ),
        },
        Expr::Extract { field, expr, .. } => {
            let v = eval_row(expr, schema, row)?;
            if let Some(unit) = crate::interval::Compound::of_field(field) {
                return crate::interval::extract(unit, &v);
            }
            extract_part(&v, &field.to_string())
        }
        Expr::MatchAgainst {
            columns,
            match_value,
            opt_search_modifier,
        } => {
            use sqlparser::ast::SearchModifier;
            let boolean = matches!(opt_search_modifier, Some(SearchModifier::InBooleanMode));
            // Collect the searchable text from the named columns.
            let mut doc = String::new();
            for col in columns {
                if let Some(i) = schema
                    .columns
                    .iter()
                    .position(|c| identifier_eq(&c.name, &col.value))
                {
                    if let Some(s) = row.get(i).and_then(|v| v.to_wire_string()) {
                        doc.push(' ');
                        doc.push_str(&s);
                    }
                }
            }
            let words: std::collections::HashSet<String> =
                crate::ft::tokenize(&doc).into_iter().collect();
            let query = match match_value {
                sqlparser::ast::Value::SingleQuotedString(s)
                | sqlparser::ast::Value::DoubleQuotedString(s) => s.clone(),
                other => other.to_string(),
            };
            let mut score = 0.0f64;
            let mut ok = true;
            for raw in query.split_whitespace() {
                let (required, excluded, term) = if boolean {
                    match raw.strip_prefix('+') {
                        Some(t) => (true, false, t),
                        None => match raw.strip_prefix('-') {
                            Some(t) => (false, true, t),
                            None => (false, false, raw),
                        },
                    }
                } else {
                    (false, false, raw)
                };
                let cleaned: String = term.chars().filter(|c| c.is_alphanumeric()).collect();
                if cleaned.is_empty() {
                    continue;
                }
                let term = crate::ft::stem(&cleaned);
                let present = words.contains(&term);
                if (excluded && present) || (required && !present) {
                    ok = false;
                } else if present {
                    score += 1.0;
                }
            }
            let relevance = if ok { score } else { 0.0 };
            Ok(Value::Float(relevance))
        }
        Expr::RLike {
            negated,
            expr,
            pattern,
            ..
        } => {
            let operand = |e: &Expr| -> Result<Value> {
                let v = crate::hybrid::bit_pattern(eval_row(e, schema, row)?, e, schema, row);
                Ok(crate::hybrid::temporal_text(v, e, schema))
            };
            let text = operand(expr)?;
            let pattern_value = operand(pattern)?;
            // Matched under the operands' collation: letters of either case
            // alike by default, but not for a `_bin` operand.
            let collation = cmp_collation(expr, pattern, schema);
            let found = crate::regexfn::like(&text, &pattern_value, collation)?;
            Ok(found.map_or(Value::Null, |found| Value::Bool(found != *negated)))
        }
        Expr::Substring {
            expr,
            substring_from,
            substring_for,
            ..
        } => {
            let s = eval_as_text(expr, schema, row)?;
            let from = match substring_from {
                Some(e) => eval_integer(e, schema, row)?,
                None => Value::Int(1),
            };
            let mut a = vec![s, from];
            if let Some(e) = substring_for {
                a.push(eval_integer(e, schema, row)?);
            }
            Ok(crate::strfn::substring(&a))
        }
        Expr::Trim {
            expr,
            trim_where,
            trim_what,
            ..
        } => {
            use sqlparser::ast::TrimWhereField;
            let s = eval_as_text(expr, schema, row)?;
            let what = match trim_what {
                Some(e) => Some(eval_as_text(e, schema, row)?),
                None => None,
            };
            let front = !matches!(trim_where, Some(TrimWhereField::Trailing));
            let back = !matches!(trim_where, Some(TrimWhereField::Leading));
            crate::strfn::trim(&s, what.as_ref(), front, back)
        }
        Expr::Ceil { expr, .. } => whole(
            &[number_of(eval_row(expr, schema, row)?, expr, schema)],
            true,
        ),
        Expr::Floor { expr, .. } => whole(
            &[number_of(eval_row(expr, schema, row)?, expr, schema)],
            false,
        ),
        Expr::Position { expr, r#in } => {
            let sub = eval_as_text(expr, schema, row)?;
            let s = eval_as_text(r#in, schema, row)?;
            let collation = || crate::collationfn::among([&**r#in], schema);
            crate::strfn::position(&s, &sub, None, &collation)
        }
        Expr::Case {
            operand,
            conditions,
            results,
            else_result,
        } => {
            let op = match operand {
                Some(o) => Some((&**o, eval_row(o, schema, row)?)),
                None => None,
            };
            let mut read = false;
            for (cond, res) in conditions.iter().zip(results.iter()) {
                let hit = match &op {
                    Some((o, ov)) => {
                        let when = eval_row(cond, schema, row)?;
                        let again = matches!(ov, Value::Text(_) | Value::Bytes(_))
                            && is_number(&when)
                            && std::mem::replace(&mut read, true);
                        let index =
                            is_number(&when).then(|| member_number(o, ov.clone(), &when, schema));
                        let ov = index.as_ref().unwrap_or(ov);
                        if !again {
                            crate::convert::check_comparison(ov, &when)?;
                        }
                        compare_under(&when, ov, || {
                            let operands = std::iter::once(*o).chain(conditions);
                            crate::collationfn::among(operands, schema)
                        }) == Some(std::cmp::Ordering::Equal)
                    }
                    None => chosen(&number_of(eval_row(cond, schema, row)?, cond, schema)),
                };
                if hit {
                    let v = eval_row(res, schema, row)?;
                    return Ok(unify_case(v, res, results, else_result.as_deref(), schema));
                }
            }
            match else_result {
                Some(e) => {
                    let v = eval_row(e, schema, row)?;
                    Ok(unify_case(v, e, results, Some(e), schema))
                }
                None => Ok(Value::Null),
            }
        }
        Expr::Cast {
            expr: inner,
            data_type,
            ..
        } => {
            crate::convert::check_cast_decimal(data_type, &|| inner.to_string())?;
            let v = eval_operand_as(inner, data_type, schema, row)?;
            cast_value(v, data_type, &|| expr.to_string())
        }
        // CONVERT(expr, type) and CONVERT(expr USING charset), or both.
        Expr::Convert {
            expr: inner,
            data_type,
            charset,
            ..
        } => {
            if let Some(ty) = data_type {
                crate::convert::check_cast_decimal(ty, &|| inner.to_string())?;
            }
            let v = match data_type {
                Some(ty) => eval_operand_as(inner, ty, schema, row)?,
                None => match crate::charset::encoded(inner, schema, row) {
                    Some(bytes) => bytes?,
                    None => eval_as_text(inner, schema, row)?,
                },
            };
            let v = match charset {
                Some(charset) => crate::charset::convert(v, charset)?,
                None => v,
            };
            match data_type {
                Some(ty) => cast_value(v, ty, &|| expr.to_string()),
                None => Ok(v),
            }
        }
        Expr::Like {
            negated,
            expr,
            pattern,
            escape_char,
            ..
        }
        | Expr::ILike {
            negated,
            expr,
            pattern,
            escape_char,
            ..
        } => {
            let ilike = matches!(expr_root, Expr::ILike { .. });
            let text = eval_as_text(expr, schema, row)?;
            let pat = eval_as_text(pattern, schema, row)?;
            if text.is_null() || pat.is_null() {
                return Ok(Value::Null);
            }
            // MySQL's default escape character is the backslash; `ESCAPE ''`
            // turns escaping off. The backslash used to vanish from the literal
            // before matching, so there was nothing to escape.
            let esc = match escape_char.as_ref() {
                None => Some('\\'),
                Some(s) => s.chars().next(),
            };
            // The default collation (utf8mb4_0900_ai_ci) matches case- and
            // accent-insensitively; a `_bin` column or an explicit `COLLATE
            // utf8mb4_bin` exactly. ILIKE always folds. LIKE used to fold for
            // every column, and only case.
            let ci = if ilike {
                Collation::Ci
            } else {
                cmp_collation(expr, pattern, schema)
            };
            let m = like_eval(
                &text.to_wire_string().unwrap_or_default(),
                &pat.to_wire_string().unwrap_or_default(),
                esc,
                ci,
            );
            Ok(Value::Bool(m != *negated))
        }
        /*
         * This evaluator answers a row, not a clause: a projection item, a CASE
         * arm, an aggregate's argument and an ORDER BY key all arrive here. The
         * message used to say "in WHERE" regardless, which sent the reader to
         * the one clause the expression was not in -- on the report that found
         * this, to a WHERE subquery the engine supports perfectly well, while
         * the expression it refused was in the select list.
         *
         * A subquery says so in its own words, because it is the one shape that
         * cannot be evaluated here even in principle: running a query needs the
         * session this function does not have.
         */
        other @ (Expr::Subquery(_) | Expr::InSubquery { .. } | Expr::Exists { .. }) => {
            Err(Error::Unsupported(format!(
                "a subquery is not supported in this expression: {other}"
            )))
        }
        // A row where a value belongs.
        Expr::Tuple(_) => Err(Error::OperandColumns(1)),
        other => Err(Error::Unsupported(format!(
            "expression not supported: {other}"
        ))),
    }
}

/// The collation `operand IN (list)` compares under, one for the whole list.
pub(crate) fn in_list_collation(operand: &Expr, list: &[Expr], schema: &Schema) -> Collation {
    crate::collationfn::among(std::iter::once(operand).chain(list), schema)
}

/// Where `sub` first is in `s`, in characters from 1, or 0. Under the default
/// collation as MySQL looks: for as many bytes as `sub` has, so `Å` is found
/// as `å`, but `é` not as `e`.
pub(crate) fn position_of(s: &str, sub: &str, collation: impl FnOnce() -> Collation) -> i64 {
    if sub.is_empty() {
        return 1;
    }
    let under = |coll: Collation| {
        s.char_indices().map(|(at, _)| at).find(|&at| {
            s.get(at..at + sub.len())
                .is_some_and(|part| elyra_core::value::fold_cmp_coll(part, sub, coll).is_eq())
        })
    };
    let plain = elyra_core::value::is_plain(s) && elyra_core::value::is_plain(sub);
    let folded = match s.is_ascii() && sub.is_ascii() {
        true => s
            .as_bytes()
            .windows(sub.len())
            .position(|part| part.eq_ignore_ascii_case(sub.as_bytes())),
        false => under(Collation::Ci),
    };
    // Where plain text is not even found folded, or the exact string is what was
    // found, the collation does not matter.
    let at = match folded {
        Some(at) if s[at..].starts_with(sub) => folded,
        None if plain => None,
        _ => match collation() {
            Collation::Ci => folded,
            Collation::Bin => s.find(sub),
            coll => under(coll),
        },
    };
    at.map_or(0, |at| s[..at].chars().count() as i64 + 1)
}

enum LikeTok {
    Lit(char),
    Any,
    One,
}

/// SQL `LIKE` matching: `%` matches any run, `_` matches one character, an
/// optional escape character makes the next `%`/`_`/escape literal. Case-
/// insensitive when `ci` (the default collation). Iterative with `%`
/// backtracking (no per-row regex compilation).
fn like_eval(text: &str, pattern: &str, esc: Option<char>, coll: Collation) -> bool {
    let fold = |c: char| match coll {
        Collation::Bin => c,
        coll => elyra_core::value::fold_like_char_coll(c, coll),
    };
    let t: Vec<char> = text.chars().map(fold).collect();
    // The wildcards and the escape character are themselves, never a character
    // that a collation only holds for equal, such as a full-width `%`.
    let pchars: Vec<char> = pattern.chars().collect();

    let mut toks: Vec<LikeTok> = Vec::with_capacity(pchars.len());
    let mut i = 0;
    while i < pchars.len() {
        let c = pchars[i];
        if Some(c) == esc && i + 1 < pchars.len() {
            toks.push(LikeTok::Lit(fold(pchars[i + 1])));
            i += 2;
            continue;
        }
        toks.push(match c {
            '%' => LikeTok::Any,
            '_' => LikeTok::One,
            _ => LikeTok::Lit(fold(c)),
        });
        i += 1;
    }

    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < toks.len() {
            match toks[pi] {
                LikeTok::Any => {
                    star = pi;
                    mark = ti;
                    pi += 1;
                    continue;
                }
                LikeTok::One => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                LikeTok::Lit(c) if c == t[ti] => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                _ => {}
            }
        }
        if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < toks.len() && matches!(toks[pi], LikeTok::Any) {
        pi += 1;
    }
    pi == toks.len()
}

/// Does `expr` filter `row` in or out?
pub fn matches(expr: &Expr, schema: &Schema, row: &[Value]) -> Result<bool> {
    Ok(truthy(&number_of(
        eval_row(expr, schema, row)?,
        expr,
        schema,
    )))
}

/// Evaluate a scalar function. Currently the ElyraSQL vector distance family.
/// Apply a JSON path operator. `unquote` selects `->>` (raw text) over `->`.
fn json_path(
    doc: Value,
    path_expr: &Expr,
    schema: &Schema,
    row: &[Value],
    unquote: bool,
) -> Result<Value> {
    let path = match eval_row(path_expr, schema, row)? {
        Value::Text(s) | Value::Json(s) => s,
        Value::Null => return Ok(Value::Null),
        Value::Bytes(_) => return Err(binary_json()),
        other => other.to_wire_string().unwrap_or_default(),
    };
    let parsed = match &doc {
        Value::Json(s) => elyra_core::json::parse(s),
        Value::Text(s) => elyra_core::json::parse_text(s),
        Value::Null => return Ok(Value::Null),
        Value::Bytes(_) => return Err(binary_json()),
        _ => {
            return Err(Error::Json(
                elyra_core::JsonError::Type,
                "Invalid data type for JSON data in argument 1 to function json_extract; \
                 a JSON string or JSON type is required."
                    .into(),
            ))
        }
    };
    let Some(parsed) = parsed else {
        return Err(invalid_json_text(1, "json_extract"));
    };
    if !elyra_core::json::is_path(&path) {
        return Err(json_path_error(elyra_core::json::PathError::Invalid, &path));
    }
    Ok(match parsed.extract(&path) {
        Some(v) if unquote => Value::Text(v.to_unquoted()),
        Some(v) => Value::Json(v.to_json_string()),
        None => Value::Null,
    })
}

fn eval_function(f: &sqlparser::ast::Function, schema: &Schema, row: &[Value]) -> Result<Value> {
    use elyra_vector::Metric;
    if let Some(variable) = crate::uservar::call(f) {
        return crate::uservar::eval(variable, schema, row);
    }
    if crate::rowcmp::is_order(f) {
        return eval_row_order(&function_arg_exprs(f)?, schema, row);
    }
    if let Some((op, all)) = crate::rowcmp::quantified(f) {
        return eval_quantified(&op, all, &function_arg_exprs(f)?, schema, row);
    }
    let name = f
        .name
        .0
        .last()
        .map(|i| i.value.to_ascii_lowercase())
        .unwrap_or_default();
    // A window's value is not one row's: a path that meets the call here has
    // not computed it, and must not answer as if the `OVER` were not there.
    if f.over.is_some() {
        return Err(crate::windowspec::misplaced(&name));
    }
    // Asked once: this runs for each call in each row.
    let built_in = scalar_function_supported(&name);
    if f.name.0.len() > 1 || !built_in {
        if let Some(value) = crate::storedfn::eval(f, schema, row) {
            return value;
        }
    }
    let signature_arity = function_arg_exprs(f)?.len();
    if built_in {
        validate_scalar_function_arity(&name, signature_arity)?;
    }

    if name == "json_extract" {
        let args = function_arg_exprs(f)?;
        if args.len() < 2 {
            return Err(Error::ParamCount("JSON_EXTRACT".into()));
        }
        let doc = eval_row(args[0], schema, row)?;
        if args.len() == 2 {
            return json_path(doc, args[1], schema, row, false);
        }
        // Several paths: the values found, in an array; NULL when none is,
        // or when the document or any path is NULL.
        if doc.is_null() {
            return Ok(Value::Null);
        }
        let mut found = Vec::new();
        for path in &args[1..] {
            let text = eval_row(path, schema, row)?;
            if text.is_null() {
                return Ok(Value::Null);
            }
            if let Value::Json(v) = json_path(doc.clone(), path, schema, row, false)? {
                // What `$[*]` finds is in an array of its own: its items.
                let several = match &text {
                    Value::Text(path) | Value::Json(path) => {
                        elyra_core::jsonpath::Path::parse(path).is_some_and(|p| !p.is_single())
                    }
                    _ => false,
                };
                found.push(match several {
                    true => v[1..v.len() - 1].to_string(),
                    false => v,
                });
            }
        }
        if found.is_empty() {
            return Ok(Value::Null);
        }
        return Ok(Value::Json(format!("[{}]", found.join(", "))));
    }
    if name == "json_value" {
        let vals: Vec<Value> = function_arg_exprs(f)?
            .iter()
            .map(|e| eval_row(e, schema, row))
            .collect::<Result<_>>()?;
        return crate::jsonvalue::eval(&vals);
    }
    if name == "json_unquote" {
        let args = function_arg_exprs(f)?;
        if args.len() != 1 {
            return Err(Error::Query("JSON_UNQUOTE expects (doc)".into()));
        }
        return Ok(match eval_row(args[0], schema, row)? {
            Value::Json(s) | Value::Text(s) => Value::Text(
                elyra_core::json::parse(&s)
                    .map(|j| j.to_unquoted())
                    .unwrap_or(s),
            ),
            Value::Null => Value::Null,
            Value::Bytes(_) => return Err(binary_json()),
            _ => return Err(no_string(&name)),
        });
    }

    match name.as_str() {
        "json_array"
        | "json_object"
        | "json_quote"
        | "json_valid"
        | "json_type"
        | "json_length"
        | "json_keys"
        | "json_contains"
        | "json_set"
        | "json_insert"
        | "json_replace"
        | "json_remove"
        | "json_depth"
        | "json_pretty"
        | "json_merge_patch"
        | "json_merge_preserve"
        | "json_merge"
        | "json_array_append"
        | "json_array_insert"
        | "json_overlaps"
        | "json_contains_path"
        | "json_search" => {
            let args = function_arg_exprs(f)?;
            let mut vals: Vec<Value> = args
                .iter()
                .map(|e| eval_row(e, schema, row))
                .collect::<Result<_>>()?;
            // A BIT is a binary string there, as a value or a key.
            if matches!(
                name.as_str(),
                "json_array"
                    | "json_object"
                    | "json_set"
                    | "json_insert"
                    | "json_replace"
                    | "json_array_append"
                    | "json_array_insert"
            ) {
                for (v, e) in vals.iter_mut().zip(&args) {
                    let own = std::mem::replace(v, Value::Null);
                    *v = crate::hybrid::bit_json(own, e, schema, row);
                }
            }
            if vals.iter().any(|v| matches!(v, Value::Bytes(_))) {
                // Which of them become a value of the document.
                let becomes = |i: usize| match name.as_str() {
                    "json_array" => true,
                    "json_object" => i % 2 == 1,
                    "json_set" | "json_insert" | "json_replace" | "json_array_append"
                    | "json_array_insert" => i > 0 && i.is_multiple_of(2),
                    _ => false,
                };
                for (i, (v, e)) in vals.iter_mut().zip(&args).enumerate() {
                    if let (Value::Bytes(bytes), true) = (&*v, becomes(i)) {
                        *v = Value::Text(opaque(bytes, e, schema));
                    }
                }
            }
            return eval_json_fn(&name, &vals);
        }
        _ => {}
    }

    // Conditional functions (short-circuiting / NULL-aware).
    let args_exprs = function_arg_exprs(f)?;
    match name.as_str() {
        crate::rowkey::NAME => return crate::rowkey::eval(&args_exprs, schema, row),
        "sleep" => return crate::sleep::eval(&eval_row(args_exprs[0], schema, row)?),
        "benchmark" => {
            let count = eval_row(args_exprs[0], schema, row)?;
            return crate::sleep::benchmark(&count, || eval_row(args_exprs[1], schema, row));
        }
        "coalesce" => {
            for a in &args_exprs {
                let v = eval_row(a, schema, row)?;
                if !v.is_null() {
                    return Ok(crate::hybrid::unify(v, a, &args_exprs, schema));
                }
            }
            return Ok(Value::Null);
        }
        "collation" | "charset" | "coercibility" => {
            return crate::collationfn::eval(f, schema);
        }
        "greatest" | "least" if args_exprs.len() >= 2 => {
            let values = args_exprs
                .iter()
                .map(|e| eval_row(e, schema, row))
                .collect::<Result<Vec<_>>>()?;
            if let Some(v) =
                crate::hybrid::extreme(name == "greatest", &values, &args_exprs, schema)
            {
                return Ok(v);
            }
            let collation = || crate::collationfn::among(args_exprs.iter().copied(), schema);
            return Ok(
                eval_scalar(&name, &values, &collation, &|i| written(args_exprs[i]))?
                    .unwrap_or(Value::Null),
            );
        }
        "isnull" if args_exprs.len() == 1 => {
            let v = eval_row(args_exprs[0], schema, row)?;
            return Ok(Value::Int(v.is_null() as i64));
        }
        "strcmp" if args_exprs.len() == 2 => {
            let a = eval_row(args_exprs[0], schema, row)?;
            let b = eval_row(args_exprs[1], schema, row)?;
            if a.is_null() || b.is_null() {
                return Ok(Value::Null);
            }
            // As strings, whatever they are: `STRCMP(10, 9)` is -1.
            let text = |v: Value, e: &Expr| match v {
                Value::Text(_) | Value::Bytes(_) => v,
                v => match crate::hybrid::text_value(v, e, schema, row) {
                    v @ (Value::Text(_) | Value::Bytes(_)) => v,
                    v => Value::Text(v.to_wire_string().unwrap_or_default()),
                },
            };
            let (a, b) = (text(a, args_exprs[0]), text(b, args_exprs[1]));
            let o = compare_under(&a, &b, || {
                cmp_collation(args_exprs[0], args_exprs[1], schema)
            });
            return Ok(match o {
                Some(std::cmp::Ordering::Less) => Value::Int(-1),
                Some(std::cmp::Ordering::Greater) => Value::Int(1),
                _ => Value::Int(0),
            });
        }
        "ifnull" | "nvl" if args_exprs.len() == 2 => {
            let a = eval_row(args_exprs[0], schema, row)?;
            let (v, from) = if a.is_null() {
                (eval_row(args_exprs[1], schema, row)?, args_exprs[1])
            } else {
                (a, args_exprs[0])
            };
            return Ok(crate::hybrid::unify(v, from, &args_exprs, schema));
        }
        "nullif" if args_exprs.len() == 2 => {
            let a = eval_row(args_exprs[0], schema, row)?;
            let b = eval_row(args_exprs[1], schema, row)?;
            let left = member_number(args_exprs[0], a.clone(), &b, schema);
            let b = member_number(args_exprs[1], b, &a, schema);
            let b = against_date_column(args_exprs[0], &a, args_exprs[1], b);
            crate::convert::check_comparison(&left, &b)?;
            let order = compare_under(&left, &b, || {
                cmp_collation(args_exprs[0], args_exprs[1], schema)
            });
            return Ok(match order {
                Some(std::cmp::Ordering::Equal) => Value::Null,
                _ => a,
            });
        }
        "if" if args_exprs.len() == 3 => {
            let condition = eval_row(args_exprs[0], schema, row)?;
            let c = chosen(&number_of(condition, args_exprs[0], schema));
            let branch = if c { args_exprs[1] } else { args_exprs[2] };
            let v = eval_row(branch, schema, row)?;
            return Ok(crate::hybrid::unify_branch(
                v,
                branch,
                &args_exprs[1..],
                schema,
            ));
        }
        "timestampdiff" if args_exprs.len() == 3 => {
            let unit = timestamp_unit(args_exprs[0])?;
            let a = eval_row(args_exprs[1], schema, row)?;
            let b = eval_row(args_exprs[2], schema, row)?;
            return timestampdiff(unit, &a, &b);
        }
        // `TIMESTAMPADD(unit, n, d)` is `d + INTERVAL n unit`, and
        // `ADDDATE(d, n)` is `d + INTERVAL n DAY`: the value is read as an
        // interval's, so `1.5` is two days and a NULL is NULL.
        "rand" if args_exprs.len() == 1 => {
            let seed = eval_row(args_exprs[0], schema, row)?;
            return Ok(Value::Float(seeded_random(f, args_exprs[0], &seed)));
        }
        "unix_timestamp" if args_exprs.len() == 1 => {
            let v = eval_row(args_exprs[0], schema, row)?;
            let column = |e: &Expr| column_of(e, schema).cloned();
            let digits = unix_digits(args_exprs[0], &column);
            return unix_timestamp(&v, digits.unwrap_or(0));
        }
        "timestampadd" if args_exprs.len() == 3 => {
            let unit = timestamp_unit(args_exprs[0])?;
            let n = interval_amount(args_exprs[1], schema, row)?;
            let base = eval_row(args_exprs[2], schema, row)?;
            return Ok(match crate::interval::single_step(unit, &n)? {
                Some(step) => apply_interval(base, step)?,
                None => Value::Null,
            });
        }
        "date_add" | "adddate" | "date_sub" | "subdate" if args_exprs.len() == 2 => {
            let base = eval_row(args_exprs[0], schema, row)?;
            let sub = matches!(name.as_str(), "date_sub" | "subdate");
            let step = match args_exprs[1] {
                Expr::Interval(iv) => interval_step(iv, schema, row)?,
                days => crate::interval::single_step("DAY", &interval_amount(days, schema, row)?)?,
            };
            return Ok(match step {
                Some(step) => apply_interval(base, if sub { step.negated() } else { step })?,
                None => Value::Null,
            });
        }
        _ => {}
    }

    // Other scalar functions: eager argument evaluation.
    let mut argv: Vec<Value> = args_exprs
        .iter()
        .map(|e| eval_row(e, schema, row))
        .collect::<Result<_>>()?;
    if matches!(args_exprs.first(), Some(Expr::Convert { .. }))
        && crate::charset::reads_bytes(&name)
    {
        if let Some(bytes) = crate::charset::encoded(args_exprs[0], schema, row) {
            argv[0] = bytes?;
        }
    }
    if argv.iter().any(|v| matches!(v, Value::Text(_))) {
        if let Some(numbers) = crate::hexlit::number_arguments(&name) {
            // `ROUND(n, d)`'s table leaves out the first, which is one too.
            let first = matches!(name.as_str(), "abs" | "round" | "truncate" | "ceiling");
            // These read the text of one.
            let text = matches!(name.as_str(), "bin" | "oct" | "conv");
            for (i, (v, e)) in argv.iter_mut().zip(&args_exprs).enumerate() {
                if !(text && i == 0) && numbers.contains(&i) || (first && i == 0) {
                    *v = number_of(std::mem::replace(v, Value::Null), e, schema);
                }
            }
        }
    }
    let fraction = |v: &Value| matches!(v, Value::DateTime(_) | Value::Time(_));
    if argv.iter().any(fraction) && crate::hybrid::reads_text(&name) {
        let numbers = crate::hexlit::number_arguments(&name).unwrap_or(0..0);
        for (i, (v, e)) in argv.iter_mut().zip(&args_exprs).enumerate() {
            if numbers.contains(&i) {
                continue;
            }
            *v = crate::hybrid::temporal_text(std::mem::replace(v, Value::Null), e, schema);
        }
    }
    // `HEX(b)` is the number's.
    if argv.iter().any(|v| matches!(v, Value::UInt(_)))
        && name != "hex"
        && (crate::hybrid::reads_text(&name)
            || matches!(
                name.as_str(),
                "ascii" | "ord" | "find_in_set" | "unhex" | "from_base64"
            ))
    {
        let numbers = crate::hexlit::number_arguments(&name).unwrap_or(0..0);
        let read = match name.starts_with("regexp_") {
            true => crate::hybrid::bit_pattern,
            false => crate::hybrid::bit_text,
        };
        for (i, (v, e)) in argv.iter_mut().zip(&args_exprs).enumerate() {
            if !numbers.contains(&i) {
                *v = read(std::mem::replace(v, Value::Null), e, schema, row);
            }
        }
    }
    if argv.iter().any(|v| matches!(v, Value::Float(_))) && takes_integers(&name) {
        for (v, e) in argv.iter_mut().zip(&args_exprs) {
            *v = as_integer(std::mem::replace(v, Value::Null), e);
        }
    }
    let collation = || crate::collationfn::of_search(&name, &args_exprs, schema);
    if let Some(v) = eval_scalar(&name, &argv, &collation, &|i| written(args_exprs[i]))? {
        return Ok(v);
    }

    let metric = match name.as_str() {
        "vec_distance" | "vec_l2_distance" | "vec_distance_l2" => Metric::L2,
        "vec_cosine_distance" | "vec_distance_cosine" => Metric::Cosine,
        "vec_inner_product" | "vec_distance_ip" => Metric::InnerProduct,
        _ => return Err(crate::unknownfn::error(&f.name)),
    };

    let args = function_arg_exprs(f)?;
    if args.len() != 2 {
        return Err(Error::Query(format!("{name} expects 2 arguments")));
    }
    let a = to_vector(&eval_row(args[0], schema, row)?)?;
    let b = to_vector(&eval_row(args[1], schema, row)?)?;
    match elyra_vector::distance(&a, &b, metric) {
        Some(d) => Ok(Value::Float(d as f64)),
        None => Err(Error::Vector(format!(
            "vector dimension mismatch: {} vs {}",
            a.len(),
            b.len()
        ))),
    }
}

/// The binary string `bytes`, of `e`, as a value in a document.
pub(crate) fn opaque(bytes: &[u8], e: &Expr, schema: &Schema) -> String {
    use elyra_core::json::{Json, BIT, BLOB, LONG_BLOB, MEDIUM_BLOB, VARCHAR};
    let column = is_column_ref(e).then(|| column_of(e, schema)).flatten();
    // A BLOB type is known by its length; a TINYBLOB has a VARBINARY's.
    let kind = match column.map(|c| c.result_metadata.character_max_length) {
        _ if crate::hybrid::is_bit(e, schema) => BIT,
        None => VARCHAR,
        Some(None | Some(65_535)) => BLOB,
        Some(Some(16_777_215)) => MEDIUM_BLOB,
        Some(Some(u32::MAX)) => LONG_BLOB,
        Some(Some(_)) => VARCHAR,
    };
    match Json::opaque(bytes, kind) {
        Json::Str(text) => text,
        other => other.to_json_string(),
    }
}

/// MySQL's 3144.
pub(crate) fn binary_json() -> Error {
    Error::Json(
        elyra_core::JsonError::Charset,
        "Cannot create a JSON value from a string with CHARACTER SET 'binary'.".into(),
    )
}

/// `JSON_QUOTE` and `JSON_UNQUOTE` take a string.
fn no_string(name: &str) -> Error {
    Error::Raised(
        3064,
        format!("Incorrect type for argument 1 in function {name}."),
    )
}

/// Evaluate the JSON construction / manipulation / inspection functions.
fn eval_json_fn(name: &str, vals: &[Value]) -> Result<Value> {
    use elyra_core::json::{self, Json, SetMode};
    use elyra_core::JsonError;

    // Argument `arg` (from 1) of `function` as a JSON document, NULL being
    // `None`: a JSON value as it is, text read as MySQL reads JSON text (see
    // `json::parse_text`), MySQL's 3141 if it is not JSON and 3146 for a value
    // that is neither.
    let get_doc_arg = |v: &Value, arg: usize, function: &str| -> Result<Option<Json>> {
        let parsed = match v {
            Value::Null => return Ok(None),
            Value::Json(s) => json::parse(s),
            Value::Text(s) => json::parse_text(s),
            Value::Bytes(_) => return Err(binary_json()),
            _ => {
                return Err(Error::Json(
                    JsonError::Type,
                    format!(
                        "Invalid data type for JSON data in argument {arg} to function \
                         {function}; a JSON string or JSON type is required."
                    ),
                ))
            }
        };
        parsed
            .map(Some)
            .ok_or_else(|| invalid_json_text(arg, function))
    };
    let get_doc = |v: &Value| get_doc_arg(v, 1, name);
    let as_str = |v: &Value| -> Result<String> {
        match v {
            Value::Text(s) | Value::Json(s) => Ok(s.clone()),
            Value::Bytes(_) => Err(binary_json()),
            other => other
                .to_wire_string()
                .ok_or_else(|| Error::Type(format!("expected a string, got {other:?}"))),
        }
    };
    let as_path = |v: &Value| -> Result<String> {
        let path = as_str(v)?;
        match json::is_path(&path) {
            true => Ok(path),
            false => Err(json_path_error(json::PathError::Invalid, &path)),
        }
    };
    let one_path = |v: &Value| -> Result<String> {
        let path = as_str(v)?;
        match json::single(&path) {
            Ok(_) => Ok(path),
            Err(e) => Err(json_path_error(e, &path)),
        }
    };
    // A NULL path gives NULL.
    let null_path = match name {
        "json_contains" | "json_overlaps" if vals[0].is_null() => true,
        "json_length" | "json_keys" | "json_remove" => vals[1..].iter().any(Value::is_null),
        "json_contains" => vals.get(2).is_some_and(Value::is_null),
        "json_set" | "json_insert" | "json_replace" => {
            vals[1..].iter().step_by(2).any(Value::is_null)
        }
        _ => false,
    };
    if null_path {
        get_doc(&vals[0])?;
        return Ok(Value::Null);
    }

    match name {
        "json_array" => Ok(Value::Json(
            Json::Arr(vals.iter().map(Json::from_value).collect()).to_json_string(),
        )),
        "json_object" => {
            if !vals.len().is_multiple_of(2) {
                return Err(Error::Query("JSON_OBJECT expects key/value pairs".into()));
            }
            let mut pairs = Vec::with_capacity(vals.len() / 2);
            for kv in vals.chunks(2) {
                if kv[0].is_null() {
                    return Err(Error::Json(
                        JsonError::NullKey,
                        "JSON documents may not contain NULL member names.".into(),
                    ));
                }
                pairs.push((as_str(&kv[0])?, Json::from_value(&kv[1])));
            }
            Ok(Value::Json(Json::Obj(pairs).to_json_string()))
        }
        "json_quote" => match &vals[0] {
            Value::Null => Ok(Value::Null),
            v @ (Value::Text(_) | Value::Bytes(_)) => {
                Ok(Value::Text(Json::Str(as_str(v)?).to_json_string()))
            }
            _ => Err(no_string(name)),
        },
        "json_valid" => match &vals[0] {
            Value::Null => Ok(Value::Null),
            Value::Text(s) | Value::Json(s) => Ok(Value::Bool(json::parse(s).is_some())),
            // Only a string or a document can be one.
            _ => Ok(Value::Bool(false)),
        },
        "json_type" => match get_doc(&vals[0])? {
            None => Ok(Value::Null),
            Some(j) => Ok(Value::Text(j.type_name().to_string())),
        },
        "json_length" => match get_doc(&vals[0])? {
            None => Ok(Value::Null),
            Some(j) => {
                let target = match vals.get(1) {
                    Some(p) => j.extract(&as_path(p)?),
                    None => Some(j),
                };
                Ok(target.map_or(Value::Null, |t| Value::Int(t.length() as i64)))
            }
        },
        "json_keys" => match get_doc(&vals[0])? {
            None => Ok(Value::Null),
            Some(j) => {
                let target = match vals.get(1) {
                    Some(p) => j.extract(&one_path(p)?),
                    None => Some(j),
                };
                Ok(match target.and_then(|t| t.keys()) {
                    Some(keys) => Value::Json(
                        Json::Arr(keys.into_iter().map(Json::Str).collect()).to_json_string(),
                    ),
                    None => Value::Null,
                })
            }
        },
        "json_contains" => {
            let (target, candidate) = (get_doc(&vals[0])?, get_doc_arg(&vals[1], 2, name)?);
            match (target, candidate) {
                (Some(mut t), Some(c)) => {
                    if let Some(p) = vals.get(2) {
                        match t.extract(&one_path(p)?) {
                            Some(sub) => t = sub,
                            None => return Ok(Value::Null),
                        }
                    }
                    Ok(Value::Bool(t.contains(&c)))
                }
                _ => Ok(Value::Null),
            }
        }
        "json_set" | "json_insert" | "json_replace" => {
            let mode = match name {
                "json_insert" => SetMode::Insert,
                "json_replace" => SetMode::Replace,
                _ => SetMode::Set,
            };
            let Some(mut doc) = get_doc(&vals[0])? else {
                return Ok(Value::Null);
            };
            if !vals[1..].len().is_multiple_of(2) {
                return Err(Error::Query(format!(
                    "{} expects (doc, path, val, ...)",
                    name.to_ascii_uppercase()
                )));
            }
            for pv in vals[1..].chunks(2) {
                let path = as_str(&pv[0])?;
                doc.set_path(&path, Json::from_value(&pv[1]), mode)
                    .map_err(|e| json_path_error(e, &path))?;
            }
            Ok(Value::Json(doc.to_json_string()))
        }
        "json_remove" => {
            let Some(mut doc) = get_doc(&vals[0])? else {
                return Ok(Value::Null);
            };
            for p in &vals[1..] {
                let path = as_str(p)?;
                doc.remove_path(&path)
                    .map_err(|e| json_path_error(e, &path))?;
            }
            Ok(Value::Json(doc.to_json_string()))
        }
        "json_depth" => {
            Ok(get_doc_arg(&vals[0], 1, name)?
                .map_or(Value::Null, |j| Value::Int(j.depth() as i64)))
        }
        "json_pretty" => Ok(get_doc_arg(&vals[0], 1, name)?
            .map_or(Value::Null, |j| Value::Text(j.to_pretty_string()))),
        "json_merge_patch" => {
            // SQL NULL is no document; an object patch over it is still NULL,
            // any other patch replaces it, as in MySQL.
            let mut merged = get_doc_arg(&vals[0], 1, name)?;
            for (i, v) in vals.iter().enumerate().skip(1) {
                merged = match (merged, get_doc_arg(v, i + 1, name)?) {
                    (_, None) => None,
                    (None, Some(Json::Obj(_))) => None,
                    (None, Some(patch)) => Some(patch),
                    (Some(doc), Some(patch)) => Some(doc.merge_patch(patch)),
                };
            }
            Ok(merged.map_or(Value::Null, |j| Value::Json(j.to_json_string())))
        }
        "json_merge_preserve" | "json_merge" => {
            let mut docs = Vec::with_capacity(vals.len());
            for (i, v) in vals.iter().enumerate() {
                match get_doc_arg(v, i + 1, name)? {
                    Some(doc) => docs.push(doc),
                    None => return Ok(Value::Null),
                }
            }
            let mut docs = docs.into_iter();
            let first = docs.next().expect("arity is at least 2");
            let merged = docs.fold(first, Json::merge_preserve);
            Ok(Value::Json(merged.to_json_string()))
        }
        "json_array_append" | "json_array_insert" => {
            let Some(mut doc) = get_doc_arg(&vals[0], 1, name)? else {
                return Ok(Value::Null);
            };
            for pv in vals[1..].chunks(2) {
                if pv[0].is_null() {
                    return Ok(Value::Null);
                }
                let path = as_str(&pv[0])?;
                let val = Json::from_value(&pv[1]);
                let done = if name == "json_array_append" {
                    doc.array_append(&path, val)
                } else {
                    doc.array_insert(&path, val)
                };
                done.map_err(|e| json_path_error(e, &path))?;
            }
            Ok(Value::Json(doc.to_json_string()))
        }
        "json_overlaps" => {
            match (
                get_doc_arg(&vals[0], 1, name)?,
                get_doc_arg(&vals[1], 2, name)?,
            ) {
                (Some(a), Some(b)) => Ok(Value::Bool(a.overlaps(&b))),
                _ => Ok(Value::Null),
            }
        }
        "json_contains_path" => {
            let Some(doc) = get_doc_arg(&vals[0], 1, name)? else {
                return Ok(Value::Null);
            };
            if vals[1].is_null() {
                return Ok(Value::Null);
            }
            let all = match as_str(&vals[1])?.to_ascii_lowercase().as_str() {
                "one" => false,
                "all" => true,
                _ => {
                    return Err(Error::Json(
                        JsonError::OneOrAll,
                        "The oneOrAll argument to json_contains_path may take these \
                         values: 'one' or 'all'."
                            .into(),
                    ))
                }
            };
            // The paths in order, as MySQL takes them: 'one' is answered by
            // the first path found and 'all' by the first missing, and a NULL
            // or a bad path after that answer is never looked at.
            for p in &vals[2..] {
                if p.is_null() {
                    return Ok(Value::Null);
                }
                let path = match p {
                    Value::Text(s) | Value::Json(s) => s.clone(),
                    other => other.to_wire_string().unwrap_or_default(),
                };
                if !json::is_path(&path) {
                    return Err(json_path_error(json::PathError::Invalid, &path));
                }
                if doc.extract(&path).is_some() != all {
                    return Ok(Value::Bool(!all));
                }
            }
            Ok(Value::Bool(all))
        }
        "json_search" => {
            let Some(doc) = get_doc_arg(&vals[0], 1, name)? else {
                return Ok(Value::Null);
            };
            // The paths after the escape (`vals[4..]`, there only when given).
            let paths = vals.get(4..).unwrap_or_default();
            if vals[1].is_null() || vals[2].is_null() || paths.iter().any(Value::is_null) {
                return Ok(Value::Null);
            }
            let all = match as_str(&vals[1])?.to_ascii_lowercase().as_str() {
                "one" => false,
                "all" => true,
                _ => {
                    return Err(Error::Json(
                        JsonError::OneOrAll,
                        "The oneOrAll argument to json_search may take these values: \
                         'one' or 'all'."
                            .into(),
                    ))
                }
            };
            let pattern = as_str(&vals[2])?;
            // A NULL or empty escape is the default `\`, as in MySQL.
            let escape = match vals.get(3) {
                Some(Value::Null) | None => '\\',
                Some(v) => {
                    let text = as_str(v)?;
                    let mut chars = text.chars();
                    match (chars.next(), chars.next()) {
                        (None, _) => '\\',
                        (Some(c), None) => c,
                        _ => return Err(Error::Query("Incorrect arguments to ESCAPE".into())),
                    }
                }
            };
            let within: Vec<String> = paths.iter().map(&as_str).collect::<Result<_>>()?;
            let found = doc
                .search(all, &pattern, escape, &within)
                .map_err(|e| json_path_error(e, within.join(", ").as_str()))?;
            Ok(match found.len() {
                0 => Value::Null,
                1 => Value::Json(Json::Str(found[0].clone()).to_json_string()),
                _ => Value::Json(
                    Json::Arr(found.into_iter().map(Json::Str).collect()).to_json_string(),
                ),
            })
        }
        other => Err(Error::Unsupported(format!(
            "unknown JSON function: {other}"
        ))),
    }
}

/// Evaluate niladic date/time functions written as bare identifiers.
fn niladic_fn(name: &str) -> Option<Value> {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "current_timestamp"
            | "current_date"
            | "current_time"
            | "now"
            | "localtime"
            | "localtimestamp"
            | "sysdate"
            | "curdate"
            | "curtime"
    )
    .then(|| {
        eval_scalar(&n, &[], &|| Collation::Ci, &|_| String::new())
            .ok()
            .flatten()
    })
    .flatten()
}

/// Resolve a MySQL system variable reference (`@@var`, `@@session.var`,
/// `@@global.var`) to a value. Common variables that clients and ORMs probe on
/// connect are given sensible values; unknown ones return NULL (lenient, so an
/// unfamiliar `@@variable` never fails a session-setup query).
#[cfg(target_os = "linux")]
pub(crate) fn compile_os() -> &'static str {
    "Linux"
}

#[cfg(target_os = "macos")]
pub(crate) fn compile_os() -> &'static str {
    "macOS"
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn compile_os() -> &'static str {
    std::env::consts::OS
}

pub(crate) fn compile_machine() -> &'static str {
    std::env::consts::ARCH
}

pub fn system_var(raw: &str) -> Value {
    let n = raw
        .trim_start_matches("@@")
        .trim_start_matches("session.")
        .trim_start_matches("global.")
        .trim_start_matches("local.")
        .to_ascii_lowercase();
    let text = |s: &str| Value::Text(s.to_string());
    match n.as_str() {
        "version" => text(elyra_core::SERVER_VERSION),
        "version_comment" => text("ElyraSQL"),
        "version_compile_os" => text(compile_os()),
        "version_compile_machine" => text(compile_machine()),
        "protocol_version" => Value::Int(10),
        "autocommit" => Value::Int(1),
        "sql_mode" => text(crate::session::DEFAULT_SQL_MODE),
        "tx_isolation" | "transaction_isolation" => text("REPEATABLE-READ"),
        "tx_read_only" | "transaction_read_only" => Value::Int(0),
        "max_allowed_packet" => Value::Int(67_108_864),
        "max_connections" => Value::Int(151),
        "wait_timeout" | "interactive_timeout" => Value::Int(28800),
        "net_write_timeout" => Value::Int(60),
        "net_read_timeout" => Value::Int(30),
        "lower_case_table_names" => Value::Int(0),
        "character_set_client"
        | "character_set_connection"
        | "character_set_results"
        | "character_set_server"
        | "character_set_database" => text("utf8mb4"),
        "collation_connection" | "collation_server" | "collation_database" => {
            text("utf8mb4_0900_ai_ci")
        }
        "time_zone" => text("SYSTEM"),
        "system_time_zone" => text("UTC"),
        "license" => text("MIT"),
        "have_query_cache" => text("NO"),
        "have_ssl" | "have_openssl" => text("DISABLED"),
        "hostname" => text("elyrasql"),
        "port" => Value::Int(3307),
        "sql_auto_is_null" => Value::Int(0),
        "foreign_key_checks"
        | "restrict_fk_on_non_standard_key"
        | "unique_checks"
        | "sql_notes" => Value::Int(1),
        "init_connect" => text(""),
        // Every granted role is active at login; `SET ROLE` changes that per
        // session. Not settable.
        "activate_all_roles_on_login" => Value::Int(1),
        "information_schema_stats_expiry" => Value::Int(0),
        name => crate::setvar::default_value(name).unwrap_or(Value::Null),
    }
}

/// Minutes east of UTC for a CONVERT_TZ zone argument, or `None` for a value
/// this build cannot interpret as a fixed offset (a named zone, or NULL).
///
/// The engine is UTC, so `SYSTEM`/`UTC`/`GMT` are zero; `[+-]HH:MM` is parsed
/// and bounded to MySQL's +-14:00. Named zones (`Europe/Oslo`) need tzdata and
/// yield `None`, which makes CONVERT_TZ return NULL, matching MySQL with no
/// time-zone tables loaded.
fn tz_offset_minutes(v: &Value) -> Option<i32> {
    if v.is_null() {
        return None;
    }
    let raw = v.to_wire_string()?;
    let zone = raw.trim();
    let upper = zone.to_ascii_uppercase();
    if matches!(upper.as_str(), "SYSTEM" | "UTC" | "GMT" | "Z") {
        return Some(0);
    }
    let (sign, rest) = match zone.as_bytes().first()? {
        b'+' => (1, &zone[1..]),
        b'-' => (-1, &zone[1..]),
        _ => return None,
    };
    let (hours, minutes) = rest.split_once(':')?;
    if hours.is_empty() || hours.len() > 2 || minutes.len() != 2 {
        return None;
    }
    let h: i32 = hours.parse().ok()?;
    let m: i32 = minutes.parse().ok()?;
    if h > 14 || m > 59 || (h == 14 && m > 0) {
        return None;
    }
    Some(sign * (h * 60 + m))
}

/// The real wall clock in microseconds since the Unix epoch. `SYSDATE()` reads
/// it directly; the rest of the now-family is frozen per statement by the
/// pre-pass in [`crate::sessfn`], which captures this once and substitutes those
/// calls for typed literals before evaluation.
pub(crate) fn wall_micros() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// The instant the statement started, in UTC, for a now-family call the
/// pre-pass did not substitute (a column default); the live clock outside a
/// statement.
pub(crate) fn now_micros() -> i64 {
    crate::diag::statement_clock().map_or_else(wall_micros, |(started, _)| started)
}

/// [`now_micros`] in the session's time zone.
fn local_now_micros() -> i64 {
    crate::diag::statement_clock().map_or_else(wall_micros, |(started, offset)| started + offset)
}

/// `micros` cut to the digits `NOW(n)`, `CURTIME(n)` and the like ask for,
/// none without an argument; MySQL cuts here and does not round.
fn clock_digits(name: &str, args: &[Value], micros: i64) -> Result<i64> {
    let digits = match args.first() {
        // NULL is how `scalar_function_supported` asks whether there is one.
        None | Some(Value::Null) => 0,
        Some(Value::Int(n)) if (0..=6).contains(n) => *n as u8,
        Some(n) => {
            return Err(Error::Raised(
                1426,
                format!(
                    "Too-big precision {} specified for '{name}'. Maximum is 6.",
                    n.to_wire_string().unwrap_or_default()
                ),
            ))
        }
    };
    Ok(cut_fraction(micros, digits))
}

/// `micros` without the fraction digits past the `digits`th.
pub(crate) fn cut_fraction(micros: i64, digits: u8) -> i64 {
    let unit = 10_i64.pow(6 - u32::from(digits.min(6)));
    micros - micros.rem_euclid(unit)
}

fn wire(v: &Value) -> Option<String> {
    if v.is_null() {
        None
    } else {
        v.to_wire_string()
    }
}
/// Byte budget for a single string-expanding function result (`REPEAT`, `SPACE`,
/// `LPAD`, `RPAD`). MySQL bounds these by `max_allowed_packet` and returns NULL
/// when the result would exceed it; ElyraSQL does the same so one expression
/// cannot allocate unbounded memory (`SPACE(1e10)` would otherwise ask for 10 GB).
/// Configurable via `ELYRASQL_MAX_ALLOWED_PACKET` (default 64 MiB, exactly MySQL's
/// `max_allowed_packet` default). The same variable bounds streamed statement
/// parameters (`COM_STMT_SEND_LONG_DATA`), matching MySQL's single knob.
pub(crate) fn max_string_bytes() -> usize {
    use std::sync::OnceLock;
    static CACHE: OnceLock<usize> = OnceLock::new();
    *CACHE.get_or_init(|| {
        std::env::var("ELYRASQL_MAX_ALLOWED_PACKET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n >= 1024)
            .unwrap_or(64 << 20)
    })
}

fn sstr(a: &[Value], i: usize) -> Option<String> {
    a.get(i).and_then(wire)
}
fn nnum(a: &[Value], i: usize) -> Option<f64> {
    a.get(i).and_then(Value::as_mysql_f64)
}
/// [`nnum`] for a function MySQL computes on as a DOUBLE: text that is not
/// all a number raises 1292 (`SQRT('4x')`).
pub(crate) fn dnum(a: &[Value], i: usize) -> Option<f64> {
    if let Some(value) = a.get(i) {
        crate::convert::note_truth_text(value);
    }
    nnum(a, i)
}
fn math1(a: &[Value], f: impl Fn(f64) -> f64) -> Value {
    match dnum(a, 0) {
        // A non-finite result (e.g. SQRT(-1), LN(0), LN(-1)) is out of domain;
        // MySQL returns NULL rather than NaN/inf.
        Some(x) => {
            let y = f(x);
            if y.is_finite() {
                Value::Float(y)
            } else {
                Value::Null
            }
        }
        None => Value::Null,
    }
}

/// `CEIL(a)` (`up`) or `FLOOR(a)`: exact for an exact number, and a DOUBLE for
/// a DOUBLE, a string, a date or a time (`FLOOR(1.5e0)` is 1.0e0, not 1).
fn whole(a: &[Value], up: bool) -> Result<Value> {
    Ok(match a.first() {
        Some(v @ (Value::Int(_) | Value::UInt(_))) => v.clone(),
        Some(Value::Decimal(units, scale)) => {
            let one = 10i128.pow(u32::from(*scale));
            let down = units.div_euclid(one);
            let n = down + i128::from(up && units.rem_euclid(one) != 0);
            match i64::try_from(n) {
                Ok(n) => Value::Int(n),
                Err(_) => Value::Decimal(n, 0),
            }
        }
        v => {
            let approximate = is_approximate(v);
            match dnum(a, 0).map(|x| if up { x.ceil() } else { x.floor() }) {
                Some(x) if approximate => Value::Float(x),
                Some(x) => Value::Int(x as i64),
                None => Value::Null,
            }
        }
    })
}

/// Whether MySQL computes on `v` as a DOUBLE: anything but an exact number
/// (an integer, a boolean, a DECIMAL).
fn is_approximate(v: Option<&Value>) -> bool {
    !matches!(
        v,
        None | Some(
            Value::Int(_) | Value::UInt(_) | Value::Bool(_) | Value::Decimal(..) | Value::Null
        )
    )
}
/// EXP and POW overflow to infinity where MySQL refuses with 1690
/// (`DOUBLE value is out of range in 'exp(1000)'`). `math1` has already turned
/// the infinity into NULL, so look again at the arguments; a NaN (POW of a
/// negative base to a fractional power) stays NULL.
fn double_in_range(v: Value, name: &str, a: &[Value]) -> Result<Value> {
    let overflowed = match (&v, name) {
        (Value::Float(f), _) => f.is_infinite(),
        (Value::Null, "exp") => nnum(a, 0).is_some_and(|x| x.exp().is_infinite()),
        _ => false,
    };
    if !overflowed {
        return Ok(match v {
            Value::Float(f) if f.is_nan() => Value::Null,
            v => v,
        });
    }
    let args = a.iter().map(sql_number_text).collect::<Vec<_>>().join(",");
    Err(Error::ValueOutOfRange(format!(
        "DOUBLE value is out of range in '{name}({args})'"
    )))
}

/// A number as it appears in a 1690 message.
fn sql_number_text(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::UInt(u) => u.to_string(),
        Value::Float(f) => format!("{f:?}"),
        Value::Text(t) => format!("'{t}'"),
        other => other
            .as_mysql_f64()
            .map(|f| format!("{f:?}"))
            .unwrap_or_else(|| "NULL".into()),
    }
}

/// `UNIX_TIMESTAMP(v)` with `digits` decimals: 0 for what is no datetime and
/// for one before 1970 or after 3001-01-18, where MySQL's end.
fn unix_timestamp(v: &Value, digits: u8) -> Result<Value> {
    const LAST: i64 = 32_536_771_199;
    match v {
        Value::Null => return Ok(Value::Null),
        // The number 0 is no date, and says nothing of it.
        Value::Int(0) => return Ok(Value::Int(0)),
        _ => {}
    }
    let micros = to_micros(v)?
        .filter(|m| (0..(LAST + 1) * 1_000_000).contains(m))
        .unwrap_or(0);
    Ok(match digits.min(6) {
        0 => Value::Int(micros / 1_000_000),
        n => Value::Decimal(i128::from(micros / 10i64.pow(u32::from(6 - n))), n),
    })
}

fn math2(a: &[Value], f: impl Fn(f64, f64) -> f64) -> Value {
    match (dnum(a, 0), dnum(a, 1)) {
        (Some(x), Some(y)) => Value::Float(f(x, y)),
        _ => Value::Null,
    }
}

/// Dispatch scalar functions with eager, already-evaluated arguments. Returns
/// `Ok(None)` when the name is not a known scalar function. `written` is how an
/// argument is written, for a warning that quotes it.
fn eval_scalar(
    name: &str,
    a: &[Value],
    collation: &dyn Fn() -> Collation,
    written: crate::builtin::Written<'_>,
) -> Result<Option<Value>> {
    use std::cmp::Ordering;
    let out = match name {
        // ---- date / time ----
        // SYSDATE() is the exception MySQL makes: it returns the time it is
        // called, not the statement's frozen time.
        "sysdate" => {
            let offset = crate::diag::statement_clock().map_or(0, |(_, offset)| offset);
            Value::DateTime(clock_digits(name, a, wall_micros() + offset)?)
        }
        "now" | "current_timestamp" | "localtime" | "localtimestamp" => {
            Value::DateTime(clock_digits("now", a, local_now_micros())?)
        }
        "curdate" | "current_date" => {
            Value::Date(local_now_micros().div_euclid(86_400_000_000) as i32)
        }
        "curtime" | "current_time" => Value::Time(clock_digits(
            "curtime",
            a,
            local_now_micros().rem_euclid(86_400_000_000),
        )?),
        // The engine evaluates every temporal function in UTC (@@system_time_zone
        // is UTC), so the UTC_* forms are the local ones. `UTC_TIMESTAMP` was the
        // one temporal function whose implementation was already present under
        // another name.
        "utc_timestamp" => Value::DateTime(clock_digits(name, a, now_micros())?),
        "utc_date" => Value::Date(now_micros().div_euclid(86_400_000_000) as i32),
        "utc_time" => Value::Time(clock_digits(
            name,
            a,
            now_micros().rem_euclid(86_400_000_000),
        )?),
        // CONVERT_TZ(dt, from_tz, to_tz): shift by (to - from). Offsets only
        // (+HH:MM / -HH:MM / SYSTEM / UTC / GMT); a named zone needs tzdata this
        // build does not carry, so it returns NULL -- as MySQL does when its
        // time-zone tables are not loaded. NULL in any argument is NULL.
        "convert_tz" => {
            match (
                to_micros(&a[0])?,
                tz_offset_minutes(&a[1]),
                tz_offset_minutes(&a[2]),
            ) {
                (Some(m), Some(from), Some(to)) if !a[0].is_null() => {
                    Value::DateTime(m + (to - from) as i64 * 60_000_000)
                }
                _ => Value::Null,
            }
        }
        "unix_timestamp" => {
            if a.is_empty() {
                Value::Int(now_micros() / 1_000_000)
            } else {
                unix_timestamp(&a[0], 0)?
            }
        }
        "uuid" => Value::Text(gen_uuid()),
        // ---- server / session info ----
        "version" => Value::Text(elyra_core::SERVER_VERSION.into()),
        "database" | "schema" => Value::Text("elyra".into()),
        // Resolved for the connection before evaluation (`sessfn::rewrite_identity`);
        // these answers are only reached where no session exists.
        "user" | "current_user" | "session_user" | "system_user" => Value::Text("root@%".into()),
        "connection_id" => Value::Int(1),
        // Normally resolved from session state by the pre-pass before evaluation;
        // this fallback (0) only applies in positions the pre-pass doesn't reach.
        // `LAST_INSERT_ID(expr)` is `expr` as an integer; the statements that
        // honour its setting (`ON DUPLICATE KEY UPDATE`) read it themselves.
        "last_insert_id" if !a.is_empty() => match &a[0] {
            Value::Null => Value::Null,
            Value::Int(i) => Value::Int(*i),
            Value::UInt(u) => Value::UInt(*u),
            _ => nnum(a, 0).map_or(Value::Null, |x| Value::Int(x.round() as i64)),
        },
        "last_insert_id" | "row_count" | "found_rows" => Value::Int(0),
        "current_role" => Value::Text("NONE".into()),
        // ---- date parts / arithmetic ----
        "year" | "month" | "day" | "dayofmonth" | "hour" | "minute" | "second" | "microsecond"
        | "quarter" | "dayofweek" | "dayofyear" | "weekday" => date_part(&a[0], name)?,
        "date" => match to_micros(&a[0])? {
            Some(m) => Value::Date(m.div_euclid(86_400_000_000) as i32),
            // Without NO_ZERO_DATE, MySQL's DATE('0000-00-00') is that date.
            None if is_allowed_zero_date(&a[0]) => Value::Text("0000-00-00".into()),
            None => Value::Null,
        },
        "time" => match arg_time(&a[0])? {
            Some(t) => Value::Time(t.micros),
            None => Value::Null,
        },
        // TIMESTAMP(x) is x as a DATETIME; TIMESTAMP(x, t) adds the time t.
        "timestamp" => match a.get(1) {
            Some(time) => add_time(&a[0], time, 1, true)?,
            None => add_time(&a[0], &Value::Time(0), 1, true)?,
        },
        "timediff" => {
            let with_date = |v: &Value| matches!(v, Value::Date(_) | Value::DateTime(_));
            let dates = a.iter().any(with_date);
            for v in a.iter().filter(|v| !with_date(v)) {
                let read = match dates {
                    _ if a.iter().any(Value::is_null) => break,
                    true if matches!(v, Value::Time(_)) => break,
                    true => arg_datetime(v, false)?.is_some(),
                    false => arg_time(v)?.is_some(),
                };
                if !read {
                    return Ok(Some(Value::Null));
                }
            }
            time_diff(&a[0], &a[1])
        }
        "addtime" => add_time(&a[0], &a[1], 1, false)?,
        "subtime" => add_time(&a[0], &a[1], -1, false)?,
        "datediff" => match (to_micros(&a[0])?, to_micros(&a[1])?) {
            (Some(x), Some(y)) => {
                Value::Int(x.div_euclid(86_400_000_000) - y.div_euclid(86_400_000_000))
            }
            _ => Value::Null,
        },
        "last_day" => match to_micros(&a[0])? {
            Some(m) => {
                let (y, mo, _) =
                    elyra_core::datetime::civil_from_days(m.div_euclid(86_400_000_000));
                Value::Date(
                    elyra_core::datetime::days_from_civil(y, mo, days_in_month(y, mo)) as i32,
                )
            }
            None => Value::Null,
        },
        "date_format" => match (to_micros(&a[0])?, sstr(a, 1)) {
            (Some(m), Some(format)) => crate::builtin::date_format(m, &format),
            _ => Value::Null,
        },
        "week" => match to_micros(&a[0])? {
            Some(m) => {
                let mode = week_mode(nnum(a, 1).unwrap_or(0.0) as i64);
                Value::Int(calc_week(m.div_euclid(86_400_000_000), mode).1)
            }
            None => Value::Null,
        },
        "yearweek" => match to_micros(&a[0])? {
            Some(m) => {
                let mode = week_mode(nnum(a, 1).unwrap_or(0.0) as i64) | 2;
                let (y, w) = calc_week(m.div_euclid(86_400_000_000), mode);
                Value::Int(y * 100 + w)
            }
            None => Value::Null,
        },
        "str_to_date" => match (sstr(a, 0), sstr(a, 1)) {
            (Some(s), Some(fmt)) => str_to_date(&s, &fmt)?,
            _ => Value::Null,
        },
        "field" => {
            if a.is_empty() || a[0].is_null() {
                Value::Int(0)
            } else {
                // With a number among them they are all numbers.
                let string = |v: &Value| matches!(v, Value::Text(_) | Value::Bytes(_));
                let doubles = a.iter().any(string) && !a.iter().all(|v| string(v) || v.is_null());
                let mut pos = None;
                for (i, v) in a.iter().enumerate() {
                    if doubles {
                        crate::convert::check_double(v)?;
                    }
                    let equal = match doubles {
                        _ if i == 0 => false,
                        true => a[0].as_mysql_f64() == v.as_mysql_f64(),
                        false => {
                            compare_under(&a[0], v, collation) == Some(std::cmp::Ordering::Equal)
                        }
                    };
                    if equal {
                        pos = Some(i - 1);
                        break;
                    }
                }
                Value::Int(pos.map(|p| p as i64 + 1).unwrap_or(0))
            }
        }
        // ---- string ----
        "concat" | "concat_ws" | "upper" | "ucase" | "lower" | "lcase" | "length"
        | "octet_length" | "bit_length" | "char_length" | "character_length" | "ascii" | "ord"
        | "reverse" | "left" | "right" | "substr" | "substring" | "mid" | "substring_index"
        | "trim" | "ltrim" | "rtrim" | "space" | "repeat" | "replace" | "insert" | "lpad"
        | "rpad" | "elt" | "make_set" | "export_set" | "quote" => {
            return crate::strfn::eval(name, a)
        }
        "bit_count" => crate::bits::count(&a[0]),
        // TO_DAYS: MySQL's day number (TO_DAYS('1970-01-01') = 719528), which
        // counts year 0 as a common year: TO_DAYS('0000-01-01') is 1.
        "to_days" => match to_micros(&a[0])? {
            Some(m) => {
                let (y, mo, d) =
                    elyra_core::datetime::civil_from_days(m.div_euclid(86_400_000_000));
                Value::Int(mysql_day_number(y, mo, d))
            }
            None => Value::Null,
        },
        // TO_SECONDS: seconds since 0000-01-01 00:00:00, in MySQL's day
        // numbers (TO_SECONDS('0000-01-01') is 86400).
        "to_seconds" => match to_micros(&a[0])? {
            Some(m) => {
                let (y, mo, d) =
                    elyra_core::datetime::civil_from_days(m.div_euclid(86_400_000_000));
                let seconds = m.rem_euclid(86_400_000_000) / 1_000_000;
                Value::Int(mysql_day_number(y, mo, d) * 86_400 + seconds)
            }
            None => Value::Null,
        },
        "from_days" => from_days(&a[0])?,
        "makedate" => make_date(&a[0], &a[1]),
        // CONV(n, from_base, to_base): base conversion, returned as text.
        "conv" => conv_fn(a),
        "instr" => return crate::strfn::position(&a[0], &a[1], None, collation).map(Some),
        "locate" | "position" => {
            return crate::strfn::position(&a[1], &a[0], a.get(2), collation).map(Some)
        }
        // `CONV(x, 10, 2)` and `CONV(x, 10, 8)`, as in MySQL.
        "bin" => conv_fn(&[a[0].clone(), Value::Int(10), Value::Int(2)]),
        "oct" => conv_fn(&[a[0].clone(), Value::Int(10), Value::Int(8)]),
        "crc32" => match crate::strfn::string(&a[0]) {
            Some(s) => Value::UInt(u64::from(crc32(&s.bytes))),
            None => Value::Null,
        },
        // ---- math ----
        "abs" => match a.first() {
            Some(Value::Int(i)) => Value::Int(i.checked_abs().ok_or_else(|| {
                Error::ValueOutOfRange(format!("BIGINT value is out of range in 'abs({i})'"))
            })?),
            Some(Value::UInt(u)) => Value::UInt(*u),
            // ABS keeps DECIMAL exact, scale and all, as MySQL does. Routing it
            // through f64 would quietly undo the exactness of whatever produced
            // the value -- ABS(SUM(x)) being the common shape.
            Some(Value::Decimal(units, scale)) => Value::Decimal(units.abs(), *scale),
            Some(_) => dnum(a, 0)
                .map(|x| Value::Float(x.abs()))
                .unwrap_or(Value::Null),
            None => Value::Null,
        },
        "ceil" | "ceiling" => whole(a, true)?,
        "floor" => whole(a, false)?,
        "sign" => match dnum(a, 0) {
            Some(x) => Value::Int(if x > 0.0 {
                1
            } else if x < 0.0 {
                -1
            } else {
                0
            }),
            None => Value::Null,
        },
        "sqrt" => math1(a, f64::sqrt),
        "exp" => double_in_range(math1(a, f64::exp), "exp", a)?,
        "pi" => Value::Float(std::f64::consts::PI),
        "power" | "pow" => double_in_range(math2(a, f64::powf), "pow", a)?,
        // MOD(a, b) is the `%` operator spelled as a call, so it has to answer
        // the same thing -- including the exact DECIMAL remainder.
        "mod" => match (a.first(), a.get(1)) {
            (Some(x), Some(y)) if !x.is_null() && !y.is_null() => {
                arith(x.clone(), &BinaryOperator::Modulo, y.clone())?
            }
            _ => Value::Null,
        },
        "round" | "truncate" => {
            // ROUND's second argument is optional and defaults to 0.
            let digits = match a.get(1).map(crate::strfn::integer) {
                None => 0,
                Some(None) => return Ok(Some(Value::Null)),
                // No number has as many.
                Some(Some(n)) => n.clamp(-1000, 1000) as i32,
            };
            let half_away = name == "round";
            match a.first() {
                // Exact for DECIMAL and integers, which is what MySQL does.
                // Going through f64 gets the money cases wrong:
                // ROUND(1.005, 2) is 1.01, but 1.005 is not representable in
                // binary and rounds down to 1.00.
                Some(Value::Decimal(units, scale)) => {
                    match round_decimal_digits(*units, *scale, digits, half_away) {
                        Some((u, sc)) => Value::Decimal(u, sc),
                        None => {
                            return Err(Error::OutOfRange(
                                "DECIMAL rounding is out of range".into(),
                            ))
                        }
                    }
                }
                Some(Value::Int(i)) => {
                    match round_decimal_digits(i128::from(*i), 0, digits, half_away) {
                        // An integer argument stays an integer, whatever the digits.
                        Some((u, _)) => i64::try_from(u).map(Value::Int).map_err(|_| {
                            Error::ValueOutOfRange(format!(
                                "BIGINT value is out of range in 'round({i},{digits})'"
                            ))
                        })?,
                        None => {
                            return Err(Error::ValueOutOfRange(format!(
                                "BIGINT value is out of range in 'round({i},{digits})'"
                            )))
                        }
                    }
                }
                Some(Value::UInt(u)) => round_decimal_digits(i128::from(*u), 0, digits, half_away)
                    .and_then(|(n, _)| u64::try_from(n).ok())
                    .map(Value::UInt)
                    .ok_or_else(|| {
                        Error::ValueOutOfRange(format!(
                            "BIGINT UNSIGNED value is out of range in 'round({u},{digits})'"
                        ))
                    })?,
                _ => match dnum(a, 0) {
                    Some(x) => {
                        let r = round_double(x, digits, !half_away);
                        if is_approximate(a.first()) {
                            Value::Float(r)
                        } else if digits <= 0 {
                            Value::Int(r as i64)
                        } else {
                            Value::Float(r)
                        }
                    }
                    None => Value::Null,
                },
            }
        }
        "rand" => Value::Float(rand_f64()),
        "greatest" | "least" => {
            if a.is_empty() || a.iter().any(|v| v.is_null()) {
                Value::Null
            } else {
                let want_max = name == "greatest";
                // MySQL's GREATEST and LEAST compare JSON arguments as their
                // text, not as JSON: GREATEST('"a"', '1') is '1'.
                let as_text = |v: &Value| match v {
                    Value::Json(s) => Value::Text(s.clone()),
                    other => other.clone(),
                };
                let mut best = a[0].clone();
                for v in &a[1..] {
                    let (text, than) = (as_text(v), as_text(&best));
                    if let Some(ord) = compare_under(&text, &than, collation) {
                        // The last of equals is the greatest, the first the least.
                        if (want_max && ord != Ordering::Less)
                            || (!want_max && ord == Ordering::Less)
                        {
                            best = v.clone();
                        }
                    }
                }
                best
            }
        }
        // ---- spatial (WKT POINT geometry) ----
        "point" => match (nnum(a, 0), nnum(a, 1)) {
            (Some(x), Some(y)) => Value::Text(format!("POINT({x} {y})")),
            _ => Value::Null,
        },
        "st_x" | "st_y" => match sstr(a, 0).as_deref().and_then(parse_point) {
            Some((x, y)) => Value::Float(if name == "st_x" { x } else { y }),
            None => Value::Null,
        },
        "st_distance" => {
            match (
                sstr(a, 0).as_deref().and_then(parse_point),
                sstr(a, 1).as_deref().and_then(parse_point),
            ) {
                (Some((x1, y1)), Some((x2, y2))) => {
                    Value::Float(((x1 - x2).powi(2) + (y1 - y2).powi(2)).sqrt())
                }
                _ => Value::Null,
            }
        }
        "st_astext" | "st_aswkt" => match sstr(a, 0) {
            Some(s) => Value::Text(s),
            None => Value::Null,
        },
        "st_geomfromtext" | "st_geometryfromtext" | "st_pointfromtext" | "st_geomfromwkt" => {
            match sstr(a, 0) {
                Some(s) if parse_point(&s).is_some() => Value::Text(s),
                Some(_) => return Err(Error::Query("invalid geometry WKT".into())),
                None => Value::Null,
            }
        }
        "radians" => match dnum(a, 0) {
            Some(x) => Value::Float(x.to_radians()),
            None => Value::Null,
        },
        "degrees" => match dnum(a, 0) {
            Some(x) => Value::Float(x.to_degrees()),
            None => Value::Null,
        },
        // Each number is its bytes, the first one not 0: `CHAR(16706)` is
        // `AB`. NULLs are passed over.
        "char" => {
            let mut out = Vec::new();
            for n in a.iter().filter_map(crate::strfn::integer) {
                let bytes = (n as u32).to_be_bytes();
                let first = bytes.iter().position(|b| *b != 0).unwrap_or(3);
                out.extend_from_slice(&bytes[first..]);
            }
            Value::Bytes(out)
        }
        "soundex" => match &a[0] {
            Value::Bytes(b) => {
                Value::Bytes(crate::strfn::soundex(&String::from_utf8_lossy(b)).into_bytes())
            }
            v => wire(v).map_or(Value::Null, |s| Value::Text(crate::strfn::soundex(&s))),
        },
        "regexp_like" | "regexp_instr" | "regexp_substr" | "regexp_replace" => {
            return crate::regexfn::eval(name, a, collation)
        }
        "dayname" => match to_micros(&a[0])? {
            Some(m) => {
                let wd = ((m.div_euclid(86_400_000_000).rem_euclid(7) + 3) % 7) as usize;
                Value::Text(
                    [
                        "Monday",
                        "Tuesday",
                        "Wednesday",
                        "Thursday",
                        "Friday",
                        "Saturday",
                        "Sunday",
                    ][wd]
                        .into(),
                )
            }
            None => Value::Null,
        },
        "monthname" => match to_micros(&a[0])? {
            Some(m) => {
                let (_, mo, _) =
                    elyra_core::datetime::civil_from_days(m.div_euclid(86_400_000_000));
                match [
                    "January",
                    "February",
                    "March",
                    "April",
                    "May",
                    "June",
                    "July",
                    "August",
                    "September",
                    "October",
                    "November",
                    "December",
                ]
                .get((mo as usize).wrapping_sub(1))
                {
                    Some(s) => Value::Text((*s).into()),
                    None => Value::Null,
                }
            }
            None => Value::Null,
        },
        "md5" => match crate::strfn::string(&a[0]) {
            Some(s) => {
                use md5::{Digest, Md5};
                Value::Text(hex_lower(&Md5::digest(&s.bytes)))
            }
            None => Value::Null,
        },
        "sha" | "sha1" => match crate::strfn::string(&a[0]) {
            Some(s) => {
                use sha1::{Digest, Sha1};
                Value::Text(hex_lower(&Sha1::digest(&s.bytes)))
            }
            None => Value::Null,
        },
        "sha2" => match (crate::strfn::string(&a[0]), crate::strfn::integer(&a[1])) {
            (Some(s), Some(bits)) => {
                use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
                Value::Text(match bits {
                    0 | 256 => hex_lower(&Sha256::digest(&s.bytes)),
                    224 => hex_lower(&Sha224::digest(&s.bytes)),
                    384 => hex_lower(&Sha384::digest(&s.bytes)),
                    512 => hex_lower(&Sha512::digest(&s.bytes)),
                    _ => {
                        crate::diag::warning(1583, || {
                            "Incorrect parameters in the call to native function 'sha2'".into()
                        });
                        return Ok(Some(Value::Null));
                    }
                })
            }
            _ => Value::Null,
        },
        "find_in_set" => match (sstr(a, 0), sstr(a, 1)) {
            (Some(needle), Some(set)) => {
                let collation = collation();
                let pos = set.split(',').position(|x| match collation {
                    Collation::Bin => x == needle,
                    c => elyra_core::value::fold_cmp_coll(x, &needle, c).is_eq(),
                });
                Value::Int(pos.map(|p| p as i64 + 1).unwrap_or(0))
            }
            _ => Value::Null,
        },
        "hex" => match &a[0] {
            Value::Null => Value::Null,
            Value::Int(_)
            | Value::UInt(_)
            | Value::Bool(_)
            | Value::Float(_)
            | Value::Decimal(..) => Value::Text(format!("{:X}", hex_number(&a[0]))),
            // The bytes themselves: their text form replaces any that are not
            // UTF-8.
            Value::Bytes(b) => Value::Text(b.iter().map(|b| format!("{b:02X}")).collect()),
            v => Value::Text(
                wire(v)
                    .unwrap_or_default()
                    .bytes()
                    .map(|b| format!("{b:02X}"))
                    .collect(),
            ),
        },
        _ => return crate::builtin::eval(name, a, written),
    };
    Ok(Some(out))
}

/// Whether the scalar evaluator recognises a function name. Static statement
/// validation uses this without evaluating user data or running a query.
pub(crate) fn scalar_function_supported(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "json_extract"
            | "json_value"
            | "json_unquote"
            | "json_array"
            | "json_object"
            | "json_quote"
            | "json_valid"
            | "json_type"
            | "json_length"
            | "json_keys"
            | "json_contains"
            | "json_set"
            | "json_insert"
            | "json_replace"
            | "json_remove"
            | "json_depth"
            | "json_pretty"
            | "json_merge_patch"
            | "json_merge_preserve"
            | "json_merge"
            | "json_array_append"
            | "json_array_insert"
            | "json_overlaps"
            | "json_contains_path"
            | "json_search"
            | "coalesce"
            | "collation"
            | "charset"
            | "coercibility"
            | "isnull"
            | "strcmp"
            | "ifnull"
            | "nvl"
            | "nullif"
            | "if"
            | "timestampdiff"
            | "timestampadd"
            | "date_add"
            | "adddate"
            | "date_sub"
            | "subdate"
            | "vec_distance"
            | "vec_l2_distance"
            | "vec_distance_l2"
            | "vec_cosine_distance"
            | "vec_distance_cosine"
            | "vec_inner_product"
            | "vec_distance_ip"
            | "sleep"
            | "benchmark"
    ) {
        return true;
    }
    let dummy = [Value::Null, Value::Null, Value::Null, Value::Null];
    let value = eval_scalar(&name, &dummy, &|| Collation::Ci, &|_| String::new());
    matches!(value, Ok(Some(_)))
}

/// Validate arities that the scalar dispatcher treats as part of a function's
/// signature. Other scalar functions intentionally retain their runtime's
/// lenient argument handling.
pub(crate) fn validate_scalar_function_arity(name: &str, arity: usize) -> Result<()> {
    let name = name.to_ascii_lowercase();
    let valid = match name.as_str() {
        "curdate" | "current_date" | "uuid" | "version" | "database" | "schema" | "user"
        | "current_user" | "session_user" | "system_user" | "connection_id" | "row_count"
        | "found_rows" | "current_role" | "pi" => arity == 0,
        "now" | "current_timestamp" | "localtime" | "localtimestamp" | "sysdate" | "curtime"
        | "current_time" | "unix_timestamp" | "last_insert_id" | "rand" => arity <= 1,
        "utc_timestamp" | "utc_time" => arity <= 1,
        "utc_date" => arity == 0,
        "convert_tz" => arity == 3,
        "addtime" | "subtime" | "timediff" => arity == 2,
        // Their argument is the grammar's too: 1064.
        "collation" | "charset" | "coercibility" if arity != 1 => {
            return Err(Error::Parse(format!(
                "{} takes one argument, not {arity}",
                name.to_ascii_uppercase()
            )))
        }
        // MySQL's grammar has TIMESTAMP with one or two arguments, so any
        // other count is a syntax error, not a wrong count.
        "timestamp" if !(1..=2).contains(&arity) => {
            return Err(Error::Parse(format!(
                "TIMESTAMP takes one or two arguments, not {arity}"
            )))
        }
        "year"
        | "month"
        | "day"
        | "dayofmonth"
        | "hour"
        | "minute"
        | "second"
        | "quarter"
        | "dayofweek"
        | "dayofyear"
        | "weekday"
        | "date"
        | "time"
        | "last_day"
        | "upper"
        | "ucase"
        | "lower"
        | "lcase"
        | "length"
        | "octet_length"
        | "char_length"
        | "character_length"
        | "reverse"
        | "trim"
        | "ltrim"
        | "rtrim"
        | "space"
        | "bit_count"
        | "to_days"
        | "to_seconds"
        | "microsecond"
        | "from_days"
        | "ascii"
        | "ord"
        | "bit_length"
        | "quote"
        | "acos"
        | "asin"
        | "cos"
        | "sin"
        | "tan"
        | "cot"
        | "weekofyear"
        | "inet_aton"
        | "inet_ntoa"
        | "inet6_aton"
        | "inet6_ntoa"
        | "is_ipv4"
        | "is_ipv6"
        | "is_ipv4_compat"
        | "is_ipv4_mapped"
        | "is_uuid"
        | "random_bytes"
        | "to_base64"
        | "from_base64"
        | "compress"
        | "uncompress"
        | "uncompressed_length"
        | "format_bytes"
        | "format_pico_time"
        | "sleep"
        | "bin"
        | "oct"
        | "crc32"
        | "abs"
        | "ceil"
        | "ceiling"
        | "floor"
        | "sign"
        | "sqrt"
        | "exp"
        | "ln"
        | "log10"
        | "log2"
        | "st_x"
        | "st_y"
        | "st_astext"
        | "st_aswkt"
        | "st_geomfromtext"
        | "st_geometryfromtext"
        | "st_pointfromtext"
        | "st_geomfromwkt"
        | "radians"
        | "degrees"
        | "time_to_sec"
        | "sec_to_time"
        | "soundex"
        | "dayname"
        | "monthname"
        | "md5"
        | "sha"
        | "sha1"
        | "hex"
        | "unhex" => arity == 1,
        "datediff" | "date_format" | "str_to_date" | "repeat" | "left" | "right" | "instr"
        | "position" | "power" | "pow" | "mod" | "truncate" | "point" | "st_distance" | "sha2"
        | "find_in_set" | "period_add" | "period_diff" | "time_format" | "get_format"
        | "benchmark" => arity == 2,
        "uuid_short" => arity == 0,
        "maketime" => arity == 3,
        "log" | "atan" | "atan2" | "uuid_to_bin" | "bin_to_uuid" => (1..=2).contains(&arity),
        "aes_encrypt" | "aes_decrypt" => (2..=6).contains(&arity),
        "locate" | "format" | "regexp_like" => (2..=3).contains(&arity),
        "regexp_substr" => (2..=5).contains(&arity),
        "regexp_instr" => (2..=6).contains(&arity),
        "regexp_replace" => (3..=6).contains(&arity),
        "export_set" => (3..=5).contains(&arity),
        "interval" => arity >= 2,
        "week" | "yearweek" | "round" | "from_unixtime" => (1..=2).contains(&arity),
        "substr" | "substring" | "mid" => (2..=3).contains(&arity),
        "substring_index" | "conv" | "replace" | "lpad" | "rpad" => arity == 3,
        "insert" => arity == 4,
        "field" | "elt" | "make_set" | "concat_ws" | "greatest" | "least" => arity >= 2,
        "concat" | "char" | "coalesce" => arity >= 1,
        "json_extract" => arity >= 2,
        // With its clauses, the five arguments `jsonvalue` adds.
        "json_value" => arity == 2 || arity == 7,
        "json_unquote" | "json_quote" | "json_valid" | "json_type" => arity == 1,
        "json_array" => true,
        "json_object" => arity.is_multiple_of(2),
        "json_length" | "json_keys" => (1..=2).contains(&arity),
        "json_contains" => (2..=3).contains(&arity),
        "json_set" | "json_insert" | "json_replace" => arity >= 3 && arity % 2 == 1,
        "json_remove" => arity >= 2,
        "json_depth" | "json_pretty" => arity == 1,
        "json_merge_patch" | "json_merge_preserve" | "json_merge" => arity >= 2,
        "json_array_append" | "json_array_insert" => arity >= 3 && arity % 2 == 1,
        "json_overlaps" => arity == 2,
        "json_search" | "json_contains_path" => arity >= 3,
        "isnull" => arity == 1,
        "strcmp" | "ifnull" | "nvl" | "nullif" | "date_add" | "adddate" | "date_sub"
        | "subdate" => arity == 2,
        "if" | "timestampdiff" | "timestampadd" => arity == 3,
        "makedate" => arity == 2,
        "vec_distance"
        | "vec_l2_distance"
        | "vec_distance_l2"
        | "vec_cosine_distance"
        | "vec_distance_cosine"
        | "vec_inner_product"
        | "vec_distance_ip" => arity == 2,
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::ParamCount(name.to_ascii_uppercase()))
    }
}

/// Parse a WKT `POINT(x y)` into its coordinates.
fn parse_point(s: &str) -> Option<(f64, f64)> {
    let s = s.trim();
    if !s.to_ascii_lowercase().starts_with("point") {
        return None;
    }
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let inner = &s[open + 1..close];
    let mut it = inner.split_whitespace();
    let x = it.next()?.parse().ok()?;
    let y = it.next()?.parse().ok()?;
    Some((x, y))
}

/// The 64 bits `HEX` writes of a number: an integer's, or a DECIMAL's and a
/// DOUBLE's rounded to one, at most what a signed one holds.
fn hex_number(v: &Value) -> u64 {
    match v {
        Value::UInt(u) => *u,
        Value::Decimal(units, scale) => {
            let whole = elyra_core::value::rescale_decimal(*units, *scale, 0).unwrap_or(*units);
            whole.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64 as u64
        }
        Value::Float(f) => f.round_ties_even() as i64 as u64,
        v => v.as_f64().map_or(0, |f| f as i64 as u64),
    }
}

fn conv_fn(a: &[Value]) -> Value {
    let base = |i: usize| crate::strfn::integer(&a[i]).map(|n| n.clamp(-64, 64) as i64);
    let (Some(s), Some(from), Some(to)) = (sstr(a, 0), base(1), base(2)) else {
        return Value::Null;
    };
    if !(2..=36).contains(&from.unsigned_abs()) || !(2..=36).contains(&to.unsigned_abs()) {
        return Value::Null;
    }
    if s.is_empty() {
        return Value::Null;
    }
    let s = s.trim();
    // Parse in `from` base as an unsigned magnitude with an optional sign.
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    // MySQL stops at the first invalid digit, and at the largest number.
    let base = from.unsigned_abs();
    if !digits
        .chars()
        .next()
        .is_some_and(|c| c.is_digit(base as u32))
    {
        crate::diag::warning(1292, || format!("Truncated incorrect DECIMAL value: '{s}'"));
    }
    let val = digits
        .chars()
        .map_while(|c| c.to_digit(base as u32))
        .try_fold(0u64, |n, d| n.checked_mul(base)?.checked_add(u64::from(d)));
    // Out of range it is the largest number, or 0 of a negative one; from a
    // negative base, which reads a signed number, the nearest of those.
    let most = 1u64 << 63;
    let (val, neg) = match (val, neg) {
        (None, true) if from > 0 => (0, false),
        (None, false) if from > 0 => (u64::MAX, false),
        (val, true) if from < 0 => (val.unwrap_or(most).min(most), true),
        (val, false) if from < 0 => (val.unwrap_or(most).min(most - 1), false),
        (val, neg) => (val.unwrap_or(0), neg),
    };
    // Signed interpretation only when the target base is negative.
    let out = if to < 0 {
        let signed = if neg {
            (val as i64).wrapping_neg()
        } else {
            val as i64
        };
        to_base_signed(signed, to.unsigned_abs())
    } else {
        let mag = if neg {
            (val as i64).wrapping_neg() as u64
        } else {
            val
        };
        to_base_unsigned(mag, to.unsigned_abs())
    };
    Value::Text(out)
}

/// CRC-32 (IEEE 802.3 / zlib), as used by MySQL's `CRC32()`.
fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn to_base_unsigned(mut n: u64, base: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let digits = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % base) as usize]);
        n /= base;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

fn to_base_signed(n: i64, base: u64) -> String {
    if n < 0 {
        format!("-{}", to_base_unsigned(n.unsigned_abs(), base))
    } else {
        to_base_unsigned(n as u64, base)
    }
}

/// MySQL string-to-integer coercion: an optional sign then leading ASCII digits;
/// anything non-numeric (or no digits) yields 0. Saturates on overflow.
fn str_to_int(v: &Value) -> i64 {
    let s = v.to_wire_string().unwrap_or_default();
    let b = s.trim().as_bytes();
    let mut i = 0;
    let neg = matches!(b.first(), Some(b'-'));
    if matches!(b.first(), Some(b'+') | Some(b'-')) {
        i = 1;
    }
    let start = i;
    let mut n: i64 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((b[i] - b'0') as i64);
        i += 1;
    }
    if i == start {
        return 0;
    }
    if neg {
        -n
    } else {
        n
    }
}

/// `CAST(v AS JSON)`, as MySQL casts: text is read as JSON text (an error if
/// it is not JSON), a JSON value stays itself, and any other value becomes
/// the JSON scalar it is -- a number, `true`/`false`, a date or time string.
fn cast_as_json(v: Value) -> Result<Value> {
    use elyra_core::json::{self, Json};
    let doc = match v {
        Value::Json(s) => json::parse(&s).ok_or_else(|| invalid_json_text(1, "cast_as_json"))?,
        Value::Text(s) => {
            json::parse_text(&s).ok_or_else(|| invalid_json_text(1, "cast_as_json"))?
        }
        other => Json::from_value(&other),
    };
    Ok(Value::Json(doc.to_json_string()))
}

/// MySQL's text for a path a JSON function cannot use.
fn json_path_error(e: elyra_core::json::PathError, path: &str) -> Error {
    use elyra_core::JsonError;
    match e {
        elyra_core::json::PathError::Invalid => Error::Json(
            JsonError::Path,
            format!("Invalid JSON path expression: '{path}'."),
        ),
        elyra_core::json::PathError::Wildcard => Error::Json(
            JsonError::PathWildcard,
            "In this situation, path expressions may not contain the * and ** tokens or an \
             array range."
                .into(),
        ),
        elyra_core::json::PathError::Root => Error::Json(
            JsonError::PathRoot,
            "The path expression '$' is not allowed in this context.".into(),
        ),
        elyra_core::json::PathError::NotArrayCell => Error::Json(
            JsonError::ArrayCell,
            "A path expression is not a path to a cell in an array.".into(),
        ),
    }
}

/// MySQL's 3141 text for an argument that is not JSON.
fn invalid_json_text(arg: usize, function: &str) -> Error {
    Error::Json(
        elyra_core::JsonError::Text,
        format!("Invalid JSON text in argument {arg} to function {function}: \"Invalid value.\""),
    )
}

/// `CAST(v AS ty)`; `name` is the expression, as a 1264 names it.
fn cast_value(v: Value, ty: &sqlparser::ast::DataType, name: &dyn Fn() -> String) -> Result<Value> {
    use elyra_core::datetime as dt;
    use sqlparser::ast::DataType as D;
    if v.is_null() {
        return Ok(Value::Null);
    }
    if matches!(ty, D::JSON) {
        return cast_as_json(v);
    }
    // A date or time cast to a number is its number, as in MySQL:
    // `CAST(d AS SIGNED)` is 20240115. It read the text's leading digits
    // (2024), and a DECIMAL cast gave NULL.
    let v = match v {
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
            let tn = ty.to_string().to_ascii_uppercase();
            let numeric = matches!(ty, D::Decimal(_) | D::Numeric(_) | D::Dec(_))
                || [
                    "SIGNED", "UNSIGNED", "INT", "BIGINT", "DOUBLE", "FLOAT", "REAL",
                ]
                .iter()
                .any(|t| tn.starts_with(t));
            let number = match tn.contains("SIGNED") || tn.contains("INT") {
                true => v.temporal_integer(),
                false => v.temporal_number(),
            };
            match number {
                Some(n) if numeric => n,
                _ => v,
            }
        }
        other => other,
    };
    // Precise DECIMAL / binary casts need the DataType directly.
    match ty {
        D::Decimal(info) | D::Numeric(info) | D::Dec(info) => {
            // MySQL's DECIMAL is DECIMAL(10, 0), and DECIMAL(p) DECIMAL(p, 0).
            // DECIMAL(0) is DECIMAL(10,0) too (one past 65 digits or 30
            // places was refused before: `convert::check_cast_decimal`).
            let (precision, scale) = crate::convert::decimal_precision(info);
            let (precision, scale) = (precision.min(65) as u8, scale.min(30) as u8);
            // A value beyond the type is its largest, with 1264, as in MySQL:
            // `CAST(1000 AS DECIMAL(5,2))` is 999.99. It was kept whole.
            let clamp = |units: Option<i128>| -> Result<Value> {
                let units = units.unwrap_or(i128::MAX);
                let (units, clamped) = crate::convert::clamp_decimal(units, precision);
                if clamped {
                    crate::convert::decimal_out_of_range(name)?;
                }
                Ok(Value::Decimal(units, scale))
            };
            let negative_overflow = |negative: bool, units: Option<i128>| {
                units.or(if negative { Some(i128::MIN + 1) } else { None })
            };
            return match &v {
                Value::Decimal(u, s) => clamp(negative_overflow(
                    *u < 0,
                    elyra_core::value::rescale_decimal(*u, *s, scale),
                )),
                Value::Int(i) => clamp(negative_overflow(
                    *i < 0,
                    i128::from(*i).checked_mul(10i128.pow(u32::from(scale.min(38)))),
                )),
                Value::UInt(u) => {
                    clamp(i128::from(*u).checked_mul(10i128.pow(u32::from(scale.min(38)))))
                }
                Value::Bool(b) => {
                    clamp(Some(i128::from(*b) * 10i128.pow(u32::from(scale.min(38)))))
                }
                // Text is read as MySQL reads it, with an exponent (`'1e2'`
                // is 100), up to where it stops being a number (`'12abc'` is
                // 12 with 1292). It was NULL for either.
                Value::Text(text) => Ok(Value::Decimal(
                    crate::convert::cast_text_decimal(text, precision, scale, name)?,
                    scale,
                )),
                Value::Float(f) if !f.is_finite() => Ok(Value::Null),
                Value::Float(f) => {
                    let read = crate::convert::decimal_text(&format!("{f:e}"));
                    let (units, clamped) = read.to_units(precision, scale);
                    if clamped {
                        crate::convert::decimal_out_of_range(name)?;
                    }
                    Ok(Value::Decimal(units, scale))
                }
                other => match other
                    .to_wire_string()
                    .and_then(|s| elyra_core::value::parse_decimal(&s, scale))
                {
                    Some((u, _)) => clamp(Some(u)),
                    None => Ok(Value::Null),
                },
            };
        }
        D::Binary(_) | D::Varbinary(_) | D::Blob(_) | D::Bytea => {
            let mut bytes = match v {
                Value::Bytes(b) => b,
                other => other.to_wire_string().unwrap_or_default().into_bytes(),
            };
            // `CAST(x AS BINARY(n))` is n bytes, as in MySQL: cut to n, or
            // padded with 0x00 to it. A plain `CAST(x AS BINARY)` keeps x.
            if let D::Binary(Some(n)) = ty {
                if bytes.len() as u64 > *n {
                    crate::diag::warn_or_fail(1292, || {
                        let shown: String = bytes
                            .iter()
                            .map(|b| match b {
                                b' '..=b'~' => char::from(*b).to_string(),
                                b => format!("\\x{b:02X}"),
                            })
                            .collect();
                        format!("Truncated incorrect BINARY({n}) value: '{shown}'")
                    })?;
                }
                bytes.resize(usize::try_from(*n).unwrap_or(usize::MAX), 0);
            }
            return Ok(Value::Bytes(bytes));
        }
        _ => {}
    }
    // `CAST(x AS YEAR)`: MySQL's YEAR rules, NULL for no year.
    if let D::Custom(name, _) = ty {
        if crate::exec::is_year_type(name) {
            return Ok(match v.to_year() {
                Some((year, None | Some(elyra_core::YearWarning::Truncated))) => Value::Int(year),
                _ => Value::Null,
            });
        }
    }
    let tn = ty.to_string().to_ascii_uppercase();
    let out = if tn.starts_with("CHAR")
        || tn.starts_with("VARCHAR")
        || tn.contains("TEXT")
        || tn == "STRING"
        || tn.starts_with("NCHAR")
        || tn.starts_with("NVARCHAR")
    {
        use sqlparser::ast::CharacterLength;
        let length = match ty {
            D::Char(Some(CharacterLength::IntegerLength { length, .. }))
            | D::Character(Some(CharacterLength::IntegerLength { length, .. })) => Some(*length),
            D::Nvarchar(Some(CharacterLength::IntegerLength { length, .. })) => Some(*length),
            // `NCHAR(2)`.
            D::Custom(_, length) => length.first().and_then(|n| n.parse().ok()),
            _ => None,
        };
        let text = match v {
            Value::Bytes(bytes) => crate::charset::text(bytes),
            other => Value::Text(other.to_wire_string().unwrap_or_default()),
        };
        match text {
            Value::Text(text) => Value::Text(crate::charset::cut(text, length)?),
            null => null,
        }
    } else if tn.contains("UNSIGNED") {
        // MySQL: CAST(x AS UNSIGNED) wraps into 64-bit unsigned (e.g. -1 ->
        // 18446744073709551615); floats round; non-numeric text -> 0.
        // Text of an integer is read as one, to the full 64 bits: through a
        // DOUBLE, every value from 2^63 up became 9223372036854775807, and
        // those past 2^53 lost their low digits.
        match &v {
            Value::UInt(u) => Value::UInt(*u),
            Value::Int(i) => Value::UInt(*i as u64),
            // As MySQL's `my_strtoll10` reads it, with its warnings: `'12abc'`
            // is 12 with 1292, `'-1'` is 2^64 - 1 with 1105.
            Value::Text(s) => Value::UInt(crate::convert::cast_text_unsigned(s)?),
            _ => match v.as_f64() {
                Some(x) if x >= 0.0 => Value::UInt(x.round() as u64),
                Some(x) => Value::UInt(x.round() as i64 as u64),
                None => Value::UInt(str_to_int(&v) as u64),
            },
        }
    } else if tn.contains("INT") || tn.contains("SIGNED") {
        // MySQL: casting a float to an integer rounds (half away from zero), not
        // truncates; a non-numeric string casts to its leading integer prefix
        // (or 0), not NULL.
        match &v {
            Value::Int(i) => Value::Int(*i),
            Value::UInt(u) => Value::Int(*u as i64),
            Value::Text(s) => Value::Int(crate::convert::cast_text_signed(s)?),
            _ => match v.as_f64() {
                Some(x) => Value::Int(x.round() as i64),
                None => Value::Int(str_to_int(&v)),
            },
        }
    } else if tn.contains("DOUBLE")
        || tn.contains("FLOAT")
        || tn.contains("REAL")
        || tn.contains("DECIMAL")
        || tn.contains("NUMERIC")
        || tn.contains("DEC")
    {
        // Text not all a number is read up to where it stops being one, with
        // 1292, and a number beyond a DOUBLE is the largest one, as in MySQL.
        if let Value::Text(text) = &v {
            crate::convert::check_double_text(text)?;
        }
        match v.as_mysql_f64() {
            Some(f) if f.is_infinite() => {
                if let Value::Text(text) = &v {
                    if crate::convert::is_double_text(text) {
                        crate::convert::truncated("DOUBLE", text)?;
                    }
                }
                Value::Float(f64::MAX.copysign(f))
            }
            Some(f) => Value::Float(f),
            None => Value::Null,
        }
    } else if tn.starts_with("DATETIME") || tn.starts_with("TIMESTAMP") {
        // Text and numbers as MySQL reads them (`'20240115103000'`,
        // `'2024/01/15 10.30'`, `20240115`); only `YYYY-MM-DD[ HH:MM:SS]`
        // text used to convert.
        //
        // What is no datetime is NULL with MySQL's 1292, and text after one
        // is dropped with it; the zero date is itself without `NO_ZERO_DATE`.
        match arg_datetime(&v, false)? {
            Some(r) => Value::DateTime(r.micros),
            None if is_allowed_zero_date(&v) => Value::Text("0000-00-00 00:00:00".into()),
            None => Value::Null,
        }
    } else if tn.starts_with("DATE") {
        match arg_datetime(&v, false)? {
            Some(r) => i32::try_from(r.micros.div_euclid(86_400_000_000))
                .map(Value::Date)
                .unwrap_or(Value::Null),
            None if is_allowed_zero_date(&v) => Value::Text("0000-00-00".into()),
            None => Value::Null,
        }
    } else if tn.starts_with("TIME") {
        arg_time(&v)?
            .map(|r| Value::Time(r.micros))
            .unwrap_or(Value::Null)
    } else {
        return Err(Error::Unsupported(format!("unsupported CAST target: {tn}")));
    };
    // `CAST(x AS DATETIME(n))` / `TIME(n)` rounds to n fractional digits, and
    // to none without (n), as MySQL does: `CAST('… 10:30:00.5' AS DATETIME)`
    // is 10:30:01. The fraction was kept whatever the target.
    Ok(match (out, fractional_digits_of(ty)) {
        (Value::DateTime(t), Some(digits)) => Value::DateTime(dt::round_fraction(t, digits, false)),
        (Value::Time(t), Some(digits)) => Value::Time(dt::round_fraction(t, digits, true)),
        (out, _) => out,
    })
}

/// The fractional-second digits a DATETIME, TIMESTAMP or TIME type keeps: its
/// `(n)`, or 0. `None` for any other type.
fn fractional_digits_of(ty: &sqlparser::ast::DataType) -> Option<u8> {
    use sqlparser::ast::DataType as D;
    match ty {
        D::Datetime(p) | D::Timestamp(p, _) | D::Time(p, _) => {
            Some(p.map_or(0, |p| p.min(6) as u8))
        }
        _ => None,
    }
}

/// `COALESCE`, `IFNULL`, `IF`, `NULLIF`, `CASE`, `GREATEST` or `LEAST`,
/// whose date or time result MySQL describes as text (see
/// [`elyra_core::ResultColumnMetadata::hybrid`]).
pub(crate) fn is_hybrid_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(e) => is_hybrid_expr(e),
        Expr::Case { .. } => true,
        Expr::Function(f) => {
            f.name.0.len() == 1
                && matches!(
                    f.name.0[0].value.to_ascii_lowercase().as_str(),
                    "coalesce" | "ifnull" | "nvl" | "if" | "nullif" | "greatest" | "least"
                )
        }
        _ => false,
    }
}

/// A YEAR by itself: `YEAR(d)` and `CAST(x AS YEAR)`, which MySQL types
/// YEAR.
pub(crate) fn is_year_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(e) => is_year_expr(e),
        Expr::Cast {
            data_type: sqlparser::ast::DataType::Custom(name, _),
            ..
        } => crate::exec::is_year_type(name),
        Expr::Function(f) => {
            f.name.0.len() == 1
                && f.name.0[0].value.eq_ignore_ascii_case("year")
                && matches!(&f.args, sqlparser::ast::FunctionArguments::List(list) if list.args.len() == 1)
        }
        _ => false,
    }
}

/// The fractional-second digits of `CAST(x AS DATETIME(n))` or `TIME(n)` --
/// what a `TIMESTAMP '… .25'` literal is rewritten to -- for its result
/// column's metadata. `None` for anything else.
pub(crate) fn cast_fractional_digits(expr: &Expr) -> Option<u8> {
    fractional_digits_with(expr, &|_| None)
}

/// A column's definition by the expression naming it, for the typing of an
/// expression's result before it runs; `None` where it is not known.
pub(crate) type ColumnOf<'a> = &'a dyn Fn(&Expr) -> Option<elyra_core::ColumnDef>;

/// A date, datetime or time type, for an interval's result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Temporal {
    Date,
    DateTime,
    Time,
}

/// The fractional digits an interval adds to its result: a fixed number
/// (six for a microsecond unit, none for most), or for `SECOND` those of its
/// value.
enum IntervalDigits<'a> {
    Fixed(u8),
    Of(&'a Expr),
}

/// `d + INTERVAL v unit`, `DATE_ADD(d, INTERVAL v unit)`, `ADDDATE(d, n)`,
/// `TIMESTAMPADD(unit, v, d)` and the like: the operand moved, the kind of
/// the unit and the digits it adds. `None` for any other expression.
fn interval_call(expr: &Expr) -> Option<(&Expr, crate::interval::UnitKind, IntervalDigits<'_>)> {
    use crate::interval::{single_unit, Compound};
    fn unit_of<'a>(
        unit: Option<&sqlparser::ast::DateTimeField>,
        value: &'a Expr,
    ) -> Option<(crate::interval::UnitKind, IntervalDigits<'a>)> {
        if let Some(compound) = unit.and_then(Compound::of_field) {
            let digits = if compound.has_microseconds() { 6 } else { 0 };
            return Some((compound.kind(), IntervalDigits::Fixed(digits)));
        }
        let name = unit.map_or_else(|| "DAY".to_string(), |u| u.to_string());
        single(&name, value)
    }
    fn single<'a>(
        name: &str,
        value: &'a Expr,
    ) -> Option<(crate::interval::UnitKind, IntervalDigits<'a>)> {
        let (unit, kind) = single_unit(name)?;
        Some((
            kind,
            match unit {
                "MICROSECOND" => IntervalDigits::Fixed(6),
                "SECOND" => IntervalDigits::Of(value),
                _ => IntervalDigits::Fixed(0),
            },
        ))
    }
    match expr {
        Expr::Nested(e) => interval_call(e),
        Expr::BinaryOp { left, op, right }
            if matches!(op, BinaryOperator::Plus | BinaryOperator::Minus) =>
        {
            let (base, iv) = match (left.as_ref(), right.as_ref()) {
                (base, Expr::Interval(iv)) => (base, iv),
                (Expr::Interval(iv), base) if matches!(op, BinaryOperator::Plus) => (base, iv),
                _ => return None,
            };
            let (kind, digits) = unit_of(iv.leading_field.as_ref(), &iv.value)?;
            Some((base, kind, digits))
        }
        Expr::Function(f) if f.name.0.len() == 1 => {
            let name = f.name.0[0].value.to_ascii_lowercase();
            let args = function_arg_exprs(f).ok()?;
            match (name.as_str(), args.as_slice()) {
                ("date_add" | "adddate" | "date_sub" | "subdate", [base, Expr::Interval(iv)]) => {
                    let (kind, digits) = unit_of(iv.leading_field.as_ref(), &iv.value)?;
                    Some((*base, kind, digits))
                }
                ("adddate" | "subdate", [base, _]) => Some((
                    *base,
                    crate::interval::UnitKind::Date,
                    IntervalDigits::Fixed(0),
                )),
                ("timestampadd", [unit, value, base]) => {
                    let (kind, digits) = single(timestamp_unit(unit).ok()?, value)?;
                    Some((*base, kind, digits))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The type and fractional digits of an interval's result, as MySQL's
/// `Item_date_add_interval::resolve_type` gives them: a DATETIME has the
/// most digits of its operand and the interval, a DATE stays a DATE for a
/// date unit, and a TIME stays a TIME for a time unit; any other unit makes
/// either a DATETIME. `None` when the expression is no interval, or its
/// operand is not typed as a date or time (text, which MySQL types as text),
/// and digits `None` when the interval's are not known.
fn interval_result(expr: &Expr, column: ColumnOf<'_>) -> Option<(Temporal, Option<u8>)> {
    use crate::interval::UnitKind;
    let (base, kind, digits) = interval_call(expr)?;
    let (base, precision) = static_temporal(base, column)?;
    let digits = match digits {
        IntervalDigits::Fixed(n) => Some(n),
        IntervalDigits::Of(value) => value_decimals(value, column).map(|n| n.min(6)),
    };
    let widened = digits.map(|n| n.max(precision));
    Some(match base {
        Temporal::Date if kind == UnitKind::Date => (Temporal::Date, Some(0)),
        Temporal::Date => (Temporal::DateTime, digits),
        Temporal::Time if kind == UnitKind::Time => (Temporal::Time, widened),
        Temporal::Time | Temporal::DateTime => (Temporal::DateTime, widened),
    })
}

/// Whether `expr` is an interval MySQL types as text: one over an operand
/// typed as neither a date nor a time (`'2024-01-31' + INTERVAL 1 DAY`,
/// `DATE_ADD(varchar_col, ...)`, `ADDDATE(20240131, 1)`, `NULL + INTERVAL 1
/// DAY`), which `Item_date_add_interval` makes a `VARCHAR(29)`. Its value is
/// the date or datetime as before -- `+ 0` of it is `20240201`, as in MySQL
/// -- and goes out as its text. `false` where the operand's type is not
/// known here (a function, a column `column` does not know), whose value
/// then types the column, as before.
pub(crate) fn is_interval_text(expr: &Expr, column: ColumnOf<'_>) -> bool {
    interval_call(expr).is_some_and(|(base, _, _)| not_temporal(base, column))
}

/// Whether `expr` is typed as neither a date nor a time before it runs, as
/// MySQL types it: a literal, a user or system variable, a column of another
/// type, arithmetic, a cast to another type, a string function, `MIN`/`MAX`
/// of such, or an interval over such. A parenthesized literal is not: that
/// is how a parameter is put in for its execution (see `Engine::run_plan`),
/// and MySQL types a parameter there as a date or datetime.
fn not_temporal(expr: &Expr, column: ColumnOf<'_>) -> bool {
    use elyra_core::ColumnType as T;
    use sqlparser::ast::DataType as D;
    if interval_call(expr).is_some() {
        return is_interval_text(expr, column);
    }
    match expr {
        Expr::Value(value) => !matches!(value, SqlValue::Placeholder(_)),
        Expr::Nested(e) => !matches!(e.as_ref(), Expr::Value(_)) && not_temporal(e, column),
        Expr::UnaryOp {
            op: UnaryOperator::Minus | UnaryOperator::Plus,
            expr,
        } => not_temporal(expr, column),
        Expr::Identifier(ident) if ident.value.starts_with('@') => true,
        Expr::Function(f) if crate::uservar::call(f).is_some() => true,
        // A YEAR is a number to this: `y + INTERVAL 1 DAY` is text in MySQL.
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            column(expr).is_some_and(|c| !matches!(c.ty, T::Date | T::DateTime | T::Time))
        }
        Expr::BinaryOp { op, .. } => matches!(
            op,
            BinaryOperator::Plus
                | BinaryOperator::Minus
                | BinaryOperator::Multiply
                | BinaryOperator::Divide
                | BinaryOperator::Modulo
                | BinaryOperator::MyIntegerDivide
        ),
        Expr::Cast { data_type, .. } => !matches!(
            data_type,
            D::Date | D::Datetime(_) | D::Timestamp(..) | D::Time(..) | D::Custom(..)
        ),
        Expr::Function(f) if f.name.0.len() == 1 => {
            let name = f.name.0[0].value.to_ascii_lowercase();
            match name.as_str() {
                "min" | "max" => matches!(
                    function_arg_exprs(f).ok().as_deref(),
                    Some([arg]) if not_temporal(arg, column)
                ),
                "concat" | "concat_ws" | "substring" | "substr" | "mid" | "left" | "right"
                | "trim" | "ltrim" | "rtrim" | "lower" | "upper" | "lcase" | "ucase"
                | "replace" | "lpad" | "rpad" | "reverse" | "repeat" | "date_format"
                | "time_format" | "format" => true,
                _ => false,
            }
        }
        _ => false,
    }
}

/// MySQL's width for an interval's result as text, `MAX_DATETIME_FULL_WIDTH`:
/// the `VARCHAR(29)` it describes `'2024-01-31' + INTERVAL 1 DAY` as.
pub(crate) const INTERVAL_TEXT_WIDTH: u32 = 29;

/// `metadata` for the result column of `expr`, marked as an interval's text
/// when it is one (see [`is_interval_text`]): a `STRING` 29 characters wide
/// on the wire, a `varchar(29)` in `CREATE TABLE ... AS SELECT`.
pub(crate) fn with_interval_text(
    expr: &Expr,
    column: ColumnOf<'_>,
    metadata: elyra_core::ResultColumnMetadata,
) -> elyra_core::ResultColumnMetadata {
    if !is_interval_text(expr, column) {
        return metadata;
    }
    elyra_core::ResultColumnMetadata {
        interval_text: Some(elyra_core::IntervalText::Item),
        character_max_length: Some(INTERVAL_TEXT_WIDTH),
        ..metadata
    }
}

/// `metadata` for an interval's text MySQL has written to a temporary table
/// (see [`elyra_core::IntervalText::Stored`]): a `VARCHAR(29)`.
pub(crate) fn stored_interval_text(
    metadata: elyra_core::ResultColumnMetadata,
) -> elyra_core::ResultColumnMetadata {
    elyra_core::ResultColumnMetadata {
        interval_text: Some(elyra_core::IntervalText::Stored),
        character_max_length: Some(INTERVAL_TEXT_WIDTH),
        ..metadata
    }
}

/// Put a parameter (`?k`) that is the operand of the interval `expr` in
/// parentheses, so that once it is bound to a literal it is not typed as
/// one (see [`not_temporal`]): MySQL types `? + INTERVAL 1 DAY` bound to
/// `'2024-01-31'` as a DATE, and a literal written there as text.
/// Whether it put one in parentheses.
pub(crate) fn parenthesize_interval_parameter(expr: &mut Expr) -> bool {
    use sqlparser::ast::{FunctionArg, FunctionArgExpr, FunctionArguments};
    fn wrap(base: &mut Expr) -> bool {
        let parameter = matches!(base, Expr::Value(SqlValue::Placeholder(_)));
        if parameter {
            *base = Expr::Nested(Box::new(base.clone()));
        }
        parameter
    }
    match expr {
        Expr::BinaryOp { left, op, right }
            if matches!(op, BinaryOperator::Plus | BinaryOperator::Minus) =>
        {
            if matches!(right.as_ref(), Expr::Interval(_)) {
                wrap(left)
            } else if matches!(left.as_ref(), Expr::Interval(_))
                && matches!(op, BinaryOperator::Plus)
            {
                wrap(right)
            } else {
                false
            }
        }
        Expr::Function(f) if f.name.0.len() == 1 => {
            let name = f.name.0[0].value.to_ascii_lowercase();
            let at = match name.as_str() {
                "date_add" | "adddate" | "date_sub" | "subdate" => 0,
                "timestampadd" => 2,
                _ => return false,
            };
            match &mut f.args {
                FunctionArguments::List(list) => match list.args.get_mut(at) {
                    Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(base))) => wrap(base),
                    _ => false,
                },
                _ => false,
            }
        }
        _ => false,
    }
}

/// Whether `expr` is an interval: `d + INTERVAL ...`, `DATE_ADD`,
/// `ADDDATE`, `TIMESTAMPADD` and the like.
pub(crate) fn is_interval_expr(expr: &Expr) -> bool {
    interval_call(expr).is_some()
}

/// The temporal type and digits `expr` has before it runs, where they are
/// known: a typed literal or cast, a DATE, DATETIME or TIME column, an
/// interval's result, `MIN()` / `MAX()` of such, or `TIMESTAMP()` /
/// `ADDTIME()` of such.
fn static_temporal(expr: &Expr, column: ColumnOf<'_>) -> Option<(Temporal, u8)> {
    use elyra_core::ColumnType as T;
    use sqlparser::ast::DataType as D;
    match expr {
        Expr::Nested(e) => static_temporal(e, column),
        Expr::Collate { expr: e, .. } if field(expr).is_some() => static_temporal(e, column),
        Expr::Cast { data_type, .. } => match data_type {
            D::Date => Some((Temporal::Date, 0)),
            D::Datetime(_) | D::Timestamp(..) => {
                Some((Temporal::DateTime, fractional_digits_of(data_type)?))
            }
            D::Time(..) => Some((Temporal::Time, fractional_digits_of(data_type)?)),
            _ => None,
        },
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            let c = column(expr)?;
            let digits = c.result_metadata.fractional_digits.unwrap_or(0);
            match c.ty {
                T::Date if !c.result_metadata.hybrid => Some((Temporal::Date, 0)),
                T::DateTime if !c.result_metadata.hybrid => Some((Temporal::DateTime, digits)),
                T::Time if !c.result_metadata.hybrid => Some((Temporal::Time, digits)),
                _ => None,
            }
        }
        // An interval is typed once per level: a chain of them over an
        // operand with no type (`'2024-01-01' + INTERVAL 1 DAY + ...`) was
        // typed again by `time_arith_type`'s own look at the interval, twice
        // per level, so 30 levels took minutes.
        _ if interval_call(expr).is_some() => {
            let (ty, digits) = interval_result(expr, column)?;
            Some((ty, digits?))
        }
        // `MAX(d)` is a DATE, as `d` is: an interval over it is a DATE, not
        // text. A grouped query types its columns before it runs.
        Expr::Function(f)
            if f.name.0.len() == 1
                && matches!(
                    f.name.0[0].value.to_ascii_lowercase().as_str(),
                    "min" | "max"
                ) =>
        {
            match function_arg_exprs(f).ok()?.as_slice() {
                [arg] if plain_operand(arg) => static_temporal(arg, column),
                _ => None,
            }
        }
        // `DATE(MAX(dt))`, `LAST_DAY(d)`, `CURDATE()` are DATEs whatever
        // their argument, `NOW()` a DATETIME and `CURTIME()` a TIME: an
        // interval over one is that type in a grouped query too, which types
        // its columns before it runs. `LAST_DAY(MAX(d)) + INTERVAL 1 DAY`
        // was text.
        Expr::Function(f) if f.name.0.len() == 1 && fixed_temporal(f, column).is_some() => {
            fixed_temporal(f, column)
        }
        // `COALESCE(MAX(d), MIN(d))`: the type its arguments share, a
        // DATETIME for dates and times mixed. Unknown if one is not typed.
        Expr::Function(f)
            if f.name.0.len() == 1
                && matches!(
                    f.name.0[0].value.to_ascii_lowercase().as_str(),
                    "coalesce" | "ifnull" | "greatest" | "least"
                ) =>
        {
            shared_temporal(function_arg_exprs(f).ok()?, column)
        }
        Expr::Case {
            results,
            else_result,
            ..
        } => shared_temporal(results.iter().chain(else_result.as_deref()), column),
        // `TIMESTAMP()` / `ADDTIME()` of values typed by themselves; over
        // other expressions the type is left to the value, for the same
        // reason.
        Expr::Function(f)
            if function_arg_exprs(f).is_ok_and(|args| args.iter().all(|a| plain_operand(a))) =>
        {
            let ty = match time_arith_type(expr, column)? {
                T::DateTime => Temporal::DateTime,
                T::Time => Temporal::Time,
                _ => return None,
            };
            Some((ty, fractional_digits_with(expr, column)?))
        }
        _ => None,
    }
}

/// [`static_temporal`] as a column's type.
pub(crate) fn static_temporal_type(
    expr: &Expr,
    column: ColumnOf<'_>,
) -> Option<(elyra_core::ColumnType, u8)> {
    static_temporal(expr, column).map(|(ty, digits)| {
        let ty = match ty {
            Temporal::Date => elyra_core::ColumnType::Date,
            Temporal::DateTime => elyra_core::ColumnType::DateTime,
            Temporal::Time => elyra_core::ColumnType::Time,
        };
        (ty, digits)
    })
}

/// The column of `schema` a bare or qualified name is, as [`eval_row`]
/// resolves it; `None` for anything else, a system variable included.
pub(crate) fn column_index(expr: &Expr, schema: &Schema) -> Option<usize> {
    match expr {
        Expr::Identifier(id) if !id.value.starts_with('@') => {
            resolve_bare(&id.value, schema).1.ok()
        }
        Expr::CompoundIdentifier(parts) if !parts[0].value.starts_with('@') => {
            resolve_index_parts(parts, schema).ok()
        }
        _ => None,
    }
}

/// The type of a function whose result is a date or time whatever its
/// arguments: `DATE()`, `LAST_DAY()`, `CURDATE()`, `NOW()`, `CURTIME()`.
fn fixed_temporal(f: &sqlparser::ast::Function, column: ColumnOf<'_>) -> Option<(Temporal, u8)> {
    // `NOW(3)`'s digits; none for `NOW()`.
    let digits = || match function_arg_exprs(f).ok()?.as_slice() {
        [] => Some(0),
        [Expr::Value(SqlValue::Number(n, _))] => n.parse::<u8>().ok().filter(|n| *n <= 6),
        _ => None,
    };
    Some(match f.name.0[0].value.to_ascii_lowercase().as_str() {
        "date" | "last_day" | "curdate" | "current_date" | "utc_date" | "from_days"
        | "makedate" => (Temporal::Date, 0),
        "now" | "current_timestamp" | "localtime" | "localtimestamp" | "sysdate"
        | "utc_timestamp" => (Temporal::DateTime, digits()?),
        "curtime" | "current_time" | "utc_time" => (Temporal::Time, digits()?),
        // The digits of the seconds they are made of.
        "sec_to_time" => (Temporal::Time, argument_digits(f, 0, column)?),
        "maketime" => (Temporal::Time, argument_digits(f, 2, column)?),
        "time" => match function_arg_exprs(f).ok()?.as_slice() {
            [arg] => (Temporal::Time, argument_precision(arg, column, true)?),
            _ => return None,
        },
        "convert_tz" => match function_arg_exprs(f).ok()?.as_slice() {
            [arg, _, _] => (Temporal::DateTime, argument_precision(arg, column, false)?),
            _ => return None,
        },
        "str_to_date" => match function_arg_exprs(f).ok()?.as_slice() {
            [_, format] => format_type(format)?,
            _ => return None,
        },
        "from_unixtime" if function_arg_exprs(f).ok()?.len() == 1 => {
            (Temporal::DateTime, argument_digits(f, 0, column)?)
        }
        _ => return None,
    })
}

/// What `STR_TO_DATE` gives by its format, as MySQL sorts the specifiers: a
/// DATE unless there is a part of a time. `%d` is not one of a date there.
fn format_type(format: &Expr) -> Option<(Temporal, u8)> {
    let format = match format {
        Expr::Nested(e) => return format_type(e),
        Expr::Value(SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s)) => s,
        Expr::Value(SqlValue::Null) => return Some((Temporal::DateTime, 6)),
        _ => return None,
    };
    let (mut date, mut time, mut digits) = (false, false, 0);
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        match if c == '%' { chars.next() } else { None } {
            Some('f') => (time, digits) = (true, 6),
            Some(c) if "HISThiklrs".contains(c) => time = true,
            Some(c) if "MVUXYWabcjmvuxyw".contains(c) => date = true,
            _ => {}
        }
    }
    let ty = match (date, time) {
        (true, true) => Temporal::DateTime,
        (false, true) => Temporal::Time,
        _ => Temporal::Date,
    };
    Some((ty, digits))
}

/// The digits of `UNIX_TIMESTAMP(e)`, those of `e` read as a datetime. The
/// session's zone is around `e` as `CONVERT_TZ` (`sessfn`).
pub(crate) fn unix_digits(e: &Expr, column: ColumnOf<'_>) -> Option<u8> {
    match e {
        Expr::Nested(e) => unix_digits(e, column),
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("convert_tz") => {
            unix_digits(function_arg_exprs(f).ok()?.first()?, column)
        }
        Expr::Value(_) => argument_precision(e, column, false),
        _ => match static_temporal(e, column) {
            Some((_, digits)) => Some(digits),
            None => digits_of(e, column),
        },
    }
}

/// The decimals of the argument `at` of `f`, which its result has.
fn argument_digits(f: &sqlparser::ast::Function, at: usize, column: ColumnOf<'_>) -> Option<u8> {
    let args = function_arg_exprs(f).ok()?;
    digits_of(args.get(at)?, column)
}

fn digits_of(e: &Expr, column: ColumnOf<'_>) -> Option<u8> {
    value_decimals(e, column).or_else(|| match crate::hybrid::expression_type(e, column)? {
        elyra_core::ColumnType::Decimal(_, scale) => Some(scale.min(6)),
        elyra_core::ColumnType::Float
        | elyra_core::ColumnType::Text
        | elyra_core::ColumnType::Bytes
        | elyra_core::ColumnType::Json => Some(6),
        elyra_core::ColumnType::Int | elyra_core::ColumnType::UInt => Some(0),
        _ => None,
    })
}

/// The type `exprs` share as a date or time, skipping `NULL`s: their own
/// when it is one, a DATETIME with the most digits when it is not. `None`
/// when one is not known to be a date or time.
fn shared_temporal<'e>(
    exprs: impl IntoIterator<Item = &'e Expr>,
    column: ColumnOf<'_>,
) -> Option<(Temporal, u8)> {
    let mut shared: Option<(Temporal, u8)> = None;
    for e in exprs {
        if matches!(e, Expr::Value(SqlValue::Null)) {
            continue;
        }
        let (ty, digits) = static_temporal(e, column)?;
        shared = Some(match shared {
            None => (ty, digits),
            Some((t, d)) if t == ty => (t, d.max(digits)),
            Some((_, d)) => (Temporal::DateTime, d.max(digits)),
        });
    }
    shared
}

/// A literal, a column or a cast of one: an operand whose type is known
/// without typing another expression.
fn plain_operand(expr: &Expr) -> bool {
    match expr {
        Expr::Value(_) | Expr::Identifier(_) | Expr::CompoundIdentifier(_) => true,
        Expr::Nested(e) | Expr::UnaryOp { expr: e, .. } | Expr::Cast { expr: e, .. } => {
            plain_operand(e)
        }
        _ => false,
    }
}

/// The decimals MySQL gives an interval's value, which a `SECOND` interval
/// gives its result: a number's as written (6 for one with an exponent, a
/// DOUBLE), 6 for a string, a column's own, and those of simple arithmetic
/// (`3/2` has four). `None` where they are not known.
fn value_decimals(expr: &Expr, column: ColumnOf<'_>) -> Option<u8> {
    use sqlparser::ast::Value as V;
    match expr {
        Expr::Nested(e) | Expr::UnaryOp { expr: e, .. } => value_decimals(e, column),
        Expr::Value(V::Number(n, _)) => Some(if n.contains(['e', 'E']) {
            6
        } else {
            n.split_once('.')
                .map_or(0, |(_, fraction)| fraction.len().min(6) as u8)
        }),
        Expr::Value(V::SingleQuotedString(_) | V::DoubleQuotedString(_)) => Some(6),
        Expr::Value(V::Null | V::Boolean(_)) => Some(0),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            column(expr).map(|c| column_precision(&c))
        }
        Expr::Cast { data_type, .. } => fractional_digits_of(data_type).or(match data_type {
            sqlparser::ast::DataType::Date => Some(0),
            _ => None,
        }),
        Expr::BinaryOp { left, op, right } => {
            let (l, r) = (
                value_decimals(left, column)?,
                value_decimals(right, column)?,
            );
            match op {
                BinaryOperator::Plus | BinaryOperator::Minus => Some(l.max(r)),
                BinaryOperator::Multiply => Some((l + r).min(6)),
                // `div_precision_increment`, 4.
                BinaryOperator::Divide => Some((l + 4).min(6)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// [`cast_fractional_digits`], and the digits of `TIMESTAMP()`, `ADDTIME()`,
/// `SUBTIME()` and `TIMEDIFF()`: the most their arguments have, as MySQL
/// types them.
/// `column` gives a column's digits as such an argument (see
/// [`column_precision`]), `None` where it is not known.
pub(crate) fn fractional_digits_with(expr: &Expr, column: ColumnOf<'_>) -> Option<u8> {
    if let Some((ty, digits)) = interval_result(expr, column) {
        return digits.filter(|_| ty != Temporal::Date);
    }
    match expr {
        Expr::Nested(e) => fractional_digits_with(e, column),
        Expr::Cast { data_type, .. } => fractional_digits_of(data_type),
        Expr::Function(f) if f.name.0.len() == 1 => {
            let name = f.name.0[0].value.to_ascii_lowercase();
            if !matches!(
                name.as_str(),
                "timestamp" | "addtime" | "subtime" | "timediff"
            ) {
                return None;
            }
            let args = function_arg_exprs(f).ok()?;
            let (first, second) = match args.as_slice() {
                [first] => (*first, None),
                [first, second] => (*first, Some(*second)),
                _ => return None,
            };
            // TIMESTAMP reads its first argument as a datetime, ADDTIME and
            // TIMEDIFF as a time; the second is a time.
            let first = argument_precision(first, column, name != "timestamp")?;
            match second {
                Some(second) => Some(first.max(argument_precision(second, column, true)?)),
                None => Some(first),
            }
        }
        _ => None,
    }
}

/// The type of `TIMESTAMP()`, `ADDTIME()`, `SUBTIME()` and `TIMEDIFF()`
/// from their arguments' types, for a result that has no value to tell it
/// by (all NULL): TIMESTAMP is a DATETIME, TIMEDIFF a TIME, and ADDTIME of a
/// TIME a TIME and of a DATE or DATETIME a DATETIME. `column` gives a
/// column's type.
pub(crate) fn time_arith_type(expr: &Expr, column: ColumnOf<'_>) -> Option<elyra_core::ColumnType> {
    use elyra_core::ColumnType as T;
    if let Some((ty, _)) = interval_result(expr, column) {
        return Some(match ty {
            Temporal::Date => T::Date,
            Temporal::DateTime => T::DateTime,
            Temporal::Time => T::Time,
        });
    }
    let Expr::Function(f) = expr else {
        return match expr {
            Expr::Nested(e) => time_arith_type(e, column),
            _ => None,
        };
    };
    let name = (f.name.0.len() == 1).then(|| f.name.0[0].value.to_ascii_lowercase())?;
    match name.as_str() {
        "timestamp" => return Some(T::DateTime),
        "timediff" => return Some(T::Time),
        _ => {}
    }
    if name != "addtime" && name != "subtime" {
        return None;
    }
    let first = *function_arg_exprs(f).ok()?.first()?;
    let first = match first {
        Expr::Cast { data_type, .. } => match data_type {
            sqlparser::ast::DataType::Date
            | sqlparser::ast::DataType::Datetime(_)
            | sqlparser::ast::DataType::Timestamp(..) => T::DateTime,
            sqlparser::ast::DataType::Time(..) => T::Time,
            _ => return None,
        },
        e => match time_arith_type(e, column).or_else(|| column(e).map(|c| c.ty))? {
            T::Date | T::DateTime => T::DateTime,
            T::Time => T::Time,
            _ => return None,
        },
    };
    Some(first)
}

/// The fractional digits of a column as an argument of `TIMESTAMP()` or
/// `ADDTIME()`: a DATETIME's or TIME's own, a DECIMAL's scale, none for a
/// DATE or an integer, and 6 for text or a float, whose value may have any.
pub(crate) fn column_precision(column: &elyra_core::ColumnDef) -> u8 {
    use elyra_core::ColumnType as T;
    match &column.ty {
        T::DateTime | T::Time => column.result_metadata.fractional_digits.unwrap_or(0),
        T::Decimal(_, scale) => (*scale).min(6),
        T::Date | T::Int | T::UInt | T::Bool => 0,
        _ => 6,
    }
}

/// MySQL's `datetime_precision()` (or `time_precision()` when `time`) of an
/// argument: a constant's digits as written -- 6 for text that is not a
/// date or time -- a number's decimals, and a typed value's own.
fn argument_precision(expr: &Expr, column: ColumnOf<'_>, time: bool) -> Option<u8> {
    use elyra_core::datetime as dt;
    use sqlparser::ast::Value as V;
    match expr {
        Expr::Nested(e) => argument_precision(e, column, time),
        Expr::UnaryOp { expr, .. } => argument_precision(expr, column, time),
        Expr::Value(V::SingleQuotedString(s) | V::DoubleQuotedString(s)) => Some(
            if time {
                dt::read_time_text(s).map(|(_, digits)| digits)
            } else {
                dt::datetime_text_digits(s)
            }
            .unwrap_or(6),
        ),
        Expr::Value(V::Number(n, _)) => Some(if n.contains(['e', 'E']) {
            6
        } else {
            n.split_once('.')
                .map_or(0, |(_, fraction)| fraction.len().min(6) as u8)
        }),
        Expr::Value(V::Null) => Some(0),
        Expr::Cast { data_type, .. } => fractional_digits_of(data_type).or(match data_type {
            sqlparser::ast::DataType::Date => Some(0),
            _ => None,
        }),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            column(expr).map(|c| column_precision(&c))
        }
        _ => fractional_digits_with(expr, column),
    }
}

fn fill_random(buf: &mut [u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0);
    let mut x = SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
        ^ std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
    if x == 0 {
        x = 0xdead_beef_cafe_babe;
    }
    for chunk in buf.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let bytes = x.to_le_bytes();
        for (i, b) in chunk.iter_mut().enumerate() {
            *b = bytes[i];
        }
    }
}

/// `RAND(seed)`: MySQL's generator, so that the numbers are the same ones. A
/// constant seeds the sequence once a statement, a column each row. The
/// sequence is that of the call `f` as the statement has it, by its place in
/// the text: a copy of it (`ORDER BY` of the alias) goes on where it is.
fn seeded_random(f: &sqlparser::ast::Function, e: &Expr, seed: &Value) -> f64 {
    const MAX: u64 = 0x3FFF_FFFF;
    let n = crate::strfn::integer(seed).unwrap_or(0) as u32;
    let start = |by: u32, add: u32| u64::from(n.wrapping_mul(by).wrapping_add(add)) % MAX;
    let start = (start(0x10001, 55_555_555) << 32) | start(0x1000_0001, 0);
    let next = |state: u64| {
        let first = ((state >> 32) * 3 + (state & MAX)) % MAX;
        (first << 32) | ((first + (state & MAX) + 33) % MAX)
    };
    let mut constant = true;
    let _ = sqlparser::ast::visit_expressions(e, |e| {
        constant &= !is_column_ref(e) && !matches!(e, Expr::Subquery(_));
        std::ops::ControlFlow::<()>::Continue(())
    });
    let state = match constant {
        true => {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            let place = f.name.0.last().map_or(0, |name| {
                let start = name.span.start;
                match start.line {
                    // The server made it: this one alone.
                    0 => std::ptr::from_ref(e) as u64,
                    line => (line << 24) | start.column,
                }
            });
            (place, n).hash(&mut hasher);
            crate::diag::sequence(hasher.finish(), start, next)
        }
        false => None,
    };
    let state = state.unwrap_or_else(|| next(start));
    (state >> 32) as f64 / MAX as f64
}

/// Tell the `RAND(n)` calls of `node` from those of the statement it is put
/// into, and of its other copies: a view's query, that of a CTE.
pub(crate) fn separate_random(node: &mut impl sqlparser::ast::VisitMut) {
    static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let mut copy = None;
    let _ = sqlparser::ast::visit_expressions_mut(node, |e| {
        if let Expr::Function(f) = e {
            if let Some(name) = f.name.0.last_mut() {
                if name.value.eq_ignore_ascii_case("rand") {
                    let copy = *copy.get_or_insert_with(|| {
                        COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    });
                    name.span.start.line = (name.span.start.line & 0xFFFF) + (copy << 16);
                }
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
}

fn rand_f64() -> f64 {
    let mut b = [0u8; 8];
    fill_random(&mut b);
    (u64::from_le_bytes(b) >> 11) as f64 / (1u64 << 53) as f64
}

/// `TIMEDIFF(a, b)`, as MySQL's `Item_func_timediff` computes it: `a - b`
/// as a TIME, clipped to ±838:59:59. Both are read as dates when either is
/// a DATE or DATETIME, and as times otherwise; they must then be of one kind
/// -- two times, two dates or two datetimes (`TIMEDIFF(d, '2024-01-30')` is
/// a day, `TIMEDIFF(dt, d)` NULL) -- and a TIME with a date is NULL too.
fn time_diff(a: &Value, b: &Value) -> Value {
    use elyra_core::datetime::{self as dt, TimeText};
    #[derive(PartialEq)]
    enum Kind {
        Time,
        Date,
        DateTime,
    }
    let with_date = |v: &Value| matches!(v, Value::Date(_) | Value::DateTime(_));
    if a.is_null()
        || b.is_null()
        || with_date(a) && matches!(b, Value::Time(_))
        || with_date(b) && matches!(a, Value::Time(_))
    {
        return Value::Null;
    }
    let dates = with_date(a) || with_date(b);
    let text = |v: &Value| match v {
        Value::Text(s) | Value::Json(s) => Some(s.clone()),
        Value::Bytes(b) => std::str::from_utf8(b).ok().map(str::to_owned),
        _ => None,
    };
    let read = |v: &Value| -> Option<(Kind, i64)> {
        if dates {
            return match v {
                Value::Date(d) => Some((Kind::Date, i64::from(*d) * 86_400_000_000)),
                Value::DateTime(m) => Some((Kind::DateTime, *m)),
                _ => v.read_datetime().map(|r| {
                    let kind = if r.has_time {
                        Kind::DateTime
                    } else {
                        Kind::Date
                    };
                    (kind, r.micros)
                }),
            };
        }
        match (v, text(v)) {
            (Value::Time(t), _) => Some((Kind::Time, *t)),
            (_, Some(s)) => match dt::read_time_text(&s)? {
                (TimeText::Time(t), _) => Some((Kind::Time, t.micros)),
                (TimeText::DateTime { datetime, .. }, _) => {
                    Some((Kind::DateTime, datetime?.micros))
                }
            },
            _ => match v.temporal_parts()? {
                // A number of 11 digits or more is a datetime.
                (false, whole, nanos) if whole >= 10_000_000_000 => {
                    let r = dt::number_to_datetime(i64::try_from(whole).ok()?, nanos, true)?;
                    Some((Kind::DateTime, r.micros))
                }
                (negative, whole, nanos) => Some((
                    Kind::Time,
                    dt::number_to_time(negative, whole, nanos)?.micros,
                )),
            },
        }
    };
    match (read(a), read(b)) {
        (Some((ka, ma)), Some((kb, mb))) if ka == kb => {
            Value::Time((ma - mb).clamp(-dt::TIME_MAX_MICROS, dt::TIME_MAX_MICROS))
        }
        _ => Value::Null,
    }
}

/// `ADDTIME(a, b)`, `SUBTIME(a, b)` (`sign` -1) and `TIMESTAMP(a, b)`
/// (`datetime`), as MySQL's `Item_func_add_time` computes them: the time `b`
/// added to `a`. TIMESTAMP reads `a` as a DATETIME -- a TIME on today's date
/// -- and so does ADDTIME a DATE or DATETIME, giving a DATETIME. ADDTIME
/// gives a TIME for a TIME, and for anything else text: text or a number
/// read as a TIME, or as a datetime when it is one (`'2024-01-15 10:30'`).
/// A time sum is clipped to ±838:59:59 (warning 1292, as in MySQL), a
/// datetime outside years 1-9999 is NULL -- past 9999 with MySQL's warning
/// 1441, `add_time field overflow`, or that error in a strict INSERT or
/// UPDATE -- and so is `b` read as a datetime (`ADDTIME(t, '2024-01-15
/// 10:30')`).
fn add_time(a: &Value, b: &Value, sign: i64, datetime: bool) -> Result<Value> {
    // TIMESTAMP reads `a` as a datetime, with MySQL's warning for text
    // that is none (`TIMESTAMP('x')`).
    let temporal = matches!(a, Value::Date(_) | Value::DateTime(_));
    if !b.is_null() && !temporal {
        let read = match datetime {
            true if matches!(a, Value::Time(_)) => true,
            true => arg_datetime(a, false)?.is_some(),
            false => arg_time(a)?.is_some(),
        };
        if !read {
            return Ok(Value::Null);
        }
    }
    if !a.is_null() {
        arg_time(b)?;
    }
    Ok(match add_time_value(a, b, sign, datetime) {
        AddTime::Value(value) => value,
        AddTime::Clipped(value, sum) => {
            crate::diag::warning(1292, || {
                format!(
                    "Truncated incorrect time value: '{}'",
                    elyra_core::datetime::format_time(sum)
                )
            });
            value
        }
        AddTime::Overflow => {
            crate::diag::warn_or_fail(1441, || {
                "Datetime function: add_time field overflow".into()
            })?;
            Value::Null
        }
    })
}

enum AddTime {
    Value(Value),
    /// A time sum clipped to ±838:59:59, and the sum.
    Clipped(Value, i64),
    /// A datetime past year 9999.
    Overflow,
}

fn add_time_value(a: &Value, b: &Value, sign: i64, datetime: bool) -> AddTime {
    use elyra_core::datetime::{self as dt, TimeText};
    const DAY: i64 = 86_400_000_000;
    if a.is_null() || b.is_null() {
        return AddTime::Value(Value::Null);
    }
    enum First {
        DateTime(i64),
        Time(i64),
    }
    let typed = datetime || matches!(a, Value::Date(_) | Value::DateTime(_));
    let first = if typed {
        match a {
            Value::Time(t) => First::DateTime(today_micros() + t),
            _ => match a.read_datetime() {
                Some(r) => First::DateTime(r.micros),
                None => return AddTime::Value(Value::Null),
            },
        }
    } else {
        let text = match a {
            Value::Text(s) | Value::Json(s) => Some(s.as_str()),
            Value::Bytes(b) => std::str::from_utf8(b).ok(),
            _ => None,
        };
        match (a, text) {
            (Value::Time(t), _) => First::Time(*t),
            (_, Some(s)) => match dt::read_time_text(s) {
                Some((TimeText::Time(t), _)) => First::Time(t.micros),
                Some((
                    TimeText::DateTime {
                        datetime: Some(d), ..
                    },
                    _,
                )) => First::DateTime(d.micros),
                _ => return AddTime::Value(Value::Null),
            },
            _ => match a.temporal_parts() {
                // A number of 11 digits or more is a datetime.
                Some((false, whole, nanos)) if whole >= 10_000_000_000 => {
                    match i64::try_from(whole)
                        .ok()
                        .and_then(|n| dt::number_to_datetime(n, nanos, true))
                    {
                        Some(r) => First::DateTime(r.micros),
                        None => return AddTime::Value(Value::Null),
                    }
                }
                Some((negative, whole, nanos)) => {
                    match dt::number_to_time(negative, whole, nanos) {
                        Some(t) => First::Time(t.micros),
                        None => return AddTime::Value(Value::Null),
                    }
                }
                None => return AddTime::Value(Value::Null),
            },
        }
    };
    // The time added, which a datetime is not. A DATE counts its day of the
    // month in days toward a TIME, as MySQL's `calc_time_diff` takes it.
    let second = match b {
        Value::Time(t) => *t,
        Value::Date(d) => match first {
            First::Time(_) => i64::from(dt::civil_from_days(i64::from(*d)).2) * DAY,
            First::DateTime(_) => return AddTime::Value(Value::Null),
        },
        Value::DateTime(_) => return AddTime::Value(Value::Null),
        _ => {
            let text = match b {
                Value::Text(s) | Value::Json(s) => Some(s.as_str()),
                Value::Bytes(b) => std::str::from_utf8(b).ok(),
                _ => None,
            };
            let read = match text {
                Some(s) => match dt::read_time_text(s) {
                    Some((TimeText::Time(t), _)) => Some(t),
                    _ => None,
                },
                None => b.temporal_parts().and_then(|(negative, whole, nanos)| {
                    // A number of more than 838:59:59 is a datetime or none.
                    (whole <= 8_385_959)
                        .then(|| dt::number_to_time(negative, whole, nanos))
                        .flatten()
                }),
            };
            match read {
                Some(t) => t.micros,
                None => return AddTime::Value(Value::Null),
            }
        }
    };
    match first {
        First::Time(t) => {
            let unclipped = t + sign * second;
            let sum = unclipped.clamp(-dt::TIME_MAX_MICROS, dt::TIME_MAX_MICROS);
            let value = if matches!(a, Value::Time(_)) {
                Value::Time(sum)
            } else {
                Value::Text(dt::format_time(sum))
            };
            if sum == unclipped {
                AddTime::Value(value)
            } else {
                AddTime::Clipped(value, unclipped)
            }
        }
        First::DateTime(m) => {
            let sum = m + sign * second;
            let (year, _, _) = dt::civil_from_days(sum.div_euclid(DAY));
            if year > 9999 {
                AddTime::Overflow
            } else if year < 1 {
                AddTime::Value(Value::Null)
            } else if typed {
                AddTime::Value(Value::DateTime(sum))
            } else {
                AddTime::Value(Value::Text(dt::format_datetime(sum)))
            }
        }
    }
}

/// Convert a value to microseconds-since-epoch (dates midnight-aligned).
/// Text and numbers are read as MySQL reads a date function's argument:
/// `'20240115'`, `'2024/01/15'` and `20240115` are 2024-01-15. Only
/// `YYYY-MM-DD[ HH:MM:SS]` used to be, and the rest gave NULL.
/// A temporal function's argument as microseconds since 1970, as MySQL's
/// `get_date` reads it, with its warnings (see [`arg_datetime`]): a TIME is
/// today at that time (`DATE(TIME '30:00:00')` is tomorrow).
pub(crate) fn to_micros(v: &Value) -> Result<Option<i64>> {
    match v {
        Value::Time(t) => Ok(Some(today_micros() + t)),
        Value::Null => Ok(None),
        _ => Ok(arg_datetime(v, false)?.map(|r| r.micros)),
    }
}

/// A temporal function's argument read as a date or datetime, with the
/// warning MySQL raises reading it -- an error in a strict write:
/// `Incorrect datetime value: 'x'` for no date (NULL), `Truncated incorrect
/// date value: '2024-01-15x'` for one with text after it (kept). The zero
/// date, or one with a zero part, is no date where `NO_ZERO_DATE` or
/// `NO_ZERO_IN_DATE` says so; `fuzzy` readers (YEAR, MONTH, DAY) take
/// those without a warning.
fn arg_datetime(v: &Value, fuzzy: bool) -> Result<Option<elyra_core::datetime::DateTimeRead>> {
    use elyra_core::datetime::{self as dt, NotADate};
    let text = match v {
        Value::Text(text) => text.clone(),
        Value::Bytes(_) => crate::convert::string_text(v).map_or_else(String::new, Into::into),
        Value::Int(_) | Value::UInt(_) | Value::Decimal(..) | Value::Float(_) => {
            if let Some(read) = v.read_datetime() {
                return Ok(Some(read));
            }
            let zero = v.temporal_parts().is_some_and(|(_, whole, _)| whole == 0);
            let modes = crate::diag::modes();
            // YEAR, MONTH and DAY (`fuzzy`) read a zero date or part quietly,
            // as MySQL does (`MONTH(20240015)` is 0); a number that is no
            // date at all warns there too (`MONTH(20241301)`).
            let zero_parts = match v {
                Value::Int(n) => elyra_core::datetime::number_fuzzy_date(*n).is_some(),
                _ => false,
            };
            if (fuzzy && zero_parts) || (zero && !modes.no_zero_date) {
                return Ok(None);
            }
            let text = sql_number_text(v);
            crate::diag::warn_or_fail(1292, || format!("Incorrect datetime value: '{text}'"))?;
            return Ok(None);
        }
        _ => return Ok(v.read_datetime()),
    };
    match dt::check_datetime(&text) {
        Ok(read) => {
            if read.truncated {
                let kind = if read.has_time { "datetime" } else { "date" };
                crate::diag::warn_or_fail(1292, || {
                    format!("Truncated incorrect {kind} value: '{text}'")
                })?;
            }
            Ok(Some(read))
        }
        Err(why) => {
            let modes = crate::diag::modes();
            let silent = match why {
                NotADate::Zero => fuzzy || !modes.no_zero_date,
                NotADate::ZeroInDate => fuzzy || !modes.no_zero_in_date,
                NotADate::Invalid | NotADate::OutOfRange => false,
            };
            if !silent {
                crate::diag::warn_or_fail(1292, || format!("Incorrect datetime value: '{text}'"))?;
            }
            Ok(None)
        }
    }
}

/// `v` is the zero date, which `sql_mode` allows: a DATE or CAST then
/// gives it, as MySQL does.
fn is_allowed_zero_date(v: &Value) -> bool {
    use elyra_core::datetime::{self as dt, NotADate};
    if crate::diag::modes().no_zero_date {
        return false;
    }
    match v {
        Value::Text(text) => dt::check_datetime(text) == Err(NotADate::Zero),
        Value::Int(0) | Value::UInt(0) => true,
        _ => false,
    }
}

/// A temporal function's argument read as a TIME, with MySQL's warning:
/// `Truncated incorrect time value: 'x'` for text that is no time (NULL)
/// or has text after it, or is beyond ±838:59:59 (kept, clipped).
pub(crate) fn arg_time(v: &Value) -> Result<Option<elyra_core::datetime::TimeRead>> {
    let read = v.read_time();
    if let Some(text) = crate::convert::string_text(v) {
        if read.is_none_or(|r| r.truncated) {
            crate::diag::warn_or_fail(1292, || {
                format!("Truncated incorrect time value: '{text}'")
            })?;
        }
    }
    Ok(read)
}

fn parts_of(m: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = m.div_euclid(86_400_000_000);
    let secs = m.rem_euclid(86_400_000_000) / 1_000_000;
    let (y, mo, d) = elyra_core::datetime::civil_from_days(days);
    (
        y,
        mo,
        d,
        (secs / 3600) as u32,
        ((secs % 3600) / 60) as u32,
        (secs % 60) as u32,
    )
}

/// `EXTRACT(unit FROM v)` for a single unit. As [`date_part`], but a
/// negative TIME gives its time fields negative (`EXTRACT(MINUTE FROM TIME
/// '-10:05:07')` is -5, where `MINUTE()` is 5), and `WEEK` is `WEEK(v)`.
fn extract_part(v: &Value, unit: &str) -> Result<Value> {
    let unit = unit.to_ascii_lowercase();
    Ok(match unit.as_str() {
        "hour" | "minute" | "second" | "microsecond" => {
            match (date_part(v, &unit)?, v.read_time()) {
                (Value::Int(n), Some(t)) if t.micros < 0 => Value::Int(-n),
                (part, _) => part,
            }
        }
        "week" => match to_micros(v)? {
            Some(m) => Value::Int(calc_week(m.div_euclid(86_400_000_000), week_mode(0)).1),
            None => Value::Null,
        },
        _ => date_part(v, &unit)?,
    })
}

fn date_part(v: &Value, unit: &str) -> Result<Value> {
    // HOUR, MINUTE, SECOND and MICROSECOND read their argument as a TIME, as
    // in MySQL: `HOUR('103000')` is 10, and `HOUR('100:00:00')` is 100.
    if let Some(of) = ["hour", "minute", "second", "microsecond"]
        .iter()
        .position(|u| unit.eq_ignore_ascii_case(u))
    {
        return Ok(match arg_time(v)? {
            Some(t) => {
                let micros = t.micros.unsigned_abs();
                let seconds = micros / 1_000_000;
                Value::Int(
                    [
                        seconds / 3600,
                        seconds / 60 % 60,
                        seconds % 60,
                        micros % 1_000_000,
                    ][of] as i64,
                )
            }
            None => Value::Null,
        });
    }
    // YEAR, MONTH, DAY and QUARTER read a date with a zero part, as MySQL's
    // do, without a warning.
    let fuzzy = ["year", "month", "day", "dayofmonth", "quarter"]
        .iter()
        .any(|u| unit.eq_ignore_ascii_case(u));
    let m = match v {
        Value::Time(t) => today_micros() + t,
        Value::Null => return Ok(Value::Null),
        _ => match arg_datetime(v, fuzzy)? {
            Some(read) => read.micros,
            // A zero date or part, which these read as MySQL does:
            // `YEAR('0000-00-00')` is 0, `MONTH('2024-00-15')` 0.
            None if fuzzy => {
                // QUARTER takes a zero part, but not the zero date.
                let quarter = unit.eq_ignore_ascii_case("quarter");
                let Some((y, mo, d)) = zero_date_fields(v, quarter)? else {
                    return Ok(Value::Null);
                };
                return Ok(Value::Int(match unit.to_ascii_lowercase().as_str() {
                    "year" => y,
                    "month" => i64::from(mo),
                    "quarter" => (i64::from(mo) + 2) / 3,
                    _ => i64::from(d),
                }));
            }
            None => return Ok(Value::Null),
        },
    };
    let (y, mo, d, h, mi, s) = parts_of(m);
    let days = m.div_euclid(86_400_000_000);
    Ok(Value::Int(match unit.to_ascii_lowercase().as_str() {
        "year" => y,
        "month" => mo as i64,
        "day" | "dayofmonth" => d as i64,
        "hour" => h as i64,
        "minute" => mi as i64,
        "second" => s as i64,
        "quarter" => (mo as i64 - 1) / 3 + 1,
        "dayofweek" | "dow" => (days.rem_euclid(7) + 4) % 7 + 1,
        "weekday" => (days.rem_euclid(7) + 3) % 7,
        "dayofyear" | "doy" => days - elyra_core::datetime::days_from_civil(y, 1, 1) + 1,
        _ => return Ok(Value::Null),
    }))
}

/// The year, month and day of a date with a zero part, or the zero date, that
/// [`arg_datetime`] read as no date with `fuzzy` (`'2024-00-15'`,
/// `20240015`), as YEAR, MONTH, DAY, QUARTER and `EXTRACT(YEAR_MONTH ...)`
/// take it. `refuse_zero` (QUARTER, YEAR_MONTH) refuses the zero date under
/// `NO_ZERO_DATE`, with warning 1292. `None` for what is no date at all.
fn zero_date_fields(v: &Value, refuse_zero: bool) -> Result<Option<(i64, u32, u32)>> {
    let fields = match v {
        Value::Text(text) => elyra_core::datetime::read_fuzzy_date(text),
        Value::Int(n) => elyra_core::datetime::number_fuzzy_date(*n),
        _ => None,
    };
    let Some((y, mo, d)) = fields else {
        return Ok(None);
    };
    if refuse_zero && (y, mo, d) == (0, 0, 0) && crate::diag::modes().no_zero_date {
        let text = match v {
            Value::Text(text) => text.clone(),
            other => sql_number_text(other),
        };
        crate::diag::warn_or_fail(1292, || format!("Incorrect datetime value: '{text}'"))?;
        return Ok(None);
    }
    Ok(Some((y, mo, d)))
}

/// `EXTRACT(YEAR_MONTH FROM v)`: `v` read as QUARTER reads it, a zero month
/// or day taken as it is (`'2024-00-01'` is 202400) and the zero date
/// refused under `NO_ZERO_DATE`, with MySQL's warnings; a TIME is today at
/// that time.
pub(crate) fn extract_year_month(v: &Value) -> Result<Value> {
    let micros = match v {
        Value::Time(t) => today_micros() + t,
        Value::Null => return Ok(Value::Null),
        _ => match arg_datetime(v, true)? {
            Some(read) => read.micros,
            None => {
                return Ok(match zero_date_fields(v, true)? {
                    Some((y, mo, _)) => Value::Int(y * 100 + i64::from(mo)),
                    None => Value::Null,
                })
            }
        },
    };
    let (y, mo, _) = elyra_core::datetime::civil_from_days(micros.div_euclid(86_400_000_000));
    Ok(Value::Int(y * 100 + i64::from(mo)))
}

/// Lowercase hex encoding of a digest (for MD5/SHA* SQL functions).
fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// A function's numeric argument rounded to an integer as MySQL rounds it
/// (half away from zero), or `None` for NULL.
fn rounded_integer(v: &Value) -> Option<i64> {
    match v {
        Value::Null => None,
        Value::Int(i) => Some(*i),
        Value::UInt(u) => Some(i64::try_from(*u).unwrap_or(i64::MAX)),
        other => crate::strfn::integer(other)
            .map(|n| n.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64),
    }
}

/// MySQL's day number of a date (its `calc_daynr`): the proleptic
/// Gregorian count from year 0, except that MySQL's year 0 has no leap day,
/// so January and February of year 0 count one more.
fn mysql_day_number(year: i64, month: u32, day: u32) -> i64 {
    let (mut year, month, day) = (year, i64::from(month), i64::from(day));
    let mut sum = 365 * year + 31 * (month - 1) + day;
    if month <= 2 {
        year -= 1;
    } else {
        sum -= (month * 4 + 23) / 10;
    }
    let centuries = ((year / 100 + 1) * 3) / 4;
    sum + year / 4 - centuries
}

/// MySQL's day number of 1970-01-01 (`TO_DAYS`), from which `Value::Date`
/// counts.
const EPOCH_DAY_NUMBER: i64 = 719_528;

/// `FROM_DAYS(n)`: the date of MySQL's day number `n`. A day before year 1
/// (`n` up to 365), a negative one and one from 3,652,500 on are
/// `0000-00-00`, as in MySQL; one in year 10000 is NULL with warning 1441
/// (`from_days field overflow`), or that error in a strict INSERT or UPDATE.
fn from_days(v: &Value) -> Result<Value> {
    let Some(n) = rounded_integer(v) else {
        return Ok(Value::Null);
    };
    const LAST: i64 = 3_652_424; // 9999-12-31
    Ok(match n {
        366..=LAST => Value::Date((n - EPOCH_DAY_NUMBER) as i32),
        3_652_425..=3_652_499 => {
            crate::diag::warn_or_fail(1441, || {
                "Datetime function: from_days field overflow".into()
            })?;
            Value::Null
        }
        _ => Value::Text("0000-00-00".into()),
    })
}

/// `MAKEDATE(year, day_of_year)`: day `day_of_year` of `year`, where a year
/// of 0-69 is 2000-2069 and 70-99 is 1970-1999, both arguments rounded. A
/// day before the first, a year outside 0-9999 and a result after
/// 9999-12-31 are NULL, without a warning, as in MySQL.
fn make_date(year: &Value, day: &Value) -> Value {
    let (Some(year), Some(day)) = (rounded_integer(year), rounded_integer(day)) else {
        return Value::Null;
    };
    let year = match year {
        0..=69 => year + 2000,
        70..=99 => year + 1900,
        _ => year,
    };
    if day <= 0 || !(0..=9999).contains(&year) {
        return Value::Null;
    }
    let first = elyra_core::datetime::days_from_civil(year, 1, 1);
    let last = elyra_core::datetime::days_from_civil(10_000, 1, 1);
    match first.checked_add(day - 1) {
        Some(date) if date < last => Value::Date(date as i32),
        _ => Value::Null,
    }
}

fn days_in_month(y: i64, m: u32) -> u32 {
    let first = elyra_core::datetime::days_from_civil(y, m, 1);
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (elyra_core::datetime::days_from_civil(ny, nm, 1) - first) as u32
}

/// `micros` moved by `months`, the day kept or clamped to the month's last.
/// A year outside 0000-9999 is out of range before any date arithmetic is
/// done on it: `i128::MAX`, which the caller makes NULL.
fn add_months(micros: i64, months: i128) -> i128 {
    let day_micros = micros.rem_euclid(86_400_000_000);
    let days = micros.div_euclid(86_400_000_000);
    let (y, mo, d) = elyra_core::datetime::civil_from_days(days);
    let total = i128::from(y) * 12 + i128::from(mo - 1) + months;
    let Ok(ny @ 0..=9999) = i64::try_from(total.div_euclid(12)) else {
        return i128::MAX;
    };
    let nm = (total.rem_euclid(12) + 1) as u32;
    let nd = d.min(days_in_month(ny, nm));
    i128::from(elyra_core::datetime::days_from_civil(ny, nm, nd)) * 86_400_000_000
        + i128::from(day_micros)
}

/// The unit of `TIMESTAMPADD(unit, ...)` / `TIMESTAMPDIFF(unit, ...)`: a
/// single unit, also with the `SQL_TSI_` prefix MySQL takes (`SQL_TSI_DAY`;
/// not for `MICROSECOND`). Anything else is MySQL's syntax error, 1064; it
/// was NULL.
pub(crate) fn timestamp_unit(e: &Expr) -> Result<&'static str> {
    let name = unit_name(e);
    let bare = match name.strip_prefix("SQL_TSI_") {
        Some(unit) if unit != "MICROSECOND" => unit,
        Some(_) => "",
        None => &name,
    };
    match (e, crate::interval::single_unit(bare)) {
        (Expr::Identifier(_) | Expr::Interval(_), Some((unit, _))) => Ok(unit),
        _ => Err(Error::Parse(format!(
            "You have an error in your SQL syntax; check the manual that corresponds to \
             your MySQL server version for the right syntax to use near '{e}'"
        ))),
    }
}

fn unit_name(e: &Expr) -> String {
    match e {
        Expr::Identifier(id) => id.value.clone(),
        Expr::Interval(iv) => iv
            .leading_field
            .as_ref()
            .map(|u| u.to_string())
            .unwrap_or_default(),
        other => other.to_string(),
    }
    .to_ascii_uppercase()
}

fn comps(m: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = m.div_euclid(86_400_000_000);
    let secs = m.rem_euclid(86_400_000_000) / 1_000_000;
    let (y, mo, d) = elyra_core::datetime::civil_from_days(days);
    (
        y,
        mo,
        d,
        (secs / 3600) as u32,
        ((secs % 3600) / 60) as u32,
        (secs % 60) as u32,
    )
}

/// Whole months between two instants (MySQL TIMESTAMPDIFF semantics).
fn months_between(ma: i64, mb: i64) -> i64 {
    let (ya, moa, da, ha, mia, sa) = comps(ma);
    let (yb, mob, db, hb, mib, sb) = comps(mb);
    let mut months = (yb - ya) * 12 + (mob as i64 - moa as i64);
    let a_tod = (da, ha, mia, sa);
    let b_tod = (db, hb, mib, sb);
    if months > 0 && b_tod < a_tod {
        months -= 1;
    } else if months < 0 && b_tod > a_tod {
        months += 1;
    }
    months
}

fn timestampdiff(unit: &str, a: &Value, b: &Value) -> Result<Value> {
    let (ma, mb) = match (to_micros(a)?, to_micros(b)?) {
        (Some(x), Some(y)) => (x, y),
        _ => return Ok(Value::Null),
    };
    let diff = mb - ma;
    Ok(Value::Int(match unit {
        "MICROSECOND" => diff,
        "SECOND" => diff / 1_000_000,
        "MINUTE" => diff / 60_000_000,
        "HOUR" => diff / 3_600_000_000,
        "DAY" => diff / 86_400_000_000,
        "WEEK" => diff / (7 * 86_400_000_000),
        "MONTH" => months_between(ma, mb),
        "QUARTER" => months_between(ma, mb) / 3,
        "YEAR" => months_between(ma, mb) / 12,
        _ => return Ok(Value::Null),
    }))
}

fn days_in_year(y: i64) -> i64 {
    if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
        366
    } else {
        365
    }
}

/// Weekday of `days` (since epoch): 0-based, Monday-first unless `sunday_first`.
fn calc_weekday(days: i64, sunday_first: bool) -> i64 {
    (days + 3 + if sunday_first { 1 } else { 0 }).rem_euclid(7)
}

/// MySQL's `week_mode`: the [`calc_week`] bits of `WEEK(d, mode)`'s mode.
/// A mode whose weeks start on Sunday (an even one) has the first-weekday
/// bit flipped, so `WEEK('2024-01-01')` (mode 0) is 0, not 1.
pub(crate) fn week_mode(mode: i64) -> i64 {
    let mode = mode & 7;
    if mode & 1 == 0 {
        mode ^ 4
    } else {
        mode
    }
}

/// MySQL `calc_week`: returns `(year, week)` for the given mode bits.
pub(crate) fn calc_week(days: i64, mode: i64) -> (i64, i64) {
    let (y, m, d) = elyra_core::datetime::civil_from_days(days);
    let monday_first = (mode & 1) != 0;
    let mut week_year = (mode & 2) != 0;
    let first_weekday = (mode & 4) != 0;
    let mut year = y;
    let mut first_daynr = elyra_core::datetime::days_from_civil(y, 1, 1);
    let mut weekday = calc_weekday(first_daynr, !monday_first);

    if m == 1 && (d as i64) <= 7 - weekday {
        if !week_year && ((first_weekday && weekday != 0) || (!first_weekday && weekday >= 4)) {
            return (year, 0);
        }
        week_year = true;
        year -= 1;
        let diy = days_in_year(year);
        first_daynr -= diy;
        weekday = (weekday + 53 * 7 - diy).rem_euclid(7);
    }

    let mut wdays = if (first_weekday && weekday != 0) || (!first_weekday && weekday >= 4) {
        days - (first_daynr + (7 - weekday))
    } else {
        days - (first_daynr - weekday)
    };

    if week_year && wdays >= 52 * 7 {
        weekday = (weekday + days_in_year(year)).rem_euclid(7);
        if (!first_weekday && weekday < 4) || (first_weekday && weekday == 0) {
            return (year + 1, 1);
        }
    }
    if wdays < 0 {
        wdays = 0;
    }
    (year, wdays / 7 + 1)
}

/// Parse a string per a MySQL `DATE_FORMAT`-style pattern (STR_TO_DATE).
/// What a STR_TO_DATE format gives, as MySQL types it: a DATE when it has
/// only date parts, a TIME when only time parts, else a DATETIME.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatKind {
    Date,
    Time,
    DateTime,
}

fn format_kind(fmt: &str) -> FormatKind {
    let (mut date, mut time) = (false, false);
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        match chars.next() {
            Some(
                'Y' | 'y' | 'm' | 'c' | 'd' | 'e' | 'D' | 'M' | 'b' | 'j' | 'a' | 'W' | 'U' | 'u'
                | 'V' | 'v' | 'X' | 'x' | 'w',
            ) => date = true,
            Some('H' | 'k' | 'h' | 'I' | 'l' | 'i' | 's' | 'S' | 'f' | 'p' | 'r' | 'T') => {
                time = true
            }
            _ => {}
        }
    }
    match (date, time) {
        (true, false) => FormatKind::Date,
        (false, true) => FormatKind::Time,
        _ => FormatKind::DateTime,
    }
}

/// `STR_TO_DATE(s, fmt)`, as MySQL's `extract_date_time` reads it: each
/// format character in turn, until the text ends. Text that does not match
/// the format, or that is no valid date (`'31/02/2024'`, or a zero part
/// where `NO_ZERO_IN_DATE` or `NO_ZERO_DATE` refuses it), is NULL with
/// 1411 -- that error in a strict write; text after the format's last
/// part is dropped with 1292.
fn str_to_date(s: &str, fmt: &str) -> Result<Value> {
    let kind = format_kind(fmt);
    let fail = || -> Result<Value> {
        crate::diag::warn_or_fail(1411, || {
            format!("Incorrect datetime value: '{s}' for function str_to_date")
        })?;
        Ok(Value::Null)
    };
    let Some(parsed) = parse_with_format(s, fmt) else {
        return fail();
    };
    let time_of_day =
        (i64::from(parsed.hour) * 3600 + i64::from(parsed.minute) * 60 + i64::from(parsed.second))
            * 1_000_000
            + i64::from(parsed.micros);
    let value = if kind == FormatKind::Time {
        Value::Time(time_of_day)
    } else {
        let modes = crate::diag::modes();
        let (y, mo, d) = (parsed.year, parsed.month, parsed.day);
        if y == 0 && mo == 0 && d == 0 {
            if modes.no_zero_date || time_of_day != 0 {
                return fail();
            }
            Value::Text(match kind {
                FormatKind::Date => "0000-00-00".into(),
                _ => "0000-00-00 00:00:00".into(),
            })
        } else if mo == 0 || d == 0 || mo > 12 || d > days_in_month(y, mo) {
            // ElyraSQL cannot hold a zero month or day, so one is NULL even
            // where `NO_ZERO_IN_DATE` is off.
            return fail();
        } else {
            let days = elyra_core::datetime::days_from_civil(y, mo, d);
            let micros = days * 86_400_000_000 + time_of_day;
            match kind {
                FormatKind::Date => Value::Date(days as i32),
                _ => Value::DateTime(micros),
            }
        }
    };
    if parsed.truncated {
        let word = match kind {
            FormatKind::Date => "date",
            FormatKind::Time => "time",
            FormatKind::DateTime => "datetime",
        };
        crate::diag::warn_or_fail(1292, || format!("Truncated incorrect {word} value: '{s}'"))?;
    }
    Ok(value)
}

/// The parts STR_TO_DATE read; any it did not read are 0.
#[derive(Debug, Default)]
struct FormatParts {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    micros: u32,
    /// Text was left after the format's last part.
    truncated: bool,
}

/// `s` read by `fmt` as MySQL's `extract_date_time` reads it, or `None`
/// where MySQL fails: a literal that does not match, a part with no digits,
/// an unknown specifier, or a part out of its range.
fn parse_with_format(s: &str, fmt: &str) -> Option<FormatParts> {
    const MON: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    const WEEKDAYS: [&str; 7] = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    // `%r` and `%T` are formats of their own.
    let fmt = fmt.replace("%r", "%I:%i:%S %p").replace("%T", "%H:%i:%S");
    let sb: Vec<char> = s.chars().collect();
    let mut si = 0usize;
    let mut parts = FormatParts::default();
    let mut usa_time = false;
    let mut pm: Option<bool> = None;
    let mut yearday: Option<i64> = None;
    // The week fields, as MySQL's `extract_date_time` keeps them.
    let mut week_number: Option<i64> = None;
    let mut weekday = 0i64;
    let mut strict_week = false;
    let mut sunday_first = false;
    let mut week_year: Option<i64> = None;
    let mut week_year_sunday = false;
    let skip_space = |si: &mut usize| {
        while *si < sb.len() && sb[*si].is_whitespace() {
            *si += 1;
        }
    };
    let read_num = |si: &mut usize, maxlen: usize| -> Option<(i64, usize)> {
        let start = *si;
        let mut n = 0i64;
        while *si < sb.len() && sb[*si].is_ascii_digit() && *si - start < maxlen {
            n = n * 10 + (sb[*si] as i64 - '0' as i64);
            *si += 1;
        }
        (*si > start).then_some((n, *si - start))
    };
    // A name from `names`, whole or abbreviated to three letters.
    let read_name = |si: &mut usize, names: &[&str]| -> Option<usize> {
        let start = *si;
        while *si < sb.len() && sb[*si].is_alphabetic() {
            *si += 1;
        }
        let word: String = sb[start..*si].iter().collect::<String>().to_lowercase();
        names
            .iter()
            .position(|name| word == *name || (word.len() == 3 && name.starts_with(&word)))
    };
    let mut fi = fmt.chars().peekable();
    while let Some(c) = fi.next() {
        // Spaces before each part are skipped, as MySQL skips them.
        skip_space(&mut si);
        if si >= sb.len() {
            break;
        }
        if c != '%' || fi.peek().is_none() {
            if !c.is_whitespace() {
                if sb[si] != c {
                    return None;
                }
                si += 1;
            }
            continue;
        }
        let spec = fi.next()?;
        match spec {
            'Y' => {
                let (n, digits) = read_num(&mut si, 4)?;
                parts.year = if digits <= 2 { two_digit_year(n) } else { n };
            }
            'y' => parts.year = two_digit_year(read_num(&mut si, 2)?.0),
            'm' | 'c' => parts.month = read_num(&mut si, 2)?.0 as u32,
            'd' | 'e' => parts.day = read_num(&mut si, 2)?.0 as u32,
            'D' => {
                parts.day = read_num(&mut si, 2)?.0 as u32;
                si = (si + 2).min(sb.len());
            }
            'H' | 'k' => parts.hour = read_num(&mut si, 2)?.0 as u32,
            'h' | 'I' | 'l' => {
                parts.hour = read_num(&mut si, 2)?.0 as u32;
                usa_time = true;
            }
            'i' => parts.minute = read_num(&mut si, 2)?.0 as u32,
            's' | 'S' => parts.second = read_num(&mut si, 2)?.0 as u32,
            'f' => {
                let (n, digits) = read_num(&mut si, 6)?;
                parts.micros = (n * 10i64.pow(6 - digits as u32)) as u32;
            }
            'j' => yearday = Some(read_num(&mut si, 3)?.0),
            'p' => {
                let a: String = sb.iter().skip(si).take(2).collect();
                pm = match a.to_ascii_uppercase().as_str() {
                    "PM" => Some(true),
                    "AM" => Some(false),
                    _ => return None,
                };
                si += 2;
            }
            'M' | 'b' => parts.month = read_name(&mut si, &MON)? as u32 + 1,
            // Monday is 1, Sunday 7.
            'W' | 'a' => weekday = read_name(&mut si, &WEEKDAYS)? as i64 + 1,
            'w' => {
                weekday = read_num(&mut si, 1)?.0;
                if weekday >= 7 {
                    return None;
                }
                if weekday == 0 {
                    weekday = 7;
                }
            }
            'U' | 'u' | 'V' | 'v' => {
                let week = read_num(&mut si, 2)?.0;
                strict_week = matches!(spec, 'V' | 'v');
                // Weeks run 0-53, and from 1 for `%V`/`%v`.
                if week > 53 || (strict_week && week == 0) {
                    return None;
                }
                week_number = Some(week);
                sunday_first = matches!(spec, 'U' | 'V');
            }
            'X' | 'x' => {
                week_year = Some(read_num(&mut si, 4)?.0);
                week_year_sunday = spec == 'X';
            }
            '%' => {
                if sb[si] != '%' {
                    return None;
                }
                si += 1;
            }
            _ => return None,
        }
    }
    parts.truncated = sb[si.min(sb.len())..].iter().any(|c| !c.is_whitespace());
    if pm.is_some() && !usa_time {
        return None;
    }
    if usa_time {
        if parts.hour > 12 || parts.hour < 1 {
            return None;
        }
        parts.hour = parts.hour % 12 + if pm == Some(true) { 12 } else { 0 };
    }
    if parts.hour > 23 || parts.minute > 59 || parts.second > 59 {
        return None;
    }
    if let Some(yearday) = yearday {
        if !(1..=days_in_year(parts.year)).contains(&yearday) {
            return None;
        }
        let days = elyra_core::datetime::days_from_civil(parts.year, 1, 1) + yearday - 1;
        let (_, month, day) = elyra_core::datetime::civil_from_days(days);
        parts.month = month;
        parts.day = day;
    }
    // A week and a day of it give the date, as in MySQL: `%V`/`%v` need
    // `%X`/`%x` (Sunday- and Monday-first alike), `%U`/`%u` go with `%Y`.
    if let (Some(week), true) = (week_number, weekday != 0) {
        if (strict_week && (week_year.is_none() || week_year_sunday != sunday_first))
            || (!strict_week && week_year.is_some())
        {
            return None;
        }
        // Day numbers as MySQL's `calc_daynr` counts them, from year 0.
        const EPOCH_DAYNR: i64 = 719_528;
        let year = if strict_week { week_year? } else { parts.year };
        let mut days = elyra_core::datetime::days_from_civil(year, 1, 1) + EPOCH_DAYNR;
        let first = (days + 5 + i64::from(sunday_first)) % 7;
        days += if sunday_first {
            (if first == 0 { 0 } else { 7 }) - first + (week - 1) * 7 + weekday % 7
        } else {
            (if first <= 3 { 0 } else { 7 }) - first + (week - 1) * 7 + (weekday - 1)
        };
        if days <= 0 || days > 3_652_424 {
            return None;
        }
        let (year, month, day) = elyra_core::datetime::civil_from_days(days - EPOCH_DAYNR);
        parts.year = year;
        parts.month = month;
        parts.day = day;
    }
    Some(parts)
}

/// A two-digit year as MySQL reads one: 70-99 is 1970-1999, 0-69 2000-2069.
fn two_digit_year(n: i64) -> i64 {
    if n < 70 {
        2000 + n
    } else if n < 100 {
        1900 + n
    } else {
        n
    }
}

/// The step `iv` moves a value by, or `None` when the result is NULL. A
/// compound unit (`'1:30' MINUTE_SECOND`) is read as MySQL reads one (see
/// [`crate::interval::amount`]), a single one as `get_interval_value` reads
/// it (see [`crate::interval::single_step`]).
fn interval_step(
    iv: &sqlparser::ast::Interval,
    schema: &Schema,
    row: &[Value],
) -> Result<Option<crate::interval::Step>> {
    use crate::interval::Compound;
    if let Some(unit) = iv.leading_field.as_ref().and_then(Compound::of_field) {
        // A compound unit reads its value as text: `0x313a32 MINUTE_SECOND`
        // is `'1:2'`.
        return unit.step(&eval_row(&iv.value, schema, row)?);
    }
    let unit = iv
        .leading_field
        .as_ref()
        .map(|u| u.to_string())
        .unwrap_or_else(|| "DAY".into());
    crate::interval::single_step(&unit, &interval_amount(&iv.value, schema, row)?)
}

/// The step of an interval that names no column: a window frame's distance.
pub(crate) fn constant_interval_step(
    interval: &sqlparser::ast::Interval,
) -> Result<Option<crate::interval::Step>> {
    interval_step(interval, &Schema::new(Vec::new()), &[])
}

/// The date, datetime or time `base` moved by `step` (see [`apply_interval`]).
pub(crate) fn moved(base: Value, step: crate::interval::Step) -> Result<Value> {
    apply_interval(base, step)
}

/// The amount `expr` of a single-unit interval, of `ADDDATE(d, n)` or of
/// `TIMESTAMPADD(unit, n, d)`, as MySQL reads it. A hex literal (`0x10`,
/// `X'10'`) is the number its bytes make, as `Item_hex_string::val_int`
/// reads it: the last eight bytes when there are more, with warning 1292.
/// It was its bytes, read as text, so `INTERVAL 0x10 DAY` moved nothing.
/// `-0x10` is that number negated. Anything else is evaluated.
fn interval_amount(expr: &Expr, schema: &Schema, row: &[Value]) -> Result<Value> {
    match expr {
        Expr::Nested(e) => interval_amount(e, schema, row),
        Expr::Value(SqlValue::HexStringLiteral(hex)) => match hex_literal_number(hex)? {
            Some(n) => Ok(Value::UInt(n)),
            None => eval_row(expr, schema, row),
        },
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr: inner,
        } if is_hex_literal(inner) => match interval_amount(inner, schema, row)? {
            Value::UInt(n) if i64::try_from(n).is_ok() => Ok(Value::Int(-(n as i64))),
            _ => eval_row(expr, schema, row),
        },
        _ => eval_row(expr, schema, row),
    }
}

/// Whether `expr` is a hex literal, in parentheses or not.
fn is_hex_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Nested(e) => is_hex_literal(e),
        e => matches!(e, Expr::Value(SqlValue::HexStringLiteral(_))),
    }
}

/// The unsigned number of a hex literal's digits `hex` (an odd count has a
/// leading zero). Leading zero bytes count for nothing; more than eight
/// bytes after them are no number, 0 with warning 1292, as in MySQL:
/// `INTERVAL 0x010000000000000010 DAY` moves nothing. `None` for a digit
/// that is not hex.
pub(crate) fn hex_literal_number(hex: &str) -> Result<Option<u64>> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let padded = if hex.len() % 2 == 1 {
        format!("0{hex}")
    } else {
        hex.to_owned()
    };
    let mut significant = padded.as_str();
    while let Some(rest) = significant.strip_prefix("00") {
        significant = rest;
    }
    if significant.len() > 16 {
        crate::diag::warn_or_fail(1292, || {
            format!(
                "Truncated incorrect BINARY value: 'x'{}''",
                padded.to_ascii_lowercase()
            )
        })?;
        return Ok(Some(0));
    }
    Ok(u64::from_str_radix(
        if significant.is_empty() {
            "0"
        } else {
            significant
        },
        16,
    )
    .ok())
}

/// The start of today in microseconds: the date a TIME is on when MySQL
/// reads it as a DATETIME. It is the statement's date in the session time
/// zone, as `CURDATE()` gives it (see [`crate::diag::Diagnostics::set_today`]);
/// outside a statement, today's date in UTC.
pub(crate) fn today_micros() -> i64 {
    crate::diag::today().unwrap_or_else(|| now_micros().div_euclid(86_400_000_000) * 86_400_000_000)
}

/// Add an interval's step to a date, datetime or time value.
///
/// A TIME moved by a time unit (`HOUR` ... `MICROSECOND`, `HOUR_MINUTE`, ...)
/// is a TIME, NULL past ±838:59:59 with warning 1441 (`time field
/// overflow`); by any other unit it is a DATETIME, today at that time, as in
/// MySQL. A DATE stays a DATE for a date unit and is a DATETIME otherwise.
///
/// `n` is an `i128` and the sum is worked in `i128`: an interval as large as
/// `i64` overflowed the multiplication (`INTERVAL 9223372036854775807 SECOND`)
/// and the panic took the connection, or the server in a release build. A
/// result outside years 0000-9999 is NULL, as in MySQL, with warning 1441
/// ("Datetime function: datetime field overflow") -- or that error in a
/// strict INSERT or UPDATE; it was a date like `10000-01-01`.
fn apply_interval(base: Value, step: crate::interval::Step) -> Result<Value> {
    use crate::interval::UnitKind;
    let overflow = || -> Result<Value> {
        crate::diag::warn_or_fail(1441, || "Datetime function: datetime field overflow".into())?;
        Ok(Value::Null)
    };
    let (n, unit) = (step.n, step.unit);
    let (micros, was_date) = match &base {
        Value::Date(d) => (*d as i64 * 86_400_000_000, true),
        Value::DateTime(m) => (*m, false),
        Value::Time(t) if step.kind == UnitKind::Time => {
            let total = step.micros().map(|step| i128::from(*t) + step);
            return match total {
                Some(total) if total.abs() <= i128::from(elyra_core::datetime::TIME_MAX_MICROS) => {
                    Ok(Value::Time(total as i64))
                }
                _ => {
                    crate::diag::warn_or_fail(1441, || {
                        "Datetime function: time field overflow".into()
                    })?;
                    Ok(Value::Null)
                }
            };
        }
        Value::Time(t) => (today_micros() + t, false),
        Value::Null => return Ok(Value::Null),
        // A string operand behaves as a DATE when it has no time part and as a
        // DATETIME when it does (MySQL infers the result type this way, so
        // `DATE_ADD('2024-01-31', INTERVAL 1 MONTH)` returns a DATE).
        _ => match arg_datetime(&base, false)? {
            Some(read) => (read.micros, !read.has_time),
            None => return Ok(Value::Null),
        },
    };
    const DAY: i128 = 86_400_000_000;
    let time_unit = step.kind != UnitKind::Date;
    if let Some(step) = step.micros() {
        // Counted in MySQL's day numbers, as MySQL counts it: a result
        // before day 0 overflows, and one in year 0 is `0000-00-00`, its
        // time kept.
        let days = micros.div_euclid(86_400_000_000);
        // From 0000-03-01 on, MySQL's day number is the proleptic count.
        let day_number = if days >= 60 - EPOCH_DAY_NUMBER {
            days + EPOCH_DAY_NUMBER
        } else {
            let (y, m, d) = elyra_core::datetime::civil_from_days(days);
            mysql_day_number(y, m, d)
        };
        let start = i128::from(day_number) * DAY + i128::from(micros.rem_euclid(86_400_000_000));
        let total = start + step;
        // Day 0 through 9999-12-31, checked before narrowing to `i64`.
        if !(0..3_652_425 * DAY).contains(&total) {
            return overflow();
        }
        let total = total as i64;
        let day_number = total / 86_400_000_000;
        let time = total % 86_400_000_000;
        let date = was_date && !time_unit;
        if day_number <= 365 {
            return Ok(Value::Text(if date {
                "0000-00-00".into()
            } else {
                format!("0000-00-00 {}", elyra_core::datetime::format_time(time))
            }));
        }
        let micros = (day_number as i64 - EPOCH_DAY_NUMBER) * 86_400_000_000 + time;
        return Ok(if date {
            Value::Date(micros.div_euclid(86_400_000_000) as i32)
        } else {
            Value::DateTime(micros)
        });
    }
    let result = match unit {
        "MONTH" => add_months(micros, n),
        "QUARTER" => add_months(micros, n * 3),
        "YEAR" => add_months(micros, n * 12),
        _ => return Ok(Value::Null),
    };
    // Years 0000 through 9999, checked on the `i128` sum before it is
    // narrowed, so nothing wraps back into range.
    let first = i128::from(elyra_core::datetime::days_from_civil(0, 1, 1)) * DAY;
    let end = i128::from(elyra_core::datetime::days_from_civil(10_000, 1, 1)) * DAY;
    let micros = match i64::try_from(result) {
        Ok(m) if (first..end).contains(&result) => m,
        _ => return overflow(),
    };
    Ok(if was_date && !time_unit {
        Value::Date(micros.div_euclid(86_400_000_000) as i32)
    } else {
        Value::DateTime(micros)
    })
}

fn gen_uuid() -> String {
    let mut b = [0u8; 16];
    fill_random(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

pub(crate) fn function_arg_exprs(f: &sqlparser::ast::Function) -> Result<Vec<&Expr>> {
    use sqlparser::ast::{FunctionArg, FunctionArgExpr, FunctionArguments};
    let list = match &f.args {
        FunctionArguments::List(list) => list,
        FunctionArguments::None => return Ok(Vec::new()),
        FunctionArguments::Subquery(_) => {
            return Err(Error::Unsupported("subquery function argument".into()))
        }
    };
    let mut out = Vec::new();
    for a in &list.args {
        match a {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => out.push(e),
            _ => return Err(Error::Unsupported("unsupported function argument".into())),
        }
    }
    Ok(out)
}

/// Coerce a value to a vector: a `VECTOR` value, or a `'[..]'` text literal.
fn to_vector(v: &Value) -> Result<Vec<f32>> {
    match v {
        Value::Vector(x) => Ok(x.clone()),
        Value::Text(s) => {
            let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
            inner
                .split(',')
                .filter(|t| !t.trim().is_empty())
                .map(|t| {
                    t.trim()
                        .parse::<f32>()
                        .map_err(|_| Error::Vector(format!("bad vector element: {t}")))
                })
                .collect()
        }
        other => Err(Error::Vector(format!("value is not a vector: {other:?}"))),
    }
}

fn qualifier_matches_parts(qualifier: &[String], reference: &[sqlparser::ast::Ident]) -> bool {
    reference.len() <= qualifier.len()
        && qualifier[qualifier.len() - reference.len()..]
            .iter()
            .zip(reference)
            .all(|(stored, requested)| stored == &requested.value)
}

fn column_name(column: &elyra_core::ColumnDef) -> &str {
    if column.qualifier.is_empty() {
        return &column.name;
    }
    let qualifier_len = column.qualifier.iter().map(String::len).sum::<usize>()
        + column.qualifier.len().saturating_sub(1);
    column.name.get(qualifier_len + 1..).unwrap_or(&column.name)
}

/// [`resolve_index`] for an already-split qualified reference (`t.col` arrives
/// as parts). Same exact/qualified-suffix/bare rule, but it does not allocate: evaluating a
/// qualified column per row used to build a `String` for the joined name and
/// resolve it again for every row, which showed up in profiles of joins and
/// filters alike.
pub fn resolve_index_parts(parts: &[sqlparser::ast::Ident], schema: &Schema) -> Result<usize> {
    let Some(last) = parts.last() else {
        return Err(Error::Catalog(
            CatalogError::UnknownColumn,
            "unknown column".into(),
        ));
    };
    if parts.len() >= 2 {
        let has_qualified_columns = schema
            .columns
            .iter()
            .any(|column| !column.qualifier.is_empty());
        let hits = schema
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| {
                if has_qualified_columns {
                    !column.qualifier.is_empty()
                        && identifier_eq(column_name(column), &last.value)
                        && qualifier_matches_parts(&column.qualifier, &parts[..parts.len() - 1])
                } else {
                    identifier_eq(&column.name, &last.value)
                }
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        match hits.as_slice() {
            [index] => return Ok(*index),
            [] if has_qualified_columns => {
                return Err(Error::Catalog(
                    CatalogError::UnknownColumn,
                    format!("unknown column: {}", dotted(parts)),
                ))
            }
            [] => {}
            _ => return Err(Error::Query(format!("ambiguous column: {}", dotted(parts)))),
        }
    }
    let mut hit = None;
    let mut n = 0usize;
    for (i, c) in schema.columns.iter().enumerate() {
        let name = if c.qualifier.is_empty() {
            c.name.as_str()
        } else {
            column_name(c)
        };
        if !schema.is_hidden_from_unqualified(i) && identifier_eq(name, &last.value) {
            n += 1;
            hit = Some(i);
        }
    }
    match (n, hit) {
        (1, Some(i)) => Ok(i),
        (0, _) => Err(Error::Catalog(
            CatalogError::UnknownColumn,
            format!("unknown column: {}", dotted(parts)),
        )),
        _ => Err(Error::Query(format!("ambiguous column: {}", dotted(parts)))),
    }
}

/// The dotted form of a qualified reference, for error messages only.
pub(crate) fn dotted(parts: &[sqlparser::ast::Ident]) -> String {
    parts
        .iter()
        .map(|i| i.value.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

/// Resolve a single identifier to an index. Qualified references must use
/// [`resolve_index_parts`] so quoted dots remain identifier data rather than
/// being mistaken for component separators.
pub fn resolve_index(name: &str, schema: &Schema) -> Result<usize> {
    resolve_bare(name, schema).1
}

/// The column index a bare identifier evaluates to, or `None` when `eval_row`
/// would do something else with it: a niladic function such as
/// `CURRENT_TIMESTAMP` (when no column's stored name matches), or an error
/// (unknown, ambiguous). For compiling expressions (`crate::cexpr`).
pub(crate) fn bare_column(name: &str, schema: &Schema) -> Option<usize> {
    let (raw_hit, found) = resolve_bare(name, schema);
    if !raw_hit && niladic_fn(name).is_some() {
        return None;
    }
    found.ok()
}

/// The resolution rule for an unqualified name, in one pass without allocating:
/// `(any column's stored name matches, the unique visible column it names)`.
/// A column matches on its unqualified name, skipping columns hidden from
/// unqualified references; none is "unknown", more than one "ambiguous".
fn resolve_bare(name: &str, schema: &Schema) -> (bool, Result<usize>) {
    let mut raw_hit = false;
    let mut found: Option<usize> = None;
    let mut ambiguous = false;
    for (index, column) in schema.columns.iter().enumerate() {
        let raw = identifier_eq(&column.name, name);
        raw_hit |= raw;
        let short = column_name(column);
        // Unqualified columns' short name is the stored name: reuse the result.
        let eq = if short.len() == column.name.len() {
            raw
        } else {
            identifier_eq(short, name)
        };
        if eq && !schema.is_hidden_from_unqualified(index) {
            if found.is_some() {
                ambiguous = true;
            } else {
                found = Some(index);
            }
        }
    }
    let result = match (found, ambiguous) {
        (Some(_), true) => Err(Error::Query(format!("ambiguous column: {name}"))),
        (Some(index), false) => Ok(index),
        (None, _) => Err(Error::Catalog(
            CatalogError::UnknownColumn,
            format!("unknown column: {name}"),
        )),
    };
    (raw_hit, result)
}

fn literal(v: &SqlValue) -> Result<Value> {
    crate::eval::literal(v)
}

/// The constant `value` (of expression `constant`) as compared with `column`,
/// whose value is `column_value`. MySQL compares an integer column with a
/// constant as integers when the constant converts to one without loss --
/// `cust = '9007199254740993'`, `cust = 9007199254740992e0`, `cust IN
/// ('...')` -- where the general rule would compare them as `f64` and match
/// the neighbouring integers above 2^53. Any other pair is left alone: two
/// constants, or a column against another column, follow the general rule.
/// A comparison, as `eval_row` evaluates one: out of line, so the
/// interpreter's own frame -- one for each level of a deep expression --
/// stays small.
#[inline(never)]
fn eval_comparison(
    left: &Expr,
    op: &BinaryOperator,
    right: &Expr,
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    // MySQL reads a comparison's operands in turn and stops at a NULL, so
    // the other is not read -- nor raises a warning, or in a strict write
    // fails, on its value. A DATE or DATETIME column is read first
    // wherever it stands.
    let null_stops = !matches!(op, BinaryOperator::Spaceship);
    let (l, r) = if null_stops && comparison_reads_right_first(left, right, schema) {
        let r = eval_operand(right, op, left, schema, row)?;
        if r.is_null() {
            return Ok(Value::Null);
        }
        (eval_operand(left, op, right, schema, row)?, r)
    } else {
        let l = eval_operand(left, op, right, schema, row)?;
        if null_stops && l.is_null() {
            return Ok(Value::Null);
        }
        (l, eval_operand(right, op, left, schema, row)?)
    };
    let (l, r) = comparison_operands(left, l, right, r, schema)?;
    if !compared_with_constant(left, &l, right, &r)? {
        return binary(l, op, || Ok(r), || cmp_collation(left, right, schema));
    }
    // Checked: compared without reading the constant again.
    COMPARISON_CHECKED.with(|checked| checked.set(true));
    let answer = binary(l, op, || Ok(r), || cmp_collation(left, right, schema));
    COMPARISON_CHECKED.with(|checked| checked.set(false));
    answer
}

/// The values `l` and `r` of a comparison's operands as MySQL compares them,
/// by what the operands are.
#[inline]
fn comparison_operands(
    left: &Expr,
    l: Value,
    right: &Expr,
    r: Value,
    schema: &Schema,
) -> Result<(Value, Value)> {
    let l = member_number(left, l, &r, schema);
    let r = member_number(right, r, &l, schema);
    let l = interval_text_against_text(left, l, &r, schema);
    let r = interval_text_against_text(right, r, &l, schema);
    // COALESCE, IFNULL, GREATEST and LEAST give a string MySQL reads as a
    // number without a warning.
    let l = quiet_number(left, l, &r);
    let r = quiet_number(right, r, &l);
    temporal_against_constant(left, &l, right, &r)?;
    temporal_against_constant(right, &r, left, &l)?;
    let r = against_date_column(left, &l, right, r);
    let l = against_date_column(right, &r, left, l);
    let r = against_integer_column(left, &l, right, r);
    let l = against_integer_column(right, &r, left, l);
    let l = bool_column_as_number(left, l, &r);
    let r = bool_column_as_number(right, r, &l);
    Ok((l, r))
}

/// How the row of `args`' first half and that of its second half compare: -1,
/// 0 or 1 by the first columns that are not equal, or NULL where a NULL comes
/// before them (see [`crate::rowcmp`]). Each operand is read at most once.
#[inline(never)]
fn eval_row_order(args: &[&Expr], schema: &Schema, row: &[Value]) -> Result<Value> {
    let (lefts, rights) = args.split_at(args.len() / 2);
    for (left, right) in lefts.iter().zip(rights) {
        let l = eval_row(left, schema, row)?;
        if l.is_null() {
            return Ok(Value::Null);
        }
        let r = eval_row(right, schema, row)?;
        let (l, r) = comparison_operands(left, l, right, r, schema)?;
        let checked = compared_with_constant(left, &l, right, &r)?;
        let collation = || cmp_collation(left, right, schema);
        COMPARISON_CHECKED.with(|c| c.set(checked));
        let equal = binary(l.clone(), &BinaryOperator::Eq, || Ok(r.clone()), collation);
        // The first comparison has given the conversions' warnings.
        COMPARISON_CHECKED.with(|c| c.set(true));
        let less = match &equal {
            Ok(v) if !v.is_null() && !truthy(v) => {
                binary(l, &BinaryOperator::Lt, || Ok(r), collation)
            }
            _ => Ok(Value::Null),
        };
        COMPARISON_CHECKED.with(|c| c.set(false));
        let equal = equal?;
        if equal.is_null() {
            return Ok(Value::Null);
        }
        if !truthy(&equal) {
            let less = less?;
            return Ok(match less.is_null() {
                true => Value::Null,
                false => Value::Int(if truthy(&less) { -1 } else { 1 }),
            });
        }
    }
    Ok(Value::Int(0))
}

/// `x op ANY (values)`, or `ALL`: `args` are `x` and the values (see
/// [`crate::rowcmp`]). Of no values, ANY is false and ALL true, whatever `x`
/// is; otherwise it is NULL where a NULL leaves it open.
#[inline(never)]
fn eval_quantified(
    op: &BinaryOperator,
    all: bool,
    args: &[&Expr],
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    let Some((left, values)) = args.split_first() else {
        return Ok(Value::Null);
    };
    let l = eval_row(left, schema, row)?;
    if values.is_empty() {
        return Ok(Value::Bool(all));
    }
    if l.is_null() {
        return Ok(Value::Null);
    }
    let mut unknown = false;
    for value in values {
        let r = eval_row(value, schema, row)?;
        if r.is_null() {
            unknown = true;
            continue;
        }
        let (l, r) = comparison_operands(left, l.clone(), value, r, schema)?;
        let checked = compared_with_constant(left, &l, value, &r)?;
        COMPARISON_CHECKED.with(|c| c.set(checked));
        let answer = binary(l, op, || Ok(r), || cmp_collation(left, value, schema));
        COMPARISON_CHECKED.with(|c| c.set(false));
        let answer = answer?;
        if answer.is_null() {
            unknown = true;
        } else if truthy(&answer) != all {
            return Ok(Value::Bool(!all));
        }
    }
    Ok(match unknown {
        true => Value::Null,
        false => Value::Bool(all),
    })
}

/// `AND`, `OR` and `XOR`, whose operands are conditions. Out of line, so the
/// interpreter's own frame stays small.
#[inline(never)]
fn eval_logical(
    left: &Expr,
    op: &BinaryOperator,
    right: &Expr,
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    let operand = |e: &Expr| Ok(number_of(eval_row(e, schema, row)?, e, schema));
    binary(operand(left)?, op, || operand(right), || Collation::Ci)
}

/// Arithmetic over a COALESCE, IFNULL, GREATEST or LEAST, whose string MySQL
/// reads as a number without a warning (see [`quiet_number`]), or over an
/// ENUM or SET column, which is its index (see [`member_number`]).
#[inline(never)]
fn eval_quiet_arithmetic(
    left: &Expr,
    op: &BinaryOperator,
    right: &Expr,
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    let number = Value::Int(0);
    let l = member_number(left, eval_row(left, schema, row)?, &number, schema);
    let r = member_number(right, eval_row(right, schema, row)?, &number, schema);
    let l = quiet_number(left, l, &number);
    let r = quiet_number(right, r, &number);
    arith(l, op, r)
}

/// The value of `e` for a reader of text (see
/// [`crate::hybrid::temporal_text`]).
#[inline(never)]
fn eval_as_text(e: &Expr, schema: &Schema, row: &[Value]) -> Result<Value> {
    let v = eval_row(e, schema, row)?;
    Ok(crate::hybrid::text_value(v, e, schema, row))
}

/// The functions that read a number they are given as an integer.
fn takes_integers(name: &str) -> bool {
    matches!(
        name,
        "hex"
            | "bin"
            | "oct"
            | "char"
            | "left"
            | "right"
            | "mid"
            | "substr"
            | "substring"
            | "repeat"
            | "space"
            | "elt"
            | "insert"
            | "lpad"
            | "rpad"
    )
}

/// `v`, the value of `e`, for a reader of integers. A DOUBLE is rounded there,
/// but MySQL cuts off the fraction of one a cast has made:
/// `HEX(CAST(1.7 AS DOUBLE))` is 1.
fn as_integer(v: Value, e: &Expr) -> Value {
    fn is_cast(e: &Expr) -> bool {
        match e {
            Expr::Nested(e) => is_cast(e),
            Expr::Cast { .. } | Expr::Convert { .. } => true,
            _ => false,
        }
    }
    match v {
        Value::Float(f) if is_cast(e) => Value::Float(f.trunc()),
        v => v,
    }
}

fn eval_integer(e: &Expr, schema: &Schema, row: &[Value]) -> Result<Value> {
    let v = number_of(eval_row(e, schema, row)?, e, schema);
    Ok(as_integer(v, e))
}

/// `e` as MySQL writes it in a warning: names in lower case, a negative
/// number as an operator before one.
fn written(e: &Expr) -> String {
    match e {
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => format!("-({})", written(expr)),
        Expr::Function(f) => {
            let args = function_arg_exprs(f).unwrap_or_default();
            let args: Vec<String> = args.into_iter().map(written).collect();
            format!("{}({})", f.name.to_string().to_lowercase(), args.join(","))
        }
        e => e.to_string(),
    }
}

/// The operand of a cast to `ty`: a DATETIME(3) cast to text has its three
/// digits.
#[inline(never)]
fn eval_operand_as(
    e: &Expr,
    ty: &sqlparser::ast::DataType,
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    use sqlparser::ast::DataType as D;
    if matches!(ty, D::Binary(_) | D::Varbinary(_)) {
        if let Some(bytes) = crate::charset::encoded(e, schema, row) {
            return bytes;
        }
    }
    let v = eval_row(e, schema, row)?;
    Ok(match ty {
        D::Binary(_) | D::Varbinary(_) => crate::hybrid::bit_text(v, e, schema, row),
        D::JSON => match crate::hybrid::bit_json(v, e, schema, row) {
            // Of the BIT; a cast of any other binary string is refused.
            Value::Bytes(bytes) if crate::hybrid::is_bit(e, schema) => Value::Json(
                elyra_core::json::Json::opaque(&bytes, elyra_core::json::BIT).to_json_string(),
            ),
            v => v,
        },
        ty if crate::hybrid::is_text_type(ty) => crate::hybrid::text_value(v, e, schema, row),
        ty if crate::hybrid::is_number_type(ty) => number_of(v, e, schema),
        _ => v,
    })
}

/// `v`, which the branch `from` of a `CASE` gave, as a value of the type its
/// branches share. Out of line, so the interpreter's own frame stays small.
#[inline(never)]
fn unify_case(
    v: Value,
    from: &Expr,
    results: &[Expr],
    else_result: Option<&Expr>,
    schema: &Schema,
) -> Value {
    if crate::hybrid::is_settled(&v, from, results.iter().chain(else_result), schema) {
        return v;
    }
    let branches: Vec<&Expr> = results.iter().chain(else_result).collect();
    crate::hybrid::unify_branch(v, from, &branches, schema)
}

/// The arithmetic operators, which read their operands as numbers.
pub(crate) fn is_arithmetic(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Plus
            | BinaryOperator::Minus
            | BinaryOperator::Multiply
            | BinaryOperator::Divide
            | BinaryOperator::Modulo
            | BinaryOperator::MyIntegerDivide
    )
}

/// A function MySQL computes as a "hybrid" of its arguments' types --
/// COALESCE, IFNULL, GREATEST, LEAST -- whose string result it reads as a
/// number without a warning: `COALESCE('1x') + 1` is 2 with none, where
/// `CONCAT('1x') + 1` warns.
pub(crate) fn is_quiet_string_function(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => is_quiet_string_function(inner),
        Expr::Function(f) => {
            let name = f.name.to_string();
            ["coalesce", "ifnull", "greatest", "least", "any_value"]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n))
        }
        _ => false,
    }
}

/// `value`, of `e`, read as the number MySQL reads it as without a
/// warning, where `e` is such a function and `other` a number it is
/// computed or compared with. Unchanged otherwise.
pub(crate) fn quiet_number(e: &Expr, value: Value, other: &Value) -> Value {
    let numeric = matches!(
        other,
        Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::Decimal(..) | Value::Bool(_)
    );
    match value {
        Value::Text(_) if numeric && is_quiet_string_function(e) => {
            value.as_mysql_f64().map_or(Value::Null, Value::Float)
        }
        value => value,
    }
}

/// Whether a comparison reads its right operand first: a DATE or DATETIME
/// column against anything but a column, which MySQL reads first (a NULL
/// there and `DATE('garbage')` on the left is not read).
fn comparison_reads_right_first(left: &Expr, right: &Expr, schema: &Schema) -> bool {
    !is_column_ref(left) && is_temporal_column(right, schema)
}

/// The column `e` names, if it is a column reference.
pub(crate) fn column_of<'a>(e: &Expr, schema: &'a Schema) -> Option<&'a elyra_core::ColumnDef> {
    let index = match e {
        Expr::Identifier(identifier) => {
            resolve_index_parts(std::slice::from_ref(identifier), schema)
        }
        Expr::CompoundIdentifier(parts) => resolve_index_parts(parts, schema),
        Expr::Nested(inner) => return column_of(inner, schema),
        _ => return None,
    };
    index.ok().and_then(|i| schema.columns.get(i))
}

pub(crate) fn is_temporal_column(e: &Expr, schema: &Schema) -> bool {
    column_of(e, schema).is_some_and(|c| {
        matches!(
            c.ty,
            elyra_core::ColumnType::Date | elyra_core::ColumnType::DateTime
        )
    })
}

/// Whether `e` is an interval MySQL types as text (see [`is_interval_text`])
/// over rows of `schema`.
pub(crate) fn is_interval_text_in(e: &Expr, schema: &Schema) -> bool {
    is_interval_text(e, &|arg| column_of(arg, schema).cloned())
}

/// The value `v` of `e`, an interval MySQL types as text (see
/// [`is_interval_text`]), where it meets text (`other`): its text, which
/// MySQL compares as text. `'2024-02-01 00:00:00' + INTERVAL 0 DAY` is not
/// `'2024-02-01'`, and a date compared the two equal.
fn interval_text_against_text(e: &Expr, v: Value, other: &Value, schema: &Schema) -> Value {
    if !matches!(other, Value::Text(_))
        || !matches!(v, Value::Date(_) | Value::DateTime(_))
        || !is_interval_text_in(e, schema)
    {
        return v;
    }
    match v.to_wire_string() {
        Some(text) => Value::Text(text),
        None => v,
    }
}

/// Whether the ORDER BY key `e` sorts by an interval's text: an interval
/// MySQL types as text, or a column of one. MySQL sorts it as its text:
/// `'2024-02-01 00:00:00' + INTERVAL 0 DAY` after `'2024-2-1' + INTERVAL 0
/// DAY`, which is `2024-02-01`. As dates the two tied. Decided once per key,
/// before the rows: a name lookup per row slowed every sort on a date.
pub(crate) fn is_interval_text_key(e: &Expr, schema: &Schema) -> bool {
    is_interval_text_in(e, schema)
        || (is_column_ref(e)
            && column_of(e, schema).is_some_and(|c| {
                c.ty == elyra_core::ColumnType::Text && c.result_metadata.interval_text.is_some()
            }))
}

/// What a sort key's value is sorted as, where not as it is.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum KeyForm {
    AsIs,
    /// The text of an interval ([`is_interval_text_key`]).
    Text,
    /// The number of an ENUM's or SET's value: a column of one is sorted in
    /// the order its members were declared in.
    Number(elyra_core::Members),
}

impl KeyForm {
    /// That of a result's column.
    pub(crate) fn of_column(column: &elyra_core::ColumnDef) -> KeyForm {
        let about = &column.result_metadata;
        match about.members {
            Some(members) => KeyForm::Number(members),
            None if column.ty == elyra_core::ColumnType::Text && about.interval_text.is_some() => {
                KeyForm::Text
            }
            None => KeyForm::AsIs,
        }
    }

    pub(crate) fn of(e: &Expr, schema: &Schema) -> KeyForm {
        if is_interval_text_key(e, schema) {
            return KeyForm::Text;
        }
        let mut e = e;
        while let Expr::Nested(inner) = e {
            e = inner;
        }
        let column = is_column_ref(e).then(|| column_of(e, schema)).flatten();
        match column.and_then(|c| c.result_metadata.members) {
            Some(members) => KeyForm::Number(members),
            None => KeyForm::AsIs,
        }
    }

    /// The key `v` in this form.
    #[inline]
    pub(crate) fn apply(self, v: Value) -> Value {
        match (self, &v) {
            (KeyForm::Text, Value::Date(_) | Value::DateTime(_)) => match v.to_wire_string() {
                Some(wire) => Value::Text(wire),
                None => v,
            },
            (KeyForm::Number(members), Value::Text(text)) => match members.number(text) {
                Some(n) => Value::UInt(n),
                None => v,
            },
            _ => v,
        }
    }
}

/// The [`KeyForm`] of each of `order`'s keys, or `None` when all are sorted as
/// they are, so a sort over ordinary keys does no more per row.
pub(crate) fn key_forms<'a>(
    order: impl IntoIterator<Item = &'a Expr>,
    schema: &Schema,
) -> Option<Vec<KeyForm>> {
    let keys: Vec<KeyForm> = order.into_iter().map(|e| KeyForm::of(e, schema)).collect();
    keys.iter()
        .any(|form| *form != KeyForm::AsIs)
        .then_some(keys)
}

/// The `at`th sort key `v`, in the form [`key_forms`] gave it.
#[inline]
pub(crate) fn sort_key(forms: Option<&[KeyForm]>, at: usize, v: Value) -> Value {
    match forms {
        Some(forms) => forms[at].apply(v),
        None => v,
    }
}

/// Whether `e` is an ENUM or SET column, or one of an interval's text that
/// is still the interval (see [`member_number`]).
pub(crate) fn is_member_column(e: &Expr, schema: &Schema) -> bool {
    is_column_ref(e)
        && column_of(e, schema).is_some_and(|c| {
            c.result_metadata.members.is_some()
                || c.result_metadata.interval_text == Some(elyra_core::IntervalText::Item)
        })
}

fn is_number(v: &Value) -> bool {
    matches!(
        v,
        Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::Decimal(..) | Value::Bool(_)
    )
}

/// `v`, of `e`, where a number is read: that of an ENUM's or SET's value.
#[inline]
pub(crate) fn number_of(v: Value, e: &Expr, schema: &Schema) -> Value {
    match v {
        Value::Text(_) => member_number(e, v, &Value::Int(0), schema),
        v => v,
    }
}

/// An ENUM or SET column's value (`v`, of `e`) where it meets a number
/// (`other`): the number MySQL computes with -- an ENUM's position, a SET's
/// bits -- not its text read as one. `WHERE e = 1` is the first member. An
/// interval's text that is still the interval is its date or datetime.
fn member_number(e: &Expr, v: Value, other: &Value, schema: &Schema) -> Value {
    let Value::Text(text) = &v else {
        return v;
    };
    if !is_number(other) || !is_column_ref(e) {
        return v;
    }
    let Some(column) = column_of(e, schema) else {
        return v;
    };
    // A derived table's or a view's interval over text, which MySQL merges
    // into the query: its value is still the date, and `x + 0` is
    // `20240201`, as `(v + INTERVAL 1 DAY) + 0` is.
    if column.result_metadata.interval_text == Some(elyra_core::IntervalText::Item) {
        let date = (text.len() == 10)
            .then(|| elyra_core::datetime::parse_date(text).map(Value::Date))
            .flatten()
            .or_else(|| elyra_core::datetime::parse_datetime(text).map(Value::DateTime));
        return date.unwrap_or(v);
    }
    match column
        .result_metadata
        .members
        .and_then(|members| members.number(text))
    {
        // A DOUBLE, as in MySQL: `e + 1` is one.
        Some(n) => Value::Float(n as f64),
        None => v,
    }
}

/// A DATE or DATETIME (`value`, of `expr`) compared with a constant string
/// (`constant`): MySQL's 1292, and 1525 for one that is no date (see
/// [`crate::convert::check_temporal_constant`]).
fn temporal_against_constant(
    expr: &Expr,
    value: &Value,
    constant_expr: &Expr,
    constant: &Value,
) -> Result<()> {
    let datetime = match value {
        Value::Date(_) => false,
        Value::DateTime(_) => true,
        _ => return Ok(()),
    };
    if !is_constant(constant_expr) {
        return Ok(());
    }
    // An aggregate HAVING compares is a column of the engine's own, named
    // from `\u{1}`: no column to MySQL.
    let column = match expr {
        Expr::Identifier(ident) => Some(ident.value.as_str()),
        Expr::CompoundIdentifier(parts) => parts.last().map(|p| p.value.as_str()),
        _ => None,
    }
    .filter(|name| !name.starts_with('\u{1}'));
    // Read once a statement, as MySQL reads a constant when it plans one.
    let first = || first_read(constant_expr, constant);
    match constant {
        Value::Text(text) => {
            use crate::convert::TemporalConstant;
            if crate::convert::temporal_constant(text) == TemporalConstant::Invalid || first() {
                crate::convert::check_temporal_constant(text, datetime, column)?;
            }
            Ok(())
        }
        // A number that is no date (`d = 20241301`): 1292, and compared as
        // it is. The number 0 is the zero date, without one.
        Value::Int(_) | Value::UInt(_) | Value::Decimal(..) | Value::Float(_) => {
            let Some(column) = column else {
                return Ok(());
            };
            let zero = constant
                .temporal_parts()
                .is_some_and(|(_, whole, _)| whole == 0);
            if constant.read_datetime().is_some() || zero || !first() {
                return Ok(());
            }
            let kind = if datetime { "datetime" } else { "date" };
            let text = sql_number_text(constant);
            crate::diag::warn_or_fail(1292, || {
                format!("Incorrect {kind} value: '{text}' for column '{column}' at row 1")
            })
        }
        _ => Ok(()),
    }
}

/// A constant number (`value`, of `constant`) compared with a DATE or
/// DATETIME column (`column_value`, of `column`), as the date the column
/// compares it as (see [`number_as_date`]): `d = 20240229` is midnight of that
/// day, where the two numbers, `20240229000000` and `20240229`, are far apart.
/// Any other operand keeps its value: `MAX(d)` and `CAST(d AS DATETIME)`
/// compare as numbers in MySQL too.
#[inline]
pub(crate) fn against_date_column(
    column: &Expr,
    column_value: &Value,
    constant: &Expr,
    value: Value,
) -> Value {
    let datetime = match column_value {
        Value::Date(_) => false,
        Value::DateTime(_) => true,
        _ => return value,
    };
    if is_number(&value) && names_column(column) && is_constant_number(constant) {
        number_as_date(value, datetime)
    } else {
        value
    }
}

/// Whether the column `name` is one of the engine's own, for what an
/// expression or an aggregate gives (`HAVING MAX(d) = 20240229`): no column to
/// MySQL.
pub(crate) fn is_computed_column(name: &str) -> bool {
    name.starts_with("\u{1}having") || name.starts_with("__agg_")
}

/// Whether `e` is a column of MySQL's (see [`is_computed_column`]).
fn names_column(e: &Expr) -> bool {
    match e {
        Expr::Nested(e) => names_column(e),
        Expr::Identifier(id) => is_column_ref(e) && !is_computed_column(&id.value),
        Expr::CompoundIdentifier(parts) => {
            is_column_ref(e) && parts.last().is_some_and(|p| !is_computed_column(&p.value))
        }
        _ => false,
    }
}

/// Whether every item of an IN list is a number a date column compares as a
/// date: with one that is not (`5`, a string, NULL) MySQL leaves them all as
/// they are, and compares numbers.
pub(crate) fn are_date_numbers(list: &[Expr], schema: &Schema) -> bool {
    list.iter().all(|item| {
        is_constant_number(item)
            && eval_row(item, schema, &[])
                .is_ok_and(|v| is_number(&v) && !is_number_apart_from_dates(&v))
    })
}

fn is_number_apart_from_dates(v: &Value) -> bool {
    v.read_datetime().is_none() && number_as_date(v.clone(), true) == *v
}

/// A constant, or arithmetic of constants (`20240228 + 1`).
pub(crate) fn is_constant_number(e: &Expr) -> bool {
    use BinaryOperator::{Divide, Minus, Modulo, Multiply, MyIntegerDivide, Plus};
    match e {
        Expr::Nested(e) => is_constant_number(e),
        Expr::BinaryOp {
            left,
            op: Plus | Minus | Multiply | Divide | Modulo | MyIntegerDivide,
            right,
        } => is_constant_number(left) && is_constant_number(right),
        e => is_constant(e),
    }
}

/// The number `value` as a DATE or DATETIME column compares it: the date it
/// writes (`YYYYMMDD`, `YYMMDD`, `YYYYMMDDHHMMSS`), a DATE without its time of
/// day. A day its month does not have (`20240230`) still has its place between
/// the dates; any other number stays one, and orders as such.
pub(crate) fn number_as_date(value: Value, datetime: bool) -> Value {
    const DAY: i64 = 86_400_000_000;
    if let Some(read) = value.read_datetime() {
        return match datetime {
            true => Value::DateTime(read.micros),
            false => i32::try_from(read.micros.div_euclid(DAY)).map_or(value, Value::Date),
        };
    }
    let Some((false, whole, _)) = value.temporal_parts() else {
        return value;
    };
    let (month, day) = (whole / 100 % 100, whole % 100);
    let year = match whole / 10_000 {
        year @ 0..=69 => year + 2000,
        year @ 70..=99 => year + 1900,
        year => year,
    };
    if !datetime
        || whole < 101
        || !(1000..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return value;
    }
    Value::UInt((year * 10_000 + month * 100 + day) * 1_000_000)
}

pub(crate) fn against_integer_column(
    column: &Expr,
    column_value: &Value,
    constant: &Expr,
    value: Value,
) -> Value {
    if matches!(column_value, Value::Int(_) | Value::UInt(_))
        && is_column_ref(column)
        && is_constant(constant)
    {
        int_constant(value)
    } else {
        value
    }
}

/// A BOOLEAN column's value compared with JSON, as MySQL compares it: a
/// BOOLEAN column is a TINYINT, so its `true` is the number 1, where the
/// literal `TRUE` (and a comparison's result) is JSON `true`.
pub(crate) fn bool_column_as_number(e: &Expr, v: Value, other: &Value) -> Value {
    match v {
        Value::Bool(b) if matches!(other, Value::Json(_)) && is_column_ref(e) => {
            Value::Int(i64::from(b))
        }
        v => v,
    }
}

/// The value of `e`, an operand of `op` beside `other`.
#[inline(always)]
fn eval_operand(
    e: &Expr,
    op: &BinaryOperator,
    other: &Expr,
    schema: &Schema,
    row: &[Value],
) -> Result<Value> {
    match e {
        Expr::Function(_) | Expr::Nested(_)
            if !matches!(op, BinaryOperator::And | BinaryOperator::Or) =>
        {
            crate::uservar::eval_beside(e, other, schema, row)
        }
        _ => eval_row(e, schema, row),
    }
}

pub(crate) fn is_column_ref(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => is_column_ref(inner),
        Expr::Identifier(id) => !id.value.starts_with('@'),
        Expr::CompoundIdentifier(parts) => parts.first().is_some_and(|p| !p.value.starts_with('@')),
        _ => false,
    }
}

/// Whether `e` is another value for each row: it calls a function of
/// [`is_random`], or has a variable that the statement assigns.
pub(crate) fn is_volatile(e: &Expr) -> bool {
    is_random(e) || crate::uservar::uses(e)
}

/// Whether `e` calls a function that MySQL calls again for every row.
pub(crate) fn is_random(e: &Expr) -> bool {
    const VOLATILE: [&str; 6] = [
        "rand",
        "uuid",
        "uuid_short",
        "random_bytes",
        "sleep",
        "benchmark",
    ];
    sqlparser::ast::visit_expressions(e, |e| match e {
        Expr::Function(f)
            if matches!(f.name.0.as_slice(), [name]
                if VOLATILE.iter().any(|v| name.value.eq_ignore_ascii_case(v))) =>
        {
            std::ops::ControlFlow::Break(())
        }
        _ => std::ops::ControlFlow::Continue(()),
    })
    .is_break()
}

/// A literal, possibly signed or parenthesised.
pub(crate) fn is_constant(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => is_constant(inner),
        Expr::Collate { .. } => read_value(e).is_some_and(is_constant),
        Expr::Value(v) => !matches!(v, SqlValue::Null | SqlValue::Placeholder(_)),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus | sqlparser::ast::UnaryOperator::Plus,
            expr,
        } => is_constant(expr),
        _ => false,
    }
}

/// A constant converted, without loss, to the integer an integer column
/// compares it as; unchanged when it does not convert. A string
/// converts only when it is exactly a number -- MySQL leaves `' 5'` and `'5x'`
/// to the `f64` comparison.
pub(crate) fn int_constant(value: Value) -> Value {
    match &value {
        Value::Text(s) => exact_number(s).unwrap_or(value),
        Value::Float(f)
            if f.is_finite()
                && f.fract() == 0.0
                && *f >= -9_223_372_036_854_775_808.0
                && *f < 18_446_744_073_709_551_616.0 =>
        {
            whole_number(*f as i128).unwrap_or(value)
        }
        _ => value,
    }
}

/// `[+-]digits[.zeros]` as an integer. A string with a non-zero fraction does
/// not convert to an integer without loss, so MySQL compares it as `f64`.
fn exact_number(s: &str) -> Option<Value> {
    let (negative, body) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !(fraction.is_empty() || digits(fraction)) {
        return None;
    }
    if !fraction.bytes().all(|b| b == b'0') {
        return None;
    }
    let v = whole.parse::<i128>().ok()?;
    whole_number(if negative { -v } else { v })
}

fn whole_number(v: i128) -> Option<Value> {
    i64::try_from(v)
        .map(Value::Int)
        .ok()
        .or_else(|| u64::try_from(v).ok().map(Value::UInt))
}

/// `l` compared with `r` under the collation of the operands they are the
/// values of. `collation`, which finds it from their expressions, is asked only
/// where it decides: not for numbers, dates and NULL, nor for two strings that
/// every collation orders alike, as most are.
pub(crate) fn compare_under(
    l: &Value,
    r: &Value,
    collation: impl FnOnce() -> Collation,
) -> Option<std::cmp::Ordering> {
    match (l, r) {
        (Value::Text(l), Value::Text(r)) => Some(text_order(l, r, collation)),
        _ => l.compare_coll(r, of_strings(l, r, collation)),
    }
}

/// [`compare_under`] as a comparison operator compares: a document with
/// another value as JSON.
fn compare_sql_under(
    l: &Value,
    r: &Value,
    collation: impl FnOnce() -> Collation,
) -> Option<std::cmp::Ordering> {
    match (l, r) {
        (Value::Text(l), Value::Text(r)) => Some(text_order(l, r, collation)),
        _ => l.compare_sql(r, of_strings(l, r, collation)),
    }
}

fn text_order(l: &str, r: &str, collation: impl FnOnce() -> Collation) -> std::cmp::Ordering {
    let folded = elyra_core::value::fold_cmp(l, r);
    let exact = l.cmp(r);
    // The collation is looked up only where it could matter. The others read
    // characters the default one does not, a no-break space for one, and
    // `utf8mb4_unicode_ci` no spaces at the end.
    let plain = || elyra_core::value::is_plain(l) && elyra_core::value::is_plain(r);
    if folded == exact && (exact.is_eq() || plain()) {
        return folded;
    }
    match collation() {
        Collation::Ci => folded,
        Collation::Bin => exact,
        coll => elyra_core::value::fold_cmp_coll(l, r, coll),
    }
}

/// The collation to compare two values under, which only strings have.
fn of_strings(l: &Value, r: &Value, collation: impl FnOnce() -> Collation) -> Collation {
    let string = |v: &Value| matches!(v, Value::Text(_) | Value::Json(_) | Value::Bytes(_));
    match string(l) && string(r) {
        true => collation(),
        false => Collation::Ci,
    }
}

#[allow(clippy::too_many_arguments)]
/// Apply a binary operator. `collation` gives the comparison collation of the
/// two operands; it is only called for comparisons, so the row evaluator derives
/// it from the operand expressions on demand while a compiled expression
/// (`crate::cexpr`) passes the one it computed once.
pub(crate) fn binary(
    l: Value,
    op: &BinaryOperator,
    eval_right: impl FnOnce() -> Result<Value>,
    collation: impl FnOnce() -> Collation,
) -> Result<Value> {
    use BinaryOperator::*;
    // Logical operators with MySQL three-valued logic: for AND, FALSE dominates
    // and the result is NULL only when no operand is FALSE and at least one is
    // NULL; symmetrically for OR with TRUE. (`truthy` alone would fold NULL to
    // FALSE, making `NULL AND 1` wrongly 0 instead of NULL.)
    match op {
        And => {
            if matches!(bool3(&l), Some(false)) {
                return Ok(Value::Bool(false)); // short-circuit
            }
            let r = eval_right()?;
            return Ok(match (bool3(&l), bool3(&r)) {
                (_, Some(false)) => Value::Bool(false),
                (Some(true), Some(true)) => Value::Bool(true),
                _ => Value::Null,
            });
        }
        Or => {
            if matches!(bool3(&l), Some(true)) {
                return Ok(Value::Bool(true)); // short-circuit
            }
            let r = eval_right()?;
            return Ok(match (bool3(&l), bool3(&r)) {
                (_, Some(true)) => Value::Bool(true),
                (Some(false), Some(false)) => Value::Bool(false),
                _ => Value::Null,
            });
        }
        // Logical XOR: true when exactly one side is true, NULL when either is
        // NULL. It was refused as unsupported.
        Xor => {
            let r = eval_right()?;
            return Ok(match (bool3(&l), bool3(&r)) {
                (Some(a), Some(b)) => Value::Bool(a != b),
                _ => Value::Null,
            });
        }
        // `<=>` null-safe equality: NULL<=>NULL is true, NULL<=>x is false.
        Spaceship => {
            let r = eval_right()?;
            return Ok(Value::Bool(match (l.is_null(), r.is_null()) {
                (true, true) => true,
                (true, false) | (false, true) => false,
                (false, false) => cmp(&l, &r, collation)?.map(|o| o.is_eq()).unwrap_or(false),
            }));
        }
        _ => {}
    }
    // A comparison stops at a NULL left operand: MySQL does not read the
    // right one (nor raise its warnings).
    if matches!(op, Eq | NotEq | Lt | LtEq | Gt | GtEq) && l.is_null() {
        return Ok(Value::Null);
    }
    let r = eval_right()?;
    // Three-valued logic: a comparison with a NULL operand is NULL (UNKNOWN).
    // In WHERE this is falsy (row excluded); in CHECK it passes; in SELECT it
    // shows NULL — all matching SQL semantics.
    if matches!(op, Eq | NotEq | Lt | LtEq | Gt | GtEq) && (l.is_null() || r.is_null()) {
        return Ok(Value::Null);
    }
    match op {
        Eq => Ok(Value::Bool(
            cmp(&l, &r, collation)?.map(|o| o.is_eq()).unwrap_or(false),
        )),
        NotEq => Ok(Value::Bool(
            cmp(&l, &r, collation)?.map(|o| o.is_ne()).unwrap_or(true),
        )),
        Lt => Ok(Value::Bool(
            cmp(&l, &r, collation)?.map(|o| o.is_lt()).unwrap_or(false),
        )),
        LtEq => Ok(Value::Bool(
            cmp(&l, &r, collation)?.map(|o| o.is_le()).unwrap_or(false),
        )),
        Gt => Ok(Value::Bool(
            cmp(&l, &r, collation)?.map(|o| o.is_gt()).unwrap_or(false),
        )),
        GtEq => Ok(Value::Bool(
            cmp(&l, &r, collation)?.map(|o| o.is_ge()).unwrap_or(false),
        )),
        Plus | Minus | Multiply | Divide | Modulo | MyIntegerDivide => arith(l, op, r),
        BitwiseAnd | BitwiseOr | BitwiseXor | PGBitwiseShiftLeft | PGBitwiseShiftRight => {
            crate::bits::binary(l, op, r)
        }
        // `||` under PIPES_AS_CONCAT: string concatenation, NULL if either side
        // is NULL, exactly like CONCAT(). The statement pre-pass rewrites `||`
        // to `OR` when the mode is off, so reaching here means the mode is on.
        StringConcat => match (wire(&l), wire(&r)) {
            (Some(a), Some(b)) => Ok(Value::Text(a + &b)),
            _ => Ok(Value::Null),
        },
        _ => Err(Error::Unsupported(format!("operator not supported: {op}"))),
    }
}

fn arith(l: Value, op: &BinaryOperator, r: Value) -> Result<Value> {
    use BinaryOperator::*;
    // A string read as a number up to where it stops being one raises 1292,
    // as in MySQL: `'2024x' + 0` is 2024 with a warning.
    // In a strict INSERT, UPDATE or DELETE it is that error, as in MySQL.
    for operand in [&l, &r] {
        match op {
            MyIntegerDivide => crate::convert::check_decimal(operand)?,
            _ => crate::convert::check_double(operand)?,
        }
    }
    // Arithmetic with a NULL operand is NULL (MySQL), never an error.
    if l.is_null() || r.is_null() {
        return Ok(Value::Null);
    }
    // A boolean *is* an integer in MySQL, so it must reach the exact integer
    // path below rather than falling through to the float one: `TRUE + 1` and
    // `(1 = 1) + 1` are 2, not 2.0. Comparisons and `!`/`NOT` all produce
    // Bool, so this covers every predicate used as a number.
    // A date or time is its number (`YYYYMMDD`, ...), as in MySQL: `d + 0`
    // is 20240115. It was refused with 1366.
    let as_int = |v: Value| match v {
        Value::Bool(b) => Value::Int(i64::from(b)),
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
            v.temporal_number().unwrap_or(Value::Null)
        }
        other => other,
    };
    let (l, r) = (as_int(l), as_int(r));
    // Division by zero is NULL, with warning 1365 under
    // `ERROR_FOR_DIVISION_BY_ZERO` (an error in a strict INSERT or UPDATE).
    if matches!(op, Divide | Modulo | MyIntegerDivide)
        && match &r {
            Value::Int(i) => *i == 0,
            Value::UInt(u) => *u == 0,
            Value::Float(f) => *f == 0.0,
            Value::Decimal(units, _) => *units == 0,
            other => num(other) == Some(0.0),
        }
    {
        crate::diag::division_by_zero()?;
        return Ok(Value::Null);
    }
    // `a DIV b`: integer division truncating toward zero; `/0` is NULL; overflow
    // (i64::MIN DIV -1) is out of range like MySQL.
    if matches!(op, MyIntegerDivide) {
        if let (Value::Int(a), Value::Int(b)) = (&l, &r) {
            if *b == 0 {
                return Ok(Value::Null);
            }
            return match a.checked_div(*b) {
                Some(v) => Ok(Value::Int(v)),
                None => Err(Error::ValueOutOfRange(format!(
                    "BIGINT value is out of range in '({a} DIV {b})'"
                ))),
            };
        }
        if let Some((a, b)) = unsigned_operands(&l, &r) {
            if b == 0 {
                return Ok(Value::Null);
            }
            return unsigned_result(a / b, a, "DIV", b);
        }
        let (Some(a), Some(b)) = (num(&l), num(&r)) else {
            return Err(Error::Type("arithmetic on non-numeric value".into()));
        };
        if b == 0.0 {
            return Ok(Value::Null);
        }
        return Ok(Value::Int((a / b).trunc() as i64));
    }
    // Exact DECIMAL arithmetic. Division routes here even for two integer
    // operands, because MySQL evaluates `/` in DECIMAL regardless: `10 / 3` is
    // 3.3333, not a DOUBLE. A float operand still falls through, since
    // `decimal_arith` declines anything it cannot represent exactly.
    if matches!(l, Value::Decimal(..)) || matches!(r, Value::Decimal(..)) || matches!(op, Divide) {
        if let Some(v) = decimal_arith(&l, op, &r)? {
            return Ok(v);
        }
    }
    // Exact unsigned 64-bit arithmetic when either operand is UInt and both are
    // integer-typed (MySQL: any unsigned operand makes the operation unsigned).
    // Division stays float (like signed integer `/`), which MySQL renders as a
    // decimal.
    //
    // The operation is exact in i128 and the result must fit BIGINT UNSIGNED,
    // or it is 1690: `CAST(0 AS UNSIGNED) - 1` is refused, not 2^64-1, while a
    // negative operand is fine when the result is not (`CAST(5 AS UNSIGNED) +
    // -1` is 4). A remainder takes its dividend's sign, as MySQL's does.
    if let Some((a, b)) = unsigned_operands(&l, &r) {
        let symbol = arith_symbol(op);
        match op {
            Plus => return unsigned_result(a + b, a, symbol, b),
            Minus => return unsigned_result(a - b, a, symbol, b),
            // u64::MAX squared is past i128 too; that is out of range all the same.
            Multiply => {
                return unsigned_result(a.checked_mul(b).unwrap_or(i128::MAX), a, symbol, b)
            }
            Modulo => {
                if b == 0 {
                    return Ok(Value::Null);
                }
                let rem = a % b;
                return Ok(match i64::try_from(rem) {
                    Ok(v) if v < 0 => Value::Int(v),
                    _ => Value::UInt(rem as u64),
                });
            }
            _ => {} // Divide -> fall through to float
        }
    }
    // Exact signed 64-bit integer arithmetic. MySQL raises an out-of-range error
    // (1690) on overflow rather than silently saturating or wrapping, and `x % 0`
    // is NULL. Division stays on the float path below (MySQL renders integer
    // division as a decimal, e.g. `5/2` -> 2.5000).
    if let (Value::Int(ai), Value::Int(bi)) = (&l, &r) {
        let (ai, bi) = (*ai, *bi);
        if !matches!(op, Divide) {
            let res = match op {
                Plus => ai.checked_add(bi),
                Minus => ai.checked_sub(bi),
                Multiply => ai.checked_mul(bi),
                Modulo => {
                    if bi == 0 {
                        return Ok(Value::Null);
                    }
                    // `i64::MIN % -1` overflows `checked_rem` but the true
                    // remainder is 0.
                    Some(ai.checked_rem(bi).unwrap_or(0))
                }
                _ => unreachable!(),
            };
            return match res {
                Some(v) => Ok(Value::Int(v)),
                None => Err(Error::ValueOutOfRange(format!(
                    "BIGINT value is out of range in '({ai} {} {bi})'",
                    arith_symbol(op)
                ))),
            };
        }
    }

    let (Some(a), Some(b)) = (num(&l), num(&r)) else {
        return Err(Error::Type("arithmetic on non-numeric value".into()));
    };
    let res = match op {
        Plus => a + b,
        Minus => a - b,
        Multiply => a * b,
        Divide => {
            if b == 0.0 {
                return Ok(Value::Null);
            }
            a / b
        }
        Modulo => {
            if b == 0.0 {
                return Ok(Value::Null);
            }
            a % b
        }
        _ => unreachable!(),
    };
    // DOUBLE overflow to +/-inf is 1690 in MySQL (`1e308 * 10`), not NULL.
    // A NaN cannot come from finite operands; keep it NULL.
    if res.is_infinite() {
        return Err(Error::ValueOutOfRange(format!(
            "DOUBLE value is out of range in '({} {} {})'",
            sql_number_text(&l),
            arith_symbol(op),
            sql_number_text(&r)
        )));
    }
    if res.is_nan() {
        return Ok(Value::Null);
    }
    Ok(Value::Float(res))
}

/// Both operands as i128 when the operation is unsigned: both are integers
/// and at least one is BIGINT UNSIGNED.
fn unsigned_operands(l: &Value, r: &Value) -> Option<(i128, i128)> {
    if !matches!(l, Value::UInt(_)) && !matches!(r, Value::UInt(_)) {
        return None;
    }
    let wide = |v: &Value| match v {
        Value::UInt(u) => Some(i128::from(*u)),
        Value::Int(i) => Some(i128::from(*i)),
        Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    };
    Some((wide(l)?, wide(r)?))
}

/// An unsigned operation's exact result, or 1690 when BIGINT UNSIGNED cannot
/// hold it.
fn unsigned_result(v: i128, a: i128, symbol: &str, b: i128) -> Result<Value> {
    u64::try_from(v).map(Value::UInt).map_err(|_| {
        Error::ValueOutOfRange(format!(
            "BIGINT UNSIGNED value is out of range in '({a} {symbol} {b})'"
        ))
    })
}

/// The operator symbol for an arithmetic op, for error messages.
fn arith_symbol(op: &BinaryOperator) -> &'static str {
    match op {
        BinaryOperator::Plus => "+",
        BinaryOperator::Minus => "-",
        BinaryOperator::Multiply => "*",
        BinaryOperator::Divide => "/",
        BinaryOperator::Modulo => "%",
        _ => "?",
    }
}

/// Three-way compare as a comparison operator compares, with SQL cross-type
/// coercion and JSON against a non-JSON value as JSON; `None` when either
/// side is NULL. Delegates to the shared [`Value::compare_sql`].
fn cmp(
    l: &Value,
    r: &Value,
    collation: impl FnOnce() -> Collation,
) -> Result<Option<std::cmp::Ordering>> {
    if !COMPARISON_CHECKED.with(std::cell::Cell::get) {
        crate::convert::check_comparison(l, r)?;
    }
    Ok(compare_sql_under(l, r, collation))
}

std::thread_local! {
    /// The comparison being evaluated had its operands checked already
    /// (see [`compared_with_constant`]).
    static COMPARISON_CHECKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A column compared with a constant, either way round: the conversion
/// warnings of reading the constant, raised the first time the statement
/// compares it (see [`crate::diag::once`]). `false` for any other pair,
/// which the caller checks itself -- a string column, read a row at a time,
/// among them.
fn compared_with_constant(a: &Expr, av: &Value, b: &Expr, bv: &Value) -> Result<bool> {
    let constant = if is_column_ref(a) && is_constant(b) && matches!(bv, Value::Text(_)) {
        b
    } else if is_column_ref(b) && is_constant(a) && matches!(av, Value::Text(_)) {
        a
    } else {
        return Ok(false);
    };
    let value = if std::ptr::eq(constant, a) { av } else { bv };
    if first_read(constant, value) {
        crate::convert::check_comparison(av, bv)?;
    }
    Ok(true)
}

/// Whether the statement reads the constant `e`, of value `v`, for the
/// first time (see [`crate::diag::once`]): keyed by the node and its value,
/// so a node freed and another made at its address is a different one
/// unless it is the same constant.
fn first_read(e: &Expr, v: &Value) -> bool {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (std::ptr::from_ref(e) as usize).hash(&mut hasher);
    format!("{v:?}").hash(&mut hasher);
    crate::diag::once(hasher.finish())
}

/// What a value read from a column is written with where it takes the column's
/// place, for it to compare as the column does: a collation whose name no
/// statement can write, the column's after its coercibility. Not a `COLLATE`:
/// an explicit one outranks it, as it does the column.
const READ: &str = "\0";

/// `value`, read from `column`, as an operand that compares as the column
/// does.
pub(crate) fn read_from(value: Expr, column: &ColumnDef) -> Expr {
    if let (Expr::Value(SqlValue::Number(..)), Some(width)) =
        (&value, column.result_metadata.bit_width())
    {
        let kind = match column.result_metadata.bit {
            Some(_) => FIELD_BIT,
            None => FIELD_BIT_ITEM,
        };
        let name = sqlparser::ast::Ident::new(format!("{kind}{width}"));
        return Expr::Collate {
            expr: Box::new(value),
            collation: sqlparser::ast::ObjectName(vec![name]),
        };
    }
    let level = column.result_metadata.coercibility.unwrap_or(2);
    let collation = match (&value, column.collation) {
        (Expr::Value(SqlValue::HexStringLiteral(_)), _) => "binary",
        (Expr::Value(SqlValue::SingleQuotedString(_) | SqlValue::DoubleQuotedString(_)), c) => {
            match c {
                // As a literal compares.
                Collation::Ci if level == 4 => return value,
                c => c.name(),
            }
        }
        _ => return value,
    };
    let name = sqlparser::ast::Ident::new(format!("{READ}{level}{collation}"));
    Expr::Collate {
        expr: Box::new(value),
        collation: sqlparser::ast::ObjectName(vec![name]),
    }
}

/// `literal`, the text of the value `v` of a column or variable of
/// `collation`, to put into a statement's text in its place: as [`read_from`]
/// has it in an expression.
pub(crate) fn read_literal(v: &Value, collation: Collation, literal: String) -> String {
    let collation = match (v, collation) {
        (Value::Bytes(_), _) => "binary",
        (Value::Text(_), other) if other != Collation::Ci => other.name(),
        _ => return literal,
    };
    read_as(&literal, collation)
}

/// [`read_literal`] for the collation of that name.
pub(crate) fn read_as(literal: &str, collation: &str) -> String {
    format!("({literal} COLLATE `{READ}2{collation}`)")
}

/// What a value put in the place of a column or variable is, where its
/// literal does not tell: a BIT, or a date MySQL copies field to field (see
/// [`crate::assign`]). It is written as [`READ`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Bit(u8),
    /// The value of a scalar subquery (see [`elyra_core::BitItem`]).
    BitItem(u8),
    Date,
}

const FIELD_BIT: &str = "\0bit";
const FIELD_BIT_ITEM: &str = "\0item";
const FIELD_DATE: &str = "\0date";

/// `literal`, the text of the value `v` of a field, to put into a statement's
/// text in its place. `bit` is the field's width when it is a BIT, and `dates`
/// whether the statement may store a date (see [`stores_values`]).
pub(crate) fn field_literal(v: &Value, bit: Option<u8>, dates: bool, literal: String) -> String {
    match (v, bit) {
        (Value::UInt(bits), Some(width)) => format!("({bits} COLLATE `{FIELD_BIT}{width}`)"),
        (Value::Date(_), _) if dates && literal.starts_with("DATE") => {
            format!("(({literal}) COLLATE `{FIELD_DATE}`)")
        }
        _ => literal,
    }
}

/// Whether `sql` may store what is put in it in a column or a variable: a
/// statement that does, or an expression.
pub(crate) fn stores_values(sql: &str) -> bool {
    let word = sql.trim_start().split(|c: char| !c.is_ascii_alphabetic());
    let word = word.into_iter().next().unwrap_or_default();
    !["select", "with", "delete", "call", "create", "set"]
        .iter()
        .any(|other| word.eq_ignore_ascii_case(other))
}

/// What field `e` is the value of (see [`field_literal`]).
pub(crate) fn field(e: &Expr) -> Option<Field> {
    let collation = match e {
        Expr::Nested(e) => return field(e),
        Expr::Collate { collation, .. } => collation,
        _ => return None,
    };
    let [name] = collation.0.as_slice() else {
        return None;
    };
    if name.value == FIELD_DATE {
        return Some(Field::Date);
    }
    match name.value.strip_prefix(FIELD_BIT) {
        Some(width) => width.parse().ok().map(Field::Bit),
        None => {
            let width = name.value.strip_prefix(FIELD_BIT_ITEM)?;
            width.parse().ok().map(Field::BitItem)
        }
    }
}

/// Whether `e` is the value of a BIT, which is unsigned.
pub(crate) fn is_bit_field(e: &Expr) -> bool {
    matches!(field(e), Some(Field::Bit(_) | Field::BitItem(_)))
}

/// Whether `collation` marks a value rather than being one a statement wrote.
fn is_mark(collation: &sqlparser::ast::ObjectName) -> bool {
    matches!(collation.0.as_slice(), [name] if name.value.starts_with(READ))
}

/// The collation and coercibility [`read_from`] wrote a value with.
pub(crate) fn read_collation(collation: &sqlparser::ast::ObjectName) -> Option<(&str, i64)> {
    let [name] = collation.0.as_slice() else {
        return None;
    };
    let written = name.value.strip_prefix(READ)?;
    let (level, collation) = written.split_at_checked(1)?;
    Some((collation, level.parse().ok()?))
}

/// The value [`read_from`] wrote with its column's collation.
pub(crate) fn read_value(e: &Expr) -> Option<&Expr> {
    match e {
        Expr::Collate { expr, collation } => is_mark(collation).then_some(expr.as_ref()),
        Expr::Nested(inner) => read_value(inner),
        _ => None,
    }
}

/// Whether `constant` is compared with `column` by an order other than the
/// column's, which an index on the column is of no use for.
pub(crate) fn other_order(constant: &Expr, column: &ColumnDef) -> bool {
    explicit_collation(constant).is_some()
        || column.ty == elyra_core::ColumnType::Text
            && crate::collationfn::with_column(column.collation, constant) != column.collation
}

/// The collation an explicit `COLLATE` gives an expression, or a binary string
/// -- `CAST(x AS BINARY)`, which is what `BINARY x` becomes -- compares by.
/// A name that is no collation was refused before the statement ran
/// ([`check_collations`]).
pub(crate) fn explicit_collation(e: &Expr) -> Option<Collation> {
    use sqlparser::ast::DataType;
    match e {
        Expr::Collate { collation, .. } => collation
            .0
            .last()
            .and_then(|name| Collation::explicit(&name.value).ok()),
        Expr::Cast {
            data_type: DataType::Binary(_) | DataType::Varbinary(_),
            ..
        } => Some(Collation::Bin),
        Expr::Nested(inner) => explicit_collation(inner),
        // The parser attaches a trailing `COLLATE` to the path:
        // `doc->>'$.s' COLLATE x` is `doc ->> ('$.s' COLLATE x)`. In MySQL it
        // names the collation of the whole `doc->>'$.s'`.
        Expr::BinaryOp {
            op: BinaryOperator::Arrow | BinaryOperator::LongArrow,
            right,
            ..
        } if matches!(right.as_ref(), Expr::Collate { .. }) => explicit_collation(right),
        _ => None,
    }
}

/// Refuse a `COLLATE` that names no `utf8mb4` collation, as MySQL does before
/// running the statement (1273, or 1253 for another character set's).
pub(crate) fn check_collations(stmt: &sqlparser::ast::Statement) -> Result<()> {
    use sqlparser::ast::Visit;
    let mut bad = None;
    let _ = stmt.visit(&mut CollateNames(&mut bad));
    match bad {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct CollateNames<'a>(&'a mut Option<Error>);

impl sqlparser::ast::Visitor for CollateNames<'_> {
    type Break = ();
    fn pre_visit_expr(&mut self, e: &Expr) -> std::ops::ControlFlow<()> {
        if let Expr::Collate { collation, .. } = e {
            let written = !is_mark(collation);
            if let Some(name) = collation.0.last().filter(|_| written) {
                if let Err(error) = Collation::explicit(&name.value) {
                    *self.0 = Some(error);
                    return std::ops::ControlFlow::Break(());
                }
            }
        }
        if let Err(error) = crate::collationfn::check(e) {
            *self.0 = Some(error);
            return std::ops::ControlFlow::Break(());
        }
        // Two different explicit collations cannot be compared (MySQL 1267).
        use crate::collationfn::explicit_name;
        let pairs: Vec<(&Expr, &Expr, String)> = match e {
            Expr::BinaryOp { left, op, right } if is_comparison(op) => {
                vec![(left, right, op.to_string())]
            }
            Expr::Like { expr, pattern, .. } => vec![(expr, pattern, "like".into())],
            Expr::InList { expr, list, .. } => list
                .iter()
                .map(|item| (&**expr, item, "=".into()))
                .collect(),
            _ => Vec::new(),
        };
        for (left, right, operation) in pairs {
            if let (Some(l), Some(r)) = (explicit_name(left), explicit_name(right)) {
                if !l.eq_ignore_ascii_case(r) {
                    let (l, r) = (l.to_ascii_lowercase(), r.to_ascii_lowercase());
                    *self.0 = Some(Error::CollationMix(l, r, operation));
                    return std::ops::ControlFlow::Break(());
                }
            }
        }
        std::ops::ControlFlow::Continue(())
    }
}

fn is_comparison(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq
            | BinaryOperator::Spaceship
    )
}

fn num(v: &Value) -> Option<f64> {
    v.as_mysql_f64()
}

/// Exact decimal `+`/`-`/`*`. Returns `Ok(None)` (fall back to float) for
/// division, modulo, or when a non-decimal/non-integer operand is involved.
fn decimal_arith(l: &Value, op: &BinaryOperator, r: &Value) -> Result<Option<Value>> {
    use BinaryOperator::*;
    let to_dec = |v: &Value| -> Option<(i128, u8)> {
        match v {
            Value::Decimal(u, s) => Some((*u, *s)),
            Value::Int(i) => Some((i128::from(*i), 0)),
            Value::UInt(u) => Some((i128::from(*u), 0)),
            Value::Bool(b) => Some((i128::from(*b), 0)),
            _ => None,
        }
    };
    let (Some((a, asc)), Some((b, bsc))) = (to_dec(l), to_dec(r)) else {
        return Ok(None);
    };
    let out_of_range = || Error::OutOfRange("DECIMAL arithmetic is out of range".into());
    Ok(Some(match op {
        Plus | Minus => {
            let sc = asc.max(bsc);
            let a_factor = 10i128
                .checked_pow((sc - asc) as u32)
                .ok_or_else(out_of_range)?;
            let b_factor = 10i128
                .checked_pow((sc - bsc) as u32)
                .ok_or_else(out_of_range)?;
            let aa = a.checked_mul(a_factor).ok_or_else(out_of_range)?;
            let bb = b.checked_mul(b_factor).ok_or_else(out_of_range)?;
            let units = if matches!(op, Plus) {
                aa.checked_add(bb).ok_or_else(out_of_range)?
            } else {
                aa.checked_sub(bb).ok_or_else(out_of_range)?
            };
            Value::Decimal(units, sc)
        }
        Multiply => Value::Decimal(
            a.checked_mul(b).ok_or_else(out_of_range)?,
            asc.checked_add(bsc).ok_or_else(out_of_range)?,
        ),
        // MySQL divides in exact DECIMAL and gives the result the dividend's
        // scale plus `div_precision_increment` (default 4) -- which is why
        // `10 / 3` renders as 3.3333 and `7.00 / 2` as 3.500000. Rounding of the
        // last kept digit is half away from zero: 2 / 3 is 0.6667.
        Divide => {
            if b == 0 {
                return Ok(Some(Value::Null));
            }
            let scale = asc
                .checked_add(elyra_core::DIV_SCALE_INCREMENT)
                .ok_or_else(out_of_range)?;
            // value = (a / 10^asc) / (b / 10^bsc), expressed at `scale`:
            //   units = a * 10^(bsc + increment) / b
            let shift = 10i128
                .checked_pow(u32::from(bsc) + u32::from(elyra_core::DIV_SCALE_INCREMENT))
                .ok_or_else(out_of_range)?;
            let numerator = a.checked_mul(shift).ok_or_else(out_of_range)?;
            let units = elyra_core::div_round_half_away(numerator, b).ok_or_else(out_of_range)?;
            Value::Decimal(units, scale)
        }
        // The remainder keeps the wider of the two scales, and takes its sign
        // from the dividend -- which is what `%` on i128 already does.
        Modulo => {
            let sc = asc.max(bsc);
            let widen = |v: i128, from: u8| {
                10i128
                    .checked_pow(u32::from(sc - from))
                    .and_then(|f| v.checked_mul(f))
            };
            let (aa, bb) = (
                widen(a, asc).ok_or_else(out_of_range)?,
                widen(b, bsc).ok_or_else(out_of_range)?,
            );
            if bb == 0 {
                return Ok(Some(Value::Null));
            }
            Value::Decimal(aa % bb, sc)
        }
        _ => return Ok(None),
    }))
}

/// `ROUND`/`TRUNCATE` of a DECIMAL at `digits` places, exactly.
///
/// Returns the new (unscaled, scale) pair. MySQL keeps the *narrower* of the
/// requested digits and the value's own scale -- `ROUND(1.5, 5)` is 1.5, not
/// 1.50000 -- and a negative `digits` rounds to the left of the point while the
/// result stays at scale 0: `ROUND(123.456, -1)` is 120.
/// A DOUBLE rounded to `digits` places, or cut there, by MySQL's arithmetic:
/// half to even, as C's `rint()` does (`ROUND(2.5e0)` and `ROUND('2.5')` are
/// 2). Half away from zero is for exact values only.
fn round_double(x: f64, digits: i32, cut: bool) -> f64 {
    let power = 10f64.powi(digits.abs());
    let places = |x: f64| if cut { x.trunc() } else { x.round_ties_even() };
    match digits < 0 {
        true if power.is_infinite() => 0.0,
        true => places(x / power) * power,
        false if power.is_infinite() || (x * power).is_infinite() => x,
        false => places(x * power) / power,
    }
}

fn round_decimal_digits(
    units: i128,
    scale: u8,
    digits: i32,
    half_away: bool,
) -> Option<(i128, u8)> {
    if digits >= i32::from(scale) {
        return Some((units, scale)); // nothing to drop
    }
    let drop = i64::from(i32::from(scale) - digits);
    // More places than any DECIMAL has.
    if drop > 38 {
        return Some((0, u8::try_from(digits).unwrap_or(0)));
    }
    let factor = 10i128.checked_pow(u32::try_from(drop).ok()?)?;
    let quotient = units / factor;
    let remainder = units % factor;
    let rounded = if half_away && remainder.abs().checked_mul(2)? >= factor {
        quotient + if units < 0 { -1 } else { 1 }
    } else {
        quotient
    };
    if digits >= 0 {
        return Some((rounded, u8::try_from(digits).ok()?));
    }
    // Negative digits: put the zeroed places back and report at scale 0.
    let restore = 10i128.checked_pow(u32::try_from(-digits).ok()?)?;
    Some((rounded.checked_mul(restore)?, 0))
}

#[cfg(test)]
mod decimal_arithmetic_tests {
    use elyra_core::Value;
    use sqlparser::ast::BinaryOperator;

    use super::{arith, decimal_arith};

    /// MySQL divides in exact DECIMAL and gives the result the dividend's scale
    /// plus `div_precision_increment` (4). Every expectation here was measured
    /// against MySQL 8.4 rather than derived from the manual.
    #[test]
    fn division_is_exact_decimal_at_mysqls_scale() {
        let div = |l: Value, r: Value| arith(l, &BinaryOperator::Divide, r).unwrap();
        // Integer operands still divide in DECIMAL: 10 / 3 is 3.3333.
        assert_eq!(div(Value::Int(10), Value::Int(3)), Value::Decimal(33333, 4));
        // The dividend's own scale carries through: 10.0 / 3 gains four places.
        assert_eq!(
            div(Value::Decimal(100, 1), Value::Int(3)),
            Value::Decimal(333333, 5)
        );
        // The last kept digit rounds half away from zero, not toward it.
        assert_eq!(div(Value::Int(2), Value::Int(3)), Value::Decimal(6667, 4));
        assert_eq!(div(Value::Int(-2), Value::Int(3)), Value::Decimal(-6667, 4));
        // Exact quotients keep the declared scale rather than shrinking.
        assert_eq!(div(Value::Int(1), Value::Int(8)), Value::Decimal(1250, 4));
        assert_eq!(div(Value::Int(1), Value::Int(0)), Value::Null);
        // A float operand leaves the exact path entirely.
        assert_eq!(
            div(Value::Float(1.0), Value::Int(3)),
            Value::Float(1.0 / 3.0)
        );
    }

    /// The remainder keeps the wider scale and takes the dividend's sign.
    #[test]
    fn modulo_keeps_the_wider_scale() {
        let rem = |l: Value, r: Value| arith(l, &BinaryOperator::Modulo, r).unwrap();
        assert_eq!(
            rem(Value::Decimal(55, 1), Value::Int(2)),
            Value::Decimal(15, 1)
        );
        assert_eq!(
            rem(Value::Decimal(70, 1), Value::Decimal(200, 2)),
            Value::Decimal(100, 2)
        );
        assert_eq!(
            rem(Value::Decimal(-105, 1), Value::Int(3)),
            Value::Decimal(-15, 1)
        );
        // Two integers stay integral.
        assert_eq!(rem(Value::Int(7), Value::Int(2)), Value::Int(1));
        assert_eq!(rem(Value::Decimal(15, 1), Value::Int(0)), Value::Null);
    }

    /// Rounding a DECIMAL must not detour through f64: 1.005 is not
    /// representable in binary and rounds *down* there, so ROUND(1.005, 2)
    /// answered 1.00 where MySQL answers 1.01. That is the money case.
    #[test]
    fn decimal_rounding_is_exact() {
        use super::round_decimal_digits;
        assert_eq!(round_decimal_digits(1005, 3, 2, true), Some((101, 2)));
        assert_eq!(round_decimal_digits(25, 1, 0, true), Some((3, 0)));
        assert_eq!(round_decimal_digits(-25, 1, 0, true), Some((-3, 0)));
        // Asking for more digits than the value has leaves it alone.
        assert_eq!(round_decimal_digits(15, 1, 5, true), Some((15, 1)));
        // Negative digits round to the left of the point and report at scale 0.
        assert_eq!(round_decimal_digits(123456, 3, -1, true), Some((120, 0)));
        assert_eq!(round_decimal_digits(125, 0, -1, true), Some((130, 0)));
        assert_eq!(round_decimal_digits(-125, 0, -1, true), Some((-130, 0)));
        // TRUNCATE drops the digits instead of rounding them.
        assert_eq!(round_decimal_digits(1005, 3, 2, false), Some((100, 2)));
        assert_eq!(round_decimal_digits(-1999, 3, 0, false), Some((-1, 0)));
    }

    #[test]
    fn booleans_are_integers_in_arithmetic() {
        // MySQL has no separate boolean type: a comparison or `!`/`NOT` yields
        // TINYINT 0/1, so it must stay on the exact integer path. Falling through
        // to the float path gave `TRUE + 1` = 2.0 where MySQL gives 2.
        let plus = |l: Value, r: Value| arith(l, &BinaryOperator::Plus, r).unwrap();
        assert_eq!(plus(Value::Bool(true), Value::Int(1)), Value::Int(2));
        assert_eq!(plus(Value::Bool(false), Value::Int(1)), Value::Int(1));
        assert_eq!(plus(Value::Bool(true), Value::Bool(true)), Value::Int(2));
        assert_eq!(
            arith(Value::Bool(true), &BinaryOperator::Multiply, Value::Int(3)).unwrap(),
            Value::Int(3)
        );
        assert_eq!(
            arith(Value::Bool(true), &BinaryOperator::Minus, Value::Int(2)).unwrap(),
            Value::Int(-1)
        );
        // Division is exact DECIMAL in MySQL even for integer operands, and a
        // boolean is an integer, so `TRUE / 2` is 0.5000 at the dividend's scale
        // plus the division increment -- not a DOUBLE.
        assert_eq!(
            arith(Value::Bool(true), &BinaryOperator::Divide, Value::Int(2)).unwrap(),
            Value::Decimal(5000, 4)
        );
        // NULL still dominates.
        assert_eq!(plus(Value::Bool(true), Value::Null), Value::Null);
    }

    #[test]
    fn rejects_decimal_operations_that_exceed_the_representation() {
        assert!(decimal_arith(
            &Value::Decimal(1, 39),
            &BinaryOperator::Plus,
            &Value::Int(1)
        )
        .is_err());
        assert!(decimal_arith(
            &Value::Decimal(i128::MAX, 0),
            &BinaryOperator::Plus,
            &Value::Int(1)
        )
        .is_err());
    }
}

#[cfg(test)]
mod scalar_function_support_tests {
    use super::{scalar_function_supported, validate_scalar_function_arity};

    #[test]
    fn mirrors_special_and_arity_sensitive_scalar_dispatch() {
        for name in [
            "json_extract",
            "coalesce",
            "date_add",
            "vec_distance",
            "ln",
            "log",
        ] {
            assert!(scalar_function_supported(name), "{name}");
        }
        assert!(!scalar_function_supported("no_such_function"));
    }

    #[test]
    fn validates_strict_scalar_arities_without_evaluating_arguments() {
        assert!(validate_scalar_function_arity("json_extract", 2).is_ok());
        assert!(validate_scalar_function_arity("json_extract", 1).is_err());
        assert!(validate_scalar_function_arity("json_object", 4).is_ok());
        assert!(validate_scalar_function_arity("json_object", 3).is_err());
        assert!(validate_scalar_function_arity("vec_distance", 2).is_ok());
        assert!(validate_scalar_function_arity("vec_distance", 3).is_err());
        assert!(validate_scalar_function_arity("year", 1).is_ok());
        assert!(validate_scalar_function_arity("year", 0).is_err());
    }
}

pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::UInt(u) => *u != 0,
        Value::Float(f) => *f != 0.0,
        Value::Decimal(u, _) => *u != 0,
        Value::Null => false,
        // Any document but the number 0.
        Value::Json(text) => text.parse::<f64>().ne(&Ok(0.0)),
        other => {
            crate::convert::note_truth_text(other);
            other.as_mysql_f64().map(|f| f != 0.0).unwrap_or(false)
        }
    }
}

/// [`truthy`] as `IF` and `CASE WHEN` read it: a document as the number it is.
fn chosen(v: &Value) -> bool {
    match v {
        Value::Json(_) => v.as_mysql_f64().is_some_and(|f| f != 0.0),
        v => truthy(v),
    }
}

/// Three-valued truthiness: `None` for NULL (UNKNOWN), else `Some(bool)`.
fn bool3(v: &Value) -> Option<bool> {
    if v.is_null() {
        None
    } else {
        Some(truthy(v))
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;
    use elyra_core::{ColumnDef, ColumnType};

    fn ident(s: &str) -> sqlparser::ast::Ident {
        sqlparser::ast::Ident::new(s)
    }
    fn parts(s: &str) -> Vec<sqlparser::ast::Ident> {
        s.split('.').map(ident).collect()
    }
    fn schema(names: &[&str]) -> Schema {
        Schema::new(
            names
                .iter()
                .map(|n| ColumnDef::new(*n, ColumnType::Int, true))
                .collect(),
        )
    }

    fn qualified_schema(names: &[&str]) -> Schema {
        Schema::new(
            names
                .iter()
                .map(|name| {
                    let mut parts = name.split('.').collect::<Vec<_>>();
                    parts.pop();
                    ColumnDef::new(*name, ColumnType::Int, true)
                        .with_qualifier(parts.into_iter().map(str::to_owned).collect())
                })
                .collect(),
        )
    }

    /// A one-part AST reference and a bare identifier string share the same
    /// resolution path. Qualified references deliberately use only the parts
    /// resolver so dots inside quoted identifiers remain data.
    #[test]
    fn bare_identifier_resolvers_agree() {
        let cases: Vec<(Schema, &str)> = vec![
            (qualified_schema(&["a.k", "a.v", "b.k", "b.v"]), "v"),
            (qualified_schema(&["a.k", "a.v"]), "v"),
            (schema(&["k", "v"]), "v"),
            (schema(&["k", "v"]), "nope"),
        ];
        for (sch, name) in cases {
            let by_str = resolve_index(name, &sch);
            let by_parts = resolve_index_parts(&[ident(name)], &sch);
            match (&by_str, &by_parts) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{name} in {:?}", cols(&sch)),
                (Err(_), Err(_)) => {}
                _ => panic!(
                    "disagreement for {name} in {:?}: {by_str:?} vs {by_parts:?}",
                    cols(&sch)
                ),
            }
        }
    }

    fn cols(s: &Schema) -> Vec<&str> {
        s.columns.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn qualified_suffix_resolution_is_unique() {
        let sch = qualified_schema(&["db.t.id", "db.other.id"]);
        assert_eq!(resolve_index_parts(&parts("t.id"), &sch).unwrap(), 0);

        let dotted_identifier = Schema::new(vec![
            ColumnDef::new("elyra.dot.name.id", ColumnType::Int, true)
                .with_qualifier(vec!["elyra".into(), "dot.name".into()]),
            ColumnDef::new("elyra.dot_partner.id", ColumnType::Int, true)
                .with_qualifier(vec!["elyra".into(), "dot_partner".into()]),
        ]);
        assert_eq!(
            resolve_index_parts(&[ident("dot.name"), ident("id")], &dotted_identifier).unwrap(),
            0
        );

        let ambiguous = qualified_schema(&["db1.t.id", "db2.t.id"]);
        assert!(matches!(
            resolve_index_parts(&parts("t.id"), &ambiguous),
            Err(Error::Query(message)) if message.contains("ambiguous")
        ));
    }

    #[test]
    fn quoted_dots_are_not_qualifier_separators() {
        let schema = Schema::new(vec![
            ColumnDef::new("t.a.b", ColumnType::Int, true).with_qualifier(vec!["t".into()])
        ]);
        assert_eq!(resolve_index("a.b", &schema).unwrap(), 0);
        assert_eq!(
            resolve_index_parts(&[ident("t"), ident("a.b")], &schema).unwrap(),
            0
        );
        assert!(resolve_index_parts(&parts("t.a.b"), &schema).is_err());
    }

    #[test]
    fn mysql_identifier_case_folding_is_unicode_aware() {
        assert!(identifier_eq("Ünicode", "ünicode"));
        assert!(identifier_eq("K", "k"));
        assert!(identifier_eq("İ", "i"));
        assert!(!identifier_eq("ẞ", "ß"));

        let schema = Schema::new(vec![
            ColumnDef::new("a.Ünicode", ColumnType::Int, true).with_qualifier(vec!["a".into()])
        ]);
        assert_eq!(
            resolve_index_parts(&parts("a.ünicode"), &schema).unwrap(),
            0
        );
        assert!(resolve_index_parts(&parts("A.ünicode"), &schema).is_err());
    }

    #[test]
    fn system_variables_report_the_build_target() {
        assert_eq!(
            system_var("@@version_compile_machine"),
            Value::Text(std::env::consts::ARCH.into())
        );
        assert_eq!(
            system_var("@@version_compile_os"),
            Value::Text(compile_os().into())
        );

        #[cfg(target_os = "macos")]
        assert_eq!(compile_os(), "macOS");
        #[cfg(target_os = "linux")]
        assert_eq!(compile_os(), "Linux");
    }
}

#[cfg(test)]
mod utc_and_convert_tz_tests {
    use super::eval_scalar;
    use elyra_core::Value;

    fn call(name: &str, args: &[Value]) -> Value {
        eval_scalar(name, args, &|| elyra_core::Collation::Ci, &|_| {
            String::new()
        })
        .unwrap()
        .unwrap()
    }
    fn dt(s: &str) -> Value {
        Value::DateTime(elyra_core::datetime::parse_datetime(s).unwrap())
    }
    fn show(v: Value) -> String {
        v.to_wire_string().unwrap_or_else(|| "NULL".into())
    }

    /// CONVERT_TZ shifts by (to - from). Every expected value is MySQL 8.4's.
    #[tokio::test]
    async fn convert_tz_shifts_by_the_offset_difference() {
        let d = dt("2024-01-01 12:00:00");
        let z = |t: &str| Value::Text(t.into());
        assert_eq!(
            show(call("convert_tz", &[d.clone(), z("+00:00"), z("+02:00")])),
            "2024-01-01 14:00:00"
        );
        assert_eq!(
            show(call("convert_tz", &[d.clone(), z("+02:00"), z("+00:00")])),
            "2024-01-01 10:00:00"
        );
        assert_eq!(
            show(call("convert_tz", &[d.clone(), z("UTC"), z("+02:00")])),
            "2024-01-01 14:00:00"
        );
        // Fractional seconds are preserved.
        assert_eq!(
            show(call(
                "convert_tz",
                &[dt("2024-01-01 12:00:00.123456"), z("+00:00"), z("-05:30")]
            )),
            "2024-01-01 06:30:00.123456"
        );
    }

    #[tokio::test]
    async fn convert_tz_is_null_for_null_or_a_named_zone() {
        let d = dt("2024-01-01 12:00:00");
        let z = |t: &str| Value::Text(t.into());
        // NULL in any argument.
        assert!(call("convert_tz", &[Value::Null, z("+00:00"), z("+02:00")]).is_null());
        assert!(call("convert_tz", &[d.clone(), Value::Null, z("+02:00")]).is_null());
        // A named zone needs tzdata this build does not carry: NULL, as MySQL
        // does with no time-zone tables loaded.
        assert!(call("convert_tz", &[d.clone(), z("+00:00"), z("Europe/Oslo")]).is_null());
        // An unparseable offset is NULL, not a wrong shift.
        assert!(call("convert_tz", &[d, z("+00:00"), z("+15:00")]).is_null());
    }

    /// The engine is UTC, so UTC_* return the same instant as the local forms,
    /// with the right types.
    #[tokio::test]
    async fn utc_functions_have_the_right_types() {
        assert!(matches!(call("utc_timestamp", &[]), Value::DateTime(_)));
        assert!(matches!(call("utc_date", &[]), Value::Date(_)));
        assert!(matches!(call("utc_time", &[]), Value::Time(_)));
        // UTC_DATE equals CURDATE: both truncate the same UTC clock to a day, so
        // a sub-second gap between the two reads cannot separate them.
        assert_eq!(call("utc_date", &[]), call("curdate", &[]));
    }
}

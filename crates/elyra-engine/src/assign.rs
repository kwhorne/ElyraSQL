//! What MySQL stores of a date, a time or a BIT that is assigned to a column
//! or variable of another kind. It depends on where the value comes from: a
//! column is copied field to field, a function gives its number, and a
//! function whose result is text to MySQL (`COALESCE(d)`) that text.

use elyra_core::datetime::round_fraction;
use elyra_core::{Collation, ColumnDef, ColumnType, Error, Members, Schema, Value};
use sqlparser::ast::{
    Expr, GroupByExpr, Query, Select, SelectItem, SetExpr, TableFactor, TableWithJoins,
};

use crate::predicate;

/// Where an assigned value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// A column, or what MySQL has written to a temporary table: `d` is
    /// `20200102000000` in a BIGINT.
    Column,
    /// A literal or a function of a date type: `DATE(d)` is `20200102`.
    Computed,
    /// Text to MySQL: `COALESCE(d)` is `'2020-01-02'`, which is no number.
    Text,
}

/// An assigned value's source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Source {
    pub origin: Origin,
    /// The width of the BIT column it is.
    pub bit: Option<u8>,
}

/// What a value is stored in, as far as it matters to a date or a BIT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Integer,
    Bit,
    /// A DECIMAL, FLOAT or DOUBLE.
    Number,
    Year,
    /// A TEXT or BLOB of any size, not a VARCHAR.
    LongText,
    /// An ENUM or SET.
    Member(Members, Collation),
    Other,
}

impl Target {
    pub(crate) fn of(column: &ColumnDef) -> Target {
        let about = &column.result_metadata;
        match column.ty {
            _ if about.bit.is_some() => Target::Bit,
            _ if about.members.is_some() => match about.members {
                Some(members) => Target::Member(members, column.collation),
                None => Target::Other,
            },
            _ if about.year => Target::Year,
            ColumnType::Int | ColumnType::UInt | ColumnType::Bool => Target::Integer,
            ColumnType::Float | ColumnType::Decimal(..) => Target::Number,
            ColumnType::Text | ColumnType::Bytes if about.long_text => Target::LongText,
            _ => Target::Other,
        }
    }
}

/// `value` as one of an ENUM's or SET's `members`, spelt as declared: a number
/// is the member's place, or a SET's bits, and so are digits that name no
/// member. One there is no member for becomes text that is none, for the
/// column's check to refuse or cut.
fn member(value: Value, members: Members, collation: Collation) -> Value {
    let number = match &value {
        Value::Int(n) => i128::from(*n),
        Value::UInt(n) => i128::from(*n),
        Value::Bool(on) => i128::from(*on),
        Value::Float(_) | Value::Decimal(..) => match value.as_f64() {
            Some(n) => n.trunc() as i128,
            None => return value,
        },
        Value::Text(text) => {
            if let Some(number) = members.find(text, collation) {
                return Value::Text(members.text(number).unwrap_or_default());
            }
            let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
            match text.parse() {
                Ok(n) if digits && n > 0 => n,
                _ => return value,
            }
        }
        _ => return value,
    };
    let none = || format!("{NO_MEMBER}{number}");
    let Ok(number) = u64::try_from(number) else {
        return Value::Text(none());
    };
    Value::Text(members.text(number).unwrap_or_else(|| {
        let known = 1u64.checked_shl(members.names.len() as u32);
        let held = known.map_or(number, |known| number & (known - 1));
        match members.set {
            true => format!("{},{}", members.text(held).unwrap_or_default(), none()),
            false => none(),
        }
    }))
}

/// Refuse an ENUM or SET that declares a member twice (1291) or, in a SET, one
/// with a comma (1367), which its text could not name.
pub(crate) fn check_members(column: &ColumnDef) -> Result<(), Error> {
    let Some(members) = column.result_metadata.members else {
        return Ok(());
    };
    for (at, name) in members.names.iter().enumerate() {
        if members.set && name.contains(',') {
            return Err(Error::Raised(
                1367,
                format!("Illegal set '{name}' value found during parsing"),
            ));
        }
        let earlier = Members {
            set: false,
            names: &members.names[..at],
        };
        let first = match name.is_empty() {
            true => earlier.names.iter().position(|earlier| earlier.is_empty()),
            false => earlier.find(name, column.collation).map(|n| n as usize - 1),
        };
        if let Some(first) = first {
            // MySQL names the first of the two.
            let first = members.names[first];
            return Err(Error::Raised(
                1291,
                format!(
                    "Column '{}' has duplicated value '{}' in {}",
                    column.name,
                    first,
                    if members.set { "SET" } else { "ENUM" }
                ),
            ));
        }
    }
    Ok(())
}

/// Marks a number that is no member, so that one named by its digits is not
/// taken for it.
const NO_MEMBER: char = '\u{fffd}';

/// What an ENUM or SET of `members` stores outside strict mode for `text`,
/// which it does not have: nothing, or the members among it.
pub(crate) fn cut_to_members(text: &str, members: Members, collation: Collation) -> String {
    if !members.set {
        return String::new();
    }
    let parts = text
        .split(',')
        .filter_map(|part| members.find(part, collation));
    let held = parts.fold(0, |held, bits| held | bits);
    members.text(held).unwrap_or_default()
}

/// The DEFAULT `value`, a literal, of an ENUM or SET column as MySQL keeps it.
/// It names a member even as a number, and is then the member of that number.
/// `Err` when it names none.
pub(crate) fn member_default(value: Value, column: &ColumnDef) -> Result<Value, ()> {
    let Some(members) = column.result_metadata.members else {
        return Ok(value);
    };
    match value.to_wire_string() {
        Some(text) if members.find(&text, column.collation).is_none() => Err(()),
        _ => Ok(member(value, members, column.collation)),
    }
}

/// `value` as `target` stores it: anything but a date, a time or a BIT is as
/// it was, and `source` is not asked.
#[inline]
pub(crate) fn adapt(value: Value, target: Target, source: impl FnOnce() -> Source) -> Value {
    match (&value, target) {
        (
            Value::Date(_) | Value::DateTime(_) | Value::Time(_),
            Target::Integer | Target::Bit | Target::Number | Target::Year,
        )
        | (Value::UInt(_), Target::LongText) => convert(value, target, source()),
        (_, Target::Member(members, collation)) => member(value, members, collation),
        _ => value,
    }
}

fn convert(value: Value, target: Target, source: Source) -> Value {
    let text = |value: &Value| Value::Text(value.to_wire_string().unwrap_or_default());
    match (value, source.origin, target) {
        (Value::UInt(bits), _, Target::LongText) => match source.bit {
            Some(width) => Value::Bytes(crate::hybrid::bit_bytes(bits, width)),
            None => Value::UInt(bits),
        },
        (value, Origin::Text, _) | (value, Origin::Computed, Target::Bit) => text(&value),
        (Value::Date(day), Origin::Column, Target::Integer | Target::Bit) => {
            Value::DateTime(i64::from(day) * 86_400_000_000)
        }
        // The number a column copies to a YEAR is no year.
        (value, Origin::Column, Target::Year) => match value.temporal_number() {
            Some(Value::Decimal(units, scale)) => {
                Value::Int((units / 10i128.pow(u32::from(scale))) as i64)
            }
            number => number.unwrap_or(value),
        },
        (value, _, _) => value,
    }
}

/// [`adapt`] for `column`.
#[inline]
pub(crate) fn to_column(
    value: Value,
    column: &ColumnDef,
    source: impl FnOnce() -> Source,
) -> Value {
    match value {
        Value::Date(_) | Value::DateTime(_) | Value::Time(_) | Value::UInt(_) => {
            adapt(value, Target::of(column), source)
        }
        value if column.result_metadata.members.is_some() => {
            adapt(value, Target::of(column), source)
        }
        value => value,
    }
}

/// A date or time as an integer is made of it: rounded to the second as a
/// time is, so that 23:59:59.7 is the next day.
pub(crate) fn whole_seconds(value: &Value) -> Option<Value> {
    match value {
        Value::DateTime(t) => Some(Value::DateTime(round_fraction(*t, 0, false))),
        Value::Time(t) => Some(Value::Time(round_fraction(*t, 0, true))),
        _ => None,
    }
}

/// `expr` without what MySQL drops as it reads it: `(d)` and `+d` are `d`.
/// (Two pairs of parentheses are what is left of `ANY_VALUE(d)`.)
pub(crate) fn same(expr: &Expr) -> &Expr {
    match expr {
        Expr::Nested(e) if !matches!(e.as_ref(), Expr::Nested(_)) => same(e),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Plus,
            expr: e,
        } => same(e),
        _ => expr,
    }
}

impl Source {
    pub(crate) const COMPUTED: Source = Source {
        origin: Origin::Computed,
        bit: None,
    };

    /// The source `expr` is, over rows of `schema`.
    pub(crate) fn of(expr: &Expr, schema: &Schema) -> Source {
        let expr = same(expr);
        if let Some(column) = predicate::column_index(expr, schema) {
            return Source::column(schema.columns.get(column));
        }
        if let Some(source) = Source::of_field(expr) {
            return source;
        }
        // `VALUES(b)` is the column of the new row.
        if let Expr::Function(f) = expr {
            if f.name
                .0
                .last()
                .is_some_and(|name| name.value.eq_ignore_ascii_case("values"))
            {
                if let Some(column) = predicate::function_arg_exprs(f)
                    .ok()
                    .and_then(|args| predicate::column_index(args.first()?, schema))
                {
                    return Source::column(schema.columns.get(column));
                }
            }
        }
        let column =
            |e: &Expr| predicate::column_index(e, schema).map(|at| schema.columns[at].clone());
        Source {
            origin: origin(expr, &column),
            bit: None,
        }
    }

    /// The source of the scalar expression `sql`, whose variables and
    /// `NEW.column`s are put in (see [`predicate::field_literal`]).
    pub(crate) fn of_text(sql: &str) -> Source {
        match crate::exec::parse_scalar_expr(sql) {
            Ok(expr) => Source::of(&expr, &Schema::new(Vec::new())),
            Err(_) => Source::COMPUTED,
        }
    }

    /// The source of a value put in the place of a variable or a column.
    fn of_field(expr: &Expr) -> Option<Source> {
        Some(match predicate::field(expr)? {
            predicate::Field::Bit(width) => Source {
                origin: Origin::Column,
                bit: Some(width),
            },
            predicate::Field::BitItem(_) => Source::COMPUTED,
            predicate::Field::Date => Source::column(None),
        })
    }

    /// The source a column of a query's result is.
    pub(crate) fn of_result(column: &ColumnDef) -> Source {
        match column.result_metadata.hybrid {
            true => Source {
                origin: Origin::Text,
                bit: None,
            },
            false => Source::column(Some(column)),
        }
    }

    pub(crate) fn column(column: Option<&ColumnDef>) -> Source {
        Source {
            origin: Origin::Column,
            bit: column.and_then(|c| c.result_metadata.bit),
        }
    }
}

/// The origin of `expr`'s value. A name is a column's.
fn origin(expr: &Expr, column: predicate::ColumnOf<'_>) -> Origin {
    let expr = same(expr);
    if predicate::is_interval_text(expr, column) {
        return Origin::Text;
    }
    match expr {
        Expr::Identifier(name) if name.value.starts_with('@') => Origin::Text,
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => Origin::Column,
        Expr::Nested(_) => Origin::Text,
        Expr::Collate { expr: e, .. } => origin(e, column),
        Expr::Subquery(_) | Expr::Case { .. } => Origin::Text,
        Expr::Function(f) if f.over.is_some() => Origin::Column,
        Expr::Function(f) if crate::storedfn::of_call(f).is_some() => Origin::Text,
        Expr::Function(f) => match f.name.0.last() {
            Some(name) => match name.value.to_ascii_lowercase().as_str() {
                "values" | "default" => Origin::Column,
                "coalesce" | "ifnull" | "nvl" | "if" | "nullif" | "greatest" | "least"
                | "any_value" | "min" | "max" | "elt" => Origin::Text,
                _ => Origin::Computed,
            },
            None => Origin::Computed,
        },
        _ => Origin::Computed,
    }
}

/// The source of `expr` over the joined rows, of `schema`, of `from`.
pub(crate) fn of_joined(expr: &Expr, schema: &Schema, from: &[TableWithJoins]) -> Source {
    let source = Source::of(expr, schema);
    match merged(expr, from) {
        Some((inner, select)) => selected(inner, select, source.bit, 1),
        None => source,
    }
}

/// The sources of the columns of `query`, whose result is `schema`.
pub(crate) fn of_query(query: &Query, schema: &Schema) -> Vec<Source> {
    let types = |at: usize| schema.columns.get(at);
    let mut sources: Vec<Source> = (0..schema.columns.len())
        .map(|at| Source::column(types(at)))
        .collect();
    let Some(select) = plain_select(query) else {
        return sources;
    };
    let items = &select.projection;
    let named = |item: &SelectItem| {
        matches!(
            item,
            SelectItem::UnnamedExpr(_) | SelectItem::ExprWithAlias { .. }
        )
    };
    // A `*` stands for the columns between the items before and after it.
    let front = items.iter().take_while(|item| named(item)).count();
    let back = match front == items.len() {
        true => 0,
        false => items.iter().rev().take_while(|item| named(item)).count(),
    };
    let places = (0..front).map(|at| (at, at)).chain(
        (0..back).filter_map(|at| Some((items.len() - 1 - at, sources.len().checked_sub(at + 1)?))),
    );
    for (item, at) in places.collect::<Vec<_>>() {
        let (SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. }) = &items[item]
        else {
            continue;
        };
        if let Some(source) = sources.get_mut(at) {
            *source = selected(expr, select, source.bit, 0);
        }
    }
    sources
}

fn plain_select(query: &Query) -> Option<&Select> {
    match query.body.as_ref() {
        SetExpr::Select(select) => Some(select),
        SetExpr::Query(inner) => plain_select(inner),
        _ => None,
    }
}

/// Whether MySQL writes the rows of `select` to a temporary table, whose
/// columns are copied from. (It may read a group from an index instead.)
fn uses_temporary(select: &Select) -> bool {
    let grouped = match &select.group_by {
        GroupByExpr::Expressions(by, modifiers) => !by.is_empty() || !modifiers.is_empty(),
        GroupByExpr::All(_) => true,
    };
    let windows = |item: &SelectItem| match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
            matches!(e, Expr::Function(f) if f.over.is_some())
        }
        _ => false,
    };
    grouped || select.distinct.is_some() || select.projection.iter().any(windows)
}

/// The source of `expr`, selected by `select`; `bit` is the width of the BIT
/// it is.
fn selected(expr: &Expr, select: &Select, bit: Option<u8>, depth: usize) -> Source {
    let of = |origin| Source { origin, bit: None };
    let temporary = uses_temporary(select);
    let expr = same(expr);
    if let Some(source) = Source::of_field(expr) {
        return source;
    }
    match expr {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            return match merged(expr, &select.from).filter(|_| depth < 16) {
                Some((inner, from)) if !temporary => selected(inner, from, bit, depth + 1),
                Some((inner, from)) => Source {
                    origin: Origin::Column,
                    bit: selected(inner, from, bit, depth + 1).bit,
                },
                None => Source {
                    origin: Origin::Column,
                    bit,
                },
            }
        }
        // A group's least BIT is one.
        Expr::Function(f) if temporary && f.over.is_none() => {
            let name = f.name.0.last().map(|name| name.value.to_ascii_lowercase());
            if matches!(name.as_deref(), Some("min" | "max")) {
                return Source {
                    origin: Origin::Column,
                    bit,
                };
            }
        }
        _ => {}
    }
    of(match temporary {
        true => Origin::Column,
        false => origin(expr, &|_| None),
    })
}

/// The expression `name` stands for where it names a column of a derived
/// table of `from` that MySQL merges into the query, and its own query.
fn merged<'a>(name: &Expr, from: &'a [TableWithJoins]) -> Option<(&'a Expr, &'a Select)> {
    let (qualifier, column) = match name {
        Expr::Identifier(column) => (None, column),
        Expr::CompoundIdentifier(parts) => match parts.as_slice() {
            [.., table, column] => (Some(table), column),
            _ => return None,
        },
        _ => return None,
    };
    let same = |a: &str, b: &str| predicate::identifier_eq(a, b);
    let factors = from
        .iter()
        .flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)));
    for factor in factors {
        let TableFactor::Derived {
            subquery,
            alias: Some(alias),
            ..
        } = factor
        else {
            continue;
        };
        if qualifier.is_some_and(|q| !same(&q.value, &alias.name.value)) {
            continue;
        }
        let Some(inner) = plain_select(subquery) else {
            continue;
        };
        if !crate::exec::merged_by_mysql(subquery) || uses_temporary(inner) {
            continue;
        }
        let named = alias
            .columns
            .iter()
            .position(|c| same(&c.name.value, &column.value));
        let item = inner.projection.iter().enumerate().find(|(at, item)| {
            if !alias.columns.is_empty() {
                return Some(*at) == named;
            }
            match item {
                SelectItem::ExprWithAlias { alias, .. } => same(&alias.value, &column.value),
                SelectItem::UnnamedExpr(Expr::Identifier(name)) => same(&name.value, &column.value),
                SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => parts
                    .last()
                    .is_some_and(|name| same(&name.value, &column.value)),
                _ => false,
            }
        });
        if let Some((_, SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. })) =
            item
        {
            return Some((expr, inner));
        }
    }
    None
}

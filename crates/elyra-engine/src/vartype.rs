//! The declared type of a stored program's variable or parameter, and how a
//! value is stored in one: converted, rounded, padded, cut or refused as MySQL
//! does it, with its conditions. In strict mode what does not fit is an error;
//! outside it the nearest value is stored with a warning.
//!
//! [`VarType::parse`] reads a type where MySQL's grammar has one
//! (`sp_pdparam`, `DECLARE`, `RETURNS`), and [`VarType::store`] converts.

use elyra_core::{Collation, ColumnDef, ColumnType, Error, IntKind, Result, Value, YearWarning};

use crate::assign::{self, Origin};
use crate::convert;
use crate::diag::{self, Level};
use crate::proc::{Fail, Tokens};
use crate::routine_check::sp_error;
use crate::SpanTok;

type Parsed<T> = std::result::Result<T, Fail>;

/// The characters a VARCHAR may be declared with in utf8mb4, and the bytes a
/// VARBINARY may.
const MAX_VARCHAR: u64 = 16_383;
const MAX_VARBINARY: u64 = 65_535;

/// The type a variable, a parameter or a function's result is declared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VarType {
    kind: Kind,
    /// A text's collation when it compares exactly.
    collation: Collation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Int {
        bits: u8,
        unsigned: bool,
    },
    Decimal {
        precision: u8,
        scale: u8,
        unsigned: bool,
    },
    /// `FLOAT` (`single`) or `DOUBLE`, with the digits of `(M,D)`.
    Float {
        single: bool,
        digits: Option<(u8, u8)>,
        unsigned: bool,
    },
    Bit(u8),
    Year,
    Date,
    /// DATETIME or TIMESTAMP, with its fractional digits.
    DateTime {
        digits: u8,
        timestamp: bool,
    },
    Time(u8),
    /// Characters, for these three.
    Char(usize),
    Varchar(usize),
    /// Bytes, for the rest.
    Text(usize),
    Binary(usize),
    Varbinary(usize),
    Blob(usize),
    Enum(Vec<String>),
    Set(Vec<String>),
    Json,
    Vector(u32),
}

/// Where a value to store comes from, when MySQL tells it from a computed
/// one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Source {
    #[default]
    Computed,
    /// A VARCHAR variable or column: copied into a shorter VARCHAR, it is
    /// "Data truncated" (1265), spaces or not, where a computed string is
    /// "Data too long" (1406).
    Varchar,
    /// A hexadecimal or bit literal, which is a number where one is wanted:
    /// `X'41'` is 65 in an INT.
    Bits,
}

impl Source {
    /// Whether the expression `expr` is one hexadecimal or bit literal.
    pub(crate) fn of_literal(expr: &str) -> Source {
        let expr = expr.trim();
        let quoted = |rest: &str| {
            rest.strip_prefix('\'')
                .and_then(|r| r.strip_suffix('\''))
                .is_some_and(|r| r.bytes().all(|b| b.is_ascii_hexdigit()))
        };
        let bits = match expr.as_bytes() {
            [b'x' | b'X' | b'b' | b'B', b'\'', ..] => quoted(&expr[1..]),
            [b'0', b'x' | b'b', rest @ ..] => {
                !rest.is_empty() && rest.iter().all(u8::is_ascii_hexdigit)
            }
            _ => false,
        };
        match bits {
            true => Source::Bits,
            false => Source::Computed,
        }
    }
}

impl VarType {
    fn of(kind: Kind) -> VarType {
        VarType {
            kind,
            collation: Collation::Ci,
        }
    }

    /// The type `t` is at; `t` is past it then. `None` for a type whose values
    /// are kept as they are: the spatial types, which are text here.
    pub(crate) fn parse(t: &mut Tokens<'_>) -> Parsed<Option<VarType>> {
        let start = t.at();
        let Some(word) = t.word(0).map(str::to_ascii_lowercase) else {
            return Err(Fail::At(start));
        };
        t.advance(1);
        let int = |bits, t: &mut Tokens<'_>| {
            display_width(t)?;
            Ok(Some(VarType::of(Kind::Int {
                bits,
                unsigned: sign(t),
            })))
        };
        let of = |kind| Ok(Some(VarType::of(kind)));
        match word.as_str() {
            "tinyint" | "int1" => int(8, t),
            "smallint" | "int2" => int(16, t),
            "mediumint" | "int3" | "middleint" => int(24, t),
            "int" | "integer" | "int4" => int(32, t),
            "bigint" | "int8" => int(64, t),
            "bool" | "boolean" => of(Kind::Int {
                bits: 8,
                unsigned: false,
            }),
            "serial" => of(Kind::Int {
                bits: 64,
                unsigned: true,
            }),
            "bit" => {
                let width = length(t)?.unwrap_or(1);
                match width {
                    0 => Err(raise(3013, "Invalid size for column ''.")),
                    1..=64 => of(Kind::Bit(width as u8)),
                    _ => Err(Fail::Raise(convert::width_out_of_range(64, ""))),
                }
            }
            "decimal" | "dec" | "numeric" | "fixed" => {
                let (precision, scale) = numbers(t)?.unwrap_or((10, None));
                let precision = if precision == 0 { 10 } else { precision };
                let scale = scale.unwrap_or(0);
                check_digits(precision, scale, 65)?;
                let unsigned = sign(t);
                of(Kind::Decimal {
                    precision: precision as u8,
                    scale: scale as u8,
                    unsigned,
                })
            }
            "float" | "float4" | "float8" | "double" | "real" => {
                let mut single = matches!(word.as_str(), "float" | "float4");
                if word == "double" {
                    t.take_word("precision");
                }
                let digits = match numbers(t)? {
                    // FLOAT(p): the bits of its mantissa.
                    Some((bits, None)) if word == "float" => {
                        if bits > 53 {
                            return Err(raise(1063, "Incorrect column specifier for column ''"));
                        }
                        single = bits <= 24;
                        None
                    }
                    Some((_, None)) => return Err(Fail::At(start)),
                    Some((m, Some(d))) => {
                        check_digits(m, d, 255)?;
                        Some((m as u8, d as u8))
                    }
                    None => None,
                };
                let unsigned = sign(t);
                of(Kind::Float {
                    single,
                    digits,
                    unsigned,
                })
            }
            "year" => match length(t)? {
                None | Some(4) => of(Kind::Year),
                Some(_) => Err(Fail::Raise(Error::InvalidYearWidth)),
            },
            "date" => of(Kind::Date),
            "time" => {
                let digits = fraction(t)?;
                of(Kind::Time(digits))
            }
            "datetime" | "timestamp" => {
                let digits = fraction(t)?;
                of(Kind::DateTime {
                    digits,
                    timestamp: word == "timestamp",
                })
            }
            "json" => of(Kind::Json),
            "vector" => match length(t)? {
                Some(dimension) => of(Kind::Vector(
                    u32::try_from(dimension).map_err(|_| Fail::At(start))?,
                )),
                None => Err(Fail::At(start)),
            },
            "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring"
            | "multipolygon" | "geometrycollection" | "geomcollection" => Ok(None),
            "enum" | "set" => {
                let members = members(t, word == "set")?;
                let collation = charset(t)?.collation;
                Ok(Some(VarType {
                    kind: match word.as_str() {
                        "set" => Kind::Set(members),
                        _ => Kind::Enum(members),
                    },
                    collation,
                }))
            }
            "binary" => {
                let bytes = length(t)?.unwrap_or(1);
                too_long(bytes, 255)?;
                of(Kind::Binary(bytes as usize))
            }
            "varbinary" => {
                let bytes = length(t)?.ok_or_else(|| Fail::At(t.at()))?;
                too_long(bytes, MAX_VARBINARY)?;
                of(Kind::Varbinary(bytes as usize))
            }
            "tinyblob" => of(Kind::Blob(255)),
            "blob" => {
                let bytes = length(t)?;
                of(Kind::Blob(smallest(bytes, 1)))
            }
            "mediumblob" => of(Kind::Blob(smallest(Some(65_536), 1))),
            "longblob" => of(Kind::Blob(smallest(Some(1 << 24), 1))),
            "long" => {
                if t.take_word("varbinary") {
                    return of(Kind::Blob(smallest(Some(65_536), 1)));
                }
                if !t.take_word("varchar") && t.take_word("char") {
                    t.take_word("varying");
                }
                text(t, Kind::Text(smallest(Some(65_536), 1)))
            }
            "tinytext" => text(t, Kind::Text(255)),
            "text" => {
                let characters = length(t)?;
                text(t, Kind::Text(smallest(characters, 4)))
            }
            "mediumtext" => text(t, Kind::Text(smallest(Some(65_536), 1))),
            "longtext" => text(t, Kind::Text(smallest(Some(1 << 24), 1))),
            "char" | "character" | "nchar" | "varchar" | "varcharacter" | "nvarchar"
            | "national" => {
                let mut varying = matches!(word.as_str(), "varchar" | "varcharacter" | "nvarchar");
                if word == "national" {
                    match t.word(0).map(str::to_ascii_lowercase).as_deref() {
                        Some("char" | "character") => {}
                        Some("varchar" | "varcharacter") => varying = true,
                        _ => return Err(Fail::At(t.at())),
                    }
                    t.advance(1);
                }
                if !varying {
                    varying = t.take_word("varying")
                        || word == "nchar" && t.take_word("varchar")
                        || word == "nchar" && t.take_word("varcharacter");
                }
                let after = t.at();
                match (length(t)?, varying) {
                    (Some(n), true) => string(t, Kind::Varchar(n as usize)),
                    (n, false) => string(t, Kind::Char(n.unwrap_or(1) as usize)),
                    (None, true) => Err(Fail::At(after)),
                }
            }
            _ => Err(Fail::At(start)),
        }
    }

    /// Whether a variable of the type may be a `LIMIT` operand.
    pub(crate) fn is_integer(&self) -> bool {
        matches!(self.kind, Kind::Int { .. })
    }

    /// Whether a value too long for the type depends on its [`Source`].
    pub(crate) fn is_varchar(&self) -> bool {
        matches!(self.kind, Kind::Varchar(_))
    }

    /// The number of `value`, an ENUM's or SET's of the type, where a number
    /// is wanted: a member's position, and the bits of a SET's.
    fn number(&self, value: &Value) -> Option<Value> {
        let text = match value {
            Value::Text(text) => text.as_str(),
            _ => return None,
        };
        let position = |members: &[String], text: &str| members.iter().position(|m| m == text);
        match &self.kind {
            Kind::Enum(members) => Some(Value::Int(
                position(members, text).map_or(0, |at| at as i64 + 1),
            )),
            Kind::Set(members) => Some(Value::UInt(
                text.split(',')
                    .filter_map(|member| position(members, member))
                    .fold(0u64, |bits, at| bits | 1 << at),
            )),
            _ => None,
        }
    }

    /// `value` of a variable of this type as a value to store in one of type
    /// `target`, and what kind of source it is.
    pub(crate) fn as_source(&self, value: Value, target: &VarType) -> (Value, Source) {
        if let (true, Some(number)) = (target.is_numeric(), self.number(&value)) {
            return (number, Source::Computed);
        }
        let value = assign::adapt(value, target.target(), || assign::Source {
            origin: Origin::Column,
            bit: match self.kind {
                Kind::Bit(width) => Some(width),
                _ => None,
            },
        });
        // Text of another collation is converted, as a computed one is.
        let source = match self.is_varchar() && self.collation == target.collation {
            true => Source::Varchar,
            false => Source::Computed,
        };
        (value, source)
    }

    /// What a value assigned to the type is stored in (see [`crate::assign`]).
    pub(crate) fn target(&self) -> assign::Target {
        match self.kind {
            Kind::Int { .. } => assign::Target::Integer,
            Kind::Bit(_) => assign::Target::Bit,
            Kind::Decimal { .. } | Kind::Float { .. } => assign::Target::Number,
            Kind::Year => assign::Target::Year,
            Kind::Text(_) | Kind::Blob(_) => assign::Target::LongText,
            _ => assign::Target::Other,
        }
    }

    fn is_numeric(&self) -> bool {
        matches!(
            self.kind,
            Kind::Int { .. }
                | Kind::Decimal { .. }
                | Kind::Float { .. }
                | Kind::Year
                | Kind::Bit(_)
        )
    }

    /// `value` of `column` as a value to store in a variable of this type:
    /// see [`as_source`](Self::as_source).
    pub(crate) fn column_source(&self, value: Value, column: &ColumnDef) -> (Value, Source) {
        let about = &column.result_metadata;
        if let (true, Some(members), Value::Text(text)) = (self.is_numeric(), about.members, &value)
        {
            if let Some(number) = members.number(text) {
                return (Value::UInt(number), Source::Computed);
            }
        }
        let value = assign::adapt(value, self.target(), || assign::Source::of_result(column));
        let varchar = column.ty == ColumnType::Text
            && about
                .character_max_length
                .is_some_and(|length| u64::from(length) <= MAX_VARCHAR)
            && about.members.is_none()
            && column.collation == self.collation;
        let source = match varchar {
            true => Source::Varchar,
            false => Source::Computed,
        };
        (value, source)
    }

    /// `value` as a literal of the type, for a statement's text, where the
    /// value alone does not tell the type. `quoted` writes text.
    pub(crate) fn literal(
        &self,
        value: &Value,
        quoted: impl Fn(&Value) -> String,
    ) -> Option<String> {
        match (value, &self.kind) {
            (Value::UInt(_), Kind::Bit(width)) => Some(crate::predicate::field_literal(
                value,
                Some(*width),
                false,
                String::new(),
            )),
            // `1` would be an integer.
            (Value::Float(f), Kind::Float { .. }) if f.is_finite() => {
                Some(match f.is_sign_negative() {
                    true => format!(" {f:e}"),
                    false => format!("{f:e}"),
                })
            }
            // A document, and not the text of one.
            (Value::Json(_), Kind::Json) => Some(format!("CAST({} AS JSON)", quoted(value))),
            (Value::Text(_), _) if self.collation != Collation::Ci => Some(
                crate::predicate::read_literal(value, self.collation, quoted(value)),
            ),
            _ => None,
        }
    }

    /// The fractional digits a date or time type has.
    pub(crate) fn fractional_digits(&self) -> Option<u8> {
        match self.kind {
            Kind::DateTime { digits, .. } | Kind::Time(digits) => Some(digits),
            Kind::Date => Some(0),
            _ => None,
        }
    }

    /// `value` stored in the variable `name` of this type, as MySQL stores
    /// it. `strict` is whether what does not fit is an error; it is a warning
    /// otherwise, and the nearest value is stored.
    pub(crate) fn store(
        &self,
        name: &str,
        value: Value,
        source: &Source,
        strict: bool,
    ) -> Result<Value> {
        if value.is_null() {
            return Ok(Value::Null);
        }
        let to = Target {
            name,
            row: 1,
            strict,
            column: false,
        };
        let value = match (value, source) {
            (Value::Bytes(bytes), Source::Bits) if self.wants_bits_as_number() => {
                match bits_number(&bytes) {
                    Some(number) => Value::UInt(number),
                    None => Value::UInt(u64::MAX),
                }
            }
            (value, _) => value,
        };
        match &self.kind {
            Kind::Int { bits, unsigned } => to.integer(&value, *bits, *unsigned),
            Kind::Decimal {
                precision,
                scale,
                unsigned,
            } => to.decimal(&value, *precision, *scale, *unsigned),
            Kind::Float {
                single,
                digits,
                unsigned,
            } => to.float(&value, *single, *digits, *unsigned),
            Kind::Bit(width) => to.bit(&value, *width),
            Kind::Year => to.year(value),
            Kind::Date => to.temporal(value, ColumnType::Date, 0, false),
            Kind::DateTime { digits, timestamp } => {
                to.temporal(value, ColumnType::DateTime, *digits, *timestamp)
            }
            Kind::Time(digits) => to.temporal(value, ColumnType::Time, *digits, false),
            Kind::Char(length) => {
                let text = to.text(value, Some(*length))?;
                let stored = to.fit_characters(text, *length, Spaces::Dropped)?;
                Ok(Value::Text(stored.trim_end_matches(' ').to_string()))
            }
            Kind::Varchar(length) => {
                let text = to.text(value, Some(*length))?;
                let spaces = match source {
                    Source::Varchar => Spaces::Data,
                    _ => Spaces::Noted,
                };
                to.fit_characters(text, *length, spaces).map(Value::Text)
            }
            Kind::Text(bytes) => {
                let mut text = to.text(value, None)?;
                if text.len() > *bytes {
                    to.too_long()?;
                    let mut cut = *bytes;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                }
                Ok(Value::Text(text))
            }
            Kind::Binary(length) => {
                let mut bytes = to.bytes(value, *length, Some(*length))?;
                bytes.resize(*length, 0);
                Ok(Value::Bytes(bytes))
            }
            Kind::Varbinary(length) => to.bytes(value, *length, Some(*length)).map(Value::Bytes),
            Kind::Blob(length) => to.bytes(value, *length, None).map(Value::Bytes),
            Kind::Enum(members) => to.member(&value, members, self.collation),
            Kind::Set(members) => to.set(&value, members, self.collation),
            Kind::Json => to.json(value, source),
            Kind::Vector(dimension) => {
                let column = ColumnDef::new(name, ColumnType::Vector(*dimension), true);
                crate::exec::assigned_value(strict, value, &column, 1)
            }
        }
    }

    fn wants_bits_as_number(&self) -> bool {
        matches!(
            self.kind,
            Kind::Int { .. } | Kind::Decimal { .. } | Kind::Float { .. } | Kind::Year
        )
    }
}

/// What is done with the spaces a string ends with beyond the length of what
/// it is stored in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spaces {
    /// Dropped without a word: CHAR.
    Dropped,
    /// Dropped with note 1265: VARCHAR.
    Noted,
    /// Truncated as anything else is, by 1265 (see [`Source::Varchar`]).
    Data,
}

/// The variable or column a value is stored in.
struct Target<'a> {
    name: &'a str,
    /// The row of the statement, for the conditions.
    row: usize,
    strict: bool,
    /// A table's column: every DECIMAL in it has the column's scale.
    column: bool,
}

/// `value` as `column`, a number of a table (a YEAR and a BIT too), stores it in
/// row `row` of a statement: rounded, clipped or refused as MySQL does it,
/// with its conditions. `strict` as in [`VarType::store`].
pub(crate) fn store_number(
    value: Value,
    column: &ColumnDef,
    strict: bool,
    row: usize,
) -> Result<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let to = Target {
        name: &column.name,
        row,
        strict,
        column: true,
    };
    if let Some(width) = column.result_metadata.bit {
        return to.bit(&value, width);
    }
    if column.result_metadata.year {
        return to.year(value);
    }
    let number = column.result_metadata.number.unwrap_or_default();
    match column.ty {
        // It keeps whether the TINYINT(1) it is declared as is 0.
        ColumnType::Bool => Ok(match to.integer(&value, 8, false)? {
            Value::Int(i) => Value::Bool(i != 0),
            other => other,
        }),
        ColumnType::Int | ColumnType::UInt => {
            to.integer(&value, integer_bits(column), column.ty == ColumnType::UInt)
        }
        ColumnType::Decimal(precision, scale) => {
            to.decimal(&value, precision, scale, number.unsigned)
        }
        _ => to.float(&value, number.single, number.digits, number.unsigned),
    }
}

/// The binary string `bytes` as the text `column` stores: refused in strict
/// mode when they are not UTF-8, and cut before the first that is not without.
pub(crate) fn text_of_bytes(
    bytes: Vec<u8>,
    column: &ColumnDef,
    strict: bool,
    row: usize,
) -> Result<Value> {
    let (mut bytes, valid) = match String::from_utf8(bytes) {
        Ok(text) => return Ok(Value::Text(text)),
        Err(error) => {
            let valid = error.utf8_error().valid_up_to();
            (error.into_bytes(), valid)
        }
    };
    let message = || {
        let rest = &bytes[valid..];
        let mut shown = String::new();
        for &byte in rest.iter().take(6) {
            match byte {
                0x20..=0x7f => shown.push(char::from(byte)),
                _ => shown.push_str(&format!("\\x{byte:02X}")),
            }
        }
        let more = if rest.len() > 6 { "..." } else { "" };
        let name = &column.name;
        format!("Incorrect string value: '{shown}{more}' for column '{name}' at row {row}")
    };
    if strict {
        return Err(Error::Raised(1366, message()));
    }
    diag::warning(1366, message);
    bytes.truncate(valid);
    Ok(Value::Text(String::from_utf8(bytes).unwrap_or_default()))
}

/// The width of an integer column: 64 where none is declared.
pub(crate) fn integer_bits(column: &ColumnDef) -> u8 {
    match column.result_metadata.declared_int.map(|int| int.kind) {
        Some(IntKind::Tiny) => 8,
        Some(IntKind::Short) => 16,
        Some(IntKind::Medium) => 24,
        Some(IntKind::Long) => 32,
        None => 64,
    }
}

/// Whether the integer `value` is one `column` holds as it is.
#[inline]
pub(crate) fn is_integer_of(value: &Value, column: &ColumnDef) -> bool {
    let bits = match (value, &column.ty) {
        (Value::Bool(_), ColumnType::Bool) => return true,
        (Value::Int(i), ColumnType::Int) => 65 - i.unsigned_abs().leading_zeros(),
        (Value::UInt(u), ColumnType::UInt) => 64 - u.leading_zeros(),
        _ => return false,
    };
    column.result_metadata.bit.is_none()
        && !column.result_metadata.year
        && bits <= u32::from(integer_bits(column))
}

/// Whether `column`, a number, can hold the stored number
/// `value`: one stored before its range was enforced may be out of it.
pub(crate) fn number_in_range(value: &Value, column: &ColumnDef) -> bool {
    let number = column.result_metadata.number.unwrap_or_default();
    match (value, &column.ty) {
        (Value::Decimal(units, from), ColumnType::Decimal(precision, scale)) => {
            convert::fit_decimal(*units, *from, *precision, *scale, number.unsigned).is_some()
        }
        (Value::Float(f), ColumnType::Float) => {
            let (low, high) = float_range(number.single, number.digits, number.unsigned);
            (low..=high).contains(f)
        }
        (Value::Int(_), ColumnType::Int) | (Value::UInt(_), ColumnType::UInt)
            if column.result_metadata.bit.is_none() =>
        {
            let signed = column.ty == ColumnType::Int;
            let low = -(1i128 << (integer_bits(column) - 1));
            is_integer_of(value, column)
                || signed && matches!(value, Value::Int(i) if i128::from(*i) == low)
        }
        _ => true,
    }
}

/// The least and the greatest value of a FLOAT (`single`) or DOUBLE.
fn float_range(single: bool, digits: Option<(u8, u8)>, unsigned: bool) -> (f64, f64) {
    let high = match digits {
        Some((m, d)) => 10f64.powi(i32::from(m) - i32::from(d)) - 1.0 / 10f64.powi(i32::from(d)),
        None if single => f64::from(f32::MAX),
        None => f64::MAX,
    };
    (if unsigned { 0.0 } else { -high }, high)
}

impl Target<'_> {
    /// Raise a condition: an error in strict mode, a warning otherwise.
    fn refuse(&self, code: u16, message: String) -> Result<()> {
        if self.strict {
            return Err(sp_error(code, message));
        }
        diag::warning(code, || message);
        Ok(())
    }

    fn out_of_range_text(&self) -> String {
        format!(
            "Out of range value for column '{}' at row {}",
            self.name, self.row
        )
    }

    fn out_of_range(&self) -> Result<()> {
        self.refuse(1264, self.out_of_range_text())
    }

    fn truncated_text(&self) -> String {
        format!(
            "Data truncated for column '{}' at row {}",
            self.name, self.row
        )
    }

    fn truncated(&self) -> Result<()> {
        self.refuse(1265, self.truncated_text())
    }

    /// Note 1265, which strict mode raises too.
    fn note_truncated(&self) {
        diag::raise(Level::Note, 1265, || self.truncated_text());
    }

    fn incorrect(&self, kind: &str, value: &str) -> Result<()> {
        self.refuse(
            1366,
            format!(
                "Incorrect {kind} value: '{value}' for column '{}' at row {}",
                self.name, self.row
            ),
        )
    }

    /// 1406 in strict mode, and outside it the 1265 of a value that is cut.
    fn too_long(&self) -> Result<()> {
        if self.strict {
            return Err(sp_error(
                1406,
                format!("Data too long for column '{}' at row 1", self.name),
            ));
        }
        self.truncated()
    }

    /// `value` as a number where it is no text, and the text otherwise.
    fn number(&self, value: &Value) -> Result<Number> {
        Ok(match value {
            Value::Bool(b) => Number::Exact(i128::from(*b), 0),
            Value::Int(i) => Number::Exact(i128::from(*i), 0),
            Value::UInt(u) => Number::Exact(i128::from(*u), 0),
            Value::Decimal(units, scale) => Number::Exact(*units, *scale),
            Value::Float(f) => Number::Double(*f),
            Value::Date(_) | Value::DateTime(_) | Value::Time(_) => match value.temporal_number() {
                Some(Value::Decimal(units, scale)) => Number::Exact(units, scale),
                Some(Value::Int(i)) => Number::Exact(i128::from(i), 0),
                _ => Number::Exact(0, 0),
            },
            Value::Json(text) => match elyra_core::json::parse(text) {
                Some(elyra_core::json::Json::Num(n)) => Number::Text(n),
                Some(elyra_core::json::Json::Bool(b)) => Number::Exact(i128::from(b), 0),
                // A string has to be all a number: elsewhere the start is one.
                Some(elyra_core::json::Json::Str(s)) => {
                    match !s.trim().is_empty() && convert::is_double_text(&s) {
                        true => Number::Text(s),
                        false => Number::BadJson(s),
                    }
                }
                _ => Number::BadJson(String::new()),
            },
            Value::Bytes(bytes) => Number::Text(String::from_utf8_lossy(bytes).into_owned()),
            other => Number::Text(other.to_wire_string().unwrap_or_default()),
        })
    }

    /// MySQL's 3156 for JSON that is no `kind`.
    fn no_json_number(&self, kind: &str) -> Result<()> {
        self.refuse(
            3156,
            format!(
                "Invalid JSON value for CAST to {kind} from column {}",
                self.name
            ),
        )
    }

    fn integer(&self, value: &Value, bits: u8, unsigned: bool) -> Result<Value> {
        let (low, high): (i128, i128) = match unsigned {
            true => (0, (1 << bits) - 1),
            false => (-(1 << (bits - 1)), (1 << (bits - 1)) - 1),
        };
        // The value rounded, and whether it was negative before it was: -0.4
        // is out of an UNSIGNED's range.
        let rounded = crate::assign::whole_seconds(value);
        let (number, negative) = match self.number(rounded.as_ref().unwrap_or(value))? {
            Number::Exact(units, scale) => (round_units(units, scale), units < 0),
            // MySQL rounds a DOUBLE to the even one of two integers.
            Number::Double(f) => (f.round_ties_even() as i128, f < 0.0),
            Number::BadJson(text) => {
                self.no_json_number("INTEGER")?;
                let number = integer_of(&text).map_or(0, |(number, _)| number);
                (number, number < 0)
            }
            Number::Text(text) => {
                let read = integer_of(&text);
                match read {
                    Some((number, rest)) => {
                        let fits = (low..=high).contains(&number);
                        if rest && fits {
                            self.truncated()?;
                        }
                        (number, number < 0)
                    }
                    None => {
                        self.incorrect("integer", &text)?;
                        (0, false)
                    }
                }
            }
        };
        let stored = number.clamp(low, high);
        if stored != number || unsigned && negative {
            self.out_of_range()?;
        }
        Ok(match unsigned {
            true => Value::UInt(stored as u64),
            false => Value::Int(stored as i64),
        })
    }

    fn decimal(&self, value: &Value, precision: u8, scale: u8, unsigned: bool) -> Result<Value> {
        let exact = match value {
            Value::Decimal(units, from) => Some((*units, *from)),
            Value::Int(i) => Some((i128::from(*i), 0)),
            Value::UInt(u) => Some((i128::from(*u), 0)),
            _ => None,
        };
        let fitted = exact.and_then(|(units, from)| {
            convert::fit_decimal(units, from, precision, scale, unsigned)
        });
        if let Some((units, rounded)) = fitted {
            if rounded {
                self.note_truncated();
            }
            return Ok(Value::Decimal(units, scale));
        }
        let read = match self.number(value)? {
            Number::Exact(units, from) => Value::Decimal(units, from)
                .to_wire_string()
                .unwrap_or_default(),
            Number::Double(f) => format!("{f:e}"),
            Number::BadJson(text) => {
                self.no_json_number("DECIMAL")?;
                text
            }
            Number::Text(text) => {
                if convert::decimal_text(&text).truncated {
                    if self.strict {
                        self.incorrect("decimal", &text)?;
                    }
                    // Outside strict mode a number with text after it is
                    // truncated, and no number at all incorrect.
                    match convert::decimal_text(&text).digits.is_empty()
                        && !text.trim_start().starts_with(['0', '.', '-', '+'])
                    {
                        true => self.incorrect("decimal", &text)?,
                        false => self.note_truncated(),
                    }
                }
                text
            }
        };
        let read = convert::decimal_text(&read);
        // A decimal has 38 digits at most here. In a wider type, a number
        // that needs them before the point has fewer behind it.
        let whole = read.point.clamp(0, 38) as u8;
        let scale = match precision > 38 && whole <= precision - scale && !self.column {
            true => scale.min(38 - whole),
            false => scale,
        };
        let (units, clamped) = read.to_units(precision, scale);
        // Clipping to 38 digits is not MySQL's: the nearest value cannot be
        // held.
        if clamped && precision > 38 && self.column {
            return Err(Error::OutOfRange(self.out_of_range_text()));
        }
        let below_zero = unsigned && read.negative && !read.digits.is_empty();
        if clamped || below_zero {
            self.out_of_range()?;
        } else if (read.digits.len() as i64) > read.point + i64::from(scale)
            && read
                .digits
                .iter()
                .skip((read.point + i64::from(scale)).max(0) as usize)
                .any(|d| *d != 0)
        {
            self.note_truncated();
        }
        let units = match unsigned {
            true => units.max(0),
            false => units,
        };
        Ok(Value::Decimal(units, scale))
    }

    fn float(
        &self,
        value: &Value,
        single: bool,
        digits: Option<(u8, u8)>,
        unsigned: bool,
    ) -> Result<Value> {
        let (low, high) = float_range(single, digits, unsigned);
        if let (Value::Float(f), None) = (value, digits) {
            if (low..=high).contains(f) {
                return Ok(Value::Float(*f));
            }
        }
        let number = match self.number(value)? {
            Number::Exact(units, scale) => Value::Decimal(units, scale)
                .to_wire_string()
                .and_then(|text| text.parse().ok())
                .unwrap_or(0.0),
            Number::Double(f) => f,
            Number::BadJson(text) => {
                self.no_json_number("DOUBLE")?;
                Value::Text(text).as_mysql_f64().unwrap_or(0.0)
            }
            Number::Text(text) => {
                if text.trim().is_empty() || !convert::is_double_text(&text) {
                    self.truncated()?;
                }
                // Past a DOUBLE's range it is infinite, and refused below.
                match text.trim().parse::<f64>() {
                    Ok(f) => f,
                    Err(_) => Value::Text(text).as_mysql_f64().unwrap_or(0.0),
                }
            }
        };
        let mut stored = number;
        if let Some((_, d)) = digits {
            let unit = 10f64.powi(i32::from(d));
            let whole = number.trunc();
            let rounded = whole + ((number - whole) * unit).round_ties_even() / unit;
            if rounded.is_finite() {
                stored = rounded;
            }
        }
        if unsigned && number < 0.0 || stored < low || stored > high {
            self.out_of_range()?;
            // 0 and not -0 for an UNSIGNED.
            stored = stored.clamp(low, high) + 0.0;
        }
        Ok(Value::Float(stored))
    }

    fn bit(&self, value: &Value, width: u8) -> Result<Value> {
        let max = u64::MAX >> (64 - width);
        // A string is its bytes, anything else its integer value.
        let bits = match value {
            Value::Text(_) | Value::Bytes(_) | Value::Json(_) => {
                let bytes = match value {
                    Value::Bytes(bytes) => bytes.clone(),
                    other => other.to_wire_string().unwrap_or_default().into_bytes(),
                };
                bits_number(&bytes)
            }
            other => {
                let rounded = assign::whole_seconds(other);
                let number = match self.number(rounded.as_ref().unwrap_or(other))? {
                    Number::Exact(units, 0) => units,
                    Number::Exact(units, _) if units < 0 => {
                        self.out_of_range()?;
                        return Ok(Value::UInt(0));
                    }
                    Number::Exact(units, scale) => round_units(units, scale),
                    Number::Double(f) => f.round_ties_even() as i128,
                    _ => 0,
                };
                match i64::try_from(number) {
                    Ok(signed) => Some(signed as u64),
                    Err(_) => u64::try_from(number).ok(),
                }
            }
        };
        match bits {
            Some(bits) if bits <= max => Ok(Value::UInt(bits)),
            _ if self.strict => Err(sp_error(
                1406,
                format!(
                    "Data too long for column '{}' at row {}",
                    self.name, self.row
                ),
            )),
            _ => {
                self.out_of_range()?;
                Ok(Value::UInt(max))
            }
        }
    }

    fn year(&self, value: Value) -> Result<Value> {
        let value = match value {
            Value::Json(_) => match self.number(&value)? {
                Number::Text(text) => match text.parse() {
                    Ok(number) => Value::Int(number),
                    Err(_) => Value::Text(text),
                },
                _ => {
                    self.incorrect("integer", &value.to_wire_string().unwrap_or_default())?;
                    return Ok(Value::Int(0));
                }
            },
            Value::Bytes(bytes) => Value::Text(String::from_utf8_lossy(&bytes).into_owned()),
            // A time is today's.
            Value::Time(time) => Value::DateTime(crate::predicate::today_micros() + time),
            other => other,
        };
        let Some((year, warning)) = value.to_year() else {
            return Ok(Value::Null);
        };
        match warning {
            None => {}
            Some(YearWarning::OutOfRange) => self.out_of_range()?,
            Some(YearWarning::NotANumber) => {
                self.incorrect("integer", &value.to_wire_string().unwrap_or_default())?;
                return Ok(Value::Int(0));
            }
            Some(YearWarning::Truncated) => self.truncated()?,
        }
        Ok(Value::Int(year))
    }

    fn temporal(&self, value: Value, ty: ColumnType, digits: u8, timestamp: bool) -> Result<Value> {
        let original = value.to_wire_string();
        let value = match value {
            Value::Bytes(bytes) => Value::Text(String::from_utf8_lossy(&bytes).into_owned()),
            Value::Json(text) => {
                let text = match elyra_core::json::parse(&text) {
                    Some(elyra_core::json::Json::Str(text)) => Value::Text(text),
                    _ => Value::Null,
                };
                let read = match ty {
                    ColumnType::Time => text.read_time().is_some(),
                    _ => matches!(&text, Value::Text(t)
                        if elyra_core::datetime::check_datetime(t).is_ok()),
                };
                if !read {
                    self.no_json_number("DATE/TIME/DATETIME/TIMESTAMP")?;
                    return Ok(Value::Null);
                }
                text
            }
            // A date has no time.
            Value::Date(_) if ty == ColumnType::Time => Value::Time(0),
            // A time is today's, as in MySQL.
            Value::Time(time) if ty != ColumnType::Time => {
                Value::DateTime(crate::predicate::today_micros() + time)
            }
            Value::Bool(b) => Value::Int(i64::from(b)),
            other => other,
        };
        // A zero month or day (`'2024-00-10'`) is kept where `NO_ZERO_IN_DATE`
        // allows it, as MySQL keeps it; ElyraSQL's dates cannot hold one, and
        // it was the zero date.
        if ty != ColumnType::Time && crate::exec::zero_in_date_kept(&value) {
            if timestamp && !self.strict {
                self.out_of_range()?;
                return Ok(Value::Text("0000-00-00 00:00:00".into()));
            }
            if !timestamp {
                return Ok(value);
            }
        }
        if ty == ColumnType::Time && matches!(&value, Value::Text(text) if text.is_empty()) {
            return Ok(Value::Time(0));
        }
        // A number beyond a TIME's range is its end, where text is.
        if ty == ColumnType::Time && !self.strict && value.read_time().is_none() {
            if let Some(number) = value.as_f64().filter(|n| n.abs() > 8_385_959.0) {
                const END: i64 = ((838 * 60 + 59) * 60 + 59) * 1_000_000;
                self.out_of_range()?;
                return Ok(Value::Time(if number < 0.0 { -END } else { END }));
            }
        }
        let time = ty == ColumnType::Time;
        let drops_part = match ty {
            ColumnType::Date => has_time_of_day(&value),
            ColumnType::Time => has_date(&value),
            _ => false,
        };
        let mut column = ColumnDef::new(self.name, ty, true);
        column.result_metadata.fractional_digits = Some(digits);
        let written = value.to_wire_string();
        // A date without a time is cut, where other text is out of range.
        let only_date = time
            && !drops_part
            && !self.strict
            && matches!(&value, Value::Text(text) if starts_as_date(text));
        let stored = if only_date {
            self.truncated()?;
            diag::quiet(|| crate::exec::assigned_value(self.strict, value, &column, 1))?
        } else {
            crate::exec::assigned_value(self.strict, value, &column, 1)?
        };
        if drops_part {
            match self.strict {
                true => diag::note(1292, || {
                    format!(
                        "Incorrect {} value: '{}' for column '{}' at row 1",
                        if time { "time" } else { "date" },
                        original.unwrap_or_default(),
                        self.name
                    )
                }),
                false => self.note_truncated(),
            }
        }
        // A TIMESTAMP is from 1970-01-01 00:00:01 to 2038-01-19 03:14:07 UTC.
        if let (true, Value::DateTime(t)) = (timestamp, &stored) {
            if !(1_000_000..2_147_483_648_000_000).contains(t) {
                if self.strict {
                    return Err(sp_error(
                        1292,
                        format!(
                            "Incorrect datetime value: '{}' for column '{}' at row 1",
                            written.unwrap_or_default(),
                            self.name
                        ),
                    ));
                }
                self.out_of_range()?;
                return Ok(Value::Text("0000-00-00 00:00:00".into()));
            }
        }
        Ok(match stored {
            // What a column stores for no time.
            Value::Text(_) if time => Value::Time(0),
            stored => stored,
        })
    }

    /// `value` as text for a string of up to `width` characters, when the
    /// type has a width: a DOUBLE is written to fit it.
    fn text(&self, value: Value, width: Option<usize>) -> Result<String> {
        match value {
            Value::Text(text) | Value::Json(text) => Ok(text),
            Value::Bytes(bytes) => match String::from_utf8(bytes) {
                Ok(text) => Ok(text),
                Err(error) => {
                    let valid = error.utf8_error().valid_up_to();
                    let bytes = error.into_bytes();
                    let shown: String = bytes[valid..]
                        .iter()
                        .take(6)
                        .map(|b| match b {
                            0x20..=0x7e => char::from(*b).to_string(),
                            _ => format!("\\x{b:02X}"),
                        })
                        .collect();
                    let more = if bytes.len() - valid > 6 { "..." } else { "" };
                    self.incorrect("string", &format!("{shown}{more}"))?;
                    Ok(String::from_utf8_lossy(&bytes[..valid]).into_owned())
                }
            },
            Value::Float(f) => self.double(f, width),
            other => Ok(other.to_wire_string().unwrap_or_default()),
        }
    }

    /// `f` as text for a string `width` characters wide, if it has a width.
    fn double(&self, f: f64, width: Option<usize>) -> Result<String> {
        let full = elyra_core::value::double_text(f);
        match width {
            Some(width) if full.len() > width => {
                let (text, fits) = double_in_width(f, width);
                // Too long all the same: what stores the text says so when it
                // is cut, and this when it is not.
                if !fits && text.len() <= width {
                    self.too_long()?;
                }
                Ok(text)
            }
            _ => Ok(full),
        }
    }

    fn fit_characters(&self, mut text: String, length: usize, spaces: Spaces) -> Result<String> {
        let Some((cut, _)) = text.char_indices().nth(length) else {
            return Ok(text);
        };
        let only_spaces = text[cut..].bytes().all(|b| b == b' ');
        match (only_spaces, spaces) {
            (_, Spaces::Data) => self.truncated()?,
            (true, Spaces::Dropped) => {}
            (true, Spaces::Noted) => self.note_truncated(),
            (false, _) => self.too_long()?,
        }
        text.truncate(cut);
        Ok(text)
    }

    fn bytes(&self, value: Value, length: usize, width: Option<usize>) -> Result<Vec<u8>> {
        let mut bytes = match value {
            Value::Bytes(bytes) => bytes,
            Value::Float(f) => self.double(f, width)?.into_bytes(),
            other => other.to_wire_string().unwrap_or_default().into_bytes(),
        };
        if bytes.len() > length {
            self.too_long()?;
            bytes.truncate(length);
        }
        Ok(bytes)
    }

    /// An ENUM's member: by its text, or by its position for a number, or for
    /// text that is one and no member.
    fn member(&self, value: &Value, members: &[String], collation: Collation) -> Result<Value> {
        let by_position = |at: i128| {
            usize::try_from(at)
                .ok()
                .and_then(|at| at.checked_sub(1))
                .and_then(|at| members.get(at))
        };
        let found = match self.string_or_number(value)? {
            Ok(text) => {
                let text = text.trim_end_matches(' ');
                members
                    .iter()
                    .find(|m| same(m, text, collation))
                    .or_else(|| by_position(text.parse().ok()?))
            }
            Err(number) => by_position(number),
        };
        match found {
            Some(member) => Ok(Value::Text(member.clone())),
            None => {
                self.truncated()?;
                Ok(Value::Text(String::new()))
            }
        }
    }

    /// A SET's members, in the order it declares them.
    fn set(&self, value: &Value, members: &[String], collation: Collation) -> Result<Value> {
        let all = u64::MAX
            .checked_shr(64 - members.len().min(64) as u32)
            .unwrap_or(0);
        let mut unknown = false;
        let mut from_bits = |number: i128| {
            unknown = number < 0 || number as u128 & !u128::from(all) != 0;
            number as u64 & all
        };
        let bits = match self.string_or_number(value)? {
            Err(number) => from_bits(number),
            Ok(text) if text.is_empty() => 0,
            Ok(text) => {
                let mut bits = 0u64;
                let mut missing = false;
                for part in text.split(',') {
                    match members
                        .iter()
                        .position(|m| same(m, part.trim_end_matches(' '), collation))
                    {
                        Some(at) => bits |= 1 << at,
                        None => missing = true,
                    }
                }
                match text.trim().parse::<i128>() {
                    Ok(number) if missing && bits == 0 => from_bits(number),
                    _ => {
                        unknown = missing;
                        bits
                    }
                }
            }
        };
        if unknown {
            self.truncated()?;
        }
        let chosen: Vec<&str> = members
            .iter()
            .enumerate()
            .filter(|(at, _)| bits >> at & 1 == 1)
            .map(|(_, member)| member.as_str())
            .collect();
        Ok(Value::Text(chosen.join(",")))
    }

    /// `value` as an ENUM or SET reads it: text, or a number's integer part.
    fn string_or_number(&self, value: &Value) -> Result<std::result::Result<String, i128>> {
        Ok(match value {
            Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Decimal(..)
            | Value::Float(_) => match self.number(value)? {
                Number::Exact(units, scale) => {
                    Err(units / 10i128.checked_pow(u32::from(scale)).unwrap_or(i128::MAX))
                }
                Number::Double(f) => Err(f as i128),
                _ => Err(0),
            },
            Value::Bytes(bytes) => Ok(String::from_utf8_lossy(bytes).into_owned()),
            other => Ok(other.to_wire_string().unwrap_or_default()),
        })
    }

    /// JSON is refused outside strict mode too.
    fn json(&self, value: Value, source: &Source) -> Result<Value> {
        let invalid = |why: &str, at: usize| {
            sp_error(
                3140,
                format!(
                    "Invalid JSON text: \"{why}\" at position {at} in value for column '.{}'.",
                    self.name
                ),
            )
        };
        match value {
            Value::Json(text) => Ok(Value::Json(
                elyra_core::json::parse(&text)
                    .map(|json| json.to_json_string())
                    .unwrap_or(text),
            )),
            Value::Text(text) => match elyra_core::json::canonical(&text) {
                Some(json) => Ok(Value::Json(json)),
                None => {
                    let (why, at) = crate::jsonerror::of(&text);
                    Err(invalid(why, at))
                }
            },
            Value::Bytes(_) if *source != Source::Varchar => Err(sp_error(
                3144,
                "Cannot create a JSON value from a string with CHARACTER SET 'binary'.".into(),
            )),
            _ => Err(invalid("not a JSON text, may need CAST", 0)),
        }
    }
}

enum Number {
    /// Unscaled digits and their scale.
    Exact(i128, u8),
    Double(f64),
    Text(String),
    /// JSON that is no number. What a string starts with is one outside
    /// strict mode; empty for anything else.
    BadJson(String),
}

/// The integer text starts with, rounded, and whether anything but spaces
/// follows it. `None` when there is no number.
fn integer_of(text: &str) -> Option<(i128, bool)> {
    let read = convert::decimal_text(text);
    // `1e` is 1 to MySQL, which reads an integer as far as the number goes.
    let unfinished = text
        .trim_end()
        .strip_suffix(['e', 'E'])
        .is_some_and(|start| !convert::decimal_text(start).truncated);
    if read.truncated && read.digits.is_empty() {
        let number = text
            .trim_start()
            .trim_start_matches(['+', '-'])
            .trim_start_matches('.')
            .starts_with(|c: char| c.is_ascii_digit());
        if !number {
            return None;
        }
    }
    let (units, clamped) = read.to_units(38, 0);
    let number = match clamped {
        true => units.signum() * i128::from(u64::MAX) * 2,
        false => units,
    };
    Some((number, read.truncated && !unfinished))
}

/// `units / 10^scale` rounded half away from zero.
fn round_units(units: i128, scale: u8) -> i128 {
    let Some(unit) = 10i128.checked_pow(u32::from(scale)) else {
        return 0;
    };
    let (whole, rest) = (units / unit, units % unit);
    match rest.unsigned_abs() * 2 >= unit.unsigned_abs() && rest != 0 {
        true => whole + units.signum(),
        false => whole,
    }
}

/// Bytes as the number a bit string is, or `None` past 64 bits.
fn bits_number(bytes: &[u8]) -> Option<u64> {
    let first = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[first..];
    (bytes.len() <= 8).then(|| bytes.iter().fold(0, |n, b| n << 8 | u64::from(*b)))
}

fn same(member: &str, text: &str, collation: Collation) -> bool {
    match collation {
        Collation::Bin => member == text,
        Collation::AsCi | Collation::UnicodeCi => {
            elyra_core::value::fold_cmp_coll(member, text, collation).is_eq()
        }
        Collation::Ci => {
            member == text || elyra_core::value::fold(member) == elyra_core::value::fold(text)
        }
    }
}

/// `f`, whose text is longer than the `width` characters of a string column,
/// as MySQL writes it there: with fewer digits, or an exponent. And whether
/// that has room for a digit: MySQL counts a point in, whether it is written
/// or not.
fn double_in_width(f: f64, width: usize) -> (String, bool) {
    let shortest = format!("{:e}", f.abs());
    let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
    let digits = mantissa.bytes().filter(u8::is_ascii_digit).count();
    let tail = 1 + exponent.len();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let room = width.saturating_sub(usize::from(f < 0.0));
    // Digits a plain number shows: `1.23`, and none when it starts past them.
    let whole = exponent.max(0) as usize + 1;
    let places = room.saturating_sub(whole + 1);
    let plain = match whole <= room && exponent.abs() < 15 {
        true if exponent >= 0 => whole + places,
        true => (places as i64 + i64::from(exponent) + 1).max(0) as usize,
        false => 0,
    };
    let scientific = room.saturating_sub(tail + usize::from(digits > 1));
    if whole <= room && plain >= scientific.min(digits) && (plain > 0 || exponent >= -5) {
        let text = format!("{f:.places$}");
        let text = match text.contains('.') {
            true => text.trim_end_matches('0').trim_end_matches('.').to_string(),
            false => text,
        };
        return (text, true);
    }
    let shown = scientific.clamp(1, digits);
    (format!("{f:.0$e}", shown - 1), scientific > 0)
}

fn raise(code: u16, message: &str) -> Fail {
    Fail::Raise(sp_error(code, message.into()))
}

fn check_digits(precision: u64, scale: u64, max: u64) -> Parsed<()> {
    convert::check_digits(precision, scale, max, "").map_err(Fail::Raise)
}

fn too_long(length: u64, max: u64) -> Parsed<()> {
    if length > max {
        return Err(Fail::Raise(sp_error(
            1074,
            format!("Column length too big for column '' (max = {max}); use BLOB or TEXT instead"),
        )));
    }
    Ok(())
}

/// One number of a type's parentheses.
fn number(t: &mut Tokens<'_>) -> Parsed<u64> {
    let digits = t
        .word(0)
        .filter(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()));
    let Some(digits) = digits else {
        return Err(Fail::At(t.at()));
    };
    let number = digits.parse().unwrap_or(u64::MAX);
    t.advance(1);
    Ok(number)
}

/// `(n)`, when there is one.
fn length(t: &mut Tokens<'_>) -> Parsed<Option<u64>> {
    if !t.take_punct(b'(') {
        return Ok(None);
    }
    let length = number(t)?;
    t.expect_punct(b')')?;
    Ok(Some(length))
}

/// `(m)` or `(m, d)`, when there is one.
fn numbers(t: &mut Tokens<'_>) -> Parsed<Option<(u64, Option<u64>)>> {
    if !t.take_punct(b'(') {
        return Ok(None);
    }
    let first = number(t)?;
    let second = match t.take_punct(b',') {
        true => Some(number(t)?),
        false => None,
    };
    t.expect_punct(b')')?;
    Ok(Some((first, second)))
}

fn display_width(t: &mut Tokens<'_>) -> Parsed<()> {
    match length(t)? {
        Some(width) if width > 255 => Err(Fail::Raise(convert::width_out_of_range(255, ""))),
        _ => Ok(()),
    }
}

/// `SIGNED`, `UNSIGNED` and `ZEROFILL`: whether the type is unsigned.
fn sign(t: &mut Tokens<'_>) -> bool {
    let mut unsigned = false;
    loop {
        if t.take_word("unsigned") || t.take_word("zerofill") {
            unsigned = true;
        } else if !t.take_word("signed") {
            return unsigned;
        }
    }
}

fn fraction(t: &mut Tokens<'_>) -> Parsed<u8> {
    match length(t)?.unwrap_or(0) {
        digits @ 0..=6 => Ok(digits as u8),
        digits => Err(Fail::Raise(sp_error(
            1426,
            format!("Too-big precision {digits} specified for ''. Maximum is 6."),
        ))),
    }
}

/// The bytes the smallest TEXT or BLOB holds that takes `length` characters
/// of up to `each` bytes; those of a plain one without a length.
fn smallest(length: Option<u64>, each: u64) -> usize {
    match length.map(|length| length.saturating_mul(each)) {
        None => 65_535,
        Some(0..=255) => 255,
        Some(256..=65_535) => 65_535,
        Some(65_536..=16_777_215) => 16_777_215,
        Some(_) => u32::MAX as usize,
    }
}

/// Whether text starts as a date does, `2024-`.
fn starts_as_date(text: &str) -> bool {
    let rest = text
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit());
    rest.starts_with('-') && rest.len() < text.trim_start().len()
}

/// Whether a value that is a date has a time of day too, which a DATE drops:
/// fractions of a second alone are none, as in MySQL.
fn has_time_of_day(value: &Value) -> bool {
    use elyra_core::datetime::{check_datetime, check_number_datetime};
    let micros = match value {
        Value::DateTime(micros) => Some(*micros),
        Value::Text(text) => check_datetime(text).ok().map(|read| read.micros),
        Value::Int(number) => check_number_datetime(*number, 0, false)
            .ok()
            .map(|read| read.micros),
        _ => None,
    };
    micros.is_some_and(|micros| micros.rem_euclid(86_400_000_000) >= 1_000_000)
}

/// Whether text or a number that is a time has a date too, which a TIME
/// drops.
fn has_date(value: &Value) -> bool {
    match value {
        Value::Text(text) => {
            starts_as_date(text)
                && text.contains(':')
                && elyra_core::datetime::check_datetime(text).is_ok()
        }
        Value::Int(number) => *number > 9_999_999_999 && value.read_time().is_some(),
        _ => false,
    }
}

/// An ENUM's or SET's members.
fn members(t: &mut Tokens<'_>, set: bool) -> Parsed<Vec<String>> {
    t.expect_punct(b'(')?;
    let mut members: Vec<String> = Vec::new();
    loop {
        if t.kind(0) != Some(SpanTok::Str) {
            return Err(Fail::At(t.at()));
        }
        let member = crate::sqllex::string_literal_text(t.text(0));
        t.advance(1);
        let member = member.trim_end_matches(' ').to_string();
        if set && member.contains(',') {
            return Err(Fail::Raise(sp_error(
                1367,
                format!("Illegal set '{member}' value found during parsing"),
            )));
        }
        if let Some(member) = members.iter().find(|m| same(m, &member, Collation::Ci)) {
            return Err(Fail::Raise(sp_error(
                1291,
                format!(
                    "Column '' has duplicated value '{member}' in {}",
                    if set { "SET" } else { "ENUM" }
                ),
            )));
        }
        members.push(member);
        if !t.take_punct(b',') {
            break;
        }
    }
    t.expect_punct(b')')?;
    if set && members.len() > 64 {
        return Err(raise(1097, "Too many strings for column  and SET"));
    }
    Ok(members)
}

/// A string type's character set and collation.
#[derive(Default)]
struct Charset {
    /// The name given, lowercased.
    name: Option<String>,
    collation: Collation,
}

fn charset(t: &mut Tokens<'_>) -> Parsed<Charset> {
    let mut found = Charset::default();
    let mut collate = None;
    loop {
        if t.is_word("character") || t.is_word("char") || t.is_word("charset") {
            if !t.take_word("charset") {
                t.advance(1);
                if !t.take_word("set") {
                    return Err(Fail::At(t.at()));
                }
            }
            let name = match t.kind(0) {
                Some(SpanTok::Str) => t.string(),
                _ => t.name().ok_or_else(|| Fail::At(t.at()))?,
            };
            if !is_charset(&name) {
                return Err(Fail::Raise(sp_error(
                    1115,
                    format!("Unknown character set: '{name}'"),
                )));
            }
            found.name = Some(name.to_ascii_lowercase());
        } else if t.take_word("ascii") {
            found.name = Some("latin1".into());
        } else if t.take_word("unicode") {
            found.name = Some("ucs2".into());
        } else if t.take_word("byte") {
            found.name = Some("binary".into());
        } else if t.take_word("collate") {
            collate = Some(match t.kind(0) {
                Some(SpanTok::Str) => t.string(),
                _ => t.name().ok_or_else(|| Fail::At(t.at()))?,
            });
        } else if !t.take_word("binary") {
            break;
        }
    }
    let Some(collate) = collate else {
        return Ok(found);
    };
    let wanted = collate.to_ascii_lowercase();
    let of = wanted.split('_').next().unwrap_or_default().to_string();
    let known = wanted == "binary" || is_charset(&of) && wanted.contains('_');
    if !known || of == "utf8mb4" && Collation::explicit(&wanted).is_err() {
        return Err(Fail::Raise(Error::UnknownCollation(collate)));
    }
    match found.name.as_deref() {
        None => Err(raise(
            1235,
            "This version of MySQL doesn't yet support 'COLLATE with no CHARACTER SET in SP parameters, RETURNS, DECLARE'",
        )),
        Some(name) if name.replace("utf8mb3", "utf8") != of.replace("utf8mb3", "utf8") => {
            Err(Fail::Raise(sp_error(
                1253,
                format!("COLLATION '{collate}' is not valid for CHARACTER SET '{name}'"),
            )))
        }
        Some(_) => {
            found.collation = Collation::from_name(&wanted);
            Ok(found)
        }
    }
}

pub(crate) fn is_charset(name: &str) -> bool {
    const CHARSETS: &[&str] = &[
        "armscii8", "ascii", "big5", "binary", "cp1250", "cp1251", "cp1256", "cp1257", "cp850",
        "cp852", "cp866", "cp932", "dec8", "eucjpms", "euckr", "gb18030", "gb2312", "gbk",
        "geostd8", "greek", "hebrew", "hp8", "keybcs2", "koi8r", "koi8u", "latin1", "latin2",
        "latin5", "latin7", "macce", "macroman", "sjis", "swe7", "tis620", "ucs2", "ujis", "utf16",
        "utf16le", "utf32", "utf8", "utf8mb3", "utf8mb4",
    ];
    CHARSETS.iter().any(|c| c.eq_ignore_ascii_case(name))
}

/// A CHAR or VARCHAR with the character set that follows it.
fn string(t: &mut Tokens<'_>, kind: Kind) -> Parsed<Option<VarType>> {
    let charset = charset(t)?;
    let binary = charset.name.as_deref() == Some("binary");
    let kind = match kind {
        Kind::Char(length) => {
            too_long(length as u64, 255)?;
            match binary {
                true => Kind::Binary(length),
                false => Kind::Char(length),
            }
        }
        Kind::Varchar(length) => {
            let max = match charset.name.as_deref() {
                None | Some("utf8mb4" | "utf16" | "utf16le" | "utf32" | "gb18030") => MAX_VARCHAR,
                Some("utf8" | "utf8mb3" | "ujis" | "eucjpms") => 21_845,
                Some(_) => MAX_VARBINARY,
            };
            too_long(length as u64, max)?;
            match binary {
                true => Kind::Varbinary(length),
                false => Kind::Varchar(length),
            }
        }
        other => other,
    };
    Ok(Some(VarType {
        kind,
        collation: charset.collation,
    }))
}

/// One of the TEXT family, with the character set that follows it.
fn text(t: &mut Tokens<'_>, kind: Kind) -> Parsed<Option<VarType>> {
    let charset = charset(t)?;
    let kind = match (kind, charset.name.as_deref()) {
        (Kind::Text(bytes), Some("binary")) => Kind::Blob(bytes),
        (kind, _) => kind,
    };
    Ok(Some(VarType {
        kind,
        collation: charset.collation,
    }))
}

//! The numeric column types MySQL has and `sqlparser` 0.53 refuses:
//! `DECIMAL(5,2) UNSIGNED`, `FLOAT(7,3)`, `DOUBLE(8,2)`, `FIXED(6,2)`, and
//! `ZEROFILL` and `SIGNED` after any of them or after an integer type.
//!
//! [`rewrite`] gives the parser such a type as one it reads: without what
//! changes nothing (`INT SIGNED` is `INT`), or else as a type of its own,
//! `__elyra_number(decimal, 5, 2, unsigned)`, which [`NumberType::of`] reads
//! back wherever a column's `DataType` is looked at.

use sqlparser::ast::DataType;

use elyra_core::{ColumnType, Error, Result};

use crate::catalog::ColumnDeclaration;
use crate::SpanTok;
use crate::{convert, sqllex};

/// The type name [`rewrite`] writes.
const MARK: &str = "__elyra_number";

/// `(6)`, a display width or a precision, or `(5, 2)`.
type Size = Option<(u64, Option<u64>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    /// An integer: its name, its bits, and the display width it has when it
    /// is `UNSIGNED ZEROFILL` without one.
    Int(&'static str, u8, u64),
    Decimal,
    Float,
    Double,
}

impl Base {
    fn of(word: &str) -> Option<Base> {
        Some(match word.to_ascii_lowercase().as_str() {
            "tinyint" => Base::Int("tinyint", 8, 3),
            "smallint" => Base::Int("smallint", 16, 5),
            "mediumint" => Base::Int("mediumint", 24, 8),
            "int" | "integer" => Base::Int("int", 32, 10),
            "bigint" => Base::Int("bigint", 64, 20),
            "decimal" | "dec" | "numeric" | "fixed" => Base::Decimal,
            "float" | "float4" => Base::Float,
            "double" | "real" | "float8" => Base::Double,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Base::Int(name, ..) => name,
            Base::Decimal => "decimal",
            Base::Float => "float",
            Base::Double => "double",
        }
    }
}

/// A numeric type, as it is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NumberType {
    base: Base,
    size: Size,
    unsigned: bool,
    zerofill: bool,
}

/// The tokens of a statement.
struct Scan<'a> {
    sql: &'a str,
    tokens: &'a [(SpanTok, std::ops::Range<usize>)],
}

impl Scan<'_> {
    fn word(&self, at: usize) -> Option<&str> {
        match self.tokens.get(at)? {
            (SpanTok::Word, range) => Some(&self.sql[range.clone()]),
            _ => None,
        }
    }

    fn is_word(&self, at: usize, word: &str) -> bool {
        self.word(at).is_some_and(|w| w.eq_ignore_ascii_case(word))
    }

    fn is_punct(&self, at: usize, byte: u8) -> bool {
        matches!(self.tokens.get(at), Some((SpanTok::Punct(b), _)) if *b == byte)
    }

    fn number(&self, at: usize) -> Option<u64> {
        self.word(at)?.parse().ok()
    }

    /// `(n)` or `(n, m)` at `at`, and the token after it; `at` itself where
    /// there is none.
    fn size(&self, at: usize) -> Option<(Size, usize)> {
        if !self.is_punct(at, b'(') {
            return Some((None, at));
        }
        let first = self.number(at + 1)?;
        if self.is_punct(at + 2, b')') {
            return Some((Some((first, None)), at + 3));
        }
        let second = self.number(at + 3)?;
        (self.is_punct(at + 2, b',') && self.is_punct(at + 4, b')'))
            .then_some((Some((first, Some(second))), at + 5))
    }

    /// The type at token `at` as the parser reads it, and the token after
    /// it. `None` where there is no numeric type, and for one the parser
    /// reads, or refuses as MySQL does, as it is written.
    fn number_type(&self, at: usize) -> Option<(String, usize)> {
        let word = self.word(at)?;
        let base = Base::of(word)?;
        let mut next = at + 1;
        if word.eq_ignore_ascii_case("double") && self.is_word(next, "precision") {
            next += 1;
        }
        let (size, mut next) = self.size(next)?;
        let attributes = next;
        let (mut unsigned, mut zerofill) = (false, false);
        loop {
            if self.is_word(next, "unsigned") {
                unsigned = true;
            } else if self.is_word(next, "zerofill") {
                zerofill = true;
            } else if !self.is_word(next, "signed") {
                break;
            }
            next += 1;
        }
        let ty = NumberType {
            base,
            size,
            unsigned: unsigned || zerofill,
            zerofill,
        };
        let sized = matches!(size, Some((_, Some(_))));
        match base {
            // `INT(5,2)` and `DOUBLE(5)` are no types.
            Base::Int(..) if sized => return None,
            Base::Double if size.is_some() && !sized => return None,
            _ => {}
        }
        // The parser reads `INT UNSIGNED`, and any type without attributes
        // but these.
        let plain = next == attributes
            || matches!(base, Base::Int(..)) && next == attributes + 1 && unsigned;
        let foreign = match base {
            Base::Int(..) => false,
            Base::Decimal => word.eq_ignore_ascii_case("fixed"),
            Base::Float => sized || size.is_some() && word.eq_ignore_ascii_case("float4"),
            Base::Double => sized,
        };
        (foreign || !plain).then(|| (ty.written(), next))
    }
}

/// `sql`, a `CREATE TABLE` or `ALTER TABLE`, with the numeric types the
/// parser refuses written as it reads them; `None` when it has none.
///
/// A type follows the name of its column: a word or a quoted name, but not
/// `AS`, after which it is a `CAST`'s, which MySQL gives no attributes.
pub(crate) fn rewrite(sql: &str) -> Option<String> {
    let first = sqllex::code_bytes(sql)
        .find(|code| !code.byte.is_ascii_whitespace())?
        .index;
    if !["create", "alter"]
        .iter()
        .any(|word| sqllex::keyword_at(sql, first, word))
    {
        return None;
    }
    let tokens = crate::spanned_tokens(sql);
    let scan = Scan {
        sql,
        tokens: &tokens,
    };
    let table = scan.is_word(1, "table")
        || scan.is_word(0, "create") && scan.is_word(1, "temporary") && scan.is_word(2, "table");
    if !table {
        return None;
    }
    let mut out = String::new();
    let mut copied = 0;
    let mut at = 2;
    while at < tokens.len() {
        let named = match &tokens[at - 1] {
            (SpanTok::Word, range) => !sql[range.clone()].eq_ignore_ascii_case("as"),
            (SpanTok::Quoted, _) => true,
            // A name in `"` under ANSI_QUOTES.
            (SpanTok::Str, range) => sql[range.clone()].starts_with('"'),
            _ => false,
        };
        let Some((written, next)) = named.then(|| scan.number_type(at)).flatten() else {
            at += 1;
            continue;
        };
        out.push_str(&sql[copied..tokens[at].1.start]);
        out.push_str(&written);
        copied = tokens[next - 1].1.end;
        at = next;
    }
    (copied > 0).then(|| {
        out.push_str(&sql[copied..]);
        out
    })
}

/// `ty`, a column type alone, as the parser reads it (see [`rewrite`]).
pub(crate) fn rewrite_type(ty: &str) -> Option<String> {
    let tokens = crate::spanned_tokens(ty);
    let scan = Scan {
        sql: ty,
        tokens: &tokens,
    };
    let (written, next) = scan.number_type(0)?;
    (next == tokens.len()).then_some(written)
}

impl NumberType {
    /// The type as the parser reads it.
    fn written(&self) -> String {
        let size = match self.size {
            None => String::new(),
            Some((m, None)) => format!("({m})"),
            Some((m, Some(d))) => format!("({m},{d})"),
        };
        match self.base {
            // What the parser reads by itself.
            Base::Int(name, ..) if !self.zerofill => {
                let unsigned = if self.unsigned { " UNSIGNED" } else { "" };
                format!("{name}{size}{unsigned}")
            }
            Base::Decimal if !self.unsigned => format!("DECIMAL{size}"),
            Base::Float | Base::Double
                if !self.unsigned && !matches!(self.size, Some((_, Some(_)))) =>
            {
                format!("{}{size}", self.base.name())
            }
            _ => {
                let mut parts = vec![self.base.name().to_string()];
                if let Some((m, d)) = self.size {
                    parts.push(m.to_string());
                    parts.extend(d.map(|d| d.to_string()));
                }
                if self.unsigned {
                    parts.push("unsigned".into());
                }
                if self.zerofill {
                    parts.push("zerofill".into());
                }
                format!("{MARK}({})", parts.join(", "))
            }
        }
    }

    /// The type a [`rewrite`] wrote, or a FLOAT; `None` for any other.
    pub(crate) fn of(ty: &DataType) -> Option<NumberType> {
        let plain = |base, size| NumberType {
            base,
            size,
            unsigned: false,
            zerofill: false,
        };
        let (name, args) = match ty {
            DataType::Float(bits) => return Some(plain(Base::Float, bits.map(|b| (b, None)))),
            DataType::Float4 => return Some(plain(Base::Float, None)),
            DataType::Custom(name, args) => (name, args),
            _ => return None,
        };
        if name.0.len() != 1 || !name.0[0].value.eq_ignore_ascii_case(MARK) {
            return None;
        }
        let mut ty = plain(Base::of(args.first()?)?, None);
        for arg in &args[1..] {
            match arg.as_str() {
                "unsigned" => ty.unsigned = true,
                "zerofill" => ty.zerofill = true,
                number => {
                    let number = number.parse().ok()?;
                    ty.size = match ty.size {
                        None => Some((number, None)),
                        Some((m, _)) => Some((m, Some(number))),
                    };
                }
            }
        }
        Some(ty)
    }

    /// The digits of a DECIMAL.
    fn precision(&self) -> (u64, u64) {
        match self.size {
            None | Some((0, None)) => (10, 0),
            Some((m, d)) => (if m == 0 { 10 } else { m }, d.unwrap_or(0)),
        }
    }

    /// Whether values are a FLOAT's: `FLOAT(25)` to `FLOAT(53)` is a DOUBLE.
    fn single(&self) -> bool {
        self.base == Base::Float && !matches!(self.size, Some((25.., None)))
    }

    /// Refuse a size MySQL refuses for `column`.
    pub(crate) fn check(&self, column: &str) -> Result<()> {
        match (self.base, self.size) {
            (Base::Decimal, _) => {
                let (precision, scale) = self.precision();
                convert::check_digits(precision, scale, 65, column)
            }
            (Base::Float | Base::Double, Some((m, Some(d)))) => {
                convert::check_digits(m, d, 255, column)
            }
            (Base::Float, Some((54.., None))) => Err(Error::Raised(
                1063,
                format!("Incorrect column specifier for column '{column}'"),
            )),
            (Base::Int(..), Some((256.., _))) => Err(convert::width_out_of_range(255, column)),
            _ => Ok(()),
        }
    }

    /// What the type is stored as.
    pub(crate) fn storage(&self) -> ColumnType {
        match self.base {
            Base::Int(..) if self.unsigned => ColumnType::UInt,
            Base::Int(..) => ColumnType::Int,
            Base::Decimal => {
                let (precision, scale) = self.precision();
                ColumnType::Decimal(precision.min(65) as u8, scale.min(30) as u8)
            }
            Base::Float | Base::Double => ColumnType::Float,
        }
    }

    /// The bits of an integer narrower than a BIGINT.
    pub(crate) fn int_bits(&self) -> Option<u8> {
        match self.base {
            Base::Int(_, bits, _) => (bits < 64).then_some(bits),
            _ => None,
        }
    }

    /// The type as the catalog declares it: `decimal(5,2) unsigned zerofill`.
    pub(crate) fn declaration(&self) -> ColumnDeclaration {
        let name = match self.base {
            Base::Float if !self.single() => "double",
            base => base.name(),
        };
        let (size, precision, scale) = match (self.base, self.size) {
            (Base::Int(_, bits, width), size) => {
                let width = size.map_or(width, |(m, _)| m);
                let precision = match bits {
                    8 => 3,
                    16 => 5,
                    24 => 7,
                    32 => 10,
                    _ => 20,
                };
                (format!("({width})"), precision, Some(0))
            }
            (Base::Decimal, _) => {
                let (m, d) = self.precision();
                (format!("({m},{d})"), m, Some(d))
            }
            (_, Some((m, Some(d)))) => (format!("({m},{d})"), m, Some(d)),
            _ => (String::new(), if self.single() { 12 } else { 22 }, None),
        };
        let mut column_type = format!("{name}{size}");
        if self.unsigned {
            column_type.push_str(" unsigned");
        }
        if self.zerofill {
            column_type.push_str(" zerofill");
        }
        ColumnDeclaration {
            data_type: name.into(),
            column_type,
            character_maximum_length: None,
            numeric_precision: Some(precision),
            numeric_scale: scale,
            unlimited_text: false,
        }
    }
}

/// What a declared type says of its numbers beyond the type they are stored
/// as, read back from its declaration: `None` when that is all.
pub(crate) fn declared_number(
    declaration: &ColumnDeclaration,
) -> Option<elyra_core::DeclaredNumber> {
    let text = declaration.column_type.as_str();
    let unsigned = text.contains(" unsigned");
    let zerofill = text.ends_with(" zerofill");
    let size = || {
        let (size, _) = text.split_once('(')?.1.split_once(')')?;
        let (m, d) = match size.split_once(',') {
            Some((m, d)) => (m, Some(d.trim().parse().ok()?)),
            None => (size, None),
        };
        Some((m.trim().parse::<u8>().ok()?, d))
    };
    let number = match declaration.data_type.as_str() {
        // An integer's sign is its storage type's.
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => elyra_core::DeclaredNumber {
            fill: size().filter(|_| zerofill).map(|(width, _)| width),
            ..Default::default()
        },
        "decimal" => {
            let (m, d) = size()?;
            // `0004.50`: its digits, and the point when it has one.
            let point = u8::from(d.is_some_and(|d| d > 0));
            elyra_core::DeclaredNumber {
                unsigned,
                fill: zerofill.then_some(m + point),
                ..Default::default()
            }
        }
        single @ ("float" | "double") => {
            let single = single == "float";
            let digits = size().and_then(|(m, d)| Some((m, d?)));
            let width = digits.map_or(if single { 12 } else { 22 }, |(m, _)| m);
            elyra_core::DeclaredNumber {
                unsigned,
                fill: zerofill.then_some(width),
                single,
                digits,
            }
        }
        _ => return None,
    };
    (number != Default::default()).then_some(number)
}

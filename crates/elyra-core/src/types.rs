//! Column and schema types. MySQL-flavoured surface, plus VECTOR.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColumnType {
    Bool,
    /// 64-bit signed integer (MySQL BIGINT).
    Int,
    /// 64-bit float (MySQL DOUBLE).
    Float,
    /// Arbitrary-length UTF-8 text.
    Text,
    /// Raw bytes (MySQL BLOB).
    Bytes,
    /// Fixed-dimension float32 vector for ANN search. Dimension is the arg.
    Vector(u32),
    /// Calendar date.
    Date,
    /// Date + time of day.
    DateTime,
    /// Fixed-point decimal: (precision, scale).
    Decimal(u8, u8),
    /// Time of day.
    Time,
    /// JSON document.
    Json,
    /// 64-bit unsigned integer (MySQL `BIGINT UNSIGNED`). Added last so existing
    /// bincode-encoded catalogs (which never contain it) still decode.
    UInt,
}

impl ColumnType {
    /// Human-readable ElyraSQL/MySQL type name (used in metadata responses).
    pub fn display_name(&self) -> String {
        match self {
            ColumnType::Bool => "TINYINT(1)".into(),
            ColumnType::Int => "BIGINT".into(),
            ColumnType::UInt => "BIGINT UNSIGNED".into(),
            ColumnType::Float => "DOUBLE".into(),
            ColumnType::Text => "TEXT".into(),
            ColumnType::Bytes => "BLOB".into(),
            ColumnType::Vector(d) => format!("VECTOR({d})"),
            ColumnType::Date => "DATE".into(),
            ColumnType::DateTime => "DATETIME".into(),
            ColumnType::Decimal(p, s) => format!("DECIMAL({p},{s})"),
            ColumnType::Time => "TIME".into(),
            ColumnType::Json => "JSON".into(),
        }
    }
}

/// Text collation for a column: the default is case-insensitive (`Ci`); `Bin`
/// makes comparison, ordering, indexing and uniqueness case-sensitive
/// (`COLLATE ..._bin` / `BINARY`), and `AsCi` accent-sensitive
/// (`utf8mb4_0900_as_ci`). `UnicodeCi` is `utf8mb4_unicode_ci`: insensitive to
/// both, with `ø` and `æ` letters of their own, and to spaces at the end.
///
/// The catalog stores a column's by its position here: add new ones last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Collation {
    #[default]
    Ci,
    Bin,
    AsCi,
    UnicodeCi,
}

impl Collation {
    /// Interpret a SQL collation or charset name.
    pub fn from_name(name: &str) -> Collation {
        let n = name.to_ascii_lowercase();
        if n == "binary" || n.ends_with("_bin") || n.ends_with("_cs") {
            Collation::Bin
        } else if n.ends_with("_as_ci") {
            Collation::AsCi
        } else if matches!(
            n.as_str(),
            "utf8mb4_unicode_ci" | "utf8mb3_unicode_ci" | "utf8_unicode_ci"
        ) {
            Collation::UnicodeCi
        } else {
            Collation::Ci
        }
    }
    /// The collation an explicit `COLLATE name` asks for. Every `utf8mb4`
    /// collation is accepted -- a binary or case-sensitive one is `Bin`,
    /// `utf8mb4_0900_as_ci` `AsCi`, `utf8mb4_unicode_ci` `UnicodeCi`, the rest
    /// `Ci` -- and `binary`; another
    /// character set's collation is MySQL's
    /// 1253, and a name that is no collation 1273.
    pub fn explicit(name: &str) -> crate::Result<Collation> {
        let n = name.to_ascii_lowercase();
        if n == "binary" {
            return Ok(Collation::Bin);
        }
        if let Some(rest) = n.strip_prefix("utf8mb4_") {
            let known = rest == "bin"
                || ["_ci", "_cs", "_bin"].iter().any(|s| rest.ends_with(s))
                    && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            return if known {
                Ok(Collation::from_name(&n))
            } else {
                Err(crate::Error::UnknownCollation(name.to_string()))
            };
        }
        const OTHER_CHARSETS: &[&str] = &[
            "armscii8", "ascii", "big5", "cp1250", "cp1251", "cp1256", "cp1257", "cp850", "cp852",
            "cp866", "cp932", "dec8", "eucjpms", "euckr", "gb18030", "gb2312", "gbk", "geostd8",
            "greek", "hebrew", "hp8", "keybcs2", "koi8r", "koi8u", "latin1", "latin2", "latin5",
            "latin7", "macce", "macroman", "sjis", "swe7", "tis620", "ucs2", "ujis", "utf16",
            "utf16le", "utf32", "utf8mb3", "utf8",
        ];
        match n.split_once('_') {
            Some((charset, _)) if OTHER_CHARSETS.contains(&charset) => {
                Err(crate::Error::CollationCharset(name.to_string()))
            }
            _ => Err(crate::Error::UnknownCollation(name.to_string())),
        }
    }

    /// The MySQL name it is shown by.
    pub fn name(self) -> &'static str {
        match self {
            Collation::Ci => "utf8mb4_0900_ai_ci",
            Collation::Bin => "utf8mb4_bin",
            Collation::AsCi => "utf8mb4_0900_as_ci",
            Collation::UnicodeCi => "utf8mb4_unicode_ci",
        }
    }

    pub fn is_bin(self) -> bool {
        matches!(self, Collation::Bin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub ty: ColumnType,
    pub nullable: bool,
    /// Text collation (defaults to the case-insensitive `Ci`).
    #[serde(default)]
    pub collation: Collation,
    /// Structured relation qualifier used while planning and executing a query.
    ///
    /// Keeping identifier components separate is necessary because both table
    /// and column identifiers may themselves contain dots. Like result metadata
    /// on [`Schema`], this is transient so catalog encoding stays compatible.
    #[serde(skip)]
    pub qualifier: Vec<String>,
    /// Direct-storage attributes used only when a column is sent in a result
    /// set. This stays out of catalog encoding so existing databases remain
    /// readable; the engine reconstructs it from the table definition on load.
    #[serde(skip)]
    pub result_metadata: ResultColumnMetadata,
}

/// Source-key attributes used by the MySQL result-column descriptor.
///
/// They deliberately live beside, rather than inside, persisted table schema:
/// indexes and auto-increment state already describe them in the catalog, and
/// adding an encoded field would make bincode catalogs incompatible.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResultColumnMetadata {
    pub primary_key: bool,
    pub unique_key: bool,
    pub auto_increment: bool,
    /// Declared character or byte limit, for columns that have one: the `32`
    /// of `VARCHAR(32)` or `VARBINARY(32)`. `None` for unbounded types
    /// (`TEXT`, `BLOB`) and for tables written before declared types were
    /// stored, in which case the wire layer falls back to the unbounded width.
    ///
    /// Only used to advertise result-column widths; storage does not consult
    /// it. Held here rather than in [`ColumnType`] because the storage type is
    /// bincode-encoded into the catalog by position.
    pub character_max_length: Option<u32>,
    /// A TEXT or BLOB column of any size, which MySQL stores a BIT column's
    /// bytes in where a VARCHAR gets its digits.
    pub long_text: bool,
    /// Fractional-second digits of a DATETIME, TIMESTAMP or TIME: the `3` of
    /// `DATETIME(3)`, 0 for a plain `DATETIME`. A value written to the column
    /// is rounded to it and sent with exactly that many digits, as in MySQL.
    /// `None` when unknown -- an expression, or a table written before
    /// declared types were stored -- and then a value is sent with six
    /// digits when it has a fraction and none when it has not.
    pub fractional_digits: Option<u8>,
    /// A `YEAR`: a column declared so, or `YEAR(d)`, `CAST(x AS YEAR)` or
    /// `MIN`/`MAX` of one. Its integer value is a year (0 for 0000), written
    /// to a column by MySQL's YEAR rules and sent with the YEAR type code.
    pub year: bool,
    /// The width of a `BIT(n)` column, and of `MIN`/`MAX` of one. Its value
    /// is an unsigned integer, sent as the bytes the width takes.
    pub bit: Option<u8>,
    /// The BIT an expression gives (see [`BitItem`]).
    pub bit_item: Option<BitItem>,
    /// A YEAR column's own value, which MySQL describes as `ZEROFILL` and
    /// sends four digits wide (`0000`); an expression's YEAR goes out as it
    /// is (`0`).
    pub zerofill: bool,
    /// A date or time from `COALESCE`, `IFNULL`, `IF`, `NULLIF`, `CASE`,
    /// `GREATEST` or `LEAST`, which MySQL describes as text: in utf8mb4,
    /// without the BINARY flag every other DATE, DATETIME and TIME has.
    pub hybrid: bool,
    /// A TINYINT, SMALLINT, MEDIUMINT or INT column, and `MIN`/`MAX` of one:
    /// which, and its display width. It is stored as a 64-bit integer, as
    /// every integer is, but MySQL describes it as a `TINY`, `SHORT`, `INT24`
    /// or `LONG` and sends it that wide over the binary protocol. `None` for
    /// a BIGINT and for an expression.
    pub declared_int: Option<DeclaredInt>,
    /// What a numeric column is declared with beyond its storage type:
    /// `UNSIGNED`, `ZEROFILL`, the `(M,D)` of a FLOAT or DOUBLE. `None` for a
    /// column without any, and for an expression.
    pub number: Option<DeclaredNumber>,
    /// An ENUM or SET column's members. Its value is stored as text, but
    /// MySQL computes with and compares against a number by its index (an
    /// ENUM's 1-based position, a SET's bits): `WHERE e = 1`, `e + 0`.
    pub members: Option<Members>,
    /// An interval over an operand typed as neither a date nor a time, such
    /// as `DATE_ADD(varchar_col, INTERVAL 1 DAY)` or `ADDDATE(20240131, 1)`:
    /// MySQL's `Item_date_add_interval` makes it text, a `VARCHAR(29)`. Only
    /// read for a `Text` column. See [`IntervalText`].
    pub interval_text: Option<IntervalText>,
    /// The coercibility of a text expression's collation, where it is not a
    /// column's: 0 after an explicit `COLLATE`, 3 or 4 for a function's own or
    /// a literal's. `None` is a column's, 2. A derived table's column keeps
    /// it, as in MySQL.
    pub coercibility: Option<u8>,
}

/// A BIT that an expression gives and no column holds: MySQL sends it as a
/// BIT of the width here, and writes its number to a temporary table, whose
/// column is an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitItem {
    /// Of `IF`, `CASE`, `NULLIF` or a scalar subquery: the bytes.
    Bytes(u8),
    /// Of `COALESCE`, `IFNULL`, `GREATEST` or `LEAST`: the number's digits.
    Digits(u8),
}

impl BitItem {
    pub fn width(self) -> u8 {
        match self {
            BitItem::Bytes(width) | BitItem::Digits(width) => width,
        }
    }
}

impl ResultColumnMetadata {
    /// The width of the BIT the column is sent as.
    pub fn bit_width(&self) -> Option<u8> {
        self.bit.or(self.bit_item.map(BitItem::width))
    }
}

/// What a column holding an interval's text (see
/// [`ResultColumnMetadata::interval_text`]) still is.
///
/// While the interval is an expression of the query that selects it, its
/// values are the dates and times it computed: MySQL reads one as a number
/// as it reads a date (`+ 0` is `20240201`), and describes the column as a
/// `STRING` with 31 decimals. Once MySQL has written it to a temporary table
/// -- de-duplicated, grouped, beside a window, a set operation's or a
/// materialised derived table's row -- it is the text, a `VARCHAR(29)`, and
/// reads as text does (`+ 0` is `2024`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntervalText {
    /// The text, stored: a `VAR_STRING` column, its values text.
    Stored,
    /// The interval itself: values may be dates, sent as their text.
    Item,
}

/// The members of an ENUM or SET column, interned: a column's metadata is
/// copied freely, and the distinct member lists are as few as the tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Members {
    pub set: bool,
    pub names: &'static [&'static str],
}

impl Members {
    /// The members `names` of an ENUM, or of a SET (`set`), interned.
    pub fn intern(set: bool, names: Vec<String>) -> Members {
        type Interned = std::collections::HashMap<(bool, Vec<String>), &'static [&'static str]>;
        static INTERNED: std::sync::OnceLock<std::sync::Mutex<Interned>> =
            std::sync::OnceLock::new();
        let mut interned = INTERNED
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let names = *interned.entry((set, names.clone())).or_insert_with(|| {
            let leaked: Vec<&'static str> = names
                .into_iter()
                .map(|n| &*Box::leak(n.into_boxed_str()))
                .collect();
            Box::leak(leaked.into_boxed_slice())
        });
        Members { set, names }
    }

    /// Where the member `name` is, one spelt the same before one that is equal
    /// under `collation`. Spaces at the end of either do not count: a table of
    /// an older version may declare a member with some.
    fn place(&self, name: &str, collation: crate::Collation) -> Option<usize> {
        let name = name.trim_end_matches(' ');
        let mut names = self.names.iter().map(|name| name.trim_end_matches(' '));
        names.clone().position(|member| member == name).or_else(|| {
            let name = crate::Value::Text(name.into());
            names.position(|member| {
                crate::Value::Text(member.into()).compare_coll(&name, collation)
                    == Some(std::cmp::Ordering::Equal)
            })
        })
    }

    /// The number of the member `text` names where a value is written: equal
    /// to it under `collation`, spaces at its end aside. A SET's text names
    /// several, in any order. `None` when it names one there is not.
    pub fn find(&self, text: &str, collation: crate::Collation) -> Option<u64> {
        let place = |part: &str| self.place(part, collation);
        if !self.set {
            return match (place(text), text.is_empty()) {
                (Some(at), _) => Some(at as u64 + 1),
                (None, true) => Some(0),
                (None, false) => None,
            };
        }
        if text.is_empty() {
            return Some(0);
        }
        let mut bits = 0u64;
        for part in text.split(',') {
            bits |= 1u64.checked_shl(u32::try_from(place(part)?).ok()?)?;
        }
        Some(bits)
    }

    /// The text of the value whose number is `number`, `None` when there is no
    /// such value. An ENUM has none of the number 0.
    pub fn text(&self, number: u64) -> Option<String> {
        if !self.set {
            let at = usize::try_from(number.checked_sub(1)?).ok()?;
            return self.names.get(at).map(|name| name.to_string());
        }
        if number.checked_shr(self.names.len() as u32).unwrap_or(0) != 0 {
            return None;
        }
        let held = self.names.iter().enumerate();
        let held = held.filter(|(at, _)| number >> at & 1 == 1);
        let held: Vec<&str> = held.map(|(_, name)| *name).collect();
        Some(held.join(","))
    }

    /// The number MySQL computes with for the stored `text`: an ENUM's
    /// 1-based position (0 for `''`), a SET's bits. `None` for text that is
    /// no member (it was refused when stored).
    pub fn number(&self, text: &str) -> Option<u64> {
        let position = |part: &str| self.place(part, crate::Collation::default());
        if !self.set {
            return match position(text) {
                None if text.is_empty() => Some(0),
                at => at.map(|at| at as u64 + 1),
            };
        }
        if text.is_empty() {
            return Some(0);
        }
        let mut bits = 0u64;
        for part in text.split(',') {
            bits |= 1u64.checked_shl(u32::try_from(position(part)?).ok()?)?;
        }
        Some(bits)
    }
}

/// The integer type a column was declared with, narrower than the BIGINT it
/// is stored as. Ordered by width, so the wider of two is their `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntKind {
    Tiny,
    Short,
    Medium,
    Long,
}

/// A declared [`IntKind`] and its display width: the `1` of `TINYINT(1)`, 11
/// for a plain INT, 10 for an INT UNSIGNED.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeclaredInt {
    pub kind: IntKind,
    pub width: u8,
}

/// See [`ResultColumnMetadata::number`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeclaredNumber {
    /// An UNSIGNED DECIMAL, FLOAT or DOUBLE: a negative number is out of its
    /// range. An integer's sign is its storage type's.
    pub unsigned: bool,
    /// ZEROFILL: the characters a value is padded to with zeros when it is
    /// sent as text (`0004.50`).
    pub fill: Option<u8>,
    /// A FLOAT, which holds numbers up to about 3.4e38. Its values have the
    /// precision of a DOUBLE.
    pub single: bool,
    /// The `(M,D)` of a FLOAT or DOUBLE: `D` decimals are stored and sent,
    /// of `M` digits.
    pub digits: Option<(u8, u8)>,
}

impl DeclaredNumber {
    /// What `MIN` or `MAX` of a column, or a window function over it, keeps:
    /// all but the zeros it is sent with, as in MySQL.
    pub fn of_value(self) -> DeclaredNumber {
        DeclaredNumber { fill: None, ..self }
    }
}

impl ColumnDef {
    /// A column with the default case-insensitive collation.
    pub fn new(name: impl Into<String>, ty: ColumnType, nullable: bool) -> Self {
        ColumnDef {
            name: name.into(),
            ty,
            nullable,
            collation: Collation::Ci,
            qualifier: Vec::new(),
            result_metadata: ResultColumnMetadata::default(),
        }
    }

    pub fn with_qualifier(mut self, qualifier: Vec<String>) -> Self {
        self.qualifier = qualifier;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Schema {
    pub columns: Vec<ColumnDef>,
    /// Source table (or alias) per column, for result metadata only: MySQL puts
    /// the bare column name in the name field and the qualifier here, which is
    /// the only way a client can tell two same-named columns of a join apart.
    ///
    /// Empty, or exactly as long as `columns`. An entry is empty for anything
    /// that has no source table (an expression, a literal, an aggregate) — MySQL
    /// reports an empty table for those too.
    ///
    /// **Not persisted.** `Schema` is bincode-encoded into the catalog as part of
    /// `TableDef`, and bincode is not self-describing, so a new *encoded* field
    /// would make every existing database unreadable. `serde(skip)` keeps the
    /// on-disk encoding byte-identical and gives old catalogs `Default` on read.
    #[serde(skip)]
    pub tables: Vec<String>,
    /// Execution-only columns that qualified references may access, but bare
    /// references and unqualified wildcards must ignore.
    #[serde(skip)]
    unqualified_hidden: Vec<bool>,
}

impl Schema {
    pub fn new(columns: Vec<ColumnDef>) -> Self {
        let unqualified_hidden = vec![false; columns.len()];
        Self {
            columns,
            tables: Vec::new(),
            unqualified_hidden,
        }
    }

    /// A schema that also knows where each column came from. `tables` is ignored
    /// unless it lines up with `columns`, so a caller that can only qualify some
    /// of its columns passes empty strings for the rest rather than a short list.
    pub fn with_tables(columns: Vec<ColumnDef>, tables: Vec<String>) -> Self {
        let tables = if tables.len() == columns.len() {
            tables
        } else {
            Vec::new()
        };
        let unqualified_hidden = vec![false; columns.len()];
        Self {
            columns,
            tables,
            unqualified_hidden,
        }
    }

    /// The source table of column `i`, if it has one.
    pub fn table_of(&self, i: usize) -> Option<&str> {
        self.tables
            .get(i)
            .map(String::as_str)
            .filter(|t| !t.is_empty())
    }

    pub fn column(&self, name: &str) -> Option<&ColumnDef> {
        self.columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Hide one physical column from bare resolution and unqualified `*` while
    /// retaining it for an exact qualified reference such as `table.column`.
    pub fn hide_from_unqualified(&mut self, index: usize) {
        if self.unqualified_hidden.len() < self.columns.len() {
            self.unqualified_hidden.resize(self.columns.len(), false);
        }
        if let Some(hidden) = self.unqualified_hidden.get_mut(index) {
            *hidden = true;
        }
    }

    /// Whether a physical column is excluded from bare resolution and `*`.
    pub fn is_hidden_from_unqualified(&self, index: usize) -> bool {
        self.unqualified_hidden.get(index).copied().unwrap_or(false)
    }

    /// Physical indexes exposed through an unqualified wildcard.
    pub fn unqualified_indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.columns.len()).filter(|&index| !self.is_hidden_from_unqualified(index))
    }
}

#[cfg(test)]
mod schema_metadata_tests {
    use super::{ColumnDef, ColumnType, ResultColumnMetadata, Schema};

    fn cols() -> Vec<ColumnDef> {
        vec![
            ColumnDef::new("id", ColumnType::Int, false),
            ColumnDef::new("name", ColumnType::Text, true),
        ]
    }

    #[test]
    fn qualifiers_never_reach_the_encoded_form() {
        let plain = Schema::new(cols());
        let qualified_columns = cols()
            .into_iter()
            .enumerate()
            .map(|(index, mut column)| {
                column.qualifier = vec!["elyra".into(), "users".into()];
                column.result_metadata = ResultColumnMetadata {
                    primary_key: index == 0,
                    unique_key: index == 1,
                    auto_increment: index == 0,
                    character_max_length: Some(64),
                    long_text: false,
                    fractional_digits: None,
                    year: false,
                    bit: None,
                    bit_item: None,
                    zerofill: false,
                    hybrid: false,
                    declared_int: None,
                    number: None,
                    members: None,
                    interval_text: None,
                    coercibility: Some(4),
                };
                column
            })
            .collect();
        let qualified =
            Schema::with_tables(qualified_columns, vec!["users".into(), "users".into()]);
        assert_eq!(
            bincode::serialize(&plain).unwrap(),
            bincode::serialize(&qualified).unwrap(),
            "the catalog encoding must not change with result metadata"
        );
        let decoded: Schema =
            bincode::deserialize(&bincode::serialize(&qualified).unwrap()).unwrap();
        assert!(decoded.tables.is_empty());
        assert!(decoded
            .columns
            .iter()
            .all(|column| column.qualifier.is_empty()));
        assert!(decoded
            .columns
            .iter()
            .all(|column| column.result_metadata == ResultColumnMetadata::default()));
    }

    #[test]
    fn a_mismatched_qualifier_list_is_dropped_rather_than_misaligned() {
        let short = Schema::with_tables(cols(), vec!["users".into()]);
        assert_eq!(short.table_of(0), None);

        let full = Schema::with_tables(cols(), vec!["users".into(), String::new()]);
        assert_eq!(full.table_of(0), Some("users"));
        assert_eq!(
            full.table_of(1),
            None,
            "an empty entry means 'no source table'"
        );
        assert_eq!(full.table_of(9), None);
    }
}

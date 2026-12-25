//! `LOAD DATA INFILE`: the statement, and the rows of its file read as MySQL
//! reads them -- quotes, escapes, and what separates fields and lines.

use elyra_core::{Error, Result};
use sqlparser::ast::{Expr, SetExpr, Statement, Value as SqlValue};
use sqlparser::tokenizer::Token;

use crate::{mysql_ddl_tokens, mysql_keyword, mysql_table_name};

/// A parsed `LOAD DATA INFILE` statement.
#[derive(Clone)]
pub struct LoadSpec {
    pub path: String,
    /// As written; the caller resolves it.
    pub table: sqlparser::ast::ObjectName,
    /// `PARTITION (...)`, as written.
    pub partitions: Vec<String>,
    pub cols: Vec<String>,
    pub format: Format,
    /// `IGNORE n LINES`.
    pub ignore: usize,
    /// `LOAD DATA LOCAL`: as in MySQL, errors in the data are warnings, as
    /// with `IGNORE`.
    pub local: bool,
    /// `REPLACE` or `IGNORE` before `INTO TABLE`: what a duplicate key does.
    pub duplicates: LoadDuplicates,
}

/// How a file separates its fields and lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Format {
    pub field_end: String,
    /// `ENCLOSED BY`, one byte.
    pub quote: Option<u8>,
    /// `ESCAPED BY`, one byte.
    pub escape: Option<u8>,
    pub line_start: String,
    pub line_end: String,
}

impl Default for Format {
    fn default() -> Self {
        Format {
            field_end: "\t".into(),
            quote: None,
            escape: Some(b'\\'),
            line_start: String::new(),
            line_end: "\n".into(),
        }
    }
}

/// What `LOAD DATA` does with a row whose key is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadDuplicates {
    Error,
    Ignore,
    Replace,
}

impl LoadSpec {
    /// Whether errors in the data are warnings: `IGNORE`, or `LOCAL`, which
    /// MySQL treats as `IGNORE`.
    pub fn lenient(&self) -> bool {
        self.local || self.duplicates == LoadDuplicates::Ignore
    }

    /// Whether a separator is not ASCII, of which MySQL warns (1638).
    pub(crate) fn has_wide_separator(&self) -> bool {
        let Format {
            field_end,
            line_start,
            line_end,
            ..
        } = &self.format;
        ![field_end, line_start, line_end]
            .iter()
            .all(|text| text.is_ascii())
    }
}

/// The tokens of the statement, read from the first on.
struct Clauses {
    tokens: Vec<Token>,
    at: usize,
}

impl Clauses {
    fn take(&mut self, word: &str) -> bool {
        let found = mysql_keyword(&self.tokens, self.at, word);
        self.at += usize::from(found);
        found
    }

    fn take_all(&mut self, words: &[&str]) -> bool {
        let found = (0..words.len()).all(|n| mysql_keyword(&self.tokens, self.at + n, words[n]));
        self.at += if found { words.len() } else { 0 };
        found
    }

    fn need(&mut self, word: &str) -> Result<()> {
        match self.take(word) {
            true => Ok(()),
            false => Err(self.unexpected()),
        }
    }

    /// 1064 near the next token.
    fn unexpected(&self) -> Error {
        let near: Vec<String> = self.tokens[self.at.min(self.tokens.len())..]
            .iter()
            .map(ToString::to_string)
            .collect();
        Error::Parse(format!("LOAD DATA: near '{}'", near.join(" ")))
    }

    fn string(&mut self) -> Result<String> {
        let text = match self.tokens.get(self.at) {
            Some(Token::SingleQuotedString(text) | Token::DoubleQuotedString(text)) => text.clone(),
            Some(Token::HexStringLiteral(digits)) => {
                let bytes = (0..digits.len()).step_by(2).map(|at| {
                    let pair = digits.get(at..at + 2)?;
                    u8::from_str_radix(pair, 16).ok()
                });
                let bytes: Option<Vec<u8>> = bytes.collect();
                bytes
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .ok_or_else(|| self.unexpected())?
            }
            _ => return Err(self.unexpected()),
        };
        self.at += 1;
        Ok(text)
    }

    /// The one byte of an `ENCLOSED BY` or `ESCAPED BY`, `None` for `''`.
    fn byte(&mut self) -> Result<Option<u8>> {
        match self.string()?.as_bytes() {
            [] => Ok(None),
            [byte] => Ok(Some(*byte)),
            _ => Err(Error::Raised(
                1083,
                "Field separator argument is not what is expected; check the manual".into(),
            )),
        }
    }

    /// `(name, ...)`, `None` when no parenthesis is next.
    fn names(&mut self) -> Result<Option<Vec<String>>> {
        if self.tokens.get(self.at) != Some(&Token::LParen) {
            return Ok(None);
        }
        self.at += 1;
        let mut names = Vec::new();
        if self.tokens.get(self.at) == Some(&Token::RParen) {
            self.at += 1;
            return Ok(Some(names));
        }
        loop {
            let name = match self.tokens.get(self.at) {
                Some(Token::Word(word)) if !word.value.starts_with('@') => word.value.clone(),
                Some(token) if token.to_string().starts_with('@') => {
                    return Err(Error::Unsupported("LOAD DATA into a variable".into()))
                }
                _ => return Err(self.unexpected()),
            };
            self.at += 1;
            match self.tokens.get(self.at) {
                // The table's name before the column's.
                Some(Token::Period) => {}
                Some(Token::Comma) => names.push(name),
                Some(Token::RParen) => {
                    self.at += 1;
                    names.push(name);
                    return Ok(Some(names));
                }
                _ => return Err(self.unexpected()),
            }
            self.at += 1;
        }
    }
}

/// Parse `LOAD DATA [LOW_PRIORITY | CONCURRENT] [LOCAL] INFILE '<path>'
/// [REPLACE | IGNORE] INTO TABLE <t> [PARTITION (...)] [CHARACTER SET c]
/// [FIELDS [TERMINATED BY 'x'] [[OPTIONALLY] ENCLOSED BY 'y'] [ESCAPED BY 'z']]
/// [LINES [STARTING BY 'x'] [TERMINATED BY 'y']] [IGNORE n LINES] [(col, ...)]`.
/// What of it is not supported is refused.
pub fn parse_load_data(sql: &str) -> Result<LoadSpec> {
    let tokens =
        mysql_ddl_tokens(sql).ok_or_else(|| Error::Parse("invalid LOAD DATA statement".into()))?;
    let mut read = Clauses { tokens, at: 0 };
    read.need("load")?;
    read.need("data")?;
    let _ = read.take("low_priority") || read.take("concurrent");
    let local = read.take("local");
    read.need("infile")?;
    let path = read.string()?;
    let duplicates = match (read.take("replace"), read.take("ignore")) {
        (true, false) => LoadDuplicates::Replace,
        (false, true) => LoadDuplicates::Ignore,
        (false, false) => LoadDuplicates::Error,
        (true, true) => return Err(read.unexpected()),
    };
    read.need("into")?;
    read.need("table")?;
    let start = read.at;
    let end = match read.tokens.get(start + 1) {
        Some(Token::Period) => start + 3,
        _ => start + 1,
    };
    let table = mysql_table_name(&read.tokens, start, end).ok_or_else(|| read.unexpected())?;
    read.at = end;
    let partitions = match read.take("partition") {
        true => match read.names()? {
            Some(names) if !names.is_empty() => names,
            _ => return Err(read.unexpected()),
        },
        false => Vec::new(),
    };
    if read.take_all(&["character", "set"]) || read.take("charset") {
        let name = match read.tokens.get(read.at) {
            Some(Token::Word(word)) => word.value.clone(),
            _ => read.string()?,
        };
        if matches!(read.tokens.get(read.at), Some(Token::Word(_))) {
            read.at += 1;
        }
        // The file is read as UTF-8.
        let known = ["utf8mb4", "utf8mb3", "utf8", "ascii", "binary"];
        if !known.iter().any(|known| name.eq_ignore_ascii_case(known)) {
            return Err(Error::Unsupported(format!(
                "LOAD DATA ... CHARACTER SET {name}"
            )));
        }
    }
    let format = format(&mut read)?;
    let mut ignore = 0;
    if read.take("ignore") {
        ignore = match read.tokens.get(read.at) {
            Some(Token::Number(count, _)) => count.parse().map_err(|_| read.unexpected())?,
            _ => return Err(read.unexpected()),
        };
        read.at += 1;
        if !read.take("lines") {
            read.need("rows")?;
        }
    }
    let cols = read.names()?.unwrap_or_default();
    if read.take("set") {
        return Err(Error::Unsupported("LOAD DATA ... SET".into()));
    }
    if read.at < read.tokens.len() {
        return Err(read.unexpected());
    }
    Ok(LoadSpec {
        path,
        table,
        partitions,
        cols,
        format,
        ignore,
        local,
        duplicates,
    })
}

/// `FIELDS ...` and `LINES ...`.
fn format(read: &mut Clauses) -> Result<Format> {
    let mut format = Format::default();
    if read.take("fields") || read.take("columns") {
        let first = read.at;
        loop {
            if read.take_all(&["terminated", "by"]) {
                format.field_end = read.string()?;
            } else if read.take_all(&["optionally", "enclosed", "by"])
                || read.take_all(&["enclosed", "by"])
            {
                format.quote = read.byte()?;
            } else if read.take_all(&["escaped", "by"]) {
                format.escape = read.byte()?;
            } else if read.at == first {
                return Err(read.unexpected());
            } else {
                break;
            }
        }
    }
    if read.take("lines") {
        let first = read.at;
        loop {
            if read.take_all(&["starting", "by"]) {
                format.line_start = read.string()?;
            } else if read.take_all(&["terminated", "by"]) {
                format.line_end = read.string()?;
            } else if read.at == first {
                return Err(read.unexpected());
            } else {
                break;
            }
        }
    }
    if format.field_end.is_empty() {
        // Fields as wide as their columns.
        return Err(Error::Unsupported(
            "LOAD DATA ... FIELDS TERMINATED BY ''".into(),
        ));
    }
    Ok(format)
}

/// Reads the rows of a file.
pub struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    format: &'a Format,
    /// What ends a line: nothing when it is empty or what ends a field, and
    /// the rows then follow each other.
    line_end: &'a [u8],
    /// The fields of a row that are read.
    width: usize,
    ended: bool,
}

/// A row of the file.
pub struct Row {
    /// Each a string literal, coerced to its column's type on insert as a
    /// quoted value in SQL is, or NULL. As many as the line has, up to the
    /// reader's width.
    pub fields: Vec<Expr>,
    /// The line has more.
    pub cut: bool,
}

enum End {
    Field,
    Line,
}

impl<'a> Reader<'a> {
    /// The rows of `text` after the lines `spec` ignores, `width` fields each.
    pub fn new(spec: &'a LoadSpec, text: &'a str, width: usize) -> Self {
        let line_end = match spec.format.line_end == spec.format.field_end {
            true => &[],
            false => spec.format.line_end.as_bytes(),
        };
        let mut reader = Reader {
            text: text.as_bytes(),
            at: 0,
            format: &spec.format,
            line_end,
            width,
            ended: false,
        };
        for _ in 0..spec.ignore {
            if reader.ended {
                break;
            }
            reader.skip_line();
        }
        reader
    }

    /// Whether `end` is next, which is then read.
    fn take(&mut self, end: &[u8]) -> bool {
        let found = !end.is_empty() && self.text[self.at..].starts_with(end);
        self.at += if found { end.len() } else { 0 };
        found
    }

    /// Read to the end of the line. Whether there was anything left of it.
    fn skip_line(&mut self) -> bool {
        if self.line_end.is_empty() {
            return false;
        }
        let mut cut = false;
        while self.at < self.text.len() {
            if Some(self.text[self.at]) == self.format.escape {
                self.at += 2;
            } else if self.take(self.line_end) {
                return cut;
            } else {
                self.at += 1;
            }
            cut = true;
        }
        self.ended = true;
        // MySQL says nothing of the last line when nothing ends it.
        false
    }

    /// The next field, and what ends it. `None` at the end of the file.
    fn field(&mut self) -> Option<(Expr, End)> {
        let first = *self.text.get(self.at)?;
        let quote = self.format.quote.filter(|quote| *quote == first);
        self.at += usize::from(quote.is_some());
        let mut field: Vec<u8> = Vec::new();
        let mut null = false;
        let (quoted, end) = loop {
            let Some(&byte) = self.text.get(self.at) else {
                if let Some(quote) = quote {
                    // Never closed: the quote is one of the field's own.
                    field.insert(0, quote);
                }
                break (false, End::Line);
            };
            if Some(byte) == self.format.escape {
                match self.text.get(self.at + 1) {
                    None => {
                        self.at += 1;
                        field.push(byte);
                        continue;
                    }
                    // A quote that also escapes only does so for itself.
                    Some(&next) if self.format.quote != Some(byte) || next == byte => {
                        self.at += 2;
                        null |= next == b'N';
                        field.push(match next {
                            b'n' => b'\n',
                            b't' => b'\t',
                            b'r' => b'\r',
                            b'b' => 8,
                            b'0' => 0,
                            b'Z' => 26,
                            other => other,
                        });
                        continue;
                    }
                    Some(_) => {}
                }
            }
            match quote {
                None if self.take(self.line_end) => break (false, End::Line),
                None if self.take(self.format.field_end.as_bytes()) => break (false, End::Field),
                Some(quote) if quote == byte => {
                    self.at += 1;
                    if self.text.get(self.at) == Some(&quote) {
                        self.at += 1;
                    } else if self.at == self.text.len() || self.take(self.line_end) {
                        break (true, End::Line);
                    } else if self.take(self.format.field_end.as_bytes()) {
                        break (true, End::Field);
                    }
                    field.push(quote);
                }
                _ => {
                    self.at += 1;
                    field.push(byte);
                }
            }
        };
        let null = (null && field.len() == 1)
            || (!quoted && self.format.quote.is_some() && field == b"NULL");
        let value = match null {
            true => SqlValue::Null,
            false => SqlValue::SingleQuotedString(match String::from_utf8(field) {
                Ok(text) => text,
                Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
            }),
        };
        Some((Expr::Value(value), end))
    }

    /// Read past the next `STARTING BY`. Whether there is one.
    fn start_line(&mut self) -> bool {
        let start = self.format.line_start.as_bytes();
        if start.is_empty() {
            return true;
        }
        while self.at < self.text.len() {
            if self.take(start) {
                return true;
            }
            self.at += 1;
        }
        false
    }
}

impl Iterator for Reader<'_> {
    type Item = Row;

    fn next(&mut self) -> Option<Row> {
        if self.ended || !self.start_line() {
            return None;
        }
        let mut fields = Vec::with_capacity(self.width);
        while fields.len() < self.width {
            let Some((field, end)) = self.field() else {
                self.ended = true;
                break;
            };
            fields.push(field);
            if let End::Line = end {
                self.ended = self.at >= self.text.len();
                return Some(Row { fields, cut: false });
            }
        }
        if fields.is_empty() {
            return None;
        }
        let cut = !self.ended && self.skip_line();
        Some(Row { fields, cut })
    }
}

/// The `INSERT` for rows of the file: the statement a client would send
/// (`INSERT INTO t (cols) VALUES ...`), built without printing the rows.
/// `table` is the stored name.
pub fn load_insert(
    spec: &LoadSpec,
    table: &str,
    cols: &[String],
    rows: Vec<Vec<Expr>>,
) -> Result<Statement> {
    let verb = match spec.duplicates {
        LoadDuplicates::Replace => "REPLACE",
        // LOCAL is IGNORE, as in MySQL.
        _ if spec.lenient() => "INSERT IGNORE",
        _ => "INSERT",
    };
    let quoted = |name: &str| format!("`{}`", name.replace('`', "``"));
    let list = |names: &[String]| {
        let names: Vec<String> = names.iter().map(|name| quoted(name)).collect();
        format!(" ({})", names.join(", "))
    };
    let partitions = match spec.partitions.as_slice() {
        [] => String::new(),
        names => format!(" PARTITION{}", list(names)),
    };
    let cols = match cols {
        [] => String::new(),
        names => list(names),
    };
    let sql = format!(
        "{verb} INTO {}{partitions}{cols} VALUES (NULL)",
        quoted(table)
    );
    let mut stmts = crate::opprec::parse_sql(&crate::dialect::MySqlDialect {}, &sql)
        .map_err(|e| Error::Parse(format!("LOAD DATA: {e}")))?;
    match (stmts.pop(), stmts.is_empty()) {
        (Some(Statement::Insert(mut ins)), true) => {
            match ins.source.as_mut().map(|q| q.body.as_mut()) {
                Some(SetExpr::Values(values)) => values.rows = rows,
                _ => return Err(Error::Query("LOAD DATA: unexpected INSERT shape".into())),
            }
            Ok(Statement::Insert(ins))
        }
        _ => Err(Error::Query("LOAD DATA: unexpected INSERT shape".into())),
    }
}

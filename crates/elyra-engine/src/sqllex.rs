//! Lexical scanning for the SQL string-rewriting pass.
//!
//! Several rewriters run over raw SQL *before* it reaches the parser, to cover
//! MySQL syntax `sqlparser` does not accept. Each of them needs the same thing:
//! walk the statement and act only on positions that are **code** — outside
//! string literals, quoted identifiers and comments — usually at parenthesis
//! depth zero.
//!
//! Every rewriter used to carry its own copy of that walk. Seven copies, none of
//! which understood backslash escapes, which is MySQL's default and what PDO and
//! `mysql_real_escape_string` emit. A literal like `'O\'Brien'` closed early, and
//! everything after it was treated as code:
//!
//! ```sql
//! SELECT 'a\'b!c'                    -- the `!` was rewritten to (NOT ...)
//! INSERT INTO t SET n = 'O\'B, Jr.'  -- the comma split the assignment list
//! ```
//!
//! The first returned a silently wrong string; the second was rejected as a
//! syntax error. Both are valid MySQL. This module is the single scanner they
//! all use now.
//!
//! **Quoting rules** follow MySQL with the default `sql_mode`:
//!
//! * `'…'` and `"…"` end on an unescaped matching quote. A backslash escapes the
//!   next byte, and a doubled quote (`''`) is a literal quote, not a close.
//!   `NO_BACKSLASH_ESCAPES` is not implemented by this server, so backslash is
//!   always an escape; if that mode is ever added, [`Quoting`] is where it goes.
//! * `` `…` `` ends on an unescaped backtick. Backticks take **no** backslash
//!   escape — `` `a\` `` is a complete identifier — but a doubled backtick is a
//!   literal one.
//! * `-- ` and `#` run to end of line; `--` needs a space, a control
//!   character (tab, newline, ...) or the end of input after it, as in MySQL,
//!   so `a--b` is arithmetic, not a comment. sqlparser reads every `--` as a
//!   comment, so [`separate_double_minus`] spaces the others before a parse.
//! * `/* … */` runs to the closing delimiter. MySQL *executes* the body of a
//!   `/*! … */` version comment; [`expand_version_comments`] turns the ones
//!   this server runs into code before any rewriter sees the statement, so the
//!   scanner here only meets those it does not, and skips them as comments.
//!
//! Nothing here allocates per byte, and nothing panics on arbitrary input — a
//! property test and the `preprocess` fuzz target both depend on that.

/// Where the scanner is inside the statement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Quoting {
    Code,
    Single,
    Double,
    Backtick,
    LineComment,
    BlockComment,
}

/// Whether a `--` comment starts at byte `i`. MySQL reads `--` as one only
/// before a space, a control character (tab, newline, ...) or the end of the
/// input: `SELECT 1--1` is 2, and `SELECT 1 -- 1` is 1.
pub fn dash_comment_at(bytes: &[u8], i: usize) -> bool {
    bytes.get(i) == Some(&b'-')
        && bytes.get(i + 1) == Some(&b'-')
        && bytes
            .get(i + 2)
            .is_none_or(|&c| c == b' ' || c.is_ascii_control())
}

/// The first `n` words of `sql`, lower-cased: runs of letters, digits, `_`
/// and `$` in code. A comment, a literal, whitespace or any other symbol
/// ends a word, as MySQL reads `SHOW/* c */GRANTS;` as `SHOW GRANTS`. Stops
/// reading after the `n`th word, so a long statement costs no more than its
/// start.
pub fn leading_words(sql: &str, n: usize) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut last: Option<usize> = None;
    for code in code_bytes(sql) {
        let joined = last.is_some_and(|l| code.index == l + 1);
        last = Some(code.index);
        let part = code.byte.is_ascii_alphanumeric() || code.byte == b'_' || code.byte == b'$';
        if !(part && joined) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
            if words.len() == n {
                return words;
            }
        }
        if part {
            word.push(code.byte.to_ascii_lowercase() as char);
        }
    }
    if !word.is_empty() && words.len() < n {
        words.push(word);
    }
    words
}

/// `sql` with each comment read as the space it stands for, every run of
/// whitespace outside literals and quoted identifiers as one space, and no
/// space at either end; `None` when that is `sql` itself. Literals and quoted
/// identifiers are kept byte for byte.
///
/// The account statements are recognised by their first words; this is the
/// form their text checks (implicit commit, read-only transaction) expect,
/// which `CREATE /* c */ USER` or `GRANT\nSELECT` is not.
pub fn plain_code(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut space = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let comment_end = match b {
            b'#' => Some(line_end(bytes, i)),
            b'-' if dash_comment_at(bytes, i) => Some(line_end(bytes, i)),
            b'/' if bytes.get(i + 1) == Some(&b'*') => Some(
                bytes[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map_or(bytes.len(), |p| i + 2 + p + 2),
            ),
            _ => None,
        };
        if let Some(end) = comment_end {
            space = true;
            i = end;
            continue;
        }
        if b.is_ascii_whitespace() {
            space = true;
            i += 1;
            continue;
        }
        if space && !out.is_empty() {
            out.push(b' ');
        }
        space = false;
        if matches!(b, b'\'' | b'"' | b'`') {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                if c == b'\\' && b != b'`' {
                    i = (i + 2).min(bytes.len());
                } else if c == b && bytes.get(i + 1) == Some(&b) {
                    i += 2;
                } else if c == b {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.extend_from_slice(&bytes[start..i]);
        } else {
            out.push(b);
            i += 1;
        }
    }
    if out == bytes {
        return None;
    }
    // Every byte copied is either ASCII or part of a character copied whole
    // (the delimiters above are ASCII, so no cut falls inside a character).
    String::from_utf8(out).ok()
}

/// The byte after the line comment starting at `i`: past its newline, or the
/// end of the input.
fn line_end(bytes: &[u8], i: usize) -> usize {
    bytes[i..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(bytes.len(), |p| i + p + 1)
}

/// `sql` with a space between the two `-` of every `--` that is not a
/// comment, or `None` when it has none. sqlparser's tokenizer starts a comment
/// at any `--`, so `SELECT 1--1` was `SELECT 1`; MySQL starts one only where
/// [`dash_comment_at`] does, and reads `1--1` as `1 - -1`. Literals, quoted
/// identifiers and comments are left as they are.
pub fn separate_double_minus(sql: &str) -> Option<String> {
    if !sql.contains("--") {
        return None;
    }
    let b = sql.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0usize;
    for c in code_bytes(sql) {
        // A code `-` before another `-` that the scanner did not take as a
        // comment: split the pair.
        if c.byte == b'-' && b.get(c.index + 1) == Some(&b'-') {
            let o = out.get_or_insert_with(|| String::with_capacity(sql.len() + 4));
            o.push_str(&sql[copied..=c.index]);
            o.push(' ');
            copied = c.index + 1;
        }
    }
    let mut out = out?;
    out.push_str(&sql[copied..]);
    Some(out)
}

/// One byte of the statement that is code: not inside a literal, a quoted
/// identifier or a comment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CodeByte {
    /// Byte offset into the statement. Always a `char` boundary: every byte of
    /// a multi-byte UTF-8 sequence has its high bit set, so it can never equal
    /// one of the ASCII delimiters this scanner reacts to.
    pub index: usize,
    /// The byte itself.
    pub byte: u8,
    /// Parenthesis nesting at this byte, counting only parentheses that are
    /// themselves code. The depth of a `(` is the depth *inside* it, and the
    /// depth of its `)` is the same, so a top-level `(a, b)` reports depth 1 for
    /// both parentheses and for the comma between them.
    pub depth: i32,
}

/// Iterator over the code bytes of a statement. Built by [`code_bytes`].
pub struct CodeBytes<'a> {
    bytes: &'a [u8],
    index: usize,
    state: Quoting,
    depth: i32,
}

/// Walk the code bytes of `sql`, skipping literals, quoted identifiers and
/// comments.
pub fn code_bytes(sql: &str) -> CodeBytes<'_> {
    CodeBytes {
        bytes: sql.as_bytes(),
        index: 0,
        state: Quoting::Code,
        depth: 0,
    }
}

impl Iterator for CodeBytes<'_> {
    type Item = CodeByte;

    fn next(&mut self) -> Option<CodeByte> {
        while self.index < self.bytes.len() {
            let i = self.index;
            let b = self.bytes[i];
            let next = self.bytes.get(i + 1).copied();
            match self.state {
                Quoting::Code => {
                    self.index += 1;
                    match b {
                        b'\'' => self.state = Quoting::Single,
                        b'"' => self.state = Quoting::Double,
                        b'`' => self.state = Quoting::Backtick,
                        b'#' => self.state = Quoting::LineComment,
                        // `--` is a comment only before a space, a control
                        // character or the end; `5--3` is a subtraction.
                        b'-' if dash_comment_at(self.bytes, i) => {
                            self.state = Quoting::LineComment;
                            self.index += 1;
                        }
                        b'/' if next == Some(b'*') => {
                            self.state = Quoting::BlockComment;
                            self.index += 1;
                        }
                        _ => {
                            let depth = self.depth;
                            if b == b'(' {
                                self.depth += 1;
                            } else if b == b')' {
                                self.depth -= 1;
                            }
                            // `(` reports the depth inside it and `)` the depth
                            // it closes, so a matched pair reads the same.
                            let depth = if b == b'(' { self.depth } else { depth };
                            return Some(CodeByte {
                                index: i,
                                byte: b,
                                depth,
                            });
                        }
                    }
                }
                Quoting::Single | Quoting::Double | Quoting::Backtick => {
                    let quote = match self.state {
                        Quoting::Single => b'\'',
                        Quoting::Double => b'"',
                        _ => b'`',
                    };
                    // Backticks take no backslash escape: `` `a\` `` is closed.
                    if b == b'\\' && self.state != Quoting::Backtick {
                        // Skip the escaped byte. A trailing backslash just ends
                        // the input; it must not step past the slice.
                        self.index = (i + 2).min(self.bytes.len());
                    } else if b == quote && next == Some(quote) {
                        // A doubled quote is one literal quote, not a close.
                        self.index = i + 2;
                    } else if b == quote {
                        self.state = Quoting::Code;
                        self.index = i + 1;
                    } else {
                        self.index = i + 1;
                    }
                }
                Quoting::LineComment => {
                    self.index = i + 1;
                    if b == b'\n' {
                        self.state = Quoting::Code;
                    }
                }
                Quoting::BlockComment => {
                    if b == b'*' && next == Some(b'/') {
                        self.state = Quoting::Code;
                        self.index = i + 2;
                    } else {
                        self.index = i + 1;
                    }
                }
            }
        }
        None
    }
}

/// The `MYSQL_VERSION_ID` this server answers to, from the version it reports
/// (`8.0.12-ElyraSQL-...` is 80012), for version comments.
pub fn mysql_version_id() -> u32 {
    let mut parts = elyra_core::SERVER_VERSION
        .split(|c: char| !c.is_ascii_digit())
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor, patch) = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    major * 10_000 + minor * 100 + patch
}

/// Run MySQL's version comments as MySQL does: the body of `/*! … */` is code,
/// and so is the body of `/*!NNNNN … */` when `NNNNN` (five or six digits,
/// `80012` = 8.0.12) is at most `server`; a later version's stays a comment.
/// Returns `None` when `sql` has no version comment to run.
///
/// `mysqldump` writes every view, trigger header and most session settings
/// this way. They used to be skipped as comments: a dump restored without an
/// error and without its views.
///
/// The delimiters of a comment that runs become spaces, so byte offsets inside
/// the body are unchanged. Quoting inside the body follows the rules above, so
/// a `*/` inside a string literal does not end it.
pub fn expand_version_comments(sql: &str, server: u32) -> Option<String> {
    let b = sql.as_bytes();
    if !sql.contains("/*!") {
        return None;
    }
    let mut out = String::with_capacity(sql.len());
    let mut state = Quoting::Code;
    // Inside the body of a version comment that runs.
    let mut in_version = false;
    let mut changed = false;
    let mut i = 0usize;
    let mut copied = 0usize;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        match state {
            Quoting::Code => match c {
                b'\'' => {
                    state = Quoting::Single;
                    i += 1;
                }
                b'"' => {
                    state = Quoting::Double;
                    i += 1;
                }
                b'`' => {
                    state = Quoting::Backtick;
                    i += 1;
                }
                b'#' => {
                    state = Quoting::LineComment;
                    i += 1;
                }
                b'-' if dash_comment_at(b, i) => {
                    state = Quoting::LineComment;
                    i += 2;
                }
                b'*' if in_version && next == Some(b'/') => {
                    out.push_str(&sql[copied..i]);
                    out.push_str("  ");
                    i += 2;
                    copied = i;
                    in_version = false;
                    changed = true;
                }
                b'/' if next == Some(b'*') && b.get(i + 2) == Some(&b'!') && !in_version => {
                    let digits = b[i + 3..].iter().take_while(|d| d.is_ascii_digit()).count();
                    // Five digits, or six; a longer run is a five-digit version
                    // followed by a number.
                    let len = match digits {
                        0 => 0,
                        6 => 6,
                        n => n.min(5),
                    };
                    let version: u32 = sql[i + 3..i + 3 + len].parse().unwrap_or(0);
                    // `SHOW CREATE TABLE` writes this one itself, for a version
                    // past the one reported: skipped, a restored CHECK would
                    // refuse the rows it was not enforced on.
                    let known = sql[i + 3 + len..]
                        .split_once("*/")
                        .is_some_and(|(body, _)| body.trim().eq_ignore_ascii_case("not enforced"));
                    if len == 0 || version <= server || known {
                        out.push_str(&sql[copied..i]);
                        out.push_str(&" ".repeat(3 + len));
                        i += 3 + len;
                        copied = i;
                        in_version = true;
                        changed = true;
                    } else {
                        state = Quoting::BlockComment;
                        i += 2;
                    }
                }
                b'/' if next == Some(b'*') => {
                    state = Quoting::BlockComment;
                    i += 2;
                }
                _ => i += 1,
            },
            Quoting::Single | Quoting::Double | Quoting::Backtick => {
                let quote = match state {
                    Quoting::Single => b'\'',
                    Quoting::Double => b'"',
                    _ => b'`',
                };
                if c == b'\\' && state != Quoting::Backtick {
                    i = (i + 2).min(b.len());
                } else if c == quote && next == Some(quote) {
                    i += 2;
                } else {
                    if c == quote {
                        state = Quoting::Code;
                    }
                    i += 1;
                }
            }
            Quoting::LineComment => {
                if c == b'\n' {
                    state = Quoting::Code;
                }
                i += 1;
            }
            Quoting::BlockComment => {
                if c == b'*' && next == Some(b'/') {
                    state = Quoting::Code;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
    }
    if !changed {
        return None;
    }
    out.push_str(&sql[copied..]);
    Some(out)
}

/// A query whose text is not UTF-8, made into one that is. Bytes that are not
/// UTF-8 can only be data, inside a string literal; each literal holding them
/// becomes the hex literal of its bytes, its escapes applied: `'\0\xff'` is
/// `X'00ff'`. mysqldump writes every BLOB value this way, as `_binary '...'`
/// with the raw bytes. `None` when such bytes stand anywhere else.
pub fn binary_literals_as_hex(sql: &[u8]) -> Option<String> {
    let mut out: Vec<u8> = Vec::with_capacity(sql.len() * 2);
    let mut state = Quoting::Code;
    let mut literal_start = 0usize;
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < sql.len() {
        let c = sql[i];
        let next = sql.get(i + 1).copied();
        match state {
            Quoting::Code => match c {
                b'\'' | b'"' => {
                    state = if c == b'\'' {
                        Quoting::Single
                    } else {
                        Quoting::Double
                    };
                    literal_start = i;
                    i += 1;
                }
                b'`' => {
                    state = Quoting::Backtick;
                    i += 1;
                }
                b'#' => {
                    state = Quoting::LineComment;
                    i += 1;
                }
                b'-' if dash_comment_at(sql, i) => {
                    state = Quoting::LineComment;
                    i += 2;
                }
                b'/' if next == Some(b'*') => {
                    state = Quoting::BlockComment;
                    i += 2;
                }
                _ => i += 1,
            },
            Quoting::Single | Quoting::Double | Quoting::Backtick => {
                let quote = match state {
                    Quoting::Single => b'\'',
                    Quoting::Double => b'"',
                    _ => b'`',
                };
                if c == b'\\' && state != Quoting::Backtick {
                    i = (i + 2).min(sql.len());
                } else if c == quote && next == Some(quote) {
                    i += 2;
                } else if c == quote {
                    let body = &sql[literal_start + 1..i];
                    if state != Quoting::Backtick && std::str::from_utf8(body).is_err() {
                        out.extend_from_slice(&sql[copied..literal_start]);
                        out.extend_from_slice(b"X'");
                        for byte in unescape_literal(body, quote) {
                            out.extend_from_slice(format!("{byte:02x}").as_bytes());
                        }
                        out.push(b'\'');
                        copied = i + 1;
                    }
                    state = Quoting::Code;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            Quoting::LineComment => {
                if c == b'\n' {
                    state = Quoting::Code;
                }
                i += 1;
            }
            Quoting::BlockComment => {
                if c == b'*' && next == Some(b'/') {
                    state = Quoting::Code;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
    }
    out.extend_from_slice(&sql[copied..]);
    String::from_utf8(out).ok()
}

/// The bytes a MySQL string literal's body stands for: `\0`, `\b`, `\n`,
/// `\r`, `\t` and `\Z` are control bytes, `\%` and `\_` keep their backslash
/// (they are `LIKE` escapes), any other escaped byte is itself, and a doubled
/// quote is one.
fn unescape_literal(body: &[u8], quote: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        let c = body[i];
        if c == b'\\' && i + 1 < body.len() {
            match body[i + 1] {
                b'0' => out.push(0),
                b'b' => out.push(8),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'Z' => out.push(26),
                e @ (b'%' | b'_') => out.extend_from_slice(&[b'\\', e]),
                e => out.push(e),
            }
            i += 2;
        } else if c == quote && body.get(i + 1) == Some(&quote) {
            out.push(quote);
            i += 2;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// The text of the string literal `token`, its quotes and escapes read.
pub(crate) fn string_literal_text(token: &str) -> String {
    let quote = token.bytes().next().unwrap_or(b'\'');
    let body = token.get(1..).unwrap_or_default();
    let body = body.strip_suffix(char::from(quote)).unwrap_or(body);
    String::from_utf8_lossy(&unescape_literal(body.as_bytes(), quote)).into_owned()
}

/// Split `sql` on every top-level code occurrence of `sep`, which must be ASCII.
///
/// Joining the parts back with `sep` reproduces the input exactly, so a caller
/// can rewrite one part and reassemble without losing bytes.
pub fn split_top_level(sql: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    if sep.is_ascii() {
        let sep = sep as u8;
        for c in code_bytes(sql) {
            if c.depth == 0 && c.byte == sep {
                out.push(sql[start..c.index].to_string());
                start = c.index + 1;
            }
        }
    }
    out.push(sql[start..].to_string());
    out
}

/// The statements of a multi-statement text, split on its top-level `;`, or
/// `None` when it holds one statement (a trailing `;` or comment is not
/// another).
///
/// Each statement runs on its own, as MySQL runs them: the text passes before
/// the parse read a statement's head, so `SET a = 0; DROP TABLE x, y` was
/// taken as one `SET` with the assignments `a = 0; DROP TABLE x` and `y`.
/// A procedure or trigger ends where its body does, whose own `;` end no
/// statement; from the definition of a function or event on, or one with a
/// syntax error in it, the text is left whole.
pub fn split_statements(sql: &str) -> Option<Vec<String>> {
    if !sql.contains(';') {
        return None;
    }
    let spans = statement_spans(sql);
    (spans.len() > 1).then(|| {
        spans
            .into_iter()
            .map(|span| sql[span].to_string())
            .collect()
    })
}

/// Where the statements of `sql` are, each with the white space and comments
/// before it (see [`split_statements`]).
fn statement_spans(sql: &str) -> Vec<std::ops::Range<usize>> {
    if !sql.contains(';') {
        return std::iter::once(0..sql.len()).collect();
    }
    // A `;` inside a version comment that runs (`/*! ... */`) ends a
    // statement as one outside it does: MySQL reads the comment's body as
    // code. Read only as a comment, `SELECT 1 /*! ; DROP TABLE t */` passed
    // as one statement, and the engine, which runs the body, ran both.
    // Each statement is given as written. Where a version comment spans two,
    // MySQL runs each half as it stands, and the second's dangling `*/` is a
    // syntax error; so is it here.
    let expanded = expand_version_comments(sql, mysql_version_id());
    let code = expanded.as_deref().unwrap_or(sql);
    let mut spans = Vec::new();
    let mut routines: Option<crate::proc::RoutineEnds<'_>> = None;
    let mut offset = 0usize;
    // The `;` before this byte are in a routine's body.
    let mut inside = 0usize;
    let mut start = 0usize;
    for part in split_top_level(code, ';') {
        let end = offset + part.len();
        // Read as code: mysqldump writes `/*!50003 CREATE*/ ...
        // /*!50003 PROCEDURE p() BEGIN ...; END */`.
        if offset == start && defines_routine(&part) {
            let lead = code_bytes(&part)
                .find(|c| !c.byte.is_ascii_whitespace())
                .map_or(0, |c| c.index);
            inside = routines
                .get_or_insert_with(|| crate::proc::RoutineEnds::new(code))
                .end_of(offset + lead)
                .filter(|end| ends_there(code, *end))
                .unwrap_or(code.len());
        }
        offset = end + 1;
        if end < inside {
            continue;
        }
        if has_code(&code[start..end]) {
            spans.push(start..end);
        }
        start = offset;
    }
    if start < code.len() && has_code(&code[start..]) {
        spans.push(start..code.len());
    }
    spans
}

/// Whether nothing but white space and comments stands between byte `at` of
/// `code` and the next `;`, or the end.
fn ends_there(code: &str, at: usize) -> bool {
    code_bytes(&code[at..])
        .find(|c| !c.byte.is_ascii_whitespace())
        .is_none_or(|c| c.byte == b';')
}

/// Where the second statement of a multi-statement text starts: the byte
/// offset of its first code past white space, or `None` for one statement
/// (see [`split_statements`]). MySQL, with multi-statements off, reports its
/// syntax error there.
pub fn second_statement_start(sql: &str) -> Option<usize> {
    let second = statement_spans(sql).into_iter().nth(1)?;
    // Version comments that run are code, as in [`split_statements`]; their
    // expansion keeps every offset.
    let expanded = expand_version_comments(sql, mysql_version_id());
    let code = &expanded.as_deref().unwrap_or(sql)[second.clone()];
    let lead = code_bytes(code)
        .find(|c| !c.byte.is_ascii_whitespace())
        .map_or(0, |c| c.index);
    Some(second.start + lead)
}

/// MySQL's 1064 for a text of several statements where one is allowed: near
/// the second statement, at its line, the near text cut at 80 characters as
/// MySQL cuts it. MySQL reads the text without its leading white space, nor
/// the white space and `;` at its end, so the line counts from the first
/// code and the near text stops before a final `;`.
pub fn second_statement_error(query: &str) -> String {
    let query = query.trim_start();
    let end = query.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    syntax_error_at(query, second_statement_start(end).unwrap_or(0))
}

/// MySQL's 1064 for the statement `query`, whose text from byte `at` on it
/// cannot read (see [`second_statement_error`] for what the text shows).
pub fn syntax_error_at(query: &str, at: usize) -> String {
    error_at(
        query,
        at,
        "You have an error in your SQL syntax; check the manual that corresponds to your \
         MySQL server version for the right syntax to use",
    )
}

/// The error `what` at byte `at` of the statement `query`, with the text
/// from there on, as MySQL's 1064 shows it.
pub(crate) fn error_at(query: &str, at: usize, what: &str) -> String {
    let blank = query.len() - query.trim_start().len();
    let query = query
        .trim_start()
        .trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let mut at = at.saturating_sub(blank).min(query.len());
    while !query.is_char_boundary(at) {
        at -= 1;
    }
    let near: String = query[at..].chars().take(80).collect();
    let line = 1 + query[..at].matches('\n').count();
    format!("{what} near '{near}' at line {line}")
}

/// Whether `part` holds a statement: code that is not white space, or a
/// version comment (`/*!40101 SET NAMES utf8 */`), which is code to MySQL.
fn has_code(part: &str) -> bool {
    part.contains("/*!") || code_bytes(part).any(|c| !c.byte.is_ascii_whitespace())
}

/// Whether `statement` is a `CREATE` of a procedure, function, trigger or
/// event, whose body may hold `;`. Read from its first words, past a
/// `DEFINER = ...` clause; `CREATE TABLE`, `VIEW` and the rest end the look.
fn defines_routine(statement: &str) -> bool {
    let code: String = code_bytes(statement)
        .take(256)
        .map(|c| (c.byte as char).to_ascii_lowercase())
        .collect();
    let mut words = code
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty());
    if words.next() != Some("create") {
        return false;
    }
    for word in words.take(12) {
        match word {
            "procedure" | "function" | "trigger" | "event" => return true,
            "table" | "view" | "index" | "database" | "schema" | "user" | "role" | "temporary"
            | "unique" | "fulltext" | "spatial" | "server" | "tablespace" => return false,
            _ => {}
        }
    }
    false
}

/// What [`check_limit_operands`] found wrong with a `LIMIT` operand.
#[derive(Debug, PartialEq, Eq)]
pub enum LimitOperandError {
    /// MySQL's 1064, its whole text: near the operand, at its line.
    Syntax(String),
    /// MySQL's 1327: a name that is no declared local variable (outside a
    /// routine there are none).
    Undeclared(String),
}

/// Check the operands of every `LIMIT` in `sql` (`LIMIT n`, `LIMIT m, n`,
/// `LIMIT n OFFSET m`) as MySQL's grammar reads them: each one an unsigned
/// integer literal, a `?` parameter or a routine's local variable. A user
/// variable (`LIMIT @v`), a system variable, an expression (`LIMIT 1+1`,
/// `LIMIT (2)`) or a literal of another kind (`TRUE`, `1e0`, `0x02`, `-1`,
/// `'2'`, `NULL`) is a syntax error (1064); a name outside a routine
/// definition is 1327.
///
/// `written`: `sql` is a text as a client wrote it. Otherwise values were put
/// into it (an `EXECUTE`'s parameters, a routine's variables, written as
/// literals), and the forms a value is written as -- a string, a negative or
/// decimal number, `NULL` -- are left to the evaluation in a `LIMIT`; a `@v`
/// or an expression is still refused, as the text had it.
///
/// A text of several statements is checked a statement at a time, so that a
/// routine's definition among them takes its variables and the others do
/// not.
pub fn check_limit_operands(sql: &str, written: bool) -> Result<(), LimitOperandError> {
    if !has_limit_word(sql) {
        return Ok(());
    }
    if !sql.contains(';') {
        return scan_limits(sql, written, None, &mut |_| {});
    }
    limit_statements(sql)
        .into_iter()
        .try_for_each(|statement| scan_limits(statement, written, None, &mut |_| {}))
}

/// The statements of `sql` as the `LIMIT` check reads them (see
/// [`split_statements`]).
fn limit_statements(sql: &str) -> Vec<&str> {
    statement_spans(sql)
        .into_iter()
        .map(|span| &sql[span])
        .collect()
}

/// Whether `limit` is anywhere in `sql`, in any case: the cheap test before
/// a scan.
fn has_limit_word(sql: &str) -> bool {
    sql.as_bytes()
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b"limit"))
}

/// The positions (0-based, in text order, as `params::count_placeholders`
/// counts them: a version comment that runs is code) of the `?`
/// placeholders of `sql` that are `LIMIT` operands, whose values `EXECUTE`
/// checks.
pub fn limit_placeholders(sql: &str) -> Vec<usize> {
    let expanded = expand_version_comments(sql, mysql_version_id());
    let sql = expanded.as_deref().unwrap_or(sql);
    let mut at = Vec::new();
    if scan_limits(sql, true, None, &mut |offset| at.push(offset)).is_err() {
        return Vec::new();
    }
    at.retain(|&offset| sql.as_bytes()[offset] == b'?');
    if at.is_empty() {
        return at;
    }
    let marks: Vec<usize> = code_bytes(sql)
        .filter(|c| c.byte == b'?')
        .map(|c| c.index)
        .collect();
    at.iter()
        .filter_map(|offset| marks.iter().position(|m| m == offset))
        .collect()
}

/// Byte offsets of the names that are `LIMIT` operands in a statement of a
/// routine's body (`LIMIT n`, `LIMIT k, n`): where a routine's variable is
/// put into the text, its value is read as MySQL reads it there.
pub fn limit_operand_names(sql: &str) -> Vec<usize> {
    let expanded = expand_version_comments(sql, mysql_version_id());
    let sql = expanded.as_deref().unwrap_or(sql);
    let mut at = Vec::new();
    if scan_limits(sql, false, Some(true), &mut |offset| at.push(offset)).is_err() {
        return Vec::new();
    }
    at.retain(|&offset| {
        let c = sql.as_bytes()[offset];
        c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80
    });
    at
}

/// Every `LIMIT`'s operands, checked; `operand` is given the byte offset of
/// each `?` and each name operand. `routine`: whether names are a routine's
/// variables, when not as the statement says ([`defines_routine`]).
fn scan_limits(
    sql: &str,
    written: bool,
    routine: Option<bool>,
    placeholder: &mut dyn FnMut(usize),
) -> Result<(), LimitOperandError> {
    if !has_limit_word(sql) {
        return Ok(());
    }
    let sql = sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let scan = LimitScan {
        sql,
        written,
        routine: routine.unwrap_or_else(|| defines_routine(sql.trim_start())),
    };
    let bytes = sql.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
    for code in code_bytes(sql) {
        let at = code.index;
        // A word of its own: not `t.limit`, `@limit` or inside a word.
        let starts_word = word(code.byte)
            && (at == 0 || !(word(bytes[at - 1]) || matches!(bytes[at - 1], b'.' | b'@')));
        if !starts_word || !keyword_at(sql, at, "limit") {
            continue;
        }
        scan.limit_at(at + 5, placeholder)?;
    }
    Ok(())
}

/// `at` past white space and comments.
pub(crate) fn skip_blank(sql: &str, mut at: usize) -> usize {
    let bytes = sql.as_bytes();
    loop {
        match bytes.get(at) {
            Some(c) if c.is_ascii_whitespace() => at += 1,
            Some(b'#') => at = line_end(bytes, at),
            Some(b'-') if dash_comment_at(bytes, at) => at = line_end(bytes, at),
            Some(b'/') if bytes.get(at + 1) == Some(&b'*') && bytes.get(at + 2) != Some(&b'!') => {
                at = match sql[at + 2..].find("*/") {
                    Some(end) => at + 2 + end + 2,
                    None => bytes.len(),
                };
            }
            _ => return at,
        }
    }
}

struct LimitScan<'a> {
    sql: &'a str,
    written: bool,
    routine: bool,
}

impl LimitScan<'_> {
    /// The operands of the `LIMIT` whose keyword ends at `at`.
    fn limit_at(
        &self,
        at: usize,
        placeholder: &mut dyn FnMut(usize),
    ) -> Result<(), LimitOperandError> {
        let sql = self.sql;
        let mut at = self.operand(skip_blank(sql, at), placeholder)?;
        at = skip_blank(sql, at);
        let bytes = sql.as_bytes();
        let second = match bytes.get(at) {
            Some(b',') => Some(at + 1),
            Some(_) if keyword_at(sql, at, "offset") => Some(at + 6),
            _ => None,
        };
        if let Some(second) = second {
            at = skip_blank(sql, self.operand(skip_blank(sql, second), placeholder)?);
        }
        match bytes.get(at) {
            None | Some(b';' | b')') => Ok(()),
            // The next clause (`FOR UPDATE`, `UNION`, `INTO`, ...).
            Some(c) if c.is_ascii_alphabetic() => Ok(()),
            Some(_) => Err(limit_syntax_error(sql, at)),
        }
    }

    /// One `LIMIT` operand at `at`; the offset after it.
    fn operand(
        &self,
        at: usize,
        placeholder: &mut dyn FnMut(usize),
    ) -> Result<usize, LimitOperandError> {
        let (sql, routine, pasted) = (self.sql, self.routine, !self.written);
        let bytes = sql.as_bytes();
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
        let digits_from = |mut at: usize| {
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            at
        };
        // A quoted string, `'...'`, from its opening quote.
        let string_end = |at: usize| {
            let quote = bytes[at];
            let mut i = at + 1;
            while i < bytes.len() {
                // An escape, or a doubled quote.
                if bytes[i] == b'\\' || (bytes[i] == quote && bytes.get(i + 1) == Some(&quote)) {
                    i += 2;
                } else if bytes[i] == quote {
                    return i + 1;
                } else {
                    i += 1;
                }
            }
            bytes.len()
        };
        match bytes.get(at) {
            Some(b'?') => {
                placeholder(at);
                Ok(digits_from(at + 1))
            }
            // A value put into the text: a string, a negative number.
            Some(b'\'') if pasted => Ok(string_end(at)),
            Some(b'-') if pasted => {
                let number = skip_blank(sql, at + 1);
                if bytes.get(number).is_some_and(u8::is_ascii_digit) {
                    let end = digits_from(number);
                    Ok(match bytes.get(end) {
                        Some(b'.') => digits_from(end + 1),
                        _ => end,
                    })
                } else {
                    Err(limit_syntax_error(sql, at))
                }
            }
            Some(b'`') => {
                let end = string_end(at);
                if routine {
                    Ok(end)
                } else {
                    let name = sql[at + 1..end.saturating_sub(1).max(at + 1)].replace("``", "`");
                    Err(LimitOperandError::Undeclared(name))
                }
            }
            Some(&c) if word(c) => {
                let mut end = at;
                while bytes.get(end).is_some_and(|&c| word(c)) {
                    end += 1;
                }
                let text = &sql[at..end];
                let lower = text.to_ascii_lowercase();
                if c.is_ascii_digit() {
                    if text.bytes().all(|b| b.is_ascii_digit()) {
                        // A decimal number put into the text.
                        if bytes.get(end) == Some(&b'.') {
                            return match pasted {
                                true => Ok(digits_from(end + 1)),
                                false => Err(limit_syntax_error(sql, at)),
                            };
                        }
                        let significant = text.trim_start_matches('0');
                        if significant.len() > 20
                            || (significant.len() == 20 && significant > "18446744073709551615")
                        {
                            return Err(limit_syntax_error(sql, at));
                        }
                        return Ok(end);
                    }
                    let number = |rest: &str, radix: u32| {
                        !rest.is_empty() && rest.chars().all(|c| c.is_digit(radix))
                    };
                    let exponent = lower
                        .split_once('e')
                        .is_some_and(|(mantissa, power)| number(mantissa, 10) && number(power, 10));
                    let prefixed = lower
                        .strip_prefix("0x")
                        .is_some_and(|rest| number(rest, 16))
                        || lower.strip_prefix("0b").is_some_and(|rest| number(rest, 2));
                    if exponent || prefixed {
                        return Err(limit_syntax_error(sql, at));
                    }
                }
                match lower.as_str() {
                    // A value put into the text.
                    "null" if pasted => Ok(end),
                    "x" if pasted && bytes.get(end) == Some(&b'\'') => Ok(string_end(end)),
                    "x" | "b" if bytes.get(end) == Some(&b'\'') => Err(limit_syntax_error(sql, at)),
                    "null" | "true" | "false" | "all" | "default" => {
                        Err(limit_syntax_error(sql, at))
                    }
                    _ if routine => {
                        placeholder(at);
                        Ok(end)
                    }
                    _ => Err(LimitOperandError::Undeclared(text.to_string())),
                }
            }
            _ => Err(limit_syntax_error(sql, at)),
        }
    }
}

/// MySQL's 1064 near byte `at` of `sql`, at its line.
fn limit_syntax_error(sql: &str, at: usize) -> LimitOperandError {
    let near: String = sql[at..].chars().take(80).collect();
    let line = 1 + sql[..at].matches('\n').count();
    LimitOperandError::Syntax(syntax_error_text(&near, line))
}

/// MySQL's text of a 1064 near `near`, at line `line`.
pub(crate) fn syntax_error_text(near: &str, line: usize) -> String {
    format!(
        "You have an error in your SQL syntax; check the manual that corresponds to your \
         MySQL server version for the right syntax to use near '{near}' at line {line}"
    )
}

/// Byte offset of the first top-level code byte satisfying `want`, which is
/// given the whole statement and the candidate's offset so it can look ahead.
pub fn find_top_level(sql: &str, want: impl Fn(&str, CodeByte) -> bool) -> Option<usize> {
    code_bytes(sql)
        .find(|&c| c.depth == 0 && want(sql, c))
        .map(|c| c.index)
}

/// Byte offset of the **last** top-level code byte satisfying `want`.
///
/// Scans forward and keeps the final match: quoting state depends on everything
/// before a byte, so the scan cannot run backwards.
pub fn rfind_top_level(sql: &str, want: impl Fn(&str, CodeByte) -> bool) -> Option<usize> {
    code_bytes(sql)
        .filter(|&c| c.depth == 0 && want(sql, c))
        .map(|c| c.index)
        .last()
}

/// True when the code keyword `kw` starts at byte `at`, as a whole word.
///
/// Matching is case-insensitive, and the neighbouring bytes must not be
/// identifier characters, so `SET` does not match inside `OFFSET` or `SETTING`.
pub fn keyword_at(sql: &str, at: usize, kw: &str) -> bool {
    let b = sql.as_bytes();
    let Some(window) = b.get(at..at + kw.len()) else {
        return false;
    };
    if !window.eq_ignore_ascii_case(kw.as_bytes()) {
        return false;
    }
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let before_ok = at == 0 || !ident(b[at - 1]);
    let after_ok = b.get(at + kw.len()).is_none_or(|&c| !ident(c));
    before_ok && after_ok
}

/// End (exclusive) of the parenthesised group opening at byte `start`, or
/// `None` if it is never closed. `start` must be the `(` itself.
pub fn matching_paren_end(sql: &str, start: usize) -> Option<usize> {
    if sql.as_bytes().get(start) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    for c in code_bytes(sql) {
        if c.index < start {
            continue;
        }
        match c.byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(c.index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Keep the backslash of `\_` and `\%` inside string literals, as MySQL does.
///
/// MySQL's string escapes drop the backslash everywhere except before `_` and
/// `%`: `'a\_b'` is the three characters `a\_b`, so that a `LIKE` pattern can
/// match a literal underscore or percent sign. The SQL parser follows the
/// general rule and turned it into `a_b`, a wildcard -- `'axb' LIKE 'a\_b'`
/// was true, and a search escaping its input that way (Laravel's
/// `addcslashes($term, '%_')`) matched too much. Doubling the backslash before
/// parsing gives the parser `\\_`, which it reads back as `\_`.
///
/// A backslash pair (`\\`) is left as it is, so `'x\\_y'` still means `x\_y`.
/// `None` when nothing needs changing.
pub fn keep_like_escapes(sql: &str) -> Option<String> {
    if !sql.contains("\\_") && !sql.contains("\\%") {
        return None;
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 8);
    let (mut i, mut copied) = (0usize, 0usize);
    let mut state = Quoting::Code;
    while i < b.len() {
        let next = b.get(i + 1).copied();
        match state {
            Quoting::Code => match b[i] {
                b'\'' => state = Quoting::Single,
                b'"' => state = Quoting::Double,
                b'`' => state = Quoting::Backtick,
                b'#' => state = Quoting::LineComment,
                b'-' if dash_comment_at(b, i) => {
                    state = Quoting::LineComment;
                    i += 1;
                }
                b'/' if next == Some(b'*') => {
                    state = Quoting::BlockComment;
                    i += 1;
                }
                _ => {}
            },
            Quoting::Single | Quoting::Double => {
                let quote = if state == Quoting::Single {
                    b'\''
                } else {
                    b'"'
                };
                if b[i] == b'\\' {
                    if matches!(next, Some(b'_' | b'%')) {
                        out.push_str(&sql[copied..i]);
                        out.push_str("\\\\");
                        copied = i + 1;
                    }
                    i += 2;
                    continue;
                }
                if b[i] == quote {
                    if next == Some(quote) {
                        i += 2;
                        continue;
                    }
                    state = Quoting::Code;
                }
            }
            Quoting::Backtick => {
                if b[i] == b'`' {
                    if next == Some(b'`') {
                        i += 2;
                        continue;
                    }
                    state = Quoting::Code;
                }
            }
            Quoting::LineComment => {
                if b[i] == b'\n' {
                    state = Quoting::Code;
                }
            }
            Quoting::BlockComment => {
                if b[i] == b'*' && next == Some(b'/') {
                    state = Quoting::Code;
                    i += 1;
                }
            }
        }
        i += 1;
    }
    if copied == 0 {
        return None;
    }
    out.push_str(&sql[copied..]);
    Some(out)
}

// --- Statement tokens -------------------------------------------------------
//
// A second, coarser level than the byte scanner above: a whole statement as a
// stream of words, quoted strings and symbols. Statements that the SQL frontend
// never sees are parsed from this -- user management (`GRANT`, `CREATE USER`)
// and embedding indexes -- so it lives here rather than in either of them, for
// the same reason the byte scanner does: one copy, not one per caller.
//
// Quoting is simpler than [`code_bytes`] deliberately. These statements are
// short, hand-written DDL, and the only escape MySQL requires in them is a
// doubled quote. A backslash is an ordinary character.

/// A single lexical token: a bare word/number, a quoted string, or a symbol.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    Word(String),
    Str(String),
    Sym(char),
}

impl Tok {
    /// The textual value of a word or quoted string (symbols yield "").
    pub(crate) fn text(&self) -> &str {
        match self {
            Tok::Word(s) | Tok::Str(s) => s,
            Tok::Sym(_) => "",
        }
    }
    pub(crate) fn is_word(&self, kw: &str) -> bool {
        matches!(self, Tok::Word(s) if s.eq_ignore_ascii_case(kw))
    }
}

pub(crate) fn tokenize(sql: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let cs: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '\'' || c == '"' || c == '`' {
            let quote = c;
            i += 1;
            let mut s = String::new();
            while i < cs.len() {
                if cs[i] == quote {
                    // Doubled quote → literal quote.
                    if i + 1 < cs.len() && cs[i + 1] == quote {
                        s.push(quote);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                s.push(cs[i]);
                i += 1;
            }
            out.push(Tok::Str(s));
        } else if c == ',' || c == '@' || c == '=' || c == '(' || c == ')' || c == '*' || c == ';' {
            out.push(Tok::Sym(c));
            i += 1;
        } else if c.is_alphanumeric() || c == '_' || c == '.' || c == '$' || c == '%' || c == '-' {
            let mut s = String::new();
            while i < cs.len()
                && (cs[i].is_alphanumeric()
                    || cs[i] == '_'
                    || cs[i] == '.'
                    || cs[i] == '$'
                    || cs[i] == '%'
                    || cs[i] == '-')
            {
                s.push(cs[i]);
                i += 1;
            }
            out.push(Tok::Word(s));
        } else {
            i += 1; // skip anything else
        }
    }
    out
}

#[cfg(test)]
mod binary_literal_tests {
    use super::binary_literals_as_hex;

    #[test]
    fn a_literal_that_is_not_utf8_becomes_its_bytes_in_hex() {
        let sql = b"INSERT INTO t VALUES (_binary '\\0\xff\\'x''',\"\xfe\\n\\_\")";
        assert_eq!(
            binary_literals_as_hex(sql).as_deref(),
            Some("INSERT INTO t VALUES (_binary X'00ff277827',X'fe0a5c5f')")
        );
    }

    #[test]
    fn utf8_literals_identifiers_and_comments_are_left_as_they_are() {
        let sql = "SELECT 'æøå', `a\\b`, \"x\" -- '\u{fffd}'\n/* 'y' */";
        assert_eq!(binary_literals_as_hex(sql.as_bytes()).as_deref(), Some(sql));
    }

    #[test]
    fn bytes_that_are_not_utf8_outside_a_literal_are_refused() {
        for sql in [
            &b"SELECT 1 \xff"[..],
            b"SELECT `\xff`",
            b"SELECT 1 -- \xff\n",
            b"SELECT '\xff",
        ] {
            assert_eq!(binary_literals_as_hex(sql), None, "{sql:?}");
        }
    }
}

#[cfg(test)]
mod like_escape_tests {
    use super::keep_like_escapes;

    #[test]
    fn backslash_underscore_and_percent_keep_their_backslash_in_literals() {
        assert_eq!(
            keep_like_escapes(r#"SELECT 'a\_b', 'x\%y', "z\_w""#).as_deref(),
            Some(r#"SELECT 'a\\_b', 'x\\%y', "z\\_w""#)
        );
        // A backslash pair stays as it is: 'x\\_y' already means x\_y.
        assert_eq!(keep_like_escapes(r"SELECT 'x\\_y'"), None);
        // Other escapes, doubled quotes and a quote escaped inside: untouched.
        assert_eq!(
            keep_like_escapes(r"SELECT 'it''s \_', 'it\'s \_', 'a\nb'").as_deref(),
            Some(r"SELECT 'it''s \\_', 'it\'s \\_', 'a\nb'")
        );
    }

    #[test]
    fn code_comments_and_identifiers_are_left_alone() {
        for sql in [
            r"SELECT `a\_b` FROM t",
            r"SELECT 1 -- '\_'",
            r"SELECT 1 # '\_'",
            r"SELECT 1 /* '\_' */",
            r"SELECT a\_b",
            "SELECT 'plain'",
        ] {
            assert_eq!(keep_like_escapes(sql), None, "{sql}");
        }
        // After a comment, literals are literals again.
        assert_eq!(
            keep_like_escapes("SELECT 1 /* x */, '\\_'").as_deref(),
            Some("SELECT 1 /* x */, '\\\\_'")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code bytes of `sql`, as a string. Handy for asserting what the
    /// scanner considers rewritable.
    fn code(sql: &str) -> String {
        code_bytes(sql).map(|c| c.byte as char).collect()
    }

    #[test]
    fn literals_and_identifiers_are_not_code() {
        assert_eq!(code("a'b'c"), "ac");
        assert_eq!(code("a\"b\"c"), "ac");
        assert_eq!(code("a`b`c"), "ac");
    }

    #[test]
    fn backslash_escapes_do_not_end_a_literal() {
        // The bug this module exists for: after `\'` the scanner used to think
        // it was back in code, so `!`, `,` and keywords inside the literal were
        // rewritten.
        assert_eq!(code(r"x'a\'b!c'y"), "xy");
        assert_eq!(code(r"x'O\'Brien, Jr.'y"), "xy");
        assert_eq!(code(r#"x"a\"b"y"#), "xy");
        // A trailing backslash must not read past the end.
        assert_eq!(code(r"x'a\"), "x");
    }

    #[test]
    fn doubled_quotes_are_literal_not_a_close() {
        assert_eq!(code("x'it''s, ok'y"), "xy");
        assert_eq!(code(r#"x"a""b"y"#), "xy");
        assert_eq!(code("x`a``b`y"), "xy");
    }

    #[test]
    fn backticks_take_no_backslash_escape() {
        // MySQL closes this identifier at the second backtick; only the `y` is
        // code. Treating `\` as an escape here would swallow the close.
        assert_eq!(code(r"x`a\`y"), "xy");
    }

    #[test]
    fn comments_are_not_code() {
        assert_eq!(code("a -- b\nc"), "a c");
        assert_eq!(code("a # b\nc"), "a c");
        assert_eq!(code("a /* b */ c"), "a  c");
        assert_eq!(code("a -- b"), "a ");
        // `--` without following whitespace is arithmetic, not a comment.
        assert_eq!(code("5--3"), "5--3");
        // A quote inside a comment must not open a literal.
        assert_eq!(code("a -- it's\nb"), "a b");
        assert_eq!(code("a /* it's */ b"), "a  b");
    }

    #[test]
    fn depth_counts_only_code_parentheses() {
        let depths: Vec<i32> = code_bytes("f(a,')(',b)")
            .filter(|c| c.byte == b',')
            .map(|c| c.depth)
            .collect();
        // Both commas are inside the call; the parentheses in the literal are
        // not counted.
        assert_eq!(depths, vec![1, 1]);
    }

    #[test]
    fn version_comments_run_up_to_the_server_version() {
        let run = |sql: &str| {
            super::expand_version_comments(sql, 80012)
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        // What mysqldump writes.
        assert_eq!(
            run("/*!50001 CREATE ALGORITHM=UNDEFINED */ /*!50013 DEFINER=`root`@`%` SQL SECURITY DEFINER */ /*!50001 VIEW `v` AS select 1 AS `x` */").as_deref(),
            Some("CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v` AS select 1 AS `x`")
        );
        assert_eq!(
            run("/*!40101 SET NAMES utf8mb4 */").as_deref(),
            Some("SET NAMES utf8mb4")
        );
        assert_eq!(run("SELECT 1 /*! + 1 */").as_deref(), Some("SELECT 1 + 1"));
        // Six digits (8.0.34 and later spell the version so).
        assert_eq!(
            run("SELECT 1 /*!080000 + 1 */").as_deref(),
            Some("SELECT 1 + 1")
        );
        // A later version's body stays a comment.
        assert_eq!(
            run("/*!80016 SET @@session.default_table_encryption=0*/"),
            None
        );
        assert_eq!(
            run("/*!40101 SET @a = 1 */ /*!90000 SET @b = 2 */").as_deref(),
            Some("SET @a = 1 /*!90000 SET @b = 2 */")
        );
        // Quoting inside the body: a `*/` in a literal does not end it.
        assert_eq!(
            run("/*!50001 SELECT '*/' AS x */").as_deref(),
            Some("SELECT '*/' AS x")
        );
        // Outside code nothing changes.
        assert_eq!(run("SELECT '/*!50001 x */'"), None);
        assert_eq!(run("SELECT 1 /* plain */"), None);
        assert_eq!(run("SELECT 1 -- /*!50001 x */"), None);
    }

    #[test]
    fn mysql_version_id_is_the_reported_version() {
        assert_eq!(super::mysql_version_id(), 80012);
    }

    #[test]
    fn splits_statements_but_not_routine_bodies() {
        let split = |s: &str| split_statements(s);
        assert_eq!(
            split("SET FOREIGN_KEY_CHECKS = 0; DROP TABLE a, b"),
            Some(vec![
                "SET FOREIGN_KEY_CHECKS = 0".to_string(),
                " DROP TABLE a, b".to_string()
            ])
        );
        assert_eq!(split("SELECT 1;"), None);
        assert_eq!(split("SELECT 1; -- done\n"), None);
        assert_eq!(split("SELECT ';'"), None);
        assert_eq!(split("SELECT 1 /* ; */"), None);
        assert_eq!(
            split("/*!40101 SET NAMES utf8 */; SELECT 1"),
            Some(vec![
                "/*!40101 SET NAMES utf8 */".to_string(),
                " SELECT 1".to_string()
            ])
        );
        assert_eq!(
            split("CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END"),
            None
        );
        // As mysqldump writes a procedure: it was split at its body's `;`.
        assert_eq!(
            split("/*!50003 CREATE*/ /*!50020 DEFINER=`root`@`localhost`*/ /*!50003 PROCEDURE `d3`() BEGIN SELECT 'd3'; END */;"),
            None
        );
        assert_eq!(
            split("CREATE DEFINER=`root`@`%` TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET @a = 1; END"),
            None
        );
        assert_eq!(
            split("CREATE TABLE event (id INT); SELECT 1").map(|v| v.len()),
            Some(2)
        );
    }

    #[test]
    fn split_top_level_ignores_literals_and_nesting() {
        assert_eq!(split_top_level("a,b", ','), vec!["a", "b"]);
        assert_eq!(split_top_level("a,(b,c)", ','), vec!["a", "(b,c)"]);
        assert_eq!(split_top_level("'a,b',c", ','), vec!["'a,b'", "c"]);
        // The reported bug: an escaped quote must not expose the comma.
        assert_eq!(
            split_top_level(r"n = 'O\'Brien, Jr.', age = 5", ','),
            vec![r"n = 'O\'Brien, Jr.'", " age = 5"]
        );
    }

    #[test]
    fn a_semicolon_in_a_version_comment_that_runs_ends_a_statement() {
        let sql = "SELECT 1 /*! ; DROP TABLE t */";
        let parts = split_statements(sql).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1], " DROP TABLE t */");
        assert_eq!(
            &sql[second_statement_start(sql).unwrap()..],
            "DROP TABLE t */"
        );
        let sql = "SELECT 1 /*!80000 ; SELECT 2 */";
        assert_eq!(&sql[second_statement_start(sql).unwrap()..], "SELECT 2 */");
        // A plain comment, a comment for a later version, and a `;` that
        // ends the comment's code are not a second statement.
        assert_eq!(split_statements("SELECT 1 /* ; SELECT 2 */"), None);
        assert_eq!(split_statements("SELECT 1 /*!99999 ; SELECT 2 */"), None);
        assert_eq!(split_statements("SELECT 1 /*! ; */"), None);
        assert!(second_statement_error("SELECT 1 /*!; SELECT 2*/ ;")
            .ends_with("near 'SELECT 2*/' at line 1"));
    }

    #[test]
    fn second_statement_start_skips_space_and_empty_statements() {
        assert_eq!(second_statement_start("SELECT 1"), None);
        assert_eq!(second_statement_start("SELECT 1;"), None);
        assert_eq!(second_statement_start("SELECT 1; -- c"), None);
        assert_eq!(second_statement_start("SELECT 1;;"), None);
        assert_eq!(second_statement_start("SELECT 'a;b'"), None);
        let sql = "SELECT 1;\n\n  SELECT 2";
        assert_eq!(&sql[second_statement_start(sql).unwrap()..], "SELECT 2");
        let sql = "SELECT 1;; SELECT ';'; x";
        assert_eq!(
            &sql[second_statement_start(sql).unwrap()..],
            "SELECT ';'; x"
        );
    }

    #[test]
    fn split_top_level_roundtrips() {
        for s in [
            "",
            ",",
            "a,b,c",
            r"a = 'x\', y', b",
            "a /* , */ b",
            "unterminated 'literal",
        ] {
            assert_eq!(split_top_level(s, ',').join(","), s, "{s}");
        }
    }

    #[test]
    fn keyword_at_matches_whole_words_only() {
        assert!(keyword_at("INSERT INTO t SET x=1", 14, "SET"));
        assert!(keyword_at("insert into t set x=1", 14, "SET"));
        // Not inside a longer identifier.
        assert!(!keyword_at("SELECT x OFFSET 1", 9, "SET"));
        assert!(!keyword_at("SELECT setting", 7, "SET"));
        assert!(!keyword_at("x", 0, "SET"));
    }

    #[test]
    fn find_and_rfind_skip_literals() {
        let sql = r"a ! 'b ! c' ! d";
        let bang = |_: &str, c: CodeByte| c.byte == b'!';
        assert_eq!(find_top_level(sql, bang), Some(2));
        assert_eq!(rfind_top_level(sql, bang), Some(12));
        // Nothing outside a literal.
        assert_eq!(find_top_level("'!'", bang), None);
    }

    #[test]
    fn matching_paren_end_spans_literals_and_nesting() {
        assert_eq!(matching_paren_end("(a)", 0), Some(3));
        assert_eq!(matching_paren_end("(a(b))c", 0), Some(6));
        assert_eq!(matching_paren_end("(')')x", 0), Some(5));
        assert_eq!(matching_paren_end("(a", 0), None);
        // `start` must be the opening parenthesis.
        assert_eq!(matching_paren_end("a(b)", 0), None);
    }

    #[test]
    fn multibyte_input_yields_char_boundaries() {
        let sql = "SELECT 'æøå' , 'naïve' , x";
        for c in code_bytes(sql) {
            assert!(
                sql.is_char_boundary(c.index),
                "index {} splits a char",
                c.index
            );
        }
    }
}

#[cfg(test)]
mod plain_code_tests {
    use super::{leading_words, plain_code};

    #[test]
    fn leading_words_read_through_comments_and_stop_at_symbols() {
        for sql in [
            "SHOW GRANTS",
            "SHOW GRANTS;",
            "  show\tgrants ;",
            "/* c */ SHOW GRANTS",
            "SHOW/* c */GRANTS",
            "-- c\nSHOW GRANTS",
            "# c\nSHOW GRANTS FOR u",
        ] {
            assert_eq!(leading_words(sql, 2), ["show", "grants"], "{sql}");
        }
        assert_eq!(leading_words("SHOW GRANTSX", 2), ["show", "grantsx"]);
        assert_eq!(leading_words("GRANT 'r' TO u", 2), ["grant", "to"]);
        assert_eq!(leading_words("SET PASSWORD='x'", 2), ["set", "password"]);
        assert_eq!(leading_words("SELECT 'æ'", 3), ["select"]);
    }

    #[test]
    fn plain_code_keeps_literals_and_drops_comments() {
        assert_eq!(plain_code("SHOW GRANTS"), None);
        assert_eq!(
            plain_code("/* c */ CREATE\n USER  u -- c\n IDENTIFIED BY 'a  /* b */ -- c'")
                .as_deref(),
            Some("CREATE USER u IDENTIFIED BY 'a  /* b */ -- c'")
        );
        assert_eq!(
            plain_code("GRANT SELECT ON `a  b` TO \"x\"\"  y\" # c").as_deref(),
            Some("GRANT SELECT ON `a  b` TO \"x\"\"  y\"")
        );
        assert_eq!(
            plain_code("SET PASSWORD = 'it''s\\'  x'\t").as_deref(),
            Some("SET PASSWORD = 'it''s\\'  x'")
        );
        // `--` without a space after it is no comment.
        assert_eq!(plain_code("SELECT 1--1"), None);
        // An unclosed comment or literal ends the input, without a panic.
        assert_eq!(plain_code("GRANT /* x").as_deref(), Some("GRANT"));
        assert_eq!(plain_code("GRANT 'æ").as_deref(), None);
    }
}

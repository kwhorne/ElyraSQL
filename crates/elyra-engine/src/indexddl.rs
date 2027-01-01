//! MySQL index definitions in the forms sqlparser 0.53 does not parse.
//!
//! mysqldump, Navicat, Laravel and MySQL's own `SHOW CREATE TABLE` write index
//! definitions sqlparser rejects with 1064:
//!
//! - an index type after the key parts, or before them on a primary key:
//!   `KEY k (a) USING BTREE`, `PRIMARY KEY USING BTREE (id)`;
//! - a direction on a key part: `KEY k (a DESC, b ASC)`;
//! - index options: `COMMENT '...'`, `VISIBLE`, `INVISIBLE`,
//!   `KEY_BLOCK_SIZE = 8`, `WITH PARSER p`, `ENGINE_ATTRIBUTE = '...'`;
//! - `ALGORITHM = ...` / `LOCK = ...` on `CREATE INDEX` and `ALTER TABLE`.
//!
//! None of them changes what ElyraSQL answers: its indexes are B-trees over
//! whole values whichever type is named, read in either direction, and the
//! options are hints. They are removed before parsing, from `CREATE TABLE`,
//! `CREATE INDEX` and `ALTER TABLE ... ADD` index definitions only. What
//! `SHOW CREATE TABLE` repeats -- a part's prefix length and `DESC`, a
//! comment, `INVISIBLE` -- goes with the key parts' names (see [`KeyPart`]).
//! An option this does not know is left where it is, so the statement still
//! fails to parse rather than silently losing something.

use crate::sqllex::split_top_level;

/// A key part as a definition writes it: `c(10) DESC`. sqlparser has only
/// names there, so a part with more than its column is written as one name
/// that holds all of it, after a character no client's name starts with.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct KeyPart<'a> {
    pub column: &'a str,
    pub length: Option<u32>,
    pub desc: bool,
}

const PART: &str = "\u{1}part ";
const FUNCTIONAL: &str = "\u{1}functional ";
const OPTIONS: &str = "\u{1}options ";

impl<'a> KeyPart<'a> {
    /// The part `name` stands for; `None` for a functional one, `((a + 1))`.
    pub(crate) fn read(name: &'a str) -> Option<KeyPart<'a>> {
        if name.starts_with(FUNCTIONAL) {
            return None;
        }
        let Some((head, column)) = name.strip_prefix(PART).and_then(|p| p.split_once(':')) else {
            return Some(KeyPart {
                column: name,
                ..KeyPart::default()
            });
        };
        let (length, direction) = head.split_once(' ').unwrap_or((head, ""));
        Some(KeyPart {
            column,
            length: length.parse().ok(),
            desc: direction == "desc",
        })
    }

    /// The expression of a functional part, `(a + 1)`.
    pub(crate) fn functional(name: &'a str) -> Option<&'a str> {
        name.strip_prefix(FUNCTIONAL)
    }

    fn written(&self) -> String {
        if self.length.is_none() && !self.desc {
            return quoted(self.column);
        }
        let length = self.length.map(|n| n.to_string()).unwrap_or_default();
        let direction = if self.desc { "desc" } else { "" };
        quoted(&format!("{PART}{length} {direction}:{}", self.column))
    }
}

/// An index's comment and whether it is `INVISIBLE`, if `name`, the last of
/// its key parts, stands for them.
pub(crate) fn index_options(name: &str) -> Option<(String, bool)> {
    let (visible, comment) = name.strip_prefix(OPTIONS)?.split_once(':')?;
    Some((comment.to_string(), visible == "invisible"))
}

pub(crate) fn quoted(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

pub(crate) fn unquoted(name: &str) -> String {
    match name.strip_prefix('`').and_then(|n| n.strip_suffix('`')) {
        Some(inner) => inner.replace("``", "`"),
        None => name.to_string(),
    }
}

/// `sql` with its index definitions normalised, or `None` if nothing changed.
pub(crate) fn normalize(sql: &str) -> Option<String> {
    let words = leading_words(sql, 4);
    let word = |i: usize| words.get(i).map(String::as_str);
    match (word(0), word(1), word(2)) {
        (Some("create"), Some("table"), _) | (Some("create"), Some("temporary"), Some("table")) => {
            create_table(sql)
        }
        (Some("create"), Some("index"), _)
        | (Some("create"), Some("unique" | "fulltext" | "spatial"), Some("index")) => {
            create_index(sql)
        }
        (Some("alter"), Some("table"), _) => alter_table(sql),
        _ => None,
    }
}

/// The first `n` words of `sql`, lowercased.
fn leading_words(sql: &str, n: usize) -> Vec<String> {
    sql.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .take(n)
        .map(str::to_ascii_lowercase)
        .collect()
}

fn create_table(sql: &str) -> Option<String> {
    let open = first_code_byte(sql, 0, b'(')?;
    let close = crate::sqllex::matching_paren_end(sql, open)? - 1;
    let mut changed = false;
    let items = split_top_level(&sql[open + 1..close], ',')
        .into_iter()
        .map(|item| match definition_item(&item) {
            Some(normal) => {
                changed = true;
                normal
            }
            None => item,
        })
        .collect::<Vec<_>>();
    changed.then(|| format!("{}{}{}", &sql[..=open], items.join(","), &sql[close..]))
}

/// `CREATE [UNIQUE|FULLTEXT|SPATIAL] INDEX name [USING t] ON tbl (parts)
/// [USING t] [options] [ALGORITHM ...] [LOCK ...]`.
fn create_index(sql: &str) -> Option<String> {
    let on = keyword_position(sql, "on")?;
    let open = first_code_byte(sql, on, b'(')?;
    let close = crate::sqllex::matching_paren_end(sql, open)? - 1;
    let head = strip_index_type(&sql[..open]);
    let parts = key_parts(&sql[open + 1..close]);
    let (tail, tail_changed, options) = strip_options(&sql[close + 1..]);
    let changed = head != sql[..open] || parts != sql[open + 1..close] || tail_changed;
    let parts = parts + &options;
    changed.then(|| format!("{head}({parts}){tail}"))
}

/// `ALTER TABLE t spec, spec, ...`: each `ADD` index definition normalised,
/// and `ALGORITHM` / `LOCK` specifications dropped.
fn alter_table(sql: &str) -> Option<String> {
    // The table name ends the prefix; the specifications follow it.
    let table = keyword_position(sql, "table")? + "table".len();
    let rest = &sql[table..];
    let name_start = table + (rest.len() - rest.trim_start().len());
    let name_end = name_end(sql, name_start)?;
    let mut changed = false;
    let mut specs = Vec::new();
    let mut written = Vec::new();
    for spec in split_top_level(&sql[name_end..], ',') {
        match added_list(&spec) {
            Some(items) => {
                changed = true;
                written.extend(items);
            }
            None => written.push(spec),
        }
    }
    // The commas after `ORDER BY` are the list's own.
    let ordered = written.iter().position(|spec| {
        let words = leading_words(spec, 2);
        words.len() == 2 && words[0] == "order" && words[1] == "by"
    });
    if let Some(order) = ordered.and_then(|at| row_order(&written[at..])) {
        changed = true;
        written.truncate(ordered.unwrap_or_default());
        written.push(order);
    }
    if let Some(rewritten) = crate::ddlclause::rewrite(&written) {
        changed = true;
        written = rewritten;
    }
    for spec in written {
        let words = leading_words(&spec, 1);
        match words.first().map(String::as_str) {
            Some("algorithm" | "lock") if is_assignment_option(&spec) => {
                changed = true;
            }
            Some("add") => {
                let trimmed = spec.trim_start();
                let body = &trimmed[3..];
                match definition_item(body) {
                    Some(normal) => {
                        changed = true;
                        specs.push(format!(" ADD {}", normal.trim_start()));
                    }
                    None => specs.push(spec),
                }
            }
            Some("drop") => match dropped_key(&spec) {
                Some(normal) => {
                    changed = true;
                    specs.push(normal);
                }
                None => specs.push(spec),
            },
            Some("modify" | "change") => match definition_item(&spec) {
                Some(normal) => {
                    changed = true;
                    specs.push(normal);
                }
                None => specs.push(spec),
            },
            _ => specs.push(spec),
        }
    }
    if !changed {
        return None;
    }
    if specs.iter().all(|s| s.trim().is_empty()) {
        return None;
    }
    let terminator = if sql.trim_end().ends_with(';') && !specs.join(",").trim_end().ends_with(';')
    {
        ";"
    } else {
        ""
    };
    Some(format!(
        "{}{}{terminator}",
        &sql[..name_end],
        specs.join(",")
    ))
}

/// `ADD [COLUMN] (a INT, KEY (a), ...)` as one `ADD` for each item, which is
/// what it means; sqlparser takes only a single column. An item with a
/// position is left for the parser to refuse, as MySQL refuses it there.
fn added_list(spec: &str) -> Option<Vec<String>> {
    let tokens = tokens(spec);
    let word = |i: usize, kw: &str| matches!(tokens.get(i), Some(Tok::Word(w)) if w.text.eq_ignore_ascii_case(kw));
    if !word(0, "add") {
        return None;
    }
    let at = 1 + usize::from(word(1, "column"));
    let Some(Tok::Other(open, _)) = tokens.get(at) else {
        return None;
    };
    if spec.as_bytes()[*open] != b'(' {
        return None;
    }
    let end = crate::sqllex::matching_paren_end(spec, *open)?;
    if !spec[end..].trim().trim_end_matches(';').trim().is_empty() {
        return None;
    }
    let items = split_top_level(&spec[open + 1..end - 1], ',');
    if items
        .iter()
        .any(|item| item.trim().is_empty() || ends_with_position(item))
    {
        return None;
    }
    Some(
        items
            .iter()
            .map(|item| format!(" ADD {}", item.trim()))
            .collect(),
    )
}

/// Whether a column definition ends with `FIRST` or `AFTER c`.
fn ends_with_position(item: &str) -> bool {
    let tokens = tokens(item);
    let word = |back: usize, kw: &str| {
        tokens.len() > back + 1
            && matches!(&tokens[tokens.len() - 1 - back], Tok::Word(w) if w.text.eq_ignore_ascii_case(kw))
    };
    word(0, "first") || word(1, "after")
}

/// What a `DROP CONSTRAINT` name made of `DROP INDEX i`, `DROP FOREIGN KEY f`
/// or `DROP CHECK c` starts with: sqlparser takes none of them, and no name a
/// client gives a key starts with a control character.
pub(crate) const DROPPED_INDEX: &str = "\u{1}index ";
pub(crate) const DROPPED_FOREIGN_KEY: &str = "\u{1}foreign key ";
pub(crate) const DROPPED_CHECK: &str = "\u{1}check ";
/// As above, for `ORDER BY a, b DESC`, which sqlparser does not take in an
/// `ALTER TABLE` either: the columns, a comma after each and before `desc`.
pub(crate) const ROW_ORDER: &str = "\u{1}order ";

/// `ORDER BY [t.]c [ASC | DESC] [, ...]`, the last of an `ALTER TABLE`'s
/// clauses. MySQL takes columns there, no expressions.
fn row_order(specs: &[String]) -> Option<String> {
    let mut order = String::from(ROW_ORDER);
    for (at, spec) in specs.iter().enumerate() {
        let text = spec.trim_end().trim_end_matches(';');
        let mut tokens = tokens(text);
        if at == 0 {
            tokens.drain(..2);
        }
        // `t.c` and `db.t.c` name the column `c`.
        while matches!(&tokens[..], [Tok::Word(_), Tok::Other(dot, end), Tok::Word(_), ..] if &text[*dot..*end] == ".")
        {
            tokens.drain(..2);
        }
        let words: Vec<&str> = tokens
            .iter()
            .map(|t| match t {
                Tok::Word(w) => Some(w.text.as_str()),
                _ => None,
            })
            .collect::<Option<_>>()?;
        let (column, direction) = match words.as_slice() {
            [column] => (*column, "asc"),
            [column, direction] => (*column, *direction),
            _ => return None,
        };
        let descending = match direction.to_ascii_lowercase().as_str() {
            "asc" => "",
            "desc" => "desc",
            _ => return None,
        };
        if column.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let column = unquoted(column);
        if column.contains(',') {
            return None;
        }
        order.push_str(&format!("{column},{descending},"));
    }
    Some(format!(" DROP CONSTRAINT {}", quoted(&order)))
}

/// The columns of a [`ROW_ORDER`], and which are descending.
pub(crate) fn read_row_order(list: &str) -> Vec<(&str, bool)> {
    let mut parts = list.split(',');
    std::iter::from_fn(|| Some((parts.next()?, parts.next()? == "desc"))).collect()
}

fn dropped_key(spec: &str) -> Option<String> {
    let tokens = tokens(spec.trim_end().trim_end_matches(';'));
    let words: Vec<&str> = tokens
        .iter()
        .map(|t| match t {
            Tok::Word(w) => Some(w.text.as_str()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let is = |i: usize, kw: &str| words.get(i).is_some_and(|w| w.eq_ignore_ascii_case(kw));
    let (kind, name) = match words.as_slice() {
        [_, _, name] if is(1, "index") || is(1, "key") => (DROPPED_INDEX, name),
        [_, _, name] if is(1, "check") => (DROPPED_CHECK, name),
        [_, _, _, name] if is(1, "foreign") && is(2, "key") => (DROPPED_FOREIGN_KEY, name),
        _ => return None,
    };
    let name = name
        .strip_prefix('`')
        .and_then(|n| n.strip_suffix('`'))
        .unwrap_or(name);
    Some(format!(" DROP CONSTRAINT `{kind}{name}`"))
}

/// `ALGORITHM [=] word` or `LOCK [=] word`, and nothing else.
fn is_assignment_option(spec: &str) -> bool {
    let tokens = tokens(spec.trim_end().trim_end_matches(';'));
    matches!(
        tokens.as_slice(),
        [Tok::Word(_), Tok::Word(_)] | [Tok::Word(_), Tok::Eq, Tok::Word(_)]
    )
}

/// Where the identifier starting at `start` ends (backtick-quoted or bare,
/// possibly `db.table`).
fn name_end(sql: &str, start: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut i = start;
    loop {
        match bytes.get(i)? {
            b'`' => {
                i += 1;
                while bytes.get(i)? != &b'`' {
                    i += 1;
                }
                i += 1;
            }
            _ => {
                while bytes
                    .get(i)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$')
                {
                    i += 1;
                }
            }
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
        } else {
            return Some(i);
        }
    }
}

/// A column, index or constraint as the parser takes it; `None` if it takes it
/// as it is.
fn definition_item(item: &str) -> Option<String> {
    // `CONSTRAINT CHECK (...)`, without a name, says no more than `CHECK`.
    let words = leading_words(item, 2);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let unnamed = matches!(words[..], ["constraint", "check" | "foreign"])
        .then(|| format!(" {}", &item.trim_start()["constraint".len()..]));
    let item = unnamed.as_deref().unwrap_or(item);
    let enforced = crate::ddlclause::enforcement(item).or(unnamed.clone());
    let item = enforced.as_deref().unwrap_or(item);
    index_item(item).or_else(|| column_item(item)).or(enforced)
}

/// One table-level index definition, normalised; `None` if `item` is not an
/// index definition or needed no change.
fn index_item(item: &str) -> Option<String> {
    let words = leading_words(item, 4);
    let mut at = 0;
    if words.first().map(String::as_str) == Some("constraint") {
        // `CONSTRAINT [name] PRIMARY KEY | UNIQUE ...`.
        at = if matches!(words.get(1).map(String::as_str), Some("primary" | "unique")) {
            1
        } else {
            2
        };
    }
    let is_index = match words.get(at).map(String::as_str) {
        Some("primary") => words.get(at + 1).map(String::as_str) == Some("key"),
        Some("unique" | "key" | "index" | "fulltext" | "spatial") => true,
        _ => false,
    };
    if !is_index {
        return None;
    }
    let open = first_code_byte(item, 0, b'(')?;
    let close = crate::sqllex::matching_paren_end(item, open)? - 1;
    let head = strip_index_type(&item[..open]);
    let parts = key_parts(&item[open + 1..close]);
    let (tail, tail_changed, options) = strip_options(&item[close + 1..]);
    let changed = head != item[..open] || parts != item[open + 1..close] || tail_changed;
    let parts = parts + &options;
    changed.then(|| format!("{head}({parts}){tail}"))
}

/// A column definition with `UNIQUE KEY` written `UNIQUE`, which is what it
/// means; sqlparser takes only the short form. Index and constraint items
/// are left alone, and so is everything quoted.
fn column_item(item: &str) -> Option<String> {
    let words = leading_words(item, 3);
    let skip = match words.first().map(String::as_str) {
        Some("modify" | "change" | "column") => {
            usize::from(words.get(1).map(String::as_str) == Some("column")) + 1
        }
        _ => 0,
    };
    if matches!(
        words.get(skip).map(String::as_str),
        Some(
            "constraint"
                | "primary"
                | "unique"
                | "key"
                | "index"
                | "fulltext"
                | "spatial"
                | "foreign"
                | "check"
        )
    ) {
        return None;
    }
    // `CHANGE old new type`.
    let name = skip + usize::from(words.first().map(String::as_str) == Some("change"));
    let typed = crate::ddlclause::character_type(item, name);
    let mut changed = typed.is_some();
    let item = typed.as_deref().unwrap_or(item);
    let tokens = tokens(item);
    let mut out = item.to_string();
    // Back to front, so earlier offsets stay valid.
    for pair in tokens.windows(2).rev() {
        if let [Tok::Word(unique), Tok::Word(key)] = pair {
            if unique.text.eq_ignore_ascii_case("unique") && key.text.eq_ignore_ascii_case("key") {
                out.replace_range(
                    unique.start + unique.text.len()..key.start + key.text.len(),
                    "",
                );
                changed = true;
            }
        }
    }
    changed.then_some(out)
}

/// `head` without a `USING <type>` index type.
fn strip_index_type(head: &str) -> String {
    let tokens = tokens(head);
    let mut out = head.to_string();
    for window in tokens.windows(2).rev() {
        if let [Tok::Word(w), Tok::Word(_)] = window {
            if w.text.eq_ignore_ascii_case("using") {
                let end = window[1].end();
                out.replace_range(w.start..end, " ");
            }
        }
    }
    out
}

/// Key parts, each one name: see [`KeyPart`].
fn key_parts(parts: &str) -> String {
    split_top_level(parts, ',')
        .into_iter()
        .map(|written| {
            let part = written.trim_end();
            let mut words = tokens(part);
            let mut direction = None;
            if let [_, .., Tok::Word(last)] = words.as_slice() {
                if ["asc", "desc"].contains(&last.text.to_ascii_lowercase().as_str()) {
                    direction = Some(last.text.eq_ignore_ascii_case("desc"));
                    words.pop();
                }
            }
            let byte = |at: usize| part.as_bytes()[at];
            let start = part.len() - part.trim_start().len();
            let (column, length) = match words.as_slice() {
                [Tok::Other(open, _), ..] if byte(*open) == b'(' => {
                    let name = quoted(&format!("{FUNCTIONAL}{}", part.trim()));
                    return format!("{}{name}", &part[..start]);
                }
                [Tok::Word(column)] if direction.is_some() => (column, None),
                [Tok::Word(column), Tok::Other(open, _), Tok::Word(length), Tok::Other(close, _)]
                    if byte(*open) == b'('
                        && byte(*close) == b')'
                        && length.text.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    (column, length.text.parse().ok())
                }
                _ => return written,
            };
            let desc = direction == Some(true);
            if length.is_none() && !desc {
                return format!("{}{}", &part[..start], column.text);
            }
            let name = unquoted(&column.text);
            let part_text = KeyPart {
                column: &name,
                length,
                desc,
            };
            format!("{}{}", &part[..start], part_text.written())
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The text after the key parts with the index options it knows removed,
/// whether anything was, and what of them is kept, as one more key part (see
/// [`index_options`]). Unknown text keeps the whole tail as it was.
fn strip_options(tail: &str) -> (String, bool, String) {
    let as_it_was = || (tail.to_string(), false, String::new());
    // A trailing `;` or the rest of an outer list (inside CREATE TABLE the
    // tail is only this item's) stays.
    let body = tail.trim_end();
    let (body, end) = match body.strip_suffix(';') {
        Some(b) => (b, ";"),
        None => (body, ""),
    };
    let tokens = tokens(body);
    if tokens.is_empty() {
        return as_it_was();
    }
    let mut comment = None;
    let mut invisible = false;
    let mut i = 0;
    while i < tokens.len() {
        let Tok::Word(w) = &tokens[i] else {
            return as_it_was();
        };
        let key = w.text.to_ascii_lowercase();
        let value = |i: usize| -> Option<usize> {
            // `[=] value`
            let j = if matches!(tokens.get(i + 1), Some(Tok::Eq)) {
                i + 2
            } else {
                i + 1
            };
            tokens.get(j).map(|_| j + 1)
        };
        i = match key.as_str() {
            "visible" | "invisible" => {
                invisible = key == "invisible";
                i + 1
            }
            "using"
            | "comment"
            | "key_block_size"
            | "engine_attribute"
            | "secondary_engine_attribute"
            | "algorithm"
            | "lock" => match value(i) {
                Some(next) => {
                    if key == "comment" {
                        comment = match &tokens[next - 1] {
                            Tok::Other(start, end) => {
                                crate::tableopts::unquote(&body[*start..*end])
                            }
                            _ => None,
                        };
                    }
                    next
                }
                None => return as_it_was(),
            },
            "with" => match (tokens.get(i + 1), tokens.get(i + 2)) {
                (Some(Tok::Word(p)), Some(Tok::Word(_)))
                    if p.text.eq_ignore_ascii_case("parser") =>
                {
                    i + 3
                }
                _ => return as_it_was(),
            },
            _ => return as_it_was(),
        };
    }
    let comment = comment.unwrap_or_default();
    let options = match (invisible, comment.is_empty()) {
        (false, true) => String::new(),
        _ => {
            let visible = if invisible { "invisible" } else { "visible" };
            // Read by sqlparser as a string's text is, backslashes and all.
            format!(", {}", quoted(&format!("{OPTIONS}{visible}:{comment}")))
        }
    };
    (end.to_string(), true, options)
}

/// Byte offset of the first code (unquoted, uncommented) `byte` at or after
/// `from`.
fn first_code_byte(sql: &str, from: usize, byte: u8) -> Option<usize> {
    crate::sqllex::code_bytes(sql)
        .find(|c| c.index >= from && c.byte == byte)
        .map(|c| c.index)
}

/// Byte offset of the first code occurrence of keyword `kw`.
fn keyword_position(sql: &str, kw: &str) -> Option<usize> {
    crate::sqllex::code_bytes(sql)
        .find(|c| crate::sqllex::keyword_at(sql, c.index, kw))
        .map(|c| c.index)
}

pub(crate) struct Word {
    pub(crate) start: usize,
    pub(crate) text: String,
}

pub(crate) enum Tok {
    Word(Word),
    Eq,
    Other(usize, usize),
}

impl Tok {
    pub(crate) fn end(&self) -> usize {
        match self {
            Tok::Word(w) => w.start + w.text.len(),
            Tok::Eq => 0,
            Tok::Other(_, end) => *end,
        }
    }
}

/// Whether `b` is part of a bare word. A byte past ASCII is: `beløp` is one.
fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || !b.is_ascii()
}

/// Words (bare or backtick-quoted, and numbers), `=`, and anything else
/// (a quoted string, punctuation) as an opaque token.
pub(crate) fn tokens(text: &str) -> Vec<Tok> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b'=' {
            out.push(Tok::Eq);
            i += 1;
        } else if word_byte(b) {
            let start = i;
            while i < bytes.len() && word_byte(bytes[i]) {
                i += 1;
            }
            out.push(Tok::Word(Word {
                start,
                text: text[start..i].to_string(),
            }));
        } else if matches!(b, b'\'' | b'"' | b'`') {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && b != b'`' {
                    i += 2;
                    continue;
                }
                // A doubled quote is one quote inside the literal.
                if bytes[i] == b {
                    if bytes.get(i + 1) == Some(&b) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            if b == b'`' {
                out.push(Tok::Word(Word {
                    start,
                    text: text[start..i].to_string(),
                }));
            } else {
                out.push(Tok::Other(start, i));
            }
        } else {
            // A whole character: slicing the text at a byte inside one panics.
            let len = text[i..].chars().next().map_or(1, char::len_utf8);
            out.push(Tok::Other(i, i + len));
            i += len;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn index_types_directions_and_options_are_removed() {
        for (sql, want) in [
            (
                "CREATE TABLE t (`id` int NOT NULL, `a` int, PRIMARY KEY (`id`) USING BTREE, KEY `k` (`a`) USING BTREE) ENGINE=InnoDB",
                "CREATE TABLE t (`id` int NOT NULL, `a` int, PRIMARY KEY (`id`), KEY `k` (`a`)) ENGINE=InnoDB",
            ),
            (
                "CREATE TABLE t (id int, PRIMARY KEY USING BTREE (id))",
                "CREATE TABLE t (id int, PRIMARY KEY   (id))",
            ),
            (
                "CREATE TABLE t (a int, b int, KEY k (a DESC, b ASC) COMMENT 'x' INVISIBLE)",
                "CREATE TABLE t (a int, b int, KEY k (`\u{1}part  desc:a`, b, `\u{1}options invisible:x`))",
            ),
            (
                "CREATE TABLE t (a int, CONSTRAINT u UNIQUE (a) USING HASH KEY_BLOCK_SIZE = 8)",
                "CREATE TABLE t (a int, CONSTRAINT u UNIQUE (a))",
            ),
            (
                "CREATE UNIQUE INDEX i ON t (c ASC) USING BTREE ALGORITHM=INPLACE LOCK=NONE;",
                "CREATE UNIQUE INDEX i ON t (c);",
            ),
            ("CREATE INDEX i USING BTREE ON t (a)", "CREATE INDEX i   ON t (a)"),
            ("CREATE INDEX i ON t (`b`(10) DESC, c)", "CREATE INDEX i ON t (`\u{1}part 10 desc:b`, c)"),
            (
                "ALTER TABLE t ADD INDEX i (a DESC) USING BTREE, ALGORITHM=INPLACE, LOCK=NONE",
                "ALTER TABLE t ADD INDEX i (`\u{1}part  desc:a`)",
            ),
            (
                "ALTER TABLE `db`.`t` ADD UNIQUE KEY u (b) USING HASH, ADD COLUMN c INT",
                "ALTER TABLE `db`.`t` ADD UNIQUE KEY u (b), ADD COLUMN c INT",
            ),
        ] {
            assert_eq!(normalize(sql).as_deref(), Some(want), "{sql}");
        }
    }

    #[test]
    fn everything_else_is_left_alone() {
        for sql in [
            "CREATE TABLE t (id int PRIMARY KEY, a int COMMENT 'USING BTREE desc')",
            "CREATE TABLE t (a int, KEY k (a))",
            "CREATE TABLE t (a int, CONSTRAINT f FOREIGN KEY (a) REFERENCES p (id) ON DELETE CASCADE)",
            "SELECT a FROM t ORDER BY a DESC",
            "ALTER TABLE t ADD COLUMN c INT",
            // An option it does not know stays, so the statement still fails.
            "CREATE TABLE t (a int, KEY k (a) FROBNICATE)",
        ] {
            assert_eq!(normalize(sql), None, "{sql}");
        }
    }
}

#[cfg(test)]
mod column_unique_key_tests {
    use super::normalize;

    /// `UNIQUE KEY` on a column is written `UNIQUE`; nothing else moves.
    #[test]
    fn unique_key_on_a_column_becomes_unique() {
        for (sql, want) in [
            (
                "CREATE TABLE t (id INT PRIMARY KEY, b INT UNIQUE KEY, c VARCHAR(9) COMMENT 'unique key' UNIQUE KEY)",
                Some("CREATE TABLE t (id INT PRIMARY KEY, b INT UNIQUE, c VARCHAR(9) COMMENT 'unique key' UNIQUE)"),
            ),
            (
                "ALTER TABLE t ADD COLUMN v VARCHAR(10) unique key, ADD w INT UNIQUE",
                Some("ALTER TABLE t ADD COLUMN v VARCHAR(10) unique, ADD w INT UNIQUE"),
            ),
            (
                "ALTER TABLE t MODIFY COLUMN v INT UNIQUE KEY",
                Some("ALTER TABLE t MODIFY COLUMN v INT UNIQUE"),
            ),
            (
                "ALTER TABLE t CHANGE v w BIGINT UNIQUE KEY NOT NULL",
                Some("ALTER TABLE t CHANGE v w BIGINT UNIQUE NOT NULL"),
            ),
            // A key definition, a quoted name and a comment are left alone.
            ("CREATE TABLE t (a INT, UNIQUE KEY k (a))", None),
            ("ALTER TABLE t ADD UNIQUE KEY k (a)", None),
            ("CREATE TABLE t (`unique` INT, `key` INT)", None),
            ("CREATE TABLE t (a INT COMMENT 'UNIQUE KEY')", None),
        ] {
            assert_eq!(normalize(sql).as_deref(), want, "{sql}");
        }
    }
}

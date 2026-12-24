//! The types of `CAST(x AS type)` and `CONVERT(x, type)`.
//!
//! ElyraSQL's parser takes any type there, and `x::type`; MySQL's grammar has
//! a list. [`check`] holds the text of a client to that list. Definitions
//! from before it did (views, generated columns, routines) are not checked
//! when they run, and are shown with the types of the list ([`shown`]), so
//! that a dump of them can be read.

use std::ops::Range;

use crate::sqllex::{
    code_bytes, expand_version_comments, mysql_version_id, skip_blank, syntax_error_text,
};

const TYPES: [&str; 27] = [
    "binary",
    "char",
    "character",
    "date",
    "datetime",
    "dec",
    "decimal",
    "double",
    "float",
    "float4",
    "float8",
    "geomcollection",
    "geometrycollection",
    "json",
    "linestring",
    "multilinestring",
    "multipoint",
    "multipolygon",
    "national",
    "nchar",
    "point",
    "polygon",
    "real",
    "signed",
    "time",
    "unsigned",
    "year",
];

/// Where a value is cast.
enum Cast {
    /// The type of a `CAST` or `CONVERT`, to its closing parenthesis.
    Call(Range<usize>),
    /// `::`.
    Colons(usize),
}

/// Whether `sql` may cast at all, which few statements do.
fn casts(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    // With its parenthesis, which a comment may come before.
    let starts = |at: usize, word: &[u8]| {
        let found = bytes.get(at..at + word.len());
        found.is_some_and(|found| found.eq_ignore_ascii_case(word))
            && bytes[at + word.len()..]
                .iter()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(|b| matches!(b, b'(' | b'/' | b'-' | b'#'))
    };
    bytes.iter().enumerate().any(|(at, b)| match b {
        b'c' | b'C' => starts(at, b"cast") || starts(at, b"convert"),
        b':' => bytes.get(at + 1) == Some(&b':'),
        _ => false,
    })
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$') || b >= 0x80
}

/// The end of the word at `at`.
fn word_end(sql: &str, at: usize) -> usize {
    let rest = sql.as_bytes()[at..].iter();
    at + rest.take_while(|b| is_word(**b)).count()
}

/// The casts of `sql`, in the order they end.
fn find(sql: &str) -> Vec<Cast> {
    /// A parenthesis that is open: whether it is a cast's, what goes before
    /// the type there, and where the type starts.
    struct Open {
        before: Option<&'static str>,
        from: Option<usize>,
    }
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let mut last = "";
    let mut skip = 0;
    for code in code_bytes(sql) {
        let at = code.index;
        if at < skip {
            continue;
        }
        match code.byte {
            b if is_word(b) => {
                let end = word_end(sql, at);
                skip = end;
                last = &sql[at..end];
                if at > 0 && matches!(bytes[at - 1], b'.' | b'@') {
                    last = "";
                }
                if let Some(cast) = open.last_mut().filter(|o| o.before == Some("as")) {
                    if last.eq_ignore_ascii_case("as") {
                        cast.from = Some(end);
                    }
                }
                continue;
            }
            b'(' => open.push(Open {
                before: match last.to_ascii_lowercase().as_str() {
                    "cast" | "try_cast" | "safe_cast" => Some("as"),
                    "convert" => Some(","),
                    _ => None,
                },
                from: None,
            }),
            b')' => {
                if let Some(Open {
                    from: Some(from), ..
                }) = open.pop()
                {
                    found.push(Cast::Call(skip_blank(sql, from)..at));
                }
            }
            b',' => {
                if let Some(cast) = open.last_mut().filter(|o| o.before == Some(",")) {
                    cast.from.get_or_insert(at + 1);
                }
            }
            b':' if bytes.get(at + 1) == Some(&b':') => {
                found.push(Cast::Colons(at));
                skip = at + 2;
            }
            b if b.is_ascii_whitespace() => continue,
            _ => {}
        }
        last = "";
    }
    found
}

/// Where MySQL's grammar stops in the type at the start of `ty`: `None` when
/// it is one of the list, whose lengths are the parser's to check.
fn stops(sql: &str, ty: &Range<usize>) -> Option<usize> {
    let end = word_end(sql, ty.start);
    let name = sql[ty.start..end].to_ascii_lowercase();
    // No name: `CAST(x AS ?)`, which the parser refuses, or one in quotes.
    if name.is_empty() {
        return (sql.as_bytes()[ty.start] == b'`').then_some(ty.start);
    }
    if !TYPES.contains(&name.as_str()) {
        return Some(ty.start);
    }
    let next = skip_blank(sql, end);
    let following = sql[next..word_end(sql, next)].to_ascii_lowercase();
    match name.as_str() {
        "char" | "character" if matches!(following.as_str(), "varying" | "large") => Some(next),
        "year" if sql[next..].starts_with('(') => Some(next),
        _ => None,
    }
}

/// MySQL's 1064 for a cast that its grammar does not have, in a text as a
/// client wrote it.
pub fn check(sql: &str) -> Result<(), String> {
    if !casts(sql) {
        return Ok(());
    }
    // The code of a version comment runs, and is read.
    let expanded = expand_version_comments(sql, mysql_version_id());
    let sql = expanded.as_deref().unwrap_or(sql);
    let stops = find(sql).into_iter().filter_map(|cast| match cast {
        Cast::Call(ty) => stops(sql, &ty),
        Cast::Colons(at) => Some(at),
    });
    let Some(at) = stops.min() else {
        return Ok(());
    };
    // MySQL's text ends where the statement does.
    let text = sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let near: String = text[at..].chars().take(80).collect();
    Err(syntax_error_text(
        &near,
        1 + sql[..at].matches('\n').count(),
    ))
}

/// `definition` with the types of MySQL's list for those it was stored with,
/// which give the same values here.
pub(crate) fn shown(definition: String) -> String {
    if !casts(&definition) {
        return definition;
    }
    let mut sql = definition;
    // One at a time: a cast can be within another.
    while let Some(next) = rewrite_one(&sql) {
        sql = next;
    }
    sql
}

fn rewrite_one(sql: &str) -> Option<String> {
    find(sql).into_iter().find_map(|cast| match cast {
        Cast::Call(ty) => {
            stops(sql, &ty)?;
            let listed = listed(&sql[ty.clone()])?;
            Some(format!("{}{listed}{}", &sql[..ty.start], &sql[ty.end..]))
        }
        Cast::Colons(at) => {
            let start = operand(sql, at)?;
            let ty = skip_blank(sql, at + 2);
            let end = type_end(sql, ty);
            let name = &sql[ty..end];
            let listed = match stops(sql, &(ty..end)) {
                Some(_) => listed(name)?,
                None => name.to_string(),
            };
            let value = sql[start..at].trim_end();
            Some(format!(
                "{}CAST({value} AS {listed}){}",
                &sql[..start],
                &sql[end..]
            ))
        }
    })
}

/// The type of MySQL's list that casts as `ty` does here.
fn listed(ty: &str) -> Option<String> {
    let end = word_end(ty, 0);
    let name = ty[..end].to_ascii_lowercase();
    let digits = match (ty.find('('), ty.find(')')) {
        (Some(open), Some(close)) if open < close => &ty[open..=close],
        _ => "",
    };
    let unsigned = name.starts_with("uint") || crate::contains_ci(ty, "unsigned");
    Some(match name.as_str() {
        "numeric" | "bignumeric" => format!("DECIMAL{digits}"),
        "timestamp" | "timestamptz" => format!("DATETIME{digits}"),
        "nvarchar" => format!("CHAR{digits}"),
        "char" | "character" | "string" | "varchar" => "CHAR".into(),
        "blob" | "bytea" | "varbinary" => "BINARY".into(),
        "float64" => "DOUBLE".into(),
        "year" => "YEAR".into(),
        _ if name.contains("int") && unsigned => "UNSIGNED".into(),
        _ if name.contains("int") => "SIGNED".into(),
        _ if name.contains("text") => "CHAR".into(),
        _ => return None,
    })
}

/// The end of the type at `at`, `INT UNSIGNED` or `DECIMAL(5, 2)`.
fn type_end(sql: &str, at: usize) -> usize {
    let mut end = word_end(sql, at);
    if sql[end..].starts_with('(') {
        end = sql[end..].find(')').map_or(end, |close| end + close + 1);
    }
    let next = skip_blank(sql, end);
    let word = word_end(sql, next);
    match sql[next..word].to_ascii_lowercase().as_str() {
        "unsigned" | "signed" | "precision" => word,
        _ => end,
    }
}

/// Where the operand of the `::` at `at` starts: a literal, a name, a call or
/// an expression in parentheses. `None` for another.
fn operand(sql: &str, at: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    let end = sql[..at].trim_end().len();
    let quoted = |end: usize| {
        let quote = bytes[end - 1];
        // The start of the quoted text that ends here: the last place from
        // which the code goes on after it.
        (0..end - 1)
            .rev()
            .filter(|&start| bytes[start] == quote)
            .find(|&start| {
                let before = code_bytes(sql).take_while(|c| c.index <= start).last();
                let after = code_bytes(sql).find(|c| c.index >= start);
                before.map_or(start == 0, |c| c.index < start)
                    && after.is_some_and(|c| c.index >= end)
                    && code_bytes(&sql[start..end]).next().is_none()
            })
    };
    let mut start = match bytes.get(end.checked_sub(1)?)? {
        b')' => {
            let mut open = Vec::new();
            let mut start = None;
            for code in code_bytes(&sql[..end]) {
                match code.byte {
                    b'(' => open.push(code.index),
                    b')' => start = open.pop(),
                    _ => {}
                }
            }
            let start = start?;
            let name = bytes[..start].iter().rev().take_while(|b| is_word(**b));
            return Some(start - name.count());
        }
        b'\'' | b'"' | b'`' => quoted(end)?,
        b if is_word(*b) => {
            end - bytes[..end]
                .iter()
                .rev()
                .take_while(|b| is_word(**b))
                .count()
        }
        _ => return None,
    };
    // `t.a`, `1.5`, `@a`.
    while start > 0 && bytes[start - 1] == b'.' {
        let before = start - 1;
        start = match bytes.get(before.checked_sub(1)?)? {
            b'`' => quoted(before)?,
            b if is_word(*b) => {
                before
                    - bytes[..before]
                        .iter()
                        .rev()
                        .take_while(|b| is_word(**b))
                        .count()
            }
            _ => return Some(before),
        };
    }
    Some(start - usize::from(start > 0 && bytes[start - 1] == b'@'))
}

#[cfg(test)]
mod tests {
    use super::{check, shown};

    #[test]
    fn the_types_of_the_list_pass() {
        for sql in [
            "SELECT CAST(a AS SIGNED), CAST(a AS UNSIGNED INTEGER), CONVERT(a, CHAR(3))",
            "SELECT CAST(a AS CHAR(3) CHARACTER SET latin1), CONVERT(a USING utf8mb4)",
            "SELECT CAST((SELECT b AS i FROM t) AS DECIMAL(5, 2)), CAST(a AS NATIONAL CHAR)",
            "SELECT CAST(a AS DOUBLE PRECISION), CONVERT(CONCAT(a, 'b'), binary), CAST(a AS Json)",
            "SELECT 'CAST(a AS INT)', `a::int` /* CAST(a AS INT) */ -- a::int",
            "CREATE TABLE cast (a INT, b INT AS (a + 1))",
            "INSERT INTO t (cast) VALUES (1)",
            "SELECT t.convert(a, INT)",
        ] {
            assert_eq!(check(sql), Ok(()), "{sql}");
        }
    }

    #[test]
    fn other_types_are_a_syntax_error_at_the_type() {
        for (sql, near) in [
            ("SELECT CAST('5' AS INT)", "'INT)' at line 1"),
            (
                "SELECT CONVERT(a, INT UNSIGNED) FROM t;",
                "'INT UNSIGNED) FROM t' at line 1",
            ),
            (
                "SELECT 1,\n CAST(CAST(a AS TEXT) AS INT)",
                "'TEXT) AS INT)' at line 2",
            ),
            (
                "SELECT CAST(a AS /* a */ VARCHAR(5))",
                "'VARCHAR(5))' at line 1",
            ),
            (
                "SELECT CAST(a AS CHAR VARYING(3))",
                "'VARYING(3))' at line 1",
            ),
            ("SELECT CAST(a AS YEAR(4))", "'(4))' at line 1"),
            ("SELECT CAST(a AS `int`)", "'`int`)' at line 1"),
            ("SELECT '5'::int", "'::int' at line 1"),
            (
                "/*!50001 CREATE VIEW v AS SELECT CAST(1 AS INT) */",
                "'INT)' at line 1",
            ),
        ] {
            let error = check(sql).unwrap_err();
            assert!(error.ends_with(&format!("near {near}")), "{sql}: {error}");
        }
    }

    #[test]
    fn a_stored_definition_is_shown_with_the_list() {
        for (stored, want) in [
            ("CAST(s AS INT)", "CAST(s AS SIGNED)"),
            (
                "CAST(CAST(s AS BIGINT UNSIGNED) AS TEXT)",
                "CAST(CAST(s AS UNSIGNED) AS CHAR)",
            ),
            ("CONVERT(s, NUMERIC(6,2))", "CONVERT(s, DECIMAL(6,2))"),
            ("CAST(s AS TIMESTAMP(3))", "CAST(s AS DATETIME(3))"),
            ("s::INT + 1", "CAST(s AS SIGNED) + 1"),
            ("1 + t.`a b`::TEXT", "1 + CAST(t.`a b` AS CHAR)"),
            ("'it''s'::CHAR(2)", "CAST('it''s' AS CHAR(2))"),
            (
                "UPPER(s || 'a)')::VARCHAR(5)",
                "CAST(UPPER(s || 'a)') AS CHAR)",
            ),
            (
                "(a + 1.5::INT)::BIGINT",
                "CAST((a + CAST(1.5 AS SIGNED)) AS SIGNED)",
            ),
            ("a::INT::TEXT", "CAST(CAST(a AS SIGNED) AS CHAR)"),
            ("CAST(s AS SIGNED)", "CAST(s AS SIGNED)"),
            ("CAST(s AS UUID)", "CAST(s AS UUID)"),
        ] {
            assert_eq!(shown(stored.into()), want);
        }
    }
}

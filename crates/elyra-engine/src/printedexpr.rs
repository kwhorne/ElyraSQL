//! Forms MySQL prints an expression in that the parser does not take.
//!
//! `SHOW CREATE TABLE` and `SHOW CREATE VIEW` write a cast to a string with
//! its character set, `cast(a as char(5) charset utf8mb4)`, and every string
//! with an introducer, also where sqlparser wants a bare one: after `ESCAPE`
//! and as the path of `JSON_VALUE`. A dump has them in its generated columns
//! and CHECKs.

use crate::indexddl::{tokens, Tok};

/// `sql` with those forms written as the parser takes them, or `None` if it
/// has none.
pub(crate) fn rewrite(sql: &str) -> Option<String> {
    if !crate::contains_ci(sql, "charset")
        && !crate::contains_ci(sql, "character set")
        && !crate::contains_ci(sql, "_utf8mb4")
    {
        return None;
    }
    let tokens = tokens(sql);
    let word = |i: usize| match tokens.get(i) {
        Some(Tok::Word(w)) => Some(w.text.as_str()),
        _ => None,
    };
    let is = |i: usize, kw: &str| word(i).is_some_and(|w| w.eq_ignore_ascii_case(kw));
    let byte = |i: usize| match tokens.get(i) {
        Some(Tok::Other(start, _)) => sql.as_bytes().get(*start).copied(),
        _ => None,
    };
    let mut edits: Vec<(usize, usize, &str)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let Tok::Word(w) = token else { continue };
        // `AS CHAR [(n)] CHARSET name )`.
        if w.text.eq_ignore_ascii_case("char") && i > 0 && is(i - 1, "as") {
            let mut at = i + 1;
            if byte(at) == Some(b'(') {
                at += 3;
            }
            let name = match (is(at, "charset"), is(at, "character") && is(at + 1, "set")) {
                (true, _) => at + 1,
                (_, true) => at + 2,
                _ => continue,
            };
            let ty = match word(name).map(str::to_ascii_lowercase).as_deref() {
                Some("binary") => "binary",
                Some("utf8mb4" | "utf8mb3" | "utf8") => "char",
                // Another character set would change the value's bytes.
                _ => continue,
            };
            if byte(name + 1) != Some(b')') {
                continue;
            }
            let Tok::Word(set) = &tokens[at] else {
                continue;
            };
            edits.push((w.start, w.start + w.text.len(), ty));
            edits.push((set.start, tokens[name].end(), ""));
        }
        let introduced = w.text.eq_ignore_ascii_case("_utf8mb4") && i > 0;
        if introduced && matches!(byte(i + 1), Some(b'\'' | b'"')) {
            // `JSON_VALUE(doc, _utf8mb4'path')`: the string that a comma at
            // the call's own level comes before.
            let path = byte(i - 1) == Some(b',') && {
                let mut depth = 0;
                let call = (0..i - 1).rev().find(|&at| {
                    match byte(at) {
                        Some(b')') => depth += 1,
                        Some(b'(') if depth == 0 => return true,
                        Some(b'(') => depth -= 1,
                        _ => {}
                    }
                    false
                });
                call.is_some_and(|open| open > 0 && is(open - 1, "json_value"))
            };
            if is(i - 1, "escape") || path {
                edits.push((w.start, w.start + w.text.len(), ""));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = sql.to_string();
    for (start, end, text) in edits.into_iter().rev() {
        out.replace_range(start..end, text);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn printed_forms_are_read() {
        for (sql, want) in [
            (
                "a as (cast(`s` as char charset binary))",
                Some("a as (cast(`s` as binary ))"),
            ),
            (
                "cast(`a` as char(5) charset utf8mb4)",
                Some("cast(`a` as char(5) )"),
            ),
            ("cast(a as char character set latin1)", None),
            (
                "x like _utf8mb4'a%' escape _utf8mb4'|'",
                Some("x like _utf8mb4'a%' escape '|'"),
            ),
            (
                "json_value(f(`j`), _utf8mb4'$.a' returning char(9))",
                Some("json_value(f(`j`), '$.a' returning char(9))"),
            ),
            ("CREATE TABLE t (a char(3) charset utf8mb4)", None),
            ("concat(a, _utf8mb4'cast(a as char charset binary)')", None),
        ] {
            assert_eq!(rewrite(sql).as_deref(), want, "{sql}");
        }
    }
}

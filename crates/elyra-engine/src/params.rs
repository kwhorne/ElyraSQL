//! `?` parameter markers in a statement's text, shared by the binary
//! protocol's prepared statements and SQL-level `PREPARE`.

/// A token produced by [`scan`].
enum Tok {
    Placeholder,
    Char(char),
}

/// Count `?` placeholders that are outside string/identifier quotes.
pub fn count_placeholders(sql: &str) -> usize {
    let mut n = 0;
    scan(sql, |t| {
        if matches!(t, Tok::Placeholder) {
            n += 1;
        }
    });
    n
}

/// The mark a number put into a statement's text as a value carries in
/// front: zeros, which leave it the same number wherever the text is read as
/// one. After the parse ([`Engine::parse_frontend`](crate::Engine)) a marked
/// number is the number again, and where a number would be a select-list
/// position (`GROUP BY @v`, `ORDER BY ?` bound in the text) a value: MySQL
/// reads a variable or a parameter there as a value, and the text could not
/// tell it from a position written in the query. No query writes a number
/// with this many leading zeros.
pub const PASTED: &str = "000000000000000000000000";

/// `literal`, a value's SQL text about to be put into a statement's text,
/// marked with [`PASTED`] when it is an unsigned integer -- the only literal
/// that can be read as a position.
pub fn mark_pasted(literal: &str) -> std::borrow::Cow<'_, str> {
    if !literal.is_empty() && literal.bytes().all(|b| b.is_ascii_digit()) {
        std::borrow::Cow::Owned(format!("{PASTED}{literal}"))
    } else {
        std::borrow::Cow::Borrowed(literal)
    }
}

/// `text` -- an error message about a statement whose text had values put
/// into it -- with the [`PASTED`] marks taken off again: the mark is for the
/// parse, and is never shown. A run of [`PASTED`] before a digit is a mark.
pub fn unmark_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(PASTED) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(PASTED) {
        let after = &rest[at + PASTED.len()..];
        out.push_str(&rest[..at]);
        if !after.starts_with(|c: char| c.is_ascii_digit()) {
            out.push_str(PASTED);
        }
        rest = after;
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// [`bind`] for a statement that then runs from its text: each value is
/// marked ([`mark_pasted`]), so that the parse reads it as a value where a
/// number would be a position. The text is for running only: what is shown
/// or logged (the process list, the audit and slow-query logs) is
/// [`bind`]'s, and an error about it goes through [`unmark_text`].
pub fn bind_values(sql: &str, literals: &[String]) -> Result<String, String> {
    let marked: Vec<String> = literals
        .iter()
        .map(|literal| mark_pasted(literal).into_owned())
        .collect();
    bind(sql, &marked)
}

/// Substitute `literals` for the `?` placeholders in `sql`, in order.
pub fn bind(sql: &str, literals: &[String]) -> Result<String, String> {
    let mut out = String::with_capacity(sql.len() + literals.len() * 4);
    let mut idx = 0usize;
    let mut overflow = false;
    scan(sql, |t| match t {
        Tok::Placeholder => {
            if let Some(lit) = literals.get(idx) {
                out.push_str(lit);
            } else {
                overflow = true;
            }
            idx += 1;
        }
        Tok::Char(ch) => out.push(ch),
    });
    if idx != literals.len() || overflow {
        return Err(format!(
            "parameter count mismatch: statement has {idx} placeholders, {} bound",
            literals.len()
        ));
    }
    Ok(out)
}

/// `sql` with its `?` placeholders numbered `?1`, `?2`, ... in order, for the
/// engine's prepared plan: each parameter goes to its own position in the
/// parsed statement, whatever a text pass did to the order of the text.
pub fn number_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut n = 0usize;
    scan(sql, |t| match t {
        Tok::Placeholder => {
            n += 1;
            out.push('?');
            out.push_str(&n.to_string());
        }
        Tok::Char(ch) => out.push(ch),
    });
    out
}

/// Walk `sql`, invoking `on_placeholder` for each executable `?` and `on_char`
/// for every other character. Strings, quoted identifiers, and MySQL comments
/// are copied verbatim and never interpreted as parameter markers.
///
/// A version comment that runs (`/*! ... */`, `/*!80000 ... */`) is code to
/// MySQL, its `?` a marker; the walk reads the text with such comments
/// expanded, as the engine runs it (the expansion keeps every offset), so a
/// marker is counted where the parser finds one, and only there.
fn scan(sql: &str, emit: impl FnMut(Tok)) {
    let expanded = crate::sqllex::expand_version_comments(sql, crate::sqllex::mysql_version_id());
    scan_text(expanded.as_deref().unwrap_or(sql), emit);
}

fn scan_text(sql: &str, mut emit: impl FnMut(Tok)) {
    #[derive(PartialEq)]
    enum Q {
        None,
        Single,
        Double,
        Back,
        LineComment,
        BlockComment,
    }
    let mut state = Q::None;
    let mut escaped = false;
    let mut i = 0;
    let chars: Vec<char> = sql.chars().collect();
    while i < chars.len() {
        let c = chars[i];
        match state {
            Q::None => match c {
                '\'' => {
                    state = Q::Single;
                    emit(Tok::Char(c));
                }
                '"' => {
                    state = Q::Double;
                    emit(Tok::Char(c));
                }
                '`' => {
                    state = Q::Back;
                    emit(Tok::Char(c));
                }
                '#' => {
                    state = Q::LineComment;
                    emit(Tok::Char(c));
                }
                // As MySQL reads it: before a space, a control character or
                // the end. `?--?` is two markers.
                '-' if chars.get(i + 1) == Some(&'-')
                    && chars
                        .get(i + 2)
                        .is_none_or(|&next| next == ' ' || next.is_ascii_control()) =>
                {
                    state = Q::LineComment;
                    emit(Tok::Char(c));
                }
                // Both bytes of the opener are taken: read from its `*`, the
                // `/` of `/*/ ... */` closed the comment, so a `?` inside it
                // was counted though the parser saw none, and the value bound
                // for it went into the comment as text -- where a `*/` in the
                // value ended the comment and ran the rest as SQL.
                '/' if chars.get(i + 1) == Some(&'*') => {
                    state = Q::BlockComment;
                    emit(Tok::Char('/'));
                    emit(Tok::Char('*'));
                    i += 2;
                    continue;
                }
                '?' => emit(Tok::Placeholder),
                _ => emit(Tok::Char(c)),
            },
            Q::Single | Q::Double | Q::Back => {
                emit(Tok::Char(c));
                if escaped {
                    escaped = false;
                } else if c == '\\' && state != Q::Back {
                    escaped = true;
                } else {
                    let closes = matches!(
                        (&state, c),
                        (Q::Single, '\'') | (Q::Double, '"') | (Q::Back, '`')
                    );
                    if closes {
                        state = Q::None;
                    }
                }
            }
            Q::LineComment => {
                emit(Tok::Char(c));
                if c == '\n' || c == '\r' {
                    state = Q::None;
                }
            }
            Q::BlockComment => {
                // A `*/` inside the comment closes it; the opener's `*` is
                // not part of the body.
                if c == '*' && chars.get(i + 1) == Some(&'/') {
                    emit(Tok::Char('*'));
                    emit(Tok::Char('/'));
                    state = Q::None;
                    i += 2;
                    continue;
                }
                emit(Tok::Char(c));
            }
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_in_comments_are_read_as_the_parser_reads_them() {
        // `/*/` opens a comment and does not close it.
        assert_eq!(count_placeholders("SELECT 1 /*/ ? */"), 0);
        assert_eq!(count_placeholders("SELECT 1 /*/ ? */ + ?"), 1);
        assert_eq!(count_placeholders("SELECT 1 /**/ + ?"), 1);
        assert_eq!(count_placeholders("SELECT 1 /* ? */ + ? /* ? */"), 1);
        // A version comment that runs is code; one for a later version is not.
        assert_eq!(count_placeholders("SELECT ? /*! , ? */"), 2);
        assert_eq!(count_placeholders("SELECT ? /*!80000 , ? */"), 2);
        assert_eq!(count_placeholders("SELECT ? /*!99999 , ? */"), 1);
        assert_eq!(count_placeholders("SELECT '?', \"?\", `?` -- ?\n, ?"), 1);
        // The value goes where the parser reads the marker, never into a
        // comment.
        assert_eq!(
            bind("SELECT 1 /*/ ? */ + ?", &["'*/ x'".to_string()]).unwrap(),
            "SELECT 1 /*/ ? */ + '*/ x'"
        );
        assert_eq!(
            number_placeholders("SELECT ? /*! , ? */"),
            "SELECT ?1     , ?2   "
        );
    }
}

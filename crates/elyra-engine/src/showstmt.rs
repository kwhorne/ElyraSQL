//! Statements MySQL's tools send that the parser does not read, or reads
//! without what they say: another spelling of one it does read ([`rewrite`]),
//! and `SHOW` statements about the server ([`show`]).

use elyra_core::{Error, Result, Value};
use sqlparser::ast::ShowStatementFilter;
use sqlparser::tokenizer::Token;

use crate::exec::{filter_show_rows, text_schema};
use crate::session::Session;
use crate::stream::RowStream;
use crate::{mysql_ddl_tokens, mysql_keyword, mysql_show_tail, sqllex, QueryResult};

/// `sql` in a spelling the parser reads, if it is one of these:
///
/// - `SET {CHARACTER SET | CHARSET} x`, which is `SET NAMES x`: the server's
///   character set is utf8mb4 either way;
/// - `{COMMIT | ROLLBACK} ... NO RELEASE`, which is the default;
/// - `{DESCRIBE | DESC | EXPLAIN} t c`, which is `SHOW COLUMNS FROM t LIKE 'c'`;
/// - `EXPLAIN FORMAT=TRADITIONAL ...`, which is `EXPLAIN ...`.
pub(crate) fn rewrite(sql: &str) -> Result<Option<String>> {
    let first = sqllex::leading_words(sql, 1).pop().unwrap_or_default();
    let first = first.to_ascii_lowercase();
    if !matches!(
        first.as_str(),
        "set" | "commit" | "rollback" | "describe" | "desc" | "explain"
    ) {
        return Ok(None);
    }
    // An EXPLAIN of a long statement is none of the short forms; its
    // `FORMAT` is at the start.
    let explains = matches!(first.as_str(), "describe" | "desc" | "explain");
    if sql.len() > 512 && !explains {
        return Ok(None);
    }
    let Some(tokens) = mysql_ddl_tokens(sql) else {
        return Ok(None);
    };
    let word = |at, word| mysql_keyword(&tokens, at, word);
    let n = tokens.len();
    Ok(match first.as_str() {
        "set" => {
            let at = match () {
                _ if word(1, "charset") => 2,
                _ if (word(1, "character") || word(1, "char")) && word(2, "set") => 3,
                _ => return Ok(None),
            };
            match tokens.get(at) {
                Some(Token::Word(name)) if n == at + 1 => Some(format!("SET NAMES {name}")),
                Some(Token::SingleQuotedString(name) | Token::DoubleQuotedString(name))
                    if n == at + 1 =>
                {
                    Some(format!("SET NAMES '{}'", name.replace('\'', "''")))
                }
                _ => None,
            }
        }
        "commit" | "rollback" if n > 2 && word(n - 2, "no") && word(n - 1, "release") => {
            let kept: Vec<String> = tokens[..n - 2].iter().map(Token::to_string).collect();
            Some(kept.join(" "))
        }
        _ if !explains => None,
        _ if word(1, "format") && tokens.get(2) == Some(&Token::Eq) => {
            let format = match tokens.get(3) {
                Some(Token::Word(name)) => name.value.clone(),
                Some(Token::SingleQuotedString(name) | Token::DoubleQuotedString(name)) => {
                    name.clone()
                }
                _ => return Ok(None),
            };
            if !format.eq_ignore_ascii_case("traditional") {
                return Err(match format.to_ascii_lowercase().as_str() {
                    "json" | "tree" => Error::Unsupported(format!("EXPLAIN FORMAT={format}")),
                    _ => Error::Raised(1791, format!("Unknown EXPLAIN format name: '{format}'")),
                });
            }
            // The statement is what follows the format, as it was written.
            let value = sqllex::skip_blank(sql, sql.find('=').unwrap_or(0) + 1);
            let after = value
                + sql[value..]
                    .to_ascii_lowercase()
                    .find("traditional")
                    .unwrap_or(0);
            let rest = &sql[after + "traditional".len()..];
            Some(format!("EXPLAIN {}", rest.trim_start_matches(['\'', '"'])))
        }
        _ => {
            let statement = ["table", "values", "with", "for", "analyze", "select"];
            let table = match tokens.as_slice() {
                _ if statement.iter().any(|w| word(1, w)) => return Ok(None),
                [_, Token::Word(table), _] => table.to_string(),
                [_, Token::Word(database), Token::Period, Token::Word(table), _] => {
                    format!("{database}.{table}")
                }
                _ => return Ok(None),
            };
            let column = match &tokens[n - 1] {
                Token::Word(column) => &column.value,
                Token::SingleQuotedString(like) | Token::DoubleQuotedString(like) => like,
                _ => return Ok(None),
            };
            let column = column.replace('\'', "''");
            Some(format!("SHOW COLUMNS FROM {table} LIKE '{column}'"))
        }
    })
}

/// The answer to a `SHOW` of this module, `head` being `sql`'s start in lower
/// case; `None` for any other statement.
pub(crate) fn show(sql: &str, head: &str, sess: &Session) -> Result<Option<QueryResult>> {
    let Some(rest) = head.strip_prefix("show ") else {
        return Ok(None);
    };
    let is = |what: &str| {
        rest.strip_prefix(what)
            .is_some_and(|after| !after.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    let text = |row: &[&str]| row.iter().map(|v| Value::Text((*v).into())).collect();
    let (columns, rows, words): (&[&str], Vec<Vec<Value>>, usize) = match () {
        _ if is("databases") || is("schemas") => {
            let mut rows = vec![text(&["information_schema"]), text(&[&sess.database()])];
            rows.sort_by_key(|row: &Vec<Value>| row[0].to_wire_string());
            rows.dedup();
            (&["Database"], rows, 2)
        }
        _ if is("engines") || is("storage engines") => (
            &[
                "Engine",
                "Support",
                "Comment",
                "Transactions",
                "XA",
                "Savepoints",
            ],
            vec![text(&crate::exec::ENGINE)],
            if is("engines") { 2 } else { 3 },
        ),
        _ if is("character set") || is("charset") => (
            &["Charset", "Description", "Default collation", "Maxlen"],
            vec![text(&[
                "utf8mb4",
                "UTF-8 Unicode",
                "utf8mb4_0900_ai_ci",
                "4",
            ])],
            if is("charset") { 2 } else { 3 },
        ),
        _ if is("plugins") => (
            &["Name", "Status", "Type", "Library", "License"],
            [
                ("mysql_native_password", "AUTHENTICATION"),
                ("caching_sha2_password", "AUTHENTICATION"),
                ("InnoDB", "STORAGE ENGINE"),
            ]
            .map(|(name, kind)| {
                let mut row: Vec<Value> = text(&[name, "ACTIVE", kind, "", "MIT"]);
                row[3] = Value::Null;
                row
            })
            .into(),
            2,
        ),
        _ if is("privileges") => (
            &["Privilege", "Context", "Comment"],
            PRIVILEGES.iter().map(|row| text(row)).collect(),
            2,
        ),
        // No table cache and no profiling: there is nothing to list.
        _ if is("open tables") => (&["Database", "Table", "In_use", "Name_locked"], vec![], 3),
        _ if is("profiles") => (&["Query_ID", "Duration", "Query"], vec![], 2),
        _ => return Ok(None),
    };
    let (_, filter) = mysql_show_tail(sql, words)?;
    let unfiltered = ["engines", "storage", "plugins", "privileges", "profiles"];
    if filter.is_some() && unfiltered.iter().any(|what| is(what)) {
        let near = sqllex::split_top_level(sql.trim(), ' ');
        let near = near.get(words..).unwrap_or_default().join(" ");
        return Err(Error::Parse(sqllex::syntax_error_text(&near, 1)));
    }
    let mut schema = text_schema(columns);
    let rows = filter_show_rows(&schema, rows, filter.as_ref(), 0, false)?;
    if let ("Database", Some(ShowStatementFilter::Like(pattern))) = (columns[0], &filter) {
        if columns.len() == 1 {
            schema.columns[0].name = format!("Database ({pattern})");
        }
    }
    Ok(Some(QueryResult::Rows(RowStream::literal(schema, rows))))
}

/// The privileges that `GRANT` gives here, as MySQL describes them.
const PRIVILEGES: &[[&str; 3]] = &[
    ["Alter", "Tables", "To alter the table"],
    [
        "Alter routine",
        "Functions,Procedures",
        "To alter or drop stored functions/procedures",
    ],
    [
        "Create",
        "Databases,Tables,Indexes",
        "To create new databases and tables",
    ],
    [
        "Create routine",
        "Databases",
        "To use CREATE FUNCTION/PROCEDURE",
    ],
    ["Delete", "Tables", "To delete existing rows"],
    [
        "Drop",
        "Databases,Tables",
        "To drop databases, tables, and views",
    ],
    [
        "Execute",
        "Functions,Procedures",
        "To execute stored routines",
    ],
    [
        "Grant option",
        "Databases,Tables,Functions,Procedures",
        "To give to other users those privileges you possess",
    ],
    ["Index", "Tables", "To create or drop indexes"],
    ["Insert", "Tables", "To insert data into tables"],
    [
        "References",
        "Databases,Tables",
        "To have references on tables",
    ],
    ["Select", "Tables", "To retrieve rows from table"],
    ["Update", "Tables", "To update existing rows"],
    [
        "Usage",
        "Server Admin",
        "No privileges - allow connect only",
    ],
];

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn spellings() {
        for (sql, want) in [
            ("SET CHARACTER SET utf8mb4", Some("SET NAMES utf8mb4")),
            ("set charset 'utf8mb4';", Some("SET NAMES 'utf8mb4'")),
            ("SET character_set_client = utf8mb4", None),
            ("COMMIT AND CHAIN NO RELEASE", Some("COMMIT AND CHAIN")),
            ("ROLLBACK", None),
            ("DESC t a", Some("SHOW COLUMNS FROM t LIKE 'a'")),
            (
                "describe d.`t` 'a%'",
                Some("SHOW COLUMNS FROM d.`t` LIKE 'a%'"),
            ),
            ("EXPLAIN TABLE t", None),
            ("DESC t", None),
            (
                "EXPLAIN FORMAT = 'TRADITIONAL' SELECT 'a=b'",
                Some("EXPLAIN  SELECT 'a=b'"),
            ),
            ("EXPLAIN SELECT 1", None),
        ] {
            assert_eq!(rewrite(sql).unwrap().as_deref(), want, "{sql}");
        }
        assert!(rewrite("EXPLAIN FORMAT=JSON SELECT 1").is_err());
    }
}

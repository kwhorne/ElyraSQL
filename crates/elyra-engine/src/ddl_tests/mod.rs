//! Table definitions: `ALTER TABLE` with column positions, `BIT`, `SHOW
//! CREATE TABLE`, `RENAME TABLE` and the table maintenance statements.
//!
//! The `.txt` files hold statements, one a line, each followed by what MySQL
//! 8.4.3 answered to it in an empty database: `= ok`, `= ERR <code>`, or the
//! rows, with `\n` for a line break. (The database's name is `elyra` there.)

use super::{Engine, Privilege, QueryResult, Session};

mod concurrency;
mod maintenance;
mod rights;

pub(super) async fn answer_as(
    e: &Engine,
    s: &Session,
    privilege: Privilege,
    user: &str,
    sql: &str,
) -> Vec<String> {
    let results = match e.execute_as(sql, privilege, user, s).await {
        Ok(results) => results,
        Err(error) => return vec![format!("ERR {}", error.mysql_code())],
    };
    let Some(QueryResult::Rows(mut stream)) = results.into_iter().last() else {
        return vec!["ok".into()];
    };
    let mut out = Vec::new();
    loop {
        let batch = match stream.next_batch(1024).await {
            Ok(batch) => batch,
            Err(error) => return vec![format!("ERR {}", error.mysql_code())],
        };
        if batch.is_empty() {
            return out;
        }
        out.extend(batch.into_iter().map(|row| {
            row.iter()
                .map(|value| value.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(" | ")
                .replace('\\', "\\\\")
                .replace('\n', "\\n")
        }));
    }
}

pub(super) async fn answer(e: &Engine, s: &Session, sql: &str) -> String {
    answer_as(e, s, Privilege::Admin, "", sql).await.join("\n")
}

pub(super) async fn engine(setup: &[&str]) -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in setup {
        let answer = answer(&e, &s, sql).await;
        assert!(!answer.starts_with("ERR"), "{sql}: {answer}");
    }
    (e, s)
}

/// Run `script`'s statements and compare every answer.
async fn replay(script: &str) {
    let (e, s) = engine(&[]).await;
    let mut wrong = Vec::new();
    let mut lines = script.lines().peekable();
    while let Some(sql) = lines.next() {
        let mut want = Vec::new();
        while let Some(line) = lines.next_if(|line| line.starts_with('=')) {
            want.push(line[1..].trim());
        }
        let got = answer_as(&e, &s, Privilege::Admin, "", sql).await;
        let got: Vec<&str> = got.iter().map(|line| line.trim()).collect();
        if got != want {
            wrong.push(format!("{sql}\n   MySQL {want:#?}\n   here  {got:#?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn columns_are_where_first_and_after_put_them() {
    replay(include_str!("column_order.txt")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bit_columns_hold_their_bits() {
    replay(include_str!("bit.txt")).await;
}

/// `CONCAT(b)`, `b LIKE 'A'`, `JSON_ARRAY(b)`: a string function reads a
/// BIT's bytes.
#[tokio::test(flavor = "multi_thread")]
async fn a_bit_column_is_bytes_where_text_is_read() {
    replay(include_str!("bit_text.txt")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_table_others_refer_to_is_not_dropped() {
    replay(include_str!("referenced.txt")).await;
}

/// `REVOKE ALL PRIVILEGES, GRANT OPTION FROM u`, and `CAST(x AS UNSIGNED
/// INTEGER)`.
#[tokio::test(flavor = "multi_thread")]
async fn revoke_all_and_integer_after_a_sign() {
    replay(include_str!("revoke_all.txt")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn definitions_are_shown_as_mysql_prints_them() {
    replay(include_str!("show_create.txt")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_table_takes_a_list() {
    replay(include_str!("rename.txt")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn maintenance_statements_answer_as_mysql_does() {
    replay(include_str!("maintenance.txt")).await;
}

/// What `SHOW CREATE TABLE` prints of ElyraSQL's own types and indexes makes
/// the same table again.
#[tokio::test(flavor = "multi_thread")]
async fn own_definitions_are_read_back() {
    for ddl in [
        "CREATE TABLE t (id INT PRIMARY KEY, v VECTOR(3), s TEXT, FULLTEXT KEY ft (s))",
        "CREATE TABLE t (id INT PRIMARY KEY, v VECTOR(3), KEY vk (v))",
        "CREATE TABLE t (id INT, `a``b` BIT(3) DEFAULT b'101', d DATETIME DEFAULT '2024-01-01')",
    ] {
        let (e, s) = engine(&[ddl]).await;
        let shown = answer(&e, &s, "SHOW CREATE TABLE t").await;
        let printed = shown.split_once(" | ").unwrap().1.replace("\\n", "\n");
        assert_eq!(answer(&e, &s, "DROP TABLE t").await, "ok");
        assert_eq!(answer(&e, &s, &printed).await, "ok", "{printed}");
        assert_eq!(answer(&e, &s, "SHOW CREATE TABLE t").await, shown);
    }
}

/// Refused rather than accepted and dropped.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_supported_is_refused() {
    let (e, s) = engine(&["CREATE TABLE t (a INT, s VARCHAR(5))"]).await;
    for sql in [
        "CREATE TABLE f (a INT, KEY k ((a + 1)))",
        "CREATE TABLE f (s VARCHAR(5), UNIQUE KEY u ((LOWER(s))))",
        "CREATE INDEX k ON t ((a + 1))",
        "ALTER TABLE t ADD UNIQUE KEY u ((LOWER(s)))",
        "CREATE TABLE f (a INT PRIMARY KEY) AS SELECT 1 AS a",
        "CREATE TABLE f (a INT, KEY (a)) AS SELECT 1 AS a",
        "CREATE TABLE f (a INT CHECK (a > 5)) AS SELECT 1 AS a",
        "ALTER TABLE t DROP PRIMARY KEY",
    ] {
        assert_eq!(answer(&e, &s, sql).await, "ERR 1235", "{sql}");
    }
    assert_eq!(answer(&e, &s, "SHOW TABLES").await, "t");
}

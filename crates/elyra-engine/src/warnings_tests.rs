//! The diagnostics area: which statements raise notes and warnings, which
//! clear them, and what `SHOW WARNINGS`, `SHOW COUNT(*) WARNINGS` and
//! `@@warning_count` report. Every expected condition is one MySQL 8.4.3
//! raised for the same statements.

use super::{Engine, Privilege, QueryResult};

async fn engine() -> (Engine, crate::Session) {
    let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let session = engine.session();
    (engine, session)
}

/// Run `sql` and read its rows, as a client would before its next statement.
async fn run(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let results = e
        .execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
    for result in results {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(256).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" ")
                }));
            }
        }
    }
    out
}

/// The conditions `SHOW WARNINGS` lists after `sql`, and the statement's own
/// warning count.
async fn warnings(e: &Engine, s: &crate::Session, sql: &str) -> (u64, Vec<String>) {
    run(e, s, sql).await;
    let count = s.diagnostics().warning_count();
    (count, run(e, s, "SHOW WARNINGS").await)
}

async fn fails(e: &Engine, s: &crate::Session, sql: &str) -> u16 {
    e.execute(sql, Privilege::Admin, s)
        .await
        .err()
        .unwrap_or_else(|| panic!("expected an error: {sql}"))
        .mysql_code()
}

const OVERFLOW: &str = "Warning 1441 Datetime function: datetime field overflow";

#[tokio::test]
async fn a_date_past_9999_is_null_with_warning_1441() {
    let (e, s) = engine().await;
    for sql in [
        "SELECT DATE_ADD('9999-12-31', INTERVAL 1 DAY)",
        "SELECT '9999-12-31' + INTERVAL 1 DAY",
        "SELECT ADDDATE('9999-12-31', 1)",
        "SELECT DATE_SUB('9999-12-31', INTERVAL -1 DAY)",
        "SELECT TIMESTAMPADD(MONTH, 1, '9999-12-15')",
        "SELECT DATE_ADD('9999-12-31 23:59:59', INTERVAL 1 SECOND)",
        "SELECT DATE_ADD('2024-01-01', INTERVAL 9223372036854775807 SECOND)",
    ] {
        assert_eq!(run(&e, &s, sql).await, ["NULL"], "{sql}");
        assert_eq!(run(&e, &s, "SHOW WARNINGS").await, [OVERFLOW], "{sql}");
    }
    assert_eq!(
        warnings(&e, &s, "SELECT ADDTIME('9999-12-31 23:00:00', '02:00:00')").await,
        (
            1,
            vec!["Warning 1441 Datetime function: add_time field overflow".to_string()]
        )
    );
    assert_eq!(
        warnings(&e, &s, "SELECT FROM_DAYS(3652425)").await,
        (
            1,
            vec!["Warning 1441 Datetime function: from_days field overflow".to_string()]
        )
    );
    // A time clipped to 838:59:59 is 1292, not 1441.
    assert_eq!(
        run(&e, &s, "SELECT ADDTIME('838:59:59', '1:00:00')").await,
        ["838:59:59"]
    );
    assert_eq!(
        run(&e, &s, "SHOW WARNINGS").await,
        ["Warning 1292 Truncated incorrect time value: '839:59:59'"]
    );
    // Before day 0 overflows; year 0 is the zero date, without a warning.
    assert_eq!(
        warnings(&e, &s, "SELECT DATE_SUB('0001-01-01', INTERVAL 1 DAY)").await,
        (0, vec![])
    );
    assert_eq!(
        run(&e, &s, "SELECT DATE_SUB('0001-01-01', INTERVAL 1 DAY), DATE_SUB('0001-01-01 00:00:00', INTERVAL 1 SECOND), DATE_ADD('0000-01-05', INTERVAL 400 DAY)").await,
        ["0000-00-00 0000-00-00 23:59:59 0001-02-09"]
    );
    assert_eq!(
        warnings(&e, &s, "SELECT DATE_SUB('0000-01-01', INTERVAL 400 DAY)").await,
        (1, vec![OVERFLOW.to_string()])
    );
}

#[tokio::test]
async fn strict_writes_fail_with_1441() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE d (id INT PRIMARY KEY, d DATE)").await;
    let overflow = "DATE_ADD('9999-12-31', INTERVAL 1 DAY)";
    assert_eq!(
        fails(&e, &s, &format!("INSERT INTO d VALUES (1, {overflow})")).await,
        1441
    );
    assert_eq!(
        run(&e, &s, "SHOW WARNINGS").await,
        ["Error 1441 Datetime function: datetime field overflow"]
    );
    run(&e, &s, "INSERT INTO d VALUES (2, '2024-01-01')").await;
    assert_eq!(
        fails(&e, &s, "UPDATE d SET d = DATE_ADD(d, INTERVAL 10000 YEAR)").await,
        1441
    );
    // IGNORE, and no strict mode, store NULL with the warning.
    assert_eq!(
        warnings(
            &e,
            &s,
            &format!("INSERT IGNORE INTO d VALUES (3, {overflow})")
        )
        .await,
        (1, vec![OVERFLOW.to_string()])
    );
    run(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(
        warnings(
            &e,
            &s,
            &format!("INSERT INTO d VALUES (4, {overflow}), (5, {overflow})")
        )
        .await,
        (2, vec![OVERFLOW.to_string(), OVERFLOW.to_string()])
    );
    assert_eq!(
        run(&e, &s, "SELECT id, d FROM d ORDER BY id").await,
        ["2 2024-01-01", "3 NULL", "4 NULL", "5 NULL"]
    );
}

#[tokio::test]
async fn makedate_and_from_days_answer_as_mysql() {
    let (e, s) = engine().await;
    assert_eq!(
        run(&e, &s, "SELECT MAKEDATE(2024,60), MAKEDATE(2024,0), MAKEDATE(0,1), MAKEDATE(99,1), MAKEDATE(70,1), MAKEDATE(9999,365), MAKEDATE(9999,366)").await,
        ["2024-02-29 NULL 2000-01-01 1999-01-01 1970-01-01 9999-12-31 NULL"]
    );
    assert_eq!(
        run(&e, &s, "SELECT MAKEDATE(NULL,1), MAKEDATE(2024,-1), MAKEDATE(2024.6,59.5), MAKEDATE('2024','1'), MAKEDATE(2024,100000), MAKEDATE(10000,1), MAKEDATE(9999,0)").await,
        ["NULL NULL 2025-03-01 2024-01-01 2297-10-15 NULL NULL"]
    );
    assert_eq!(s.diagnostics().warning_count(), 0);
    assert_eq!(
        run(&e, &s, "SELECT FROM_DAYS(0), FROM_DAYS(365), FROM_DAYS(366), FROM_DAYS(730669), FROM_DAYS(3652424), FROM_DAYS(3652500), FROM_DAYS(-5), FROM_DAYS(NULL), FROM_DAYS(738000.7), FROM_DAYS('738000')").await,
        ["0000-00-00 0000-00-00 0001-01-01 2000-07-03 9999-12-31 0000-00-00 0000-00-00 NULL 2020-07-30 2020-07-29"]
    );
    assert_eq!(s.diagnostics().warning_count(), 0);
}

#[tokio::test]
async fn statements_clear_the_area_and_diagnostic_statements_read_it() {
    let (e, s) = engine().await;
    run(&e, &s, "SELECT DATE_ADD('9999-12-31', INTERVAL 1 DAY)").await;
    // SHOW WARNINGS and SHOW COUNT(*) leave it; anything else clears it.
    assert_eq!(run(&e, &s, "SHOW WARNINGS").await, [OVERFLOW]);
    assert_eq!(run(&e, &s, "SHOW WARNINGS LIMIT 1").await, [OVERFLOW]);
    assert_eq!(run(&e, &s, "SHOW COUNT(*) WARNINGS").await, ["1"]);
    assert_eq!(run(&e, &s, "SHOW COUNT(*) ERRORS").await, ["0"]);
    assert!(run(&e, &s, "SHOW ERRORS").await.is_empty());
    // `@@warning_count` is the last statement's, read as this one clears it.
    assert_eq!(run(&e, &s, "SELECT @@warning_count").await, ["1"]);
    assert_eq!(run(&e, &s, "SELECT @@warning_count").await, ["0"]);
    assert!(run(&e, &s, "SHOW WARNINGS").await.is_empty());

    // An error ends the area: it is both a warning and an error.
    let _ = fails(&e, &s, "SELECT * FROM no_such_table").await;
    let shown = run(&e, &s, "SHOW WARNINGS").await;
    assert_eq!(shown.len(), 1);
    assert!(shown[0].starts_with("Error 1146 "), "{shown:?}");
    assert_eq!(run(&e, &s, "SHOW ERRORS").await, shown);
    assert_eq!(
        run(&e, &s, "SELECT @@warning_count, @@error_count").await,
        ["1 1"]
    );
}

#[tokio::test]
async fn max_error_count_keeps_some_and_counts_all() {
    let (e, s) = engine().await;
    run(&e, &s, "SET max_error_count = 2").await;
    assert_eq!(run(&e, &s, "SELECT @@max_error_count").await, ["2"]);
    let (count, shown) = warnings(&e, &s, "SELECT 'a' + 1, 'b' + 1, 'c' + 1").await;
    assert_eq!(count, 3);
    assert_eq!(
        shown,
        [
            "Warning 1292 Truncated incorrect DOUBLE value: 'a'",
            "Warning 1292 Truncated incorrect DOUBLE value: 'b'"
        ]
    );
    assert_eq!(run(&e, &s, "SHOW COUNT(*) WARNINGS").await, ["3"]);
    run(&e, &s, "SET max_error_count = 0").await;
    assert_eq!(warnings(&e, &s, "SELECT 'a' + 1").await, (1, vec![]));
    run(&e, &s, "SET max_error_count = DEFAULT").await;
    assert_eq!(run(&e, &s, "SELECT @@max_error_count").await, ["1024"]);
}

#[tokio::test]
async fn notes_for_what_if_exists_skips_and_sql_notes_drops_them() {
    let (e, s) = engine().await;
    let database = s.database();
    assert_eq!(
        warnings(&e, &s, "DROP TABLE IF EXISTS n1, n2").await,
        (
            2,
            vec![
                format!("Note 1051 Unknown table '{database}.n1'"),
                format!("Note 1051 Unknown table '{database}.n2'")
            ]
        )
    );
    run(&e, &s, "CREATE TABLE w (a INT)").await;
    assert_eq!(
        warnings(&e, &s, "CREATE TABLE IF NOT EXISTS w (a INT)").await,
        (1, vec!["Note 1050 Table 'w' already exists".to_string()])
    );
    assert_eq!(
        warnings(&e, &s, "DROP VIEW IF EXISTS v1").await,
        (1, vec![format!("Note 1051 Unknown table '{database}.v1'")])
    );
    run(&e, &s, "SET sql_notes = 0").await;
    assert_eq!(run(&e, &s, "SELECT @@sql_notes").await, ["0"]);
    assert_eq!(
        warnings(&e, &s, "DROP TABLE IF EXISTS n1").await,
        (0, vec![])
    );
}

#[tokio::test]
async fn cut_strings_raise_1265_as_mysql_does() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE t (c CHAR(3), v VARCHAR(3), tt TINYTEXT, b BINARY(3), vb VARBINARY(3))",
    )
    .await;
    // Spaces cut in strict mode: nothing for CHAR, a note for VARCHAR.
    assert_eq!(
        warnings(&e, &s, "INSERT INTO t (c) VALUES ('ab   ')").await,
        (0, vec![])
    );
    assert_eq!(
        warnings(&e, &s, "INSERT INTO t (v) VALUES ('ab   '), ('cd    ')").await,
        (
            2,
            vec![
                "Note 1265 Data truncated for column 'v' at row 1".to_string(),
                "Note 1265 Data truncated for column 'v' at row 2".to_string()
            ]
        )
    );
    run(&e, &s, "SET sql_mode = ''").await;
    // In the order the statement names its columns.
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT INTO t (v, c) VALUES ('abcd', 'abcde'), ('x', 'y'), ('ab  ', 'abcd')"
        )
        .await,
        (
            4,
            vec![
                "Warning 1265 Data truncated for column 'v' at row 1".to_string(),
                "Warning 1265 Data truncated for column 'c' at row 1".to_string(),
                "Note 1265 Data truncated for column 'v' at row 3".to_string(),
                "Warning 1265 Data truncated for column 'c' at row 3".to_string()
            ]
        )
    );
    // A binary string's spaces are data.
    assert_eq!(
        warnings(&e, &s, "INSERT INTO t (b, vb) VALUES ('ab   ', 'ab   ')").await,
        (
            2,
            vec![
                "Warning 1265 Data truncated for column 'b' at row 1".to_string(),
                "Warning 1265 Data truncated for column 'vb' at row 1".to_string()
            ]
        )
    );
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT INTO t (tt) VALUES (CONCAT(REPEAT('a', 255), '  '))"
        )
        .await,
        (
            1,
            vec!["Note 1265 Data truncated for column 'tt' at row 1".to_string()]
        )
    );
    run(&e, &s, "SET sql_mode = DEFAULT").await;
    assert_eq!(
        warnings(&e, &s, "INSERT IGNORE INTO t (v) VALUES ('abcdef')").await,
        (
            1,
            vec!["Warning 1265 Data truncated for column 'v' at row 1".to_string()]
        )
    );
    // The OK packet's info counts them too.
    let results = e
        .execute(
            "INSERT IGNORE INTO t (v) VALUES ('abcdef'), ('ghijkl')",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
    let QueryResult::Insert { info, .. } = &results[0] else {
        panic!("expected an insert result");
    };
    assert_eq!(info, "Records: 2  Duplicates: 0  Warnings: 2");
}

#[tokio::test]
async fn ignore_and_lenient_writes_raise_what_they_let_through() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE w (id INT PRIMARY KEY, a TINYINT NOT NULL DEFAULT 0, e ENUM('x','y'), CHECK (a < 100))",
    )
    .await;
    run(&e, &s, "INSERT INTO w VALUES (1, 1, 'x')").await;
    assert_eq!(
        warnings(&e, &s, "INSERT IGNORE INTO w VALUES (1, 2, 'x')").await,
        (
            1,
            vec!["Warning 1062 Duplicate entry '1' for key 'w.PRIMARY'".to_string()]
        )
    );
    let (count, shown) = warnings(&e, &s, "INSERT IGNORE INTO w VALUES (2, 1000, 'z')").await;
    assert_eq!(count, 3);
    assert_eq!(
        shown,
        [
            "Warning 1264 Out of range value for column 'a' at row 1",
            "Warning 1265 Data truncated for column 'e' at row 1",
            "Warning 3819 Check constraint 'w_chk_1' is violated."
        ]
    );
    assert_eq!(
        warnings(&e, &s, "INSERT IGNORE INTO w (id, a) VALUES (3, NULL)").await,
        (
            1,
            vec!["Warning 1048 Column 'a' cannot be null".to_string()]
        )
    );
    assert_eq!(
        warnings(&e, &s, "UPDATE IGNORE w SET id = 1 WHERE id = 3").await,
        (
            1,
            vec!["Warning 1062 Duplicate entry '1' for key 'w.PRIMARY'".to_string()]
        )
    );

    run(&e, &s, "CREATE TABLE n (i INT, f DOUBLE)").await;
    run(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT INTO n VALUES ('12x', '1.5y'), ('abc', 'x'), (1e20, 2)"
        )
        .await,
        (
            5,
            vec![
                "Warning 1265 Data truncated for column 'i' at row 1".to_string(),
                "Warning 1265 Data truncated for column 'f' at row 1".to_string(),
                "Warning 1366 Incorrect integer value: 'abc' for column 'i' at row 2".to_string(),
                "Warning 1265 Data truncated for column 'f' at row 2".to_string(),
                "Warning 1264 Out of range value for column 'i' at row 3".to_string()
            ]
        )
    );
    assert_eq!(
        run(&e, &s, "SELECT i, f FROM n").await,
        ["12 1.5", "0 0", "2147483647 2"]
    );
}

#[tokio::test]
async fn string_arithmetic_and_division_by_zero() {
    let (e, s) = engine().await;
    let (count, shown) = warnings(
        &e,
        &s,
        "SELECT '2024x' + 0, '' + 0, ' 12 ' + 0, '1e3' + 0, '-' + 0, 'abc' * 2",
    )
    .await;
    assert_eq!(count, 3);
    assert_eq!(
        shown,
        [
            "Warning 1292 Truncated incorrect DOUBLE value: '2024x'",
            "Warning 1292 Truncated incorrect DOUBLE value: '-'",
            "Warning 1292 Truncated incorrect DOUBLE value: 'abc'"
        ]
    );
    // 1365 only under ERROR_FOR_DIVISION_BY_ZERO (in the default
    // `sql_mode`), which strict writes fail on.
    run(&e, &s, "SET sql_mode = 'STRICT_TRANS_TABLES'").await;
    assert_eq!(warnings(&e, &s, "SELECT 1 / 0").await, (0, vec![]));
    run(&e, &s, "SET sql_mode = DEFAULT").await;
    let (count, shown) = warnings(&e, &s, "SELECT 1 / 0, 1 DIV 0, 1 % 0, MOD(1, 0)").await;
    assert_eq!(count, 4);
    assert!(shown.iter().all(|w| w == "Warning 1365 Division by 0"));
    run(&e, &s, "CREATE TABLE z (a INT)").await;
    assert_eq!(fails(&e, &s, "INSERT INTO z VALUES (1 / 0)").await, 1365);
    assert_eq!(
        warnings(&e, &s, "INSERT IGNORE INTO z VALUES (1 / 0)").await,
        (1, vec!["Warning 1365 Division by 0".to_string()])
    );
}

#[tokio::test]
async fn a_call_ends_with_its_last_statements_conditions() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE PROCEDURE p() BEGIN SELECT 1 + 'a'; SELECT DATE_ADD('9999-12-31', INTERVAL 1 DAY); END",
    )
    .await;
    run(
        &e,
        &s,
        "CREATE PROCEDURE p2() BEGIN SELECT DATE_ADD('9999-12-31', INTERVAL 1 DAY); SELECT 1; END",
    )
    .await;
    run(
        &e,
        &s,
        "CREATE PROCEDURE p4() BEGIN DECLARE x DATE; SET x = DATE_ADD('9999-12-31', INTERVAL 1 DAY); END",
    )
    .await;
    assert_eq!(
        warnings(&e, &s, "CALL p()").await,
        (1, vec![OVERFLOW.to_string()])
    );
    assert_eq!(warnings(&e, &s, "CALL p2()").await, (0, vec![]));
    // A local variable is stored strictly, as a column is.
    assert_eq!(fails(&e, &s, "CALL p4()").await, 1441);
}

/// A SHOW WARNINGS with comments or extra whitespace -- sqlcommenter's
/// `/* app */` in front, a comment after, a long one -- reads the area like
/// any other: it was cleared as for any statement, and listed nothing.
#[tokio::test]
async fn show_warnings_with_comments_reads_the_area() {
    let (e, s) = engine().await;
    let truncated = "Warning 1292 Truncated incorrect DOUBLE value: 'a'";
    let long = format!("/* {} */ SHOW WARNINGS", "x".repeat(300));
    for sql in [
        "/* app='shop',route='/cart' */ SHOW WARNINGS",
        "SHOW WARNINGS /* tail */",
        "SHOW /* mid */ WARNINGS",
        "-- note\nSHOW WARNINGS",
        "SHOW WARNINGS LIMIT 1   OFFSET\n  0",
        "SHOW\n\tWARNINGS\n",
        long.as_str(),
        // Read by the parser, not the recogniser.
        "SHOW `WARNINGS`",
    ] {
        run(&e, &s, "SELECT 'a' + 1").await;
        assert_eq!(run(&e, &s, sql).await, [truncated], "{sql:?}");
        // And it left the area for the next one.
        assert_eq!(run(&e, &s, "SHOW WARNINGS").await, [truncated], "{sql:?}");
    }
    run(&e, &s, "SELECT 'a' + 1").await;
    assert_eq!(run(&e, &s, "/* app */ SHOW COUNT(*) WARNINGS").await, ["1"]);
    assert!(run(&e, &s, "SHOW ERRORS /* x */").await.is_empty());
    assert_eq!(s.diagnostics().warning_count(), 1);
}

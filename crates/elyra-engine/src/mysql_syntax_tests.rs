//! Compound interval units, `--` that is not a comment, and what a bare name
//! in `ORDER BY`, `GROUP BY` and `HAVING` means when the select list has two
//! items by it. Every expected value is one MySQL 8.4.3 returned for the
//! same statement.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT, b INT, c INT)",
        "INSERT INTO t VALUES (1, 30, 3), (2, 20, 1), (3, 10, 2)",
        "CREATE TABLE u (a INT, c INT)",
        "INSERT INTO u VALUES (1, 300), (2, 100), (3, 200)",
        "CREATE TABLE g (id INT, a INT, c INT)",
        "INSERT INTO g VALUES (1, 1, 1), (2, 1, 2), (3, 2, 1)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

/// The rows of the last result of `sql`, each its values joined by a space.
async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut results = e.execute(sql, Privilege::Admin, s).await?;
    let Some(QueryResult::Rows(mut stream)) = results.pop() else {
        panic!("{sql}: no rows");
    };
    let mut out = Vec::new();
    loop {
        let batch = stream.next_batch(1024).await?;
        if batch.is_empty() {
            return Ok(out);
        }
        out.extend(batch.into_iter().map(|row| {
            row.iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(" ")
        }));
    }
}

async fn one(e: &Engine, s: &Session, sql: &str) -> String {
    let mut all = rows(e, s, sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
    assert_eq!(all.len(), 1, "{sql}");
    all.remove(0)
}

#[tokio::test]
async fn compound_interval_units_add_and_subtract() {
    let (e, s) = engine().await;
    for (sql, want) in [
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1:30' MINUTE_SECOND)",
            "2024-01-01 00:01:30",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1.5' SECOND_MICROSECOND)",
            "2024-01-01 00:00:01.500000",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1:2.5' MINUTE_MICROSECOND)",
            "2024-01-01 00:01:02.500000",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1:2:3.5' HOUR_MICROSECOND)",
            "2024-01-01 01:02:03.500000",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1:2:3' HOUR_SECOND)",
            "2024-01-01 01:02:03",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1:2' HOUR_MINUTE)",
            "2024-01-01 01:02:00",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1 1:2:3.5' DAY_MICROSECOND)",
            "2024-01-02 01:02:03.500000",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1 1:2:3' DAY_SECOND)",
            "2024-01-02 01:02:03",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1 1:2' DAY_MINUTE)",
            "2024-01-02 01:02:00",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1 1' DAY_HOUR)",
            "2024-01-02 01:00:00",
        ),
        (
            "SELECT DATE_ADD('2024-01-01 00:00:00', INTERVAL '1-2' YEAR_MONTH)",
            "2025-03-01 00:00:00",
        ),
        // A date stays a date for YEAR_MONTH only.
        (
            "SELECT DATE_SUB('2024-01-01', INTERVAL '1-2' YEAR_MONTH)",
            "2022-11-01",
        ),
        (
            "SELECT DATE_SUB('2024-01-01', INTERVAL '1 1' DAY_HOUR)",
            "2023-12-30 23:00:00",
        ),
        (
            "SELECT '2024-01-01' + INTERVAL '1:30' MINUTE_SECOND",
            "2024-01-01 00:01:30",
        ),
        (
            "SELECT '2024-01-01' - INTERVAL '1:30' MINUTE_SECOND",
            "2023-12-31 23:58:30",
        ),
        (
            "SELECT INTERVAL '1:30' minute_second + '2024-01-01'",
            "2024-01-01 00:01:30",
        ),
        (
            "SELECT DATE('2024-01-01') + INTERVAL '1 1' DAY_HOUR",
            "2024-01-02 01:00:00",
        ),
        (
            "SELECT DATE_SUB('2024-03-31', INTERVAL '0-1' YEAR_MONTH)",
            "2024-02-29",
        ),
        (
            "SELECT DATE_ADD(20240101, INTERVAL '1 1' DAY_HOUR)",
            "2024-01-02 01:00:00",
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
    }
}

#[tokio::test]
async fn compound_interval_values_are_read_as_mysql_reads_them() {
    let (e, s) = engine().await;
    let add =
        |value: &str, unit: &str| format!("SELECT DATE_ADD('2024-01-01', INTERVAL {value} {unit})");
    for (value, unit, want) in [
        // Fewer numbers than fields fill the last ones.
        ("'5'", "MINUTE_SECOND", "2024-01-01 00:00:05"),
        ("'1'", "YEAR_MONTH", "2024-02-01"),
        // A sign before the first number, after white space.
        ("'-1:30'", "MINUTE_SECOND", "2023-12-31 23:58:30"),
        ("' -1:30'", "MINUTE_SECOND", "2023-12-31 23:58:30"),
        ("'- 1:30'", "MINUTE_SECOND", "2023-12-31 23:58:30"),
        ("'1:-30'", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("'-1-2'", "YEAR_MONTH", "2022-11-01"),
        // Any non-digit separates.
        ("'1/30'", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("'1 30'", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("'1x30'", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("'1::30'", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("'a1:30abc'", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("'1:abc'", "MINUTE_SECOND", "2024-01-01 00:00:01"),
        ("''", "MINUTE_SECOND", "2024-01-01 00:00:00"),
        ("'1T2'", "DAY_HOUR", "2024-01-02 02:00:00"),
        // Fields are not limited to their clock range.
        ("'1:90'", "MINUTE_SECOND", "2024-01-01 00:02:30"),
        ("'1-13'", "YEAR_MONTH", "2026-02-01"),
        // A number is read as its text.
        ("1.30", "MINUTE_SECOND", "2024-01-01 00:01:30"),
        ("130", "MINUTE_SECOND", "2024-01-01 00:02:10"),
        ("-1.30", "MINUTE_SECOND", "2023-12-31 23:58:30"),
        ("1.5", "HOUR_MINUTE", "2024-01-01 01:05:00"),
        ("1 + 1", "DAY_HOUR", "2024-01-01 02:00:00"),
        // A microsecond field is a fraction of six digits.
        ("'5'", "SECOND_MICROSECOND", "2024-01-01 00:00:00.500000"),
        (
            "'1.000005'",
            "SECOND_MICROSECOND",
            "2024-01-01 00:00:01.000005",
        ),
        (
            "'1.1234567'",
            "SECOND_MICROSECOND",
            "2024-01-01 00:00:02.234567",
        ),
        ("'1 2'", "DAY_MICROSECOND", "2024-01-01 00:00:01.200000"),
        ("'1 2:3:4'", "DAY_MICROSECOND", "2024-01-01 01:02:03.400000"),
        // Too many numbers, or one too large, is NULL.
        ("'1:2:3'", "MINUTE_SECOND", "NULL"),
        ("'1 2 3'", "DAY_HOUR", "NULL"),
        ("'1 2:3:4.5'", "DAY_SECOND", "NULL"),
        ("'99999999999999999999:1'", "MINUTE_SECOND", "NULL"),
        ("'9999-1'", "YEAR_MONTH", "NULL"),
        ("NULL", "MINUTE_SECOND", "NULL"),
        ("NULL", "DAY", "NULL"),
    ] {
        let sql = add(value, unit);
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
    }
}

#[tokio::test]
async fn extract_takes_compound_units() {
    let (e, s) = engine().await;
    for (unit, from, want) in [
        ("MINUTE_SECOND", "'2024-01-01 12:34:56'", "3456"),
        (
            "SECOND_MICROSECOND",
            "'2024-01-01 12:34:56.789'",
            "56789000",
        ),
        (
            "MINUTE_MICROSECOND",
            "'2024-01-01 12:34:56.789'",
            "3456789000",
        ),
        (
            "HOUR_MICROSECOND",
            "'2024-01-01 12:34:56.789'",
            "123456789000",
        ),
        ("HOUR_SECOND", "'2024-01-01 12:34:56'", "123456"),
        ("HOUR_MINUTE", "'2024-01-01 12:34:56'", "1234"),
        // Text with a date and a time keeps its day of the month...
        (
            "DAY_MICROSECOND",
            "'2024-01-05 12:34:56.789'",
            "5123456789000",
        ),
        ("DAY_SECOND", "'2024-01-05 12:34:56'", "5123456"),
        ("DAY_MINUTE", "'2024-01-05 12:34:56'", "51234"),
        ("DAY_HOUR", "'2024-01-05 12:34:56'", "512"),
        ("DAY_MINUTE", "20240105123456", "51234"),
        // ... a DATETIME, a DATE and a TIME do not.
        ("DAY_HOUR", "CAST('2024-01-05 12:34:56' AS DATETIME)", "12"),
        ("DAY_HOUR", "DATE '2024-03-05'", "0"),
        ("HOUR_SECOND", "TIME '-12:34:56'", "-123456"),
        ("DAY_HOUR", "TIME '-38:34:56'", "-38"),
        ("DAY_MICROSECOND", "TIME '838:59:59'", "8385959000000"),
        ("MINUTE_MICROSECOND", "TIME '-00:00:01.5'", "-1500000"),
        ("DAY_HOUR", "'1 12:34:56'", "36"),
        ("DAY_MINUTE", "123456", "1234"),
        ("YEAR_MONTH", "'2024-01-05 12:34:56'", "202401"),
        ("YEAR_MONTH", "DATE '2024-03-05'", "202403"),
        ("year_month", "20240105", "202401"),
        ("HOUR_MINUTE", "NULL", "NULL"),
    ] {
        let sql = format!("SELECT EXTRACT({unit} FROM {from})");
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
    }
}

#[tokio::test]
async fn interval_units_mysql_does_not_have_are_refused() {
    let (e, s) = engine().await;
    for sql in [
        "SELECT DATE_ADD('2024-01-01', INTERVAL 1 CENTURY)",
        "SELECT DATE_ADD('2024-01-01', INTERVAL 1)",
        "SELECT DATE_ADD('2024-01-01', INTERVAL '1' HOUR TO MINUTE)",
        "SELECT EXTRACT(FOO FROM '2024-01-05')",
    ] {
        let err = rows(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), 1064, "{sql}: {err}");
    }
}

#[tokio::test]
async fn a_view_keeps_its_compound_unit() {
    let (e, s) = engine().await;
    e.execute(
        "CREATE VIEW vi AS SELECT DATE_ADD('2024-01-01', INTERVAL '1:30' MINUTE_SECOND) AS d, \
         EXTRACT(DAY_HOUR FROM '2024-01-05 12:00:00') AS x",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap();
    assert_eq!(
        one(&e, &s, "SELECT d, x FROM vi").await,
        "2024-01-01 00:01:30 512"
    );
}

#[tokio::test]
async fn double_minus_is_a_comment_only_before_space_or_control() {
    let (e, s) = engine().await;
    for (sql, want) in [
        ("SELECT 1--1", "2"),
        ("SELECT 1 -- 1\n", "1"),
        ("SELECT 1---1", "0"),
        ("SELECT 1--\t1\n", "1"),
        ("SELECT 1--\u{b}1\n", "1"),
        ("SELECT 1--\u{7f}1\n", "1"),
        ("SELECT 2--", "2"),
        ("SELECT 5--2 AS x", "7"),
        ("SELECT 1--+1", "2"),
        ("SELECT 3--+--2", "5"),
        ("SELECT 1/*c*/--1", "2"),
        ("SELECT 1/*--*/-1", "0"),
        // Literals and quoted names keep their `--`.
        (
            "SELECT '1--1', `a--b` FROM (SELECT 1 AS `a--b`) x",
            "1--1 1",
        ),
        ("SELECT \"a--b\"", "a--b"),
        // A version comment that runs is code.
        ("SELECT 1 /*! --1 */", "2"),
        ("SELECT 1 /*!80000 --1 */", "2"),
        ("SELECT c--1 FROM t WHERE a = 1", "4"),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql:?}");
    }
}

#[tokio::test]
async fn double_minus_in_several_statements_and_placeholders() {
    let (e, s) = engine().await;
    let results = e
        .execute(
            "SELECT 1--1; SELECT 1 -- ; SELECT 9\n; SELECT 3--1",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
    let mut values = Vec::new();
    for result in results {
        let QueryResult::Rows(mut stream) = result else {
            continue;
        };
        for row in stream.next_batch(16).await.unwrap() {
            values.push(row[0].to_wire_string().unwrap());
        }
    }
    assert_eq!(values, ["2", "1", "4"]);
    // `?--?` has two markers; `? -- ?` has one.
    assert_eq!(crate::params::count_placeholders("SELECT ?--?"), 2);
    assert_eq!(crate::params::count_placeholders("SELECT ? -- ?"), 1);
    assert_eq!(crate::params::count_placeholders("SELECT '?--?', ?"), 1);
    e.execute("PREPARE p FROM 'SELECT ?--?'", Privilege::Admin, &s)
        .await
        .unwrap();
    e.execute("SET @a = 5, @b = 2", Privilege::Admin, &s)
        .await
        .unwrap();
    assert_eq!(one(&e, &s, "EXECUTE p USING @a, @b").await, "7");
}

#[test]
fn separating_double_minus_leaves_comments_and_literals() {
    use crate::sqllex::separate_double_minus as sep;
    assert_eq!(sep("SELECT 1--1").as_deref(), Some("SELECT 1- -1"));
    assert_eq!(sep("SELECT 1---1").as_deref(), Some("SELECT 1- - -1"));
    assert_eq!(sep("SELECT 1 -- 1"), None);
    assert_eq!(sep("SELECT '--x', `--y`, \"--z\" # --w"), None);
    assert_eq!(sep("SELECT 1 /* a--b */"), None);
    assert_eq!(sep("SELECT 1--"), None);
    assert_eq!(
        sep("SELECT 'a\\'--', 1--1 -- x--y").as_deref(),
        Some("SELECT 'a\\'--', 1- -1 -- x--y")
    );
}

#[tokio::test]
async fn a_bare_name_is_the_select_list_item_mysql_takes() {
    let (e, s) = engine().await;
    for (sql, want) in [
        // A literal named `c` is taken before the column, and a constant
        // leaves the rows as they are read.
        ("SELECT 'c', c FROM t ORDER BY c", vec!["c 3", "c 1", "c 2"]),
        (
            "SELECT 'c', c FROM t ORDER BY c DESC",
            vec!["c 3", "c 1", "c 2"],
        ),
        ("SELECT c, 'c' FROM t ORDER BY c", vec!["3 c", "1 c", "2 c"]),
        (
            "SELECT 1 AS c, c FROM t ORDER BY c",
            vec!["1 3", "1 1", "1 2"],
        ),
        (
            "SELECT 2 AS c, a FROM t ORDER BY c DESC",
            vec!["2 1", "2 2", "2 3"],
        ),
        (
            "SELECT 'b', b, c FROM t ORDER BY b",
            vec!["b 30 3", "b 20 1", "b 10 2"],
        ),
        (
            "SELECT a+0 AS c, c FROM t ORDER BY c DESC",
            vec!["3 2", "2 1", "1 3"],
        ),
        // The same column twice is one.
        ("SELECT c, c FROM t ORDER BY c", vec!["1 1", "2 2", "3 3"]),
        (
            "SELECT t.c, c FROM t ORDER BY c DESC",
            vec!["3 3", "2 2", "1 1"],
        ),
        (
            "SELECT a AS c, a AS c FROM t ORDER BY c DESC",
            vec!["3 3", "2 2", "1 1"],
        ),
        // An expression is named by its text, not `c`.
        ("SELECT c+0, c FROM t ORDER BY c", vec!["1 1", "2 2", "3 3"]),
        // Inside an expression the name is the table's column.
        (
            "SELECT 'c', c FROM t ORDER BY c + 0",
            vec!["c 1", "c 2", "c 3"],
        ),
        (
            "SELECT 'c', c FROM t ORDER BY -c",
            vec!["c 3", "c 2", "c 1"],
        ),
        (
            "SELECT 'c', c FROM t ORDER BY t.c",
            vec!["c 1", "c 2", "c 3"],
        ),
        (
            "SELECT 'c', t.c FROM t JOIN u ON t.a = u.a ORDER BY c",
            vec!["c 3", "c 1", "c 2"],
        ),
        // GROUP BY takes the table's column.
        (
            "SELECT 'c', c, COUNT(*) FROM g GROUP BY c ORDER BY 2",
            vec!["c 1 2", "c 2 1"],
        ),
        (
            "SELECT 'c', c FROM g AS x GROUP BY c ORDER BY 2",
            vec!["c 1", "c 2"],
        ),
        // HAVING takes the select list's item.
        ("SELECT 'c', c FROM t HAVING c > 1", vec![]),
        ("SELECT 'c', a, c FROM t HAVING c > 1", vec![]),
        ("SELECT c, c FROM t HAVING c > 1", vec!["3 3", "2 2"]),
    ] {
        let got = rows(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
        assert_eq!(got, want, "{sql}");
    }
}

#[tokio::test]
async fn two_different_columns_by_one_name_are_1052() {
    let (e, s) = engine().await;
    for (sql, message) in [
        (
            "SELECT a AS c, c FROM t ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT c, a AS c FROM t ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT b AS c, a AS c FROM t ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT a, b AS a FROM t ORDER BY a",
            "Column 'a' in order clause is ambiguous",
        ),
        (
            "SELECT t.c, u.c FROM t JOIN u ON t.a = u.a ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT g.c AS x, h.c AS y FROM g JOIN g AS h ON g.id = h.id ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT a AS c, c FROM t GROUP BY c",
            "Column 'c' in group statement is ambiguous",
        ),
        (
            "SELECT b AS c, a AS c FROM t GROUP BY c",
            "Column 'c' in group statement is ambiguous",
        ),
        (
            "SELECT a AS c, c FROM t HAVING c > 1",
            "Column 'c' in having clause is ambiguous",
        ),
        (
            "SELECT b AS c, a AS c FROM t HAVING c > 1",
            "Column 'c' in having clause is ambiguous",
        ),
        (
            "SELECT 'c', c FROM t UNION SELECT 'd', 9 ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT c, c FROM t UNION SELECT 1, 2 ORDER BY c",
            "Column 'c' in order clause is ambiguous",
        ),
    ] {
        let err = rows(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), 1052, "{sql}: {err}");
        assert_eq!(err.to_string(), message, "{sql}");
    }
    // A UNION whose columns differ in name sorts by the one named.
    assert_eq!(
        rows(&e, &s, "SELECT c, a FROM g UNION SELECT 1, 2 ORDER BY c")
            .await
            .unwrap(),
        ["1 1", "1 2", "2 1"]
    );
}

/// `GROUP BY name` (and a name inside a `GROUP BY` or `ORDER BY`
/// expression), where the select list has more than one item by the name,
/// read against the FROM's columns as MySQL reads it: the one relation's
/// column with the name even when no item is that column, the select list's
/// item when no relation or two have one. MySQL warns 1052 where the column
/// wins over the item; the results are its, measured against MySQL 8.4.3.
#[tokio::test]
async fn group_by_a_name_reads_the_from_columns() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE v (a INT, d INT)",
        "INSERT INTO v VALUES (1, 7), (2, 7), (3, 8)",
        // `GROUP BY c + 0` with `c + 1` selected is 1055 with
        // ONLY_FULL_GROUP_BY; these were measured without it.
        "SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    for (sql, want) in [
        (
            "SELECT 'c', c + 1 AS c, COUNT(*) FROM g GROUP BY c ORDER BY 2",
            vec!["c 2 2", "c 3 1"],
        ),
        (
            "SELECT 'c', c + 1 AS c, COUNT(*) FROM g AS x GROUP BY c ORDER BY 2",
            vec!["c 2 2", "c 3 1"],
        ),
        (
            "WITH w AS (SELECT a, c FROM g) \
             SELECT 'c', c + 1 AS c, COUNT(*) FROM w GROUP BY c ORDER BY 2",
            vec!["c 2 2", "c 3 1"],
        ),
        (
            "SELECT 'c', c + 1 AS c, COUNT(*) FROM (SELECT a, c FROM g) d GROUP BY c ORDER BY 2",
            vec!["c 2 2", "c 3 1"],
        ),
        (
            "SELECT 'c', c + 1 AS c, COUNT(*) FROM g GROUP BY c + 0 ORDER BY 2",
            vec!["c 2 2", "c 3 1"],
        ),
        // In a join, the one table with the column.
        (
            "SELECT 'x' AS d, d + 1 AS d, COUNT(*) FROM t JOIN v ON t.a = v.a \
             GROUP BY d ORDER BY 2",
            vec!["x 8 2", "x 9 1"],
        ),
        // Two tables have it: the item, here a constant -- one group.
        (
            "SELECT 'c', t.c, COUNT(*) FROM t JOIN u ON t.a = u.a GROUP BY c",
            vec!["c 3 3"],
        ),
        (
            "SELECT 'c', t.c + 1 AS c, COUNT(*) FROM t JOIN u ON t.a = u.a GROUP BY c",
            vec!["c 4 3"],
        ),
        // No table has it: the first item that is not a column.
        (
            "SELECT 'k' AS k, a AS k, COUNT(*) FROM g GROUP BY k",
            vec!["k 1 3"],
        ),
        (
            "SELECT a + 1 AS k, 'k' AS k, COUNT(*) FROM g GROUP BY k ORDER BY 1",
            vec!["2 k 2", "3 k 1"],
        ),
        // Inside an ORDER BY expression: the table's column, else the item.
        (
            "SELECT 'c', c + 1 AS c FROM t ORDER BY c + 0",
            vec!["c 2", "c 3", "c 4"],
        ),
        (
            "SELECT 'c', t.c + 1 AS c FROM t JOIN v ON t.a = v.a ORDER BY c + 0",
            vec!["c 2", "c 3", "c 4"],
        ),
        (
            "SELECT 'k', b + 1 AS k FROM t ORDER BY k + 0",
            vec!["k 31", "k 21", "k 11"],
        ),
    ] {
        let got = rows(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
        assert_eq!(got, want, "{sql}");
    }
    for (sql, message) in [
        (
            "SELECT 'c', t.c + 1 AS c FROM t JOIN u ON t.a = u.a ORDER BY c + 0",
            "Column 'c' in order clause is ambiguous",
        ),
        (
            "SELECT 'c', t.c + 1 AS c, COUNT(*) FROM t JOIN u ON t.a = u.a GROUP BY c + 0",
            "Column 'c' in group statement is ambiguous",
        ),
        (
            "SELECT t.c, u.c, COUNT(*) FROM t JOIN u ON t.a = u.a GROUP BY c",
            "Column 'c' in group statement is ambiguous",
        ),
    ] {
        let err = rows(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), 1052, "{sql}: {err}");
        assert_eq!(err.to_string(), message, "{sql}");
    }
}

#[tokio::test]
async fn a_prepared_plan_resolves_names_and_keeps_double_minus() {
    let (e, s) = engine().await;
    let plan = e
        .prepare_plan("SELECT 'c', c FROM t WHERE a > ?1 ORDER BY c", 1, &s)
        .expect("a plan");
    let results = e
        .execute_plan(&plan, &["0"], Privilege::Admin, "", &s)
        .await
        .expect("the plan runs")
        .unwrap();
    let Some(QueryResult::Rows(mut stream)) = results.into_iter().last() else {
        panic!("no rows");
    };
    let got: Vec<String> = stream
        .next_batch(16)
        .await
        .unwrap()
        .iter()
        .map(|row| row[1].to_wire_string().unwrap())
        .collect();
    assert_eq!(got, ["3", "1", "2"]);
    // A text with a `--` that is not a comment keeps the text path, which
    // separates it.
    assert!(e.prepare_plan("SELECT ?1--?2", 2, &s).is_none());
}

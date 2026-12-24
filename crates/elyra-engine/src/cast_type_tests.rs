//! `CAST(x AS type)` and `CONVERT(x, type)`: the types MySQL has, and those
//! only stored definitions may have.
//! What MySQL 8.4.3 returned for the same statements, but for the last tests.

use super::measured::check;

const SETUP: &[&str] = &[
    "CREATE TABLE ct (id INT PRIMARY KEY, s VARCHAR(20), d DATETIME(3), n DECIMAL(8,3))",
    "INSERT INTO ct VALUES (1,'12.345','2024-01-02 03:04:05.678',1234.567),(2,'abc',NULL,-5.5),(3,NULL,'2024-02-03 00:00:00',0);",
];

/// `CONVERT(x, DECIMAL(5,2))` was 1305.
#[tokio::test(flavor = "multi_thread")]
async fn convert_takes_a_type_with_a_length() {
    check(SETUP, &[
        ("SELECT id, CONVERT(s, DECIMAL(5,2)), CONVERT(n, SIGNED), CONVERT(n, CHAR(3)) FROM ct", "1,12.35,1235,123 2,0.00,-6,-5. 3,NULL,0,0.0"),
        ("SELECT id, CONVERT(d, DATETIME(1)) = '2024-01-02 03:04:05.7', CONVERT(d, TIME(2)) = '03:04:05.68', CONVERT(d, DATE) FROM ct", "1,1,1,2024-01-02 2,NULL,NULL,NULL 3,0,0,2024-02-03"),
        ("SELECT id, CONVERT(s, CHAR(3)), CONVERT(n, BINARY(4)), CONVERT(s, NCHAR(2)), CONVERT(s, NATIONAL CHAR(2)) FROM ct", "1,12.,1234,12,12 2,abc,-5.5,ab,ab 3,NULL,0.00,NULL,NULL"),
        ("SELECT CAST('abc' AS NCHAR(2)), CAST('abc' AS NATIONAL CHARACTER(2)), CONVERT('abc' USING latin1)", "ab,ab,abc"),
        ("SELECT CONVERT('abc', CHAR(2) CHARACTER SET latin1), CONVERT('abc', CHAR CHARSET utf8mb4)", "ab,abc"),
        ("SELECT SUM(CONVERT(n, DECIMAL(10,1))) FROM ct", "1229.1"),
        ("SELECT id FROM ct WHERE CONVERT(n, DECIMAL(8,1)) = 1234.6", "1"),
    ]).await;
}

/// A client's text with another type is MySQL's 1064, whatever it defines,
/// also in `PREPARE`.
#[tokio::test(flavor = "multi_thread")]
async fn other_types_are_refused() {
    use super::{measured::answer, Engine};
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for (sql, near) in [
        ("SELECT CAST('5' AS INT)", "INT)"),
        ("SELECT CONVERT('5', BIGINT)", "BIGINT)"),
        ("SELECT '5'::int", "::int"),
        ("CREATE VIEW v AS SELECT CAST(1 AS TEXT) t", "TEXT) t"),
        (
            "CREATE TABLE t (a INT, b INT AS (CAST(a AS INT)))",
            "INT)))",
        ),
        ("CREATE PROCEDURE p() SELECT CAST(1 AS NUMERIC)", "NUMERIC)"),
        ("PREPARE p FROM 'SELECT CAST(? AS TIMESTAMP)'", "TIMESTAMP)"),
    ] {
        let got = answer(&e, &s, sql).await;
        let want = format!("near '{near}' at line 1");
        assert!(
            got.starts_with("!1064 ") && got.ends_with(&want),
            "{sql}: {got}"
        );
    }
}

/// Definitions stored before the types were checked work as they did, and
/// are shown with a type that can be given again.
#[tokio::test(flavor = "multi_thread")]
async fn stored_definitions_keep_their_types() {
    use super::{measured::answer, Engine, Privilege};
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE o (id INT PRIMARY KEY, s VARCHAR(10), f INT AS (CAST(s AS INT)) STORED, \
         d INT DEFAULT (CAST('7' AS BIGINT)), CHECK (CAST(s AS INTEGER) < 100))",
        "CREATE VIEW v AS SELECT id, s::int i, CAST(s AS NUMERIC(6,2)) n FROM o",
        "CREATE FUNCTION f(x VARCHAR(10)) RETURNS INT DETERMINISTIC RETURN CAST(x AS INT) + 1",
        "CREATE PROCEDURE p() BEGIN PREPARE q FROM 'SELECT CAST(5 AS INT) INTO @p'; EXECUTE q; END",
        "CREATE TRIGGER t BEFORE INSERT ON o FOR EACH ROW \
         SET NEW.s = CAST(CAST(NEW.s AS INT) + 1 AS TEXT)",
    ] {
        // Past the check of a client's text, as an older version created it.
        e.execute_as(sql, Privilege::Admin, "root", &s)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }
    for (sql, want) in [
        ("INSERT INTO o (id, s) VALUES (1, '5'), (2, '12')", ""),
        ("SELECT * FROM o", "1,6,6,7 2,13,13,7"),
        ("SELECT * FROM v", "1,6,6.00 2,13,13.00"),
        ("SELECT f('41')", "42"),
        (
            "INSERT INTO o (id, s) VALUES (3, '200')",
            "!3819 Check constraint 'o_chk_1' is violated.",
        ),
        ("CALL p()", ""),
        ("SELECT @p", "5"),
        (
            "SELECT VIEW_DEFINITION FROM information_schema.views WHERE TABLE_NAME = 'v'",
            "SELECT id, CAST(s AS SIGNED) AS i, CAST(s AS DECIMAL(6,2)) AS n FROM o",
        ),
    ] {
        assert_eq!(answer(&e, &s, sql).await, want, "{sql}");
    }
    for sql in [
        "SHOW CREATE TABLE o",
        "SHOW CREATE VIEW v",
        "SHOW CREATE FUNCTION f",
        "SHOW CREATE TRIGGER t",
    ] {
        let shown = answer(&e, &s, sql).await;
        assert!(shown.contains(" AS SIGNED)"), "{shown}");
        assert_eq!(super::casttype::check(&shown), Ok(()), "{shown}");
    }
}

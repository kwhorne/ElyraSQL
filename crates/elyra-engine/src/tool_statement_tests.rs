//! Statements that clients and tools send, and what ends a transaction. Every
//! expected answer is MySQL 8.4's.

use super::recorded::check;

/// `AND CHAIN` starts the next transaction; it was ignored, so that what
/// followed was committed by itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_chained_transaction() {
    check(&[
        ("CREATE TABLE t (a INT)", "ok 0"),
        ("START TRANSACTION", "ok 0"),
        ("INSERT INTO t VALUES (1)", "ok 1"),
        ("COMMIT AND CHAIN", "ok 0"),
        ("INSERT INTO t VALUES (2)", "ok 1"),
        ("ROLLBACK AND CHAIN", "ok 0"),
        ("INSERT INTO t VALUES (3)", "ok 1"),
        ("ROLLBACK", "ok 0"),
        ("SELECT a FROM t ORDER BY a", "1"),
        ("COMMIT AND NO CHAIN NO RELEASE", "ok 0"),
        ("INSERT INTO t VALUES (4)", "ok 1"),
        ("ROLLBACK WORK AND NO CHAIN", "ok 0"),
        ("SELECT a FROM t ORDER BY a", "1 4"),
        // With the access mode of the one before.
        ("START TRANSACTION READ ONLY", "ok 0"),
        ("COMMIT AND CHAIN", "ok 0"),
        ("INSERT INTO t VALUES (5)", "error 1792"),
        ("ROLLBACK", "ok 0"),
        // With none open.
        ("COMMIT AND CHAIN", "ok 0"),
        ("INSERT INTO t VALUES (6)", "ok 1"),
        ("ROLLBACK", "ok 0"),
        ("SELECT a FROM t ORDER BY a", "1 4"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_tools_ask() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, ab INT)", "ok 0"),
        ("DESC t a", "a,int,YES,,NULL,"),
        ("DESCRIBE t 'a%'", "a,int,YES,,NULL, ab,int,YES,,NULL,"),
        ("EXPLAIN t id", "id,int,NO,PRI,NULL,"),
        ("DESC t nope", ""),
        ("EXPLAIN FORMAT=NOPE SELECT 1", "error 1791"),
        ("SHOW DATABASES LIKE 'ely%'", "elyra"),
        ("SHOW SCHEMAS LIKE 'nope%'", ""),
        ("SHOW DATABASES WHERE `Database` = 'elyra'", "elyra"),
        ("SHOW COLLATION WHERE Charset = 'nope'", ""),
        (
            "SHOW CHARACTER SET LIKE 'utf8mb4'",
            "utf8mb4,UTF-8 Unicode,utf8mb4_0900_ai_ci,4",
        ),
        ("SHOW CHARSET LIKE 'nope'", ""),
        ("SHOW PROFILES", ""),
        ("SHOW OPEN TABLES LIKE 'nope'", ""),
        ("SHOW ENGINES LIKE 'x'", "error 1064"),
        ("SET CHARACTER SET utf8mb4", "ok 0"),
        ("SET CHARSET 'utf8mb4'", "ok 0"),
        ("SET NAMES utf8mb4 COLLATE utf8mb4_bin", "ok 0"),
        ("SET NAMES nope", "error 1115"),
        ("SET NAMES utf8mb4 COLLATE latin1_bin", "error 1253"),
        ("SET NAMES utf8mb4 COLLATE nope_bin", "error 1273"),
        ("SET NAMES DEFAULT", "ok 0"),
        ("FLUSH STATUS", "ok 0"),
        ("FLUSH LOCAL PRIVILEGES, STATUS", "ok 0"),
        ("FLUSH SLOW LOGS", "ok 0"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn joined_strings_ampersands_and_pipes() {
    check(&[
        (
            "SELECT 'a' 'b', CONCAT('a' 'b'  'c', 'd'), \"x\" \"y\"",
            "ab,abcd,xy",
        ),
        ("SELECT 1 && 0, 1 && 1, NULL && 1", "0,1,NULL"),
        ("SELECT 1 || 0 && 0", "1"),
        (
            "CREATE TABLE t (a INT, b INT, CHECK (a = 1 || b = 2))",
            "ok 0",
        ),
        ("INSERT INTO t VALUES (1, 1), (2, 2), (1, 2)", "ok 3"),
        ("INSERT INTO t VALUES (2, 1)", "error 3819"),
        (
            "SELECT a, b FROM t WHERE a = 2 || b = 1 ORDER BY a",
            "1,1 2,2",
        ),
        (
            "SELECT a, b FROM t WHERE a = 2 || b = 2 && a = 1 ORDER BY a",
            "1,2 2,2",
        ),
        (
            "SELECT 1 = 2 || 1, 0 || 2 > 1, NOT 1 || 1, 1 || 0 XOR 1, '||'",
            "1,1,1,1,||",
        ),
        ("SET @v = 1 = 2 || 1", "ok 0"),
        ("SELECT @v", "1"),
        (
            "CREATE VIEW v AS SELECT a, b FROM t WHERE a = 2 || b = 1",
            "ok 0",
        ),
        ("SELECT COUNT(*) FROM v", "2"),
        ("DELETE FROM t WHERE a = 2 || b = 1", "ok 2"),
        ("SET sql_mode = 'PIPES_AS_CONCAT'", "ok 0"),
        (
            "SELECT 'a' || 'b' = 'ab', 1 + 2 || 3, CONCAT('a' || 'b', 'c')",
            "1,24,abc",
        ),
        ("SELECT 1 WHERE 1 = 1 && 'a' = 'a'", "1"),
        ("SELECT 1 &&& 1", "error 1064"),
    ])
    .await;
}

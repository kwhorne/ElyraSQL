//! `TABLE t`, `VALUES ROW(...)`, `REPLACE ... SET` and what a value of a list or
//! an assignment may name. Every expected answer is MySQL 8.4.3's.

use super::recorded::check;

/// `TABLE t` is `SELECT * FROM t`.
#[tokio::test(flavor = "multi_thread")]
async fn table_is_a_query() {
    check(&[
        (
            "CREATE TABLE t (id INT PRIMARY KEY, s VARCHAR(5), d DECIMAL(5,2) DEFAULT 1.50)",
            "ok 0",
        ),
        (
            "CREATE TABLE u (id INT PRIMARY KEY, s VARCHAR(5), d DECIMAL(5,2) DEFAULT 2.50)",
            "ok 0",
        ),
        (
            "INSERT INTO t VALUES (1,'a',1),(2,NULL,DEFAULT),(3,'c',DEFAULT)",
            "ok 3",
        ),
        ("TABLE t ORDER BY id DESC LIMIT 2", "3,c,1.50 2,NULL,1.50"),
        ("TABLE t ORDER BY id LIMIT 1 OFFSET 1", "2,NULL,1.50"),
        (
            "SELECT x.id, y FROM (TABLE t) AS x (id, y, z) ORDER BY id",
            "1,a 2,NULL 3,c",
        ),
        (
            "SELECT id FROM t WHERE id IN (SELECT id FROM (TABLE t) q) ORDER BY id",
            "1 2 3",
        ),
        (
            "TABLE t UNION TABLE t ORDER BY id",
            "1,a,1.00 2,NULL,1.50 3,c,1.50",
        ),
        (
            "SELECT 0, 'z', 0 UNION ALL TABLE t ORDER BY 1 LIMIT 2",
            "0,z,0.00 1,a,1.00",
        ),
        (
            "WITH c AS (TABLE t) TABLE c ORDER BY id LIMIT 1",
            "1,a,1.00",
        ),
        ("INSERT INTO u TABLE t", "ok 3"),
        ("REPLACE INTO u TABLE t", "ok 3"),
        (
            "INSERT INTO u TABLE t ON DUPLICATE KEY UPDATE s = 'dup'",
            "ok 6",
        ),
        ("TABLE u ORDER BY id", "1,dup,1.00 2,dup,1.50 3,dup,1.50"),
        ("CREATE TABLE w TABLE t", "ok 3"),
        ("CREATE TABLE x AS TABLE t ORDER BY id LIMIT 1", "ok 1"),
        ("TABLE x", "1,a,1.00"),
        ("CREATE VIEW v AS TABLE t", "ok 0"),
        ("SELECT COUNT(*) FROM v", "3"),
        ("TABLE v ORDER BY id LIMIT 1", "1,a,1.00"),
        ("TABLE t ORDER BY id LIMIT 1 INTO @a, @b, @c", "ok 1"),
        ("SELECT @a, @b, @c", "1,a,1.00"),
        ("TABLE t WHERE id = 1", "error 1064"),
        ("TABLE t x", "error 1064"),
        ("TABLE t, u", "error 1064"),
        ("TABLE nosuch", "error 1146"),
        ("SELECT id FROM t UNION TABLE t", "error 1222"),
        ("PREPARE s FROM 'TABLE t ORDER BY id LIMIT ?'", "ok 0"),
        ("SET @n = 1", "ok 0"),
        ("EXECUTE s USING @n", "1,a,1.00"),
    ])
    .await;
}

/// `VALUES ROW(...)` is a query with the columns `column_0`, `column_1`, ...
#[tokio::test(flavor = "multi_thread")]
async fn values_is_a_query() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, s VARCHAR(5))", "ok 0"),
        ("INSERT INTO t VALUES (1,'a'),(3,'c')", "ok 2"),
        ("VALUES ROW(1, 'a'), ROW(2, NULL)", "1,a 2,NULL"),
        ("SELECT column_1, column_0 FROM (VALUES ROW(3,'c'), ROW(1,'a')) d ORDER BY column_0", "a,1 c,3"),
        ("SELECT x + 1, y FROM (VALUES ROW(3,'c'), ROW(1,'a')) AS d (x, y) ORDER BY x", "2,a 4,c"),
        ("SELECT x FROM (VALUES ROW(1,2)) AS d (x)", "error 1353"),
        ("SELECT id FROM t WHERE id IN (VALUES ROW(1), ROW(9)) ORDER BY id", "1"),
        ("SELECT id FROM t WHERE (id, s) IN (VALUES ROW(1,'a'), ROW(3,'x'))", "1"),
        ("SELECT id FROM t WHERE id = (VALUES ROW(3))", "3"),
        ("SELECT EXISTS (VALUES ROW(1))", "1"),
        ("SELECT t.s, d.column_1 FROM t JOIN (VALUES ROW(1,'one'), ROW(3,'three')) d ON d.column_0 = t.id ORDER BY 1", "a,one c,three"),
        ("VALUES ROW(1), ROW(1) UNION VALUES ROW(2) ORDER BY 1", "1 2"),
        ("SELECT 1 UNION ALL VALUES ROW(1), ROW(2)", "1 1 2"),
        ("VALUES ROW(1), ROW(1) UNION ALL SELECT 5", "1 1 5"),
        ("WITH RECURSIVE c (n) AS (VALUES ROW(1) UNION ALL SELECT n + 1 FROM c WHERE n < 3) SELECT * FROM c", "1 2 3"),
        ("INSERT INTO t VALUES ROW(4, 'd'), ROW(5, DEFAULT)", "ok 2"),
        ("INSERT INTO t (s, id) VALUES ROW('f', 6) ON DUPLICATE KEY UPDATE s = 'x'", "ok 1"),
        ("INSERT INTO t SELECT * FROM (VALUES ROW(7, 'g')) d", "ok 1"),
        ("CREATE TABLE u AS VALUES ROW(1, 'a'), ROW(2, 'b')", "ok 2"),
        ("SELECT column_0, column_1 FROM u ORDER BY column_0", "1,a 2,b"),
        ("VALUES ROW(7, 8) INTO @a, @b", "ok 1"),
        ("SELECT @a, @b", "7,8"),
        ("VALUES ROW(1, 2), ROW(3)", "error 1136"),
        ("VALUES ROW()", "error 3942"),
        ("VALUES ROW(DEFAULT)", "error 3943"),
        ("VALUES ROW(1), (2)", "error 1064"),
        ("INSERT INTO t VALUES (8, 'h'), ROW(9, 'i')", "error 1064"),
        ("VALUES ROW(1) UNION SELECT 1, 2", "error 1222"),
        ("SELECT * FROM (VALUES ROW(1))", "error 1248"),
        ("PREPARE s FROM 'VALUES ROW(?, 2), ROW(3, ?)'", "ok 0"),
        ("SET @x = 'x', @y = 'y'", "ok 0"),
        ("EXECUTE s USING @x, @y", "x,2 3,y"),
        ("SELECT * FROM t ORDER BY id", "1,a 3,c 4,d 5,NULL 6,f 7,g"),
    ])
    .await;
}

/// `DEFAULT` in a list of values, and values that name the row's columns.
#[tokio::test(flavor = "multi_thread")]
async fn default_and_columns_in_a_list_of_values() {
    check(&[
        ("CREATE TABLE t (id INT AUTO_INCREMENT PRIMARY KEY, a INT DEFAULT 7, b INT, s VARCHAR(5) NOT NULL, g INT AS (a + 1) STORED)", "ok 0"),
        ("INSERT INTO t VALUES (DEFAULT, DEFAULT, DEFAULT, 'x', DEFAULT), (5, 1, a + id, 'y', DEFAULT)", "ok 2"),
        ("INSERT INTO t (a, s) VALUES (1, DEFAULT)", "error 1364"),
        ("INSERT INTO t (id, a, b) VALUES (6, b, 1)", "error 1364"),
        ("INSERT INTO t (id, b, s) VALUES (6, a + 1, CONCAT(b, 'k'))", "ok 1"),
        ("INSERT INTO t (id, a, s) VALUES (7, nope, 'k')", "error 1054"),
        ("INSERT INTO t SET id = 8, b = a + 1, s = 'q'", "ok 1"),
        ("INSERT INTO t SET t.id = 9, s = 'r'", "ok 1"),
        ("SELECT * FROM t ORDER BY id", "1,7,NULL,x,8 5,1,6,y,2 6,7,8,8k,8 8,7,8,q,8 9,7,NULL,r,8"),
    ])
    .await;
}

/// `REPLACE ... SET`.
#[tokio::test(flavor = "multi_thread")]
async fn replace_set() {
    check(&[
        (
            "CREATE TABLE t (id INT PRIMARY KEY, s VARCHAR(5), d INT DEFAULT 3)",
            "ok 0",
        ),
        ("INSERT INTO t VALUES (1,'a',1)", "ok 1"),
        ("REPLACE INTO t SET id = 1, s = 'b'", "ok 2"),
        ("REPLACE t SET id = 2, s = 'c', d = d + 1", "ok 1"),
        (
            "REPLACE LOW_PRIORITY INTO t SET t.id = 3, s = DEFAULT",
            "ok 1",
        ),
        ("REPLACE INTO t SET id = 4, s = CONCAT('a,b', '=c')", "ok 1"),
        (
            "REPLACE INTO t (id, s) VALUES ROW(5, 'e'), ROW(1, 'z')",
            "ok 3",
        ),
        ("REPLACE INTO t SET id = 1, nope = 2", "error 1054"),
        (
            "REPLACE INTO t SET id = 1 ON DUPLICATE KEY UPDATE s = 1",
            "error 1064",
        ),
        (
            "SELECT * FROM t ORDER BY id",
            "1,z,3 2,c,4 3,NULL,3 4,a,b=c,3 5,e,3",
        ),
    ])
    .await;
}

/// An UPDATE of one table assigns from left to right.
#[tokio::test(flavor = "multi_thread")]
async fn update_assigns_left_to_right() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, b INT)", "ok 0"),
        ("INSERT INTO t VALUES (1,1,10),(2,2,20)", "ok 2"),
        ("UPDATE t SET a = b, b = a", "ok 2"),
        ("SELECT * FROM t ORDER BY id", "1,10,10 2,20,20"),
        ("UPDATE t SET a = a + 1, a = a * 2, b = a", "ok 2"),
        ("SELECT * FROM t ORDER BY id", "1,22,22 2,42,42"),
        (
            "UPDATE t SET a = 1, b = (SELECT MAX(x) FROM (SELECT 5 AS x) d WHERE d.x > t.a)",
            "ok 2",
        ),
        ("SELECT * FROM t ORDER BY id", "1,1,5 2,1,5"),
    ])
    .await;
}

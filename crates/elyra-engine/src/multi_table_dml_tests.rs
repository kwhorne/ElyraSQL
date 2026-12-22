//! UPDATE and DELETE over joins. Every expected answer is MySQL 8.4.3's.

use super::recorded::check;

/// The rows of a table without a primary key are found by their storage keys:
/// equal rows are each changed, and each once.
#[tokio::test(flavor = "multi_thread")]
async fn rows_without_a_primary_key() {
    check(&[
        ("CREATE TABLE n1 (a INT, b INT, s VARCHAR(10), KEY ka (a))", "ok 0"),
        ("CREATE TABLE n2 (a INT, c INT)", "ok 0"),
        ("CREATE TABLE p1 (id INT PRIMARY KEY, v INT)", "ok 0"),
        ("CREATE TABLE p2 (id INT PRIMARY KEY, w INT)", "ok 0"),
        ("INSERT INTO n1 VALUES (1,1,'x'),(2,2,'y'),(2,2,'y'),(3,3,NULL),(NULL,NULL,NULL),(NULL,NULL,NULL),(5,5,'z')", "ok 7"),
        ("INSERT INTO n2 VALUES (1,10),(2,20),(2,21),(NULL,50)", "ok 4"),
        ("INSERT INTO p1 VALUES (1,1),(2,2),(3,3),(4,4)", "ok 4"),
        ("INSERT INTO p2 VALUES (1,1),(2,2),(9,9)", "ok 3"),
        ("UPDATE n1 JOIN n2 ON n1.a = n2.a SET n1.b = n1.b + 100", "ok 3"),
        ("SELECT ROW_COUNT()", "3"),
        ("SELECT * FROM n1 ORDER BY a, b, s", "NULL,NULL,NULL NULL,NULL,NULL 1,101,x 2,102,y 2,102,y 3,3,NULL 5,5,z"),
        ("UPDATE n1 LEFT JOIN p1 ON n1.a = p1.id SET n1.s = 'nop' WHERE p1.id IS NULL", "ok 3"),
        ("SELECT * FROM n1 ORDER BY a, b, s", "NULL,NULL,nop NULL,NULL,nop 1,101,x 2,102,y 2,102,y 3,3,NULL 5,5,nop"),
        ("UPDATE p1 LEFT JOIN n1 ON n1.a = p1.id SET n1.s = 'L', p1.v = p1.v + 10", "ok 8"),
        ("SELECT * FROM n1 ORDER BY a, b, s", "NULL,NULL,nop NULL,NULL,nop 1,101,L 2,102,L 2,102,L 3,3,L 5,5,nop"),
        ("SELECT * FROM p1 ORDER BY id", "1,11 2,12 3,13 4,14"),
        ("UPDATE p1 LEFT JOIN p2 ON p1.id = p2.id SET p2.w = 77", "ok 2"),
        ("SELECT ROW_COUNT()", "2"),
        ("SELECT * FROM p2 ORDER BY id", "1,77 2,77 9,9"),
        ("UPDATE n1 NATURAL JOIN n2 SET n1.b = 56, n2.c = 11 WHERE a = 1", "ok 2"),
        ("UPDATE n1 JOIN (SELECT id FROM p1 WHERE id = 3) d ON d.id = n1.a SET n1.b = d.id * 1000", "ok 1"),
        ("UPDATE (SELECT id FROM p1 WHERE id = 2) d JOIN n1 ON d.id = n1.a SET n1.a = NULL", "ok 2"),
        ("SELECT * FROM n1 ORDER BY a, b, s", "NULL,NULL,nop NULL,NULL,nop NULL,102,L NULL,102,L 1,56,L 3,3000,L 5,5,nop"),
        ("SELECT * FROM n2 ORDER BY a, c", "NULL,50 1,11 2,20 2,21"),
        ("START TRANSACTION", "ok 0"),
        ("UPDATE n1 JOIN p1 ON n1.a = p1.id SET n1.b = 200", "ok 2"),
        ("DELETE n1 FROM n1 JOIN p1 ON n1.a = p1.id AND n1.b = 200", "ok 2"),
        ("SELECT COUNT(*) FROM n1", "5"),
        ("ROLLBACK", "ok 0"),
        ("SELECT COUNT(*) FROM n1", "7"),
    ])
    .await;
}

/// One table under two names keeps what is assigned under both.
#[tokio::test(flavor = "multi_thread")]
async fn assigned_columns() {
    check(&[
        ("CREATE TABLE p1 (id INT PRIMARY KEY, v INT, z INT)", "ok 0"),
        ("CREATE TABLE p2 (id INT PRIMARY KEY, w INT)", "ok 0"),
        ("CREATE TABLE n1 (a INT, b INT, UNIQUE KEY ub (b))", "ok 0"),
        ("INSERT INTO p1 VALUES (1,1,0),(2,2,0)", "ok 2"),
        ("INSERT INTO p2 VALUES (1,10),(2,20)", "ok 2"),
        (
            "INSERT INTO n1 VALUES (1,1),(1,2),(2,3),(2,NULL),(2,NULL)",
            "ok 5",
        ),
        (
            "UPDATE p1 x JOIN p1 y ON x.id = y.id SET x.v = 5, y.z = 6",
            "ok 4",
        ),
        ("SELECT * FROM p1 ORDER BY id", "1,5,6 2,5,6"),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET v = 8, w = 9",
            "ok 4",
        ),
        ("SELECT * FROM p1 ORDER BY id", "1,8,6 2,8,6"),
        ("SELECT * FROM p2 ORDER BY id", "1,9 2,9"),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET id = 5",
            "error 1052",
        ),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET nosuch = 5",
            "error 1054",
        ),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET x.w = 5",
            "error 1054",
        ),
        ("UPDATE p1 JOIN (SELECT 1 q) d SET d.q = 5", "error 1288"),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET p1.v = 1 ORDER BY p1.id",
            "error 1221",
        ),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET p1.v = 1 LIMIT 1",
            "error 1221",
        ),
        (
            "UPDATE p1 JOIN p2 ON p1.id = p2.id SET p1.v = 1 ORDER BY p1.id LIMIT 1",
            "error 1221",
        ),
        (
            "UPDATE p1, n1 SET n1.b = (SELECT MAX(b) FROM n1)",
            "error 1093",
        ),
        ("UPDATE n1, p1 SET n1.b = 77 WHERE n1.a = 1", "error 1062"),
        (
            "SELECT * FROM n1 ORDER BY a, b",
            "1,1 1,2 2,NULL 2,NULL 2,3",
        ),
        ("UPDATE IGNORE n1, p1 SET n1.b = 77 WHERE n1.a = 1", "ok 1"),
        (
            "SELECT * FROM n1 ORDER BY a, b",
            "1,2 1,77 2,NULL 2,NULL 2,3",
        ),
    ])
    .await;
}

/// DELETE from tables without a primary key, and of rows an outer join has none
/// of.
#[tokio::test(flavor = "multi_thread")]
async fn deleted_rows() {
    check(&[
        ("CREATE TABLE pa (id INT PRIMARY KEY, n INT)", "ok 0"),
        ("CREATE TABLE ch (x INT, pid INT, FOREIGN KEY (pid) REFERENCES pa (id) ON DELETE CASCADE ON UPDATE CASCADE)", "ok 0"),
        ("CREATE TABLE nn (a INT, b INT)", "ok 0"),
        ("CREATE TABLE lg (w VARCHAR(20))", "ok 0"),
        ("INSERT INTO pa VALUES (1,1),(2,2),(3,3),(4,4)", "ok 4"),
        ("INSERT INTO ch VALUES (1,1),(1,1),(2,2),(3,3),(4,NULL)", "ok 5"),
        ("INSERT INTO nn VALUES (1,1),(1,1),(2,2),(9,9),(NULL,NULL)", "ok 5"),
        ("CREATE TRIGGER nd AFTER DELETE ON nn FOR EACH ROW INSERT INTO lg VALUES (CONCAT('d', OLD.a))", "ok 0"),
        ("DELETE nn FROM nn JOIN ch ON nn.a = ch.pid WHERE ch.pid = 1", "ok 2"),
        ("SELECT ROW_COUNT()", "2"),
        ("SELECT * FROM nn ORDER BY a, b", "NULL,NULL 2,2 9,9"),
        ("SELECT * FROM lg", "d1 d1"),
        ("UPDATE ch JOIN pa ON ch.pid = pa.id SET pa.id = 10 WHERE pa.n = 1", "ok 1"),
        ("SELECT * FROM ch ORDER BY x, pid", "1,10 1,10 2,2 3,3 4,NULL"),
        ("DELETE pa FROM ch JOIN pa ON ch.pid = pa.id WHERE pa.n = 1", "ok 1"),
        ("SELECT * FROM ch ORDER BY x, pid", "2,2 3,3 4,NULL"),
        ("DELETE nn.*, pa.* FROM nn JOIN pa ON nn.a = pa.id WHERE pa.n = 2", "ok 2"),
        ("SELECT * FROM ch ORDER BY x, pid", "3,3 4,NULL"),
        ("DELETE nn FROM pa LEFT JOIN nn ON nn.a = pa.id", "ok 0"),
        ("DELETE pa FROM nn LEFT JOIN pa ON nn.a = pa.id", "ok 0"),
        ("SELECT * FROM pa ORDER BY id", "3,3 4,4"),
        ("DELETE FROM x USING nn x JOIN nn y ON x.a = y.a AND y.a = 9", "ok 1"),
        ("SELECT * FROM nn", "NULL,NULL"),
        ("DELETE d FROM nn JOIN (SELECT 1 q) d", "error 1288"),
        ("DELETE nosuch FROM nn JOIN pa", "error 1109"),
    ])
    .await;
}

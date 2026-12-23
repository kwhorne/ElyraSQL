//! `GROUP_CONCAT`, `COUNT(DISTINCT a, b)`, and SUM, AVG and the BIT_ aggregates
//! over strings.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or its error.

use super::stored_program_tests::check;

#[tokio::test]
async fn group_concat() {
    check(&[
        ("CREATE TABLE g (id INT PRIMARY KEY, a VARCHAR(10), b VARCHAR(10), n INT, bl VARBINARY(10), cb VARCHAR(5) COLLATE utf8mb4_bin)", &[]),
        ("INSERT INTO g VALUES (1,'1','12',5,'fA','A'),(2,'11','2',3,'a','a'),(3,'1','12',NULL,NULL,'A'),(4,NULL,'x',3,'B','b'),(5,'b','z',1,'fA','B'),(6,'B','e',1,'','b')", &[]),
        ("SELECT GROUP_CONCAT(id ORDER BY 1 DESC), GROUP_CONCAT(id, a ORDER BY 2 DESC, 1 DESC), GROUP_CONCAT(b ORDER BY 1 SEPARATOR '|') FROM g", &["6,5,4,3,2,1\t6B,5b,211,31,11\t12|12|2|e|x|z"]),
        ("SELECT GROUP_CONCAT(id ORDER BY 3) FROM g", &["ERROR 1054 (42S22): Unknown column '3' in 'order clause'"]),
        ("SELECT GROUP_CONCAT(cb ORDER BY 1), GROUP_CONCAT(DISTINCT cb), GROUP_CONCAT(DISTINCT a ORDER BY id DESC), GROUP_CONCAT(a, NULL), GROUP_CONCAT(bl ORDER BY 1) FROM g", &["A,A,B,a,b,b\tA,B,a,b\tb,11,1\tNULL\t,B,a,fA,fA"]),
        ("SELECT GROUP_CONCAT(cb ORDER BY id)='a,a,a,b,b,b', GROUP_CONCAT(a ORDER BY id)='1,11,1,B,b' FROM g", &["0\t1"]),
        ("SELECT n, GROUP_CONCAT(id, '-', a ORDER BY id SEPARATOR ';') x FROM g GROUP BY n HAVING x IS NOT NULL ORDER BY n", &["NULL\t3-1", "1\t5-b;6-B", "3\t2-11", "5\t1-1"]),
        ("SET group_concat_max_len = 5", &[]),
        ("SELECT GROUP_CONCAT(b ORDER BY id), GROUP_CONCAT('ééé') FROM g WHERE id IN (1,5)", &["12,z\téé"]),
        ("SHOW WARNINGS", &["Warning\t1260\tRow 1 was cut by GROUP_CONCAT()"]),
    ])
    .await;
}

#[tokio::test]
async fn count_distinct() {
    check(&[
        ("CREATE TABLE g (id INT PRIMARY KEY, a VARCHAR(10), b VARCHAR(10), n INT)", &[]),
        ("INSERT INTO g VALUES (1,'1','12',5),(2,'11','2',3),(3,'1','12',NULL),(4,NULL,'x',3),(5,'b','z',1),(6,'B','Z',1)", &[]),
        ("SELECT COUNT(DISTINCT a,b), COUNT(DISTINCT a,b,n), COUNT(DISTINCT a COLLATE utf8mb4_bin, 1), COUNT(DISTINCT n, 1) FROM g", &["3\t3\t4\t3"]),
        ("SELECT n, COUNT(DISTINCT a,b) c FROM g GROUP BY n ORDER BY n", &["NULL\t1", "1\t1", "3\t1", "5\t1"]),
        ("SELECT n, COUNT(DISTINCT id,b) c FROM g GROUP BY n HAVING COUNT(DISTINCT id,b) >= 2 ORDER BY COUNT(DISTINCT id,b) DESC, n", &["1\t2", "3\t2"]),
        ("SELECT (SELECT COUNT(DISTINCT y.id, y.b) FROM g y WHERE y.n = x.n) c FROM g x ORDER BY x.id", &["1", "2", "0", "2", "2", "2"]),
        ("SELECT COUNT(DISTINCT x.a, y.a) FROM g x JOIN g y ON x.n = y.n", &["3"]),
        ("SELECT COUNT(DISTINCT a,b) FROM g WHERE 0", &["0"]),
        ("SELECT COUNT(DISTINCT a,b) OVER () FROM g", &["ERROR 1235 (42000): This version of MySQL doesn't yet support '<window function>(DISTINCT ..)'"]),
    ])
    .await;
}

#[tokio::test]
async fn strings_in_numeric_aggregates() {
    check(&[
        ("CREATE TABLE m (id INT PRIMARY KEY, s VARCHAR(20))", &[]),
        ("INSERT INTO m VALUES (1,'1x'),(2,'7'),(3,NULL),(4,'')", &[]),
        ("SELECT SUM(s), AVG(s) FROM m", &["8\t2.6666666666666665"]),
        (
            "SHOW WARNINGS",
            &[
                "Warning\t1292\tTruncated incorrect DOUBLE value: '1x'",
                "Warning\t1292\tTruncated incorrect DOUBLE value: '1x'",
            ],
        ),
        (
            "SELECT BIT_OR(s), BIT_XOR(id), BIT_AND(id) FROM m WHERE id < 3",
            &["7\t3\t0"],
        ),
        (
            "SHOW WARNINGS",
            &["Warning\t1292\tTruncated incorrect INTEGER value: '1x'"],
        ),
        ("SELECT SUM(DISTINCT s) FROM m WHERE id = 2", &["7"]),
        ("SHOW WARNINGS", &[]),
        ("CREATE TABLE d (x DOUBLE)", &[]),
        (
            "INSERT INTO d SELECT SUM(s) FROM m",
            &["ERROR 1292 (22007): Truncated incorrect DOUBLE value: '1x'"],
        ),
        ("SELECT COUNT(*) FROM d", &["0"]),
    ])
    .await;
}

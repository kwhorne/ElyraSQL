//! `GROUP BY ... WITH ROLLUP`: the order of its rows, and the constants it
//! groups by.
//! What MySQL 8.4.3 returned for the same statements.

use super::measured::check;

const SETUP: &[&str] = &[
    "CREATE TABLE o1 (id INT PRIMARY KEY, a INT, b VARCHAR(5), n INT NOT NULL, d DATE, e ENUM('z','y','x'), c VARCHAR(5) COLLATE utf8mb4_bin)",
    "INSERT INTO o1 VALUES (1,3,'c',1,'2024-01-03','x','B'),(2,1,'a',2,'2024-01-01','y','a'),(3,2,'b',3,NULL,'z','b'),(4,1,'B',4,'2024-01-03','x','A'),(5,3,'a',5,'2024-01-02',NULL,'a'),(6,NULL,'b',6,'2024-01-02','y',NULL),(7,NULL,NULL,7,'2024-01-01','z','B');",
];

/// Without ORDER BY too, and before LIMIT counts.
#[tokio::test(flavor = "multi_thread")]
async fn subtotals_follow_their_group() {
    check(SETUP, &[
        ("SELECT a, COUNT(*) FROM o1 GROUP BY a WITH ROLLUP", "NULL,2 1,2 2,1 3,2 NULL,7"),
        ("SELECT b, a, COUNT(*) FROM o1 GROUP BY b, a WITH ROLLUP", "NULL,NULL,1 NULL,NULL,1 a,1,1 a,3,1 a,NULL,2 b,NULL,1 B,1,1 b,2,1 b,NULL,3 c,3,1 c,NULL,1 NULL,NULL,7"),
        ("SELECT a, b, COUNT(*), GROUPING(a), GROUPING(b) FROM o1 GROUP BY a, b WITH ROLLUP", "NULL,NULL,1,0,0 NULL,b,1,0,0 NULL,NULL,2,0,1 1,a,1,0,0 1,B,1,0,0 1,NULL,2,0,1 2,b,1,0,0 2,NULL,1,0,1 3,a,1,0,0 3,c,1,0,0 3,NULL,2,0,1 NULL,NULL,7,1,1"),
        ("SELECT a, b, SUM(n) FROM o1 GROUP BY b, a WITH ROLLUP", "NULL,NULL,7 NULL,NULL,7 1,a,2 3,a,5 NULL,a,7 NULL,b,6 1,B,4 2,b,3 NULL,b,13 3,c,1 NULL,c,1 NULL,NULL,28"),
        ("SELECT b, a, SUM(n) FROM o1 GROUP BY b, a WITH ROLLUP HAVING SUM(n) > 4", "NULL,NULL,7 NULL,NULL,7 a,3,5 a,NULL,7 b,NULL,6 b,NULL,13 NULL,NULL,28"),
        ("SELECT a, COUNT(*) FROM o1 GROUP BY a WITH ROLLUP LIMIT 2", "NULL,2 1,2"),
        ("SELECT b, a, COUNT(*) FROM o1 GROUP BY b, a WITH ROLLUP LIMIT 3", "NULL,NULL,1 NULL,NULL,1 a,1,1"),
        ("SELECT b, a, COUNT(*) FROM o1 GROUP BY b, a WITH ROLLUP LIMIT 2, 3", "a,1,1 a,3,1 a,NULL,2"),
        ("SELECT a, COUNT(*) c FROM o1 GROUP BY a WITH ROLLUP ORDER BY c DESC, a", "NULL,7 NULL,2 1,2 3,2 2,1"),
        ("SELECT a, COUNT(*) c FROM o1 GROUP BY a WITH ROLLUP ORDER BY c", "2,1 NULL,2 1,2 3,2 NULL,7"),
        ("SELECT a, COUNT(*) c FROM o1 GROUP BY a WITH ROLLUP ORDER BY c DESC", "NULL,7 NULL,2 1,2 3,2 2,1"),
        ("SELECT a, b, COUNT(*) c FROM o1 GROUP BY a, b WITH ROLLUP ORDER BY a", "NULL,NULL,1 NULL,b,1 NULL,NULL,2 NULL,NULL,7 1,a,1 1,B,1 1,NULL,2 2,b,1 2,NULL,1 3,a,1 3,c,1 3,NULL,2"),
        ("SELECT a, b, COUNT(*) c FROM o1 GROUP BY a, b WITH ROLLUP ORDER BY b", "NULL,NULL,1 NULL,NULL,2 1,NULL,2 2,NULL,1 3,NULL,2 NULL,NULL,7 1,a,1 3,a,1 NULL,b,1 1,B,1 2,b,1 3,c,1"),
        ("SELECT a, b, COUNT(*) c FROM o1 GROUP BY a, b WITH ROLLUP ORDER BY a DESC", "3,a,1 3,c,1 3,NULL,2 2,b,1 2,NULL,1 1,a,1 1,B,1 1,NULL,2 NULL,NULL,1 NULL,b,1 NULL,NULL,2 NULL,NULL,7"),
        ("SELECT a, b, SUM(n) c FROM o1 GROUP BY a, b WITH ROLLUP ORDER BY GROUPING(a), GROUPING(b)", "NULL,NULL,7 NULL,b,6 1,a,2 1,B,4 2,b,3 3,a,5 3,c,1 NULL,NULL,13 1,NULL,6 2,NULL,3 3,NULL,6 NULL,NULL,28"),
        ("SELECT IF(GROUPING(b), 'all', b) x, COUNT(*) FROM o1 GROUP BY b WITH ROLLUP", "NULL,1 a,2 b,3 c,1 all,7"),
        ("SELECT COUNT(*) FROM o1 GROUP BY a WITH ROLLUP", "2 2 1 2 7"),
        ("SELECT SUM(n) FROM o1 GROUP BY a, b WITH ROLLUP", "7 6 13 2 4 6 3 3 5 1 6 28"),
        ("SELECT -a x, b, COUNT(*) FROM o1 GROUP BY 1, 2 WITH ROLLUP", "NULL,NULL,1 NULL,b,1 NULL,NULL,2 -3,a,1 -3,c,1 -3,NULL,2 -2,b,1 -2,NULL,1 -1,a,1 -1,B,1 -1,NULL,2 NULL,NULL,7"),
        ("SELECT -a x, b, COUNT(*) FROM o1 GROUP BY x, b WITH ROLLUP", "NULL,NULL,1 NULL,b,1 NULL,NULL,2 -3,a,1 -3,c,1 -3,NULL,2 -2,b,1 -2,NULL,1 -1,a,1 -1,B,1 -1,NULL,2 NULL,NULL,7"),
        ("SELECT d, COUNT(*) FROM o1 GROUP BY d WITH ROLLUP", "NULL,1 2024-01-01,2 2024-01-02,2 2024-01-03,2 NULL,7"),
        ("SELECT YEAR(d) y, MONTH(d) m, COUNT(*) FROM o1 GROUP BY y, m WITH ROLLUP", "NULL,NULL,1 NULL,NULL,1 2024,1,6 2024,NULL,6 NULL,NULL,7"),
        ("SELECT c, COUNT(*) FROM o1 GROUP BY c WITH ROLLUP", "NULL,1 A,1 B,2 a,2 b,1 NULL,7"),
        ("SELECT c, b, COUNT(*) FROM o1 GROUP BY c, b WITH ROLLUP", "NULL,b,1 NULL,NULL,1 A,B,1 A,NULL,1 B,NULL,1 B,c,1 B,NULL,2 a,a,2 a,NULL,2 b,b,1 b,NULL,1 NULL,NULL,7"),
        ("SELECT a, a, COUNT(*) FROM o1 GROUP BY a, a WITH ROLLUP", "NULL,NULL,2 NULL,NULL,2 1,1,2 1,1,2 2,2,1 2,2,1 3,3,2 3,3,2 NULL,NULL,7"),
        ("SELECT a, b, a, COUNT(*) FROM o1 GROUP BY a, b, a WITH ROLLUP", "NULL,NULL,NULL,1 NULL,NULL,NULL,1 NULL,b,NULL,1 NULL,b,NULL,1 NULL,NULL,NULL,2 1,a,1,1 1,a,1,1 1,B,1,1 1,B,1,1 1,NULL,1,2 2,b,2,1 2,b,2,1 2,NULL,2,1 3,a,3,1 3,a,3,1 3,c,3,1 3,c,3,1 3,NULL,3,2 NULL,NULL,NULL,7"),
        ("SELECT a, COUNT(*) FROM o1 WHERE id > 100 GROUP BY a WITH ROLLUP", ""),
        ("SELECT a, COUNT(*) FROM o1 WHERE id = 1 GROUP BY a WITH ROLLUP", "3,1 NULL,1"),
        ("SELECT q.b, COUNT(*) FROM (SELECT * FROM o1) q GROUP BY q.b WITH ROLLUP", "NULL,1 a,2 b,3 c,1 NULL,7"),
        ("SELECT * FROM (SELECT b, a, COUNT(*) c FROM o1 GROUP BY b, a WITH ROLLUP) q", "NULL,NULL,1 NULL,NULL,1 a,1,1 a,3,1 a,NULL,2 b,NULL,1 B,1,1 b,2,1 b,NULL,3 c,3,1 c,NULL,1 NULL,NULL,7"),
        ("SELECT * FROM (SELECT b, a, COUNT(*) c FROM o1 GROUP BY b, a WITH ROLLUP LIMIT 3) q", "NULL,NULL,1 NULL,NULL,1 a,1,1"),
        ("SELECT DISTINCT a FROM o1 GROUP BY a, b WITH ROLLUP", "NULL 1 2 3"),
        ("SELECT a, GROUP_CONCAT(id ORDER BY id) FROM o1 GROUP BY a WITH ROLLUP", "NULL,6,7 1,2,4 2,3 3,1,5 NULL,1,2,3,4,5,6,7"),
        ("SELECT a, COUNT(*) FROM o1 GROUP BY a WITH ROLLUP UNION ALL SELECT 99, 99", "NULL,2 1,2 2,1 3,2 NULL,7 99,99"),
        ("SELECT a, b, COUNT(*) FROM o1 GROUP BY a, b WITH ROLLUP HAVING a IS NULL", "NULL,NULL,1 NULL,b,1 NULL,NULL,2 NULL,NULL,7"),
        ("SELECT a, b, ANY_VALUE(id) > 0 z FROM o1 GROUP BY a, b WITH ROLLUP", "NULL,NULL,1 NULL,b,1 NULL,NULL,1 1,a,1 1,B,1 1,NULL,1 2,b,1 2,NULL,1 3,a,1 3,c,1 3,NULL,1 NULL,NULL,1"),
        ("SELECT a, MAX(b) FROM o1 GROUP BY a WITH ROLLUP", "NULL,b 1,B 2,b 3,c NULL,c"),
        ("SELECT n % 2 p, a, COUNT(*) FROM o1 GROUP BY p, a WITH ROLLUP", "0,NULL,1 0,1,2 0,NULL,3 1,NULL,1 1,2,1 1,3,2 1,NULL,4 NULL,NULL,7"),
        ("SELECT a, COUNT(*), SUM(COUNT(*)) OVER () FROM o1 GROUP BY a WITH ROLLUP", "NULL,2,14 1,2,14 2,1,14 3,2,14 NULL,7,14"),
        ("CREATE OR REPLACE VIEW rv AS SELECT a, b, COUNT(*) c FROM o1 GROUP BY a, b WITH ROLLUP", ""),
        ("SELECT * FROM rv", "NULL,NULL,1 NULL,b,1 NULL,NULL,2 1,a,1 1,B,1 1,NULL,2 2,b,1 2,NULL,1 3,a,1 3,c,1 3,NULL,2 NULL,NULL,7"),
        ("SELECT * FROM rv LIMIT 3", "NULL,NULL,1 NULL,b,1 NULL,NULL,2"),
        ("DROP VIEW rv", ""),
        ("SELECT 2 AS a, a AS b, COUNT(*) FROM o1 GROUP BY 1, 2 WITH ROLLUP", "2,NULL,2 2,1,2 2,2,1 2,3,2 2,NULL,7 NULL,NULL,7"),
        ("SELECT o1.*, COUNT(*) FROM o1 WHERE id < 3 GROUP BY 1, 2, 3, 4, 5, 6, 7 WITH ROLLUP", "1,3,c,1,2024-01-03,x,B,1 1,3,c,1,2024-01-03,x,NULL,1 1,3,c,1,2024-01-03,NULL,NULL,1 1,3,c,1,NULL,NULL,NULL,1 1,3,c,NULL,NULL,NULL,NULL,1 1,3,NULL,NULL,NULL,NULL,NULL,1 1,NULL,NULL,NULL,NULL,NULL,NULL,1 2,1,a,2,2024-01-01,y,a,1 2,1,a,2,2024-01-01,y,NULL,1 2,1,a,2,2024-01-01,NULL,NULL,1 2,1,a,2,NULL,NULL,NULL,1 2,1,a,NULL,NULL,NULL,NULL,1 2,1,NULL,NULL,NULL,NULL,NULL,1 2,NULL,NULL,NULL,NULL,NULL,NULL,1 NULL,NULL,NULL,NULL,NULL,NULL,NULL,2"),
        ("SELECT a, b, GROUPING(a, b) g, COUNT(*) FROM o1 GROUP BY a, b WITH ROLLUP HAVING g > 0", "NULL,NULL,1,2 1,NULL,1,2 2,NULL,1,1 3,NULL,1,2 NULL,NULL,3,7"),
        ("SELECT a, GROUPING(n) FROM o1 GROUP BY a WITH ROLLUP;", "!3602 Argument #1 of GROUPING function is not in GROUP BY"),
    ]).await;
}

/// By its position as by its alias.
#[tokio::test(flavor = "multi_thread")]
async fn a_constant_group_is_null_on_the_total() {
    check(SETUP, &[
        ("SELECT a + 1 x, COUNT(*) FROM o1 GROUP BY a + 1 WITH ROLLUP", "NULL,2 2,2 3,1 4,2 NULL,7"),
        ("SELECT a + 1 x, COUNT(*) FROM o1 GROUP BY x WITH ROLLUP", "NULL,2 2,2 3,1 4,2 NULL,7"),
        ("SELECT a + 1 x, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "NULL,2 2,2 3,1 4,2 NULL,7"),
        ("SELECT x.a, y.b, COUNT(*) FROM o1 x JOIN o1 y ON x.id = y.id GROUP BY x.a, y.b WITH ROLLUP", "NULL,NULL,1 NULL,b,1 NULL,NULL,2 1,a,1 1,B,1 1,NULL,2 2,b,1 2,NULL,1 3,a,1 3,c,1 3,NULL,2 NULL,NULL,7"),
        ("SELECT 1 AS a, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,7 NULL,7"),
        ("SELECT 1 AS a, COUNT(*) FROM o1 GROUP BY a WITH ROLLUP", "1,2 1,2 1,1 1,2 1,7"),
        ("SELECT 1 AS q, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,7 NULL,7"),
        ("SELECT 1 AS q, COUNT(*) FROM o1 GROUP BY q WITH ROLLUP", "1,7 NULL,7"),
        ("SELECT 1, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,7 NULL,7"),
        ("SELECT 'k' AS q, a, COUNT(*) FROM o1 GROUP BY 1, 2 WITH ROLLUP", "k,NULL,2 k,1,2 k,2,1 k,3,2 k,NULL,7 NULL,NULL,7"),
        ("SELECT a, 'k' AS q, COUNT(*) FROM o1 GROUP BY 1, 2 WITH ROLLUP", "NULL,k,2 NULL,NULL,2 1,k,2 1,NULL,2 2,k,1 2,NULL,1 3,k,2 3,NULL,2 NULL,NULL,7"),
        ("SELECT a, 'k' AS q, COUNT(*) FROM o1 GROUP BY a, q WITH ROLLUP", "NULL,k,2 NULL,NULL,2 1,k,2 1,NULL,2 2,k,1 2,NULL,1 3,k,2 3,NULL,2 NULL,NULL,7"),
        ("SELECT 1 AS q, 1 AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,1,7 NULL,NULL,7"),
        ("SELECT 1 AS q, 1 + 1 AS w, COUNT(*) FROM o1 GROUP BY 1, 2 WITH ROLLUP", "1,2,7 1,NULL,7 NULL,NULL,7"),
        ("SELECT NULL AS q, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "NULL,7 NULL,7"),
        ("SELECT CONCAT('a', 'b') AS q, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "ab,7 NULL,7"),
        ("SELECT 1 AS q, GROUPING(1), COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "!1210 Incorrect arguments to GROUPING function"),
        ("SELECT 1 AS q, GROUPING(q), COUNT(*) FROM o1 GROUP BY q WITH ROLLUP", "!1054 Unknown column 'q' in 'field list'"),
        ("SELECT 1.5 AS q, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP HAVING q IS NULL", "NULL,7"),
        ("SELECT 1 AS q, COUNT(*) c FROM o1 GROUP BY 1 WITH ROLLUP HAVING q IS NULL ORDER BY q", "NULL,7"),
        ("SELECT DATE '2024-01-01' AS q, COUNT(*) c FROM o1 GROUP BY 1 WITH ROLLUP", "2024-01-01,7 NULL,7"),
        ("SELECT 1, 1 a FROM o1 GROUP BY 2 WITH ROLLUP", "1,1 NULL,NULL"),
        ("SELECT 1 AS q, 1 + 1 AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,2,7 NULL,NULL,7"),
        ("SELECT 1 AS q, '1' AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,1,7 NULL,1,7"),
        ("SELECT '1' AS w, 1 AS q, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1,1,7 NULL,1,7"),
        ("SELECT '1' AS w, 1 AS q, COUNT(*) FROM o1 GROUP BY 2 WITH ROLLUP", "1,1,7 1,NULL,7"),
        ("SELECT 'z' AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "z,7 NULL,7"),
        ("SELECT NULL AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "NULL,7 NULL,7"),
        ("SELECT 1.5 AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "1.5,7 NULL,7"),
        ("SELECT -1 AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "-1,7 NULL,7"),
        ("SELECT 1 + a AS w, COUNT(*) FROM o1 GROUP BY 1 WITH ROLLUP", "NULL,2 2,2 3,1 4,2 NULL,7"),
        ("SELECT 7, a, COUNT(*) FROM o1 GROUP BY 1, a WITH ROLLUP", "7,NULL,2 7,1,2 7,2,1 7,3,2 7,NULL,7 NULL,NULL,7"),
        ("SELECT a, 7 x, COUNT(*) FROM o1 GROUP BY a, x WITH ROLLUP LIMIT 4", "NULL,7,2 NULL,NULL,2 1,7,2 1,NULL,2"),
        ("SELECT a, 3 x, COUNT(*) FROM o1 GROUP BY 1, 2 WITH ROLLUP HAVING x IS NULL;", "NULL,NULL,2 1,NULL,2 2,NULL,1 3,NULL,2 NULL,NULL,7"),
    ]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared() {
    check(
        SETUP,
        &[
            (
                "PREPARE p FROM 'SELECT a, COUNT(*) FROM o1 GROUP BY a WITH ROLLUP LIMIT ?'",
                "",
            ),
            ("SET @l = 2", ""),
            ("EXECUTE p USING @l", "NULL,2 1,2"),
            (
                "PREPARE p FROM 'SELECT 1 x, COUNT(*) FROM o1 WHERE id > ? GROUP BY 1 WITH ROLLUP'",
                "",
            ),
            ("EXECUTE p USING @l", "1,5 NULL,5"),
        ],
    )
    .await;
}

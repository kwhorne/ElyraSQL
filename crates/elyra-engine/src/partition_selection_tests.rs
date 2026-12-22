//! `t PARTITION (p0, ...)`. Every expected answer is MySQL 8.4.3's.

use super::recorded::check;

/// The rows of some partitions, read, written and left alone.
#[tokio::test(flavor = "multi_thread")]
async fn rows_of_some_partitions() {
    check(&[
        ("CREATE TABLE pr (id INT, a INT) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN (20), PARTITION pm VALUES LESS THAN MAXVALUE)", "ok 0"),
        ("INSERT INTO pr VALUES (NULL,0),(1,1),(9,2),(10,3),(19,4),(20,5),(99,6)", "ok 7"),
        ("SELECT * FROM pr PARTITION (p0) ORDER BY a, id", "NULL,0 1,1 9,2"),
        ("SELECT * FROM pr PARTITION (p1, pm) ORDER BY a, id", "10,3 19,4 20,5 99,6"),
        ("SELECT * FROM pr PARTITION (P1) AS x WHERE x.a > 3", "19,4"),
        ("SELECT x.a, y.a FROM pr PARTITION (p0) x JOIN pr PARTITION (p0) y ON x.id = y.id ORDER BY 1", "1,1 2,2"),
        ("SELECT x.a, y.a FROM pr x LEFT JOIN pr PARTITION (p1) y ON x.id = y.id ORDER BY 1", "0,NULL 1,NULL 2,NULL 3,3 4,4 5,NULL 6,NULL"),
        ("SELECT COUNT(*) FROM pr PARTITION (p0) WHERE a = 1 OR a = 3", "1"),
        ("SELECT (SELECT COUNT(*) FROM pr PARTITION (pm)) AS n", "2"),
        ("UPDATE pr PARTITION (p1) SET a = a + 100", "ok 2"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 9,2 20,5 99,6 10,103 19,104"),
        ("UPDATE pr PARTITION (p0) SET a = 50 ORDER BY id DESC LIMIT 1", "ok 1"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 20,5 99,6 9,50 10,103 19,104"),
        ("DELETE FROM pr PARTITION (p0, pm) WHERE a > 5", "ok 2"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 20,5 10,103 19,104"),
        ("DELETE FROM pr PARTITION (p1)", "ok 2"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 20,5"),
        ("INSERT INTO pr PARTITION (p0) VALUES (3,3),(NULL,4)", "ok 2"),
        ("INSERT INTO pr PARTITION (p0) VALUES (4,3),(15,4)", "error 1748"),
        ("INSERT INTO pr PARTITION (p0, p1) (id, a) SELECT 12, 12 UNION SELECT 5, 5", "ok 2"),
        ("INSERT IGNORE INTO pr PARTITION (p0) VALUES (6,6),(16,16)", "ok 1"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 3,3 NULL,4 5,5 20,5 6,6 12,12"),
        ("SELECT * FROM pr PARTITION (nope)", "error 1735"),
        ("INSERT INTO pr PARTITION (nope) VALUES (1,1)", "error 1735"),
        ("UPDATE pr PARTITION (nope) SET a = 1", "error 1735"),
        ("DELETE FROM pr PARTITION (nope)", "error 1735"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 3,3 NULL,4 5,5 20,5 6,6 12,12"),
        ("CREATE TABLE ph (id INT PRIMARY KEY, a INT) PARTITION BY HASH (id) PARTITIONS 4", "ok 0"),
        ("INSERT INTO ph VALUES (-3,1),(0,2),(1,3),(2,4),(3,5),(4,6),(7,7)", "ok 7"),
        ("SELECT * FROM ph PARTITION (p3) ORDER BY id", "-3,1 3,5 7,7"),
        ("SELECT * FROM ph PARTITION (p0, p2) ORDER BY id", "0,2 2,4 4,6"),
        ("SELECT * FROM ph PARTITION (p4) ORDER BY id", "error 1735"),
        ("INSERT INTO ph PARTITION (p1) VALUES (5,5)", "ok 1"),
        ("INSERT INTO ph PARTITION (p1) VALUES (6,5)", "error 1748"),
        ("CREATE TABLE pl (id INT, a INT) PARTITION BY LIST (id) (PARTITION x VALUES IN (1,2), PARTITION y VALUES IN (3))", "ok 0"),
        ("INSERT INTO pl VALUES (1,1),(2,2),(3,3)", "ok 3"),
        ("SELECT * FROM pl PARTITION (x) ORDER BY id", "1,1 2,2"),
        ("INSERT INTO pl PARTITION (y) VALUES (1,1)", "error 1748"),
        ("SELECT * FROM pl PARTITION (y) ORDER BY id", "3,3"),
        ("REPLACE INTO ph PARTITION (p3) VALUES (3, 33)", "ok 2"),
        ("SELECT * FROM ph PARTITION (p3) ORDER BY id", "-3,1 3,33 7,7"),
        ("SELECT id FROM ph PARTITION (p3) USE INDEX (PRIMARY) ORDER BY id", "-3 3 7"),
        ("CREATE TABLE pn (id INT)", "ok 0"),
        ("SELECT * FROM pn PARTITION (p0)", "error 1747"),
        ("CREATE TABLE pc AS SELECT * FROM ph PARTITION (p1)", "ok 2"),
        ("SELECT * FROM pc ORDER BY id", "1,3 5,5"),
        ("WITH c AS (SELECT * FROM ph PARTITION (p1)) SELECT * FROM c ORDER BY id", "1,3 5,5"),
        ("SELECT COUNT(*) FROM ph", "8"),
    ])
    .await;
}

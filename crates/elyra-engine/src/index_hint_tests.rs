//! Index hints, `STRAIGHT_JOIN` and the modifiers of a `SELECT`. Every expected
//! answer is MySQL 8.4.3's.

use super::recorded::check;

/// Hints name indexes that exist, after the alias, in every statement that has them.
#[tokio::test(flavor = "multi_thread")]
async fn index_hints_name_indexes_that_are_there() {
    check(&[
        ("CREATE TABLE h (id INT PRIMARY KEY, a INT, b VARCHAR(9), KEY ka (a), KEY kb (b))", "ok 0"),
        ("CREATE TABLE n (a INT, KEY (a))", "ok 0"),
        ("INSERT INTO h VALUES (1,10,'x'),(2,20,'y'),(3,30,'z'),(4,NULL,NULL)", "ok 4"),
        ("INSERT INTO n VALUES (1),(2),(2),(5)", "ok 4"),
        ("SELECT * FROM h USE INDEX (ka) WHERE a = 10", "1,10,x"),
        ("SELECT id FROM h x FORCE KEY FOR ORDER BY (ka, KB) IGNORE INDEX FOR JOIN (`PRIMARY`) ORDER BY id", "1 2 3 4"),
        ("SELECT id FROM h AS x USE INDEX () WHERE a > 10 ORDER BY id", "2 3"),
        ("SELECT x.id, y.a FROM h x USE INDEX (ka) JOIN n y IGNORE INDEX (a) ON x.id = y.a ORDER BY 1, 2", "1,1 2,2 2,2"),
        ("SELECT COUNT(*) FROM h WHERE id IN (SELECT a FROM n USE INDEX (nope))", "error 1176"),
        ("SELECT * FROM h USE INDEX (nope)", "error 1176"),
        ("SELECT * FROM h USE INDEX (k)", "error 1176"),
        ("SELECT nope FROM h x USE INDEX (ka, nope)", "error 1176"),
        ("SELECT * FROM n USE INDEX (PRIMARY)", "error 1176"),
        ("SELECT * FROM h FORCE INDEX ()", "error 1064"),
        ("SELECT * FROM h USE INDEX (ka) FORCE INDEX (ka)", "error 1221"),
        ("SELECT * FROM h USE INDEX (ka), IGNORE INDEX (kb)", "error 1064"),
        ("SELECT * FROM h USE INDEX (ka) x", "error 1064"),
        ("SELECT * FROM h USE (ka)", "error 1064"),
        ("SELECT * FROM (SELECT * FROM h) d USE INDEX (ka)", "error 1064"),
        ("WITH c AS (SELECT * FROM h) SELECT id FROM c USE INDEX (ka) WHERE a = 10", "1"),
        ("CREATE VIEW v AS SELECT id FROM h USE INDEX (ka) WHERE a > 10", "ok 0"),
        ("SELECT * FROM v ORDER BY id", "2 3"),
        ("SELECT * FROM v USE INDEX (ka)", "error 1176"),
        ("UPDATE h USE INDEX (ka) SET b = 'q' WHERE a = 10", "ok 1"),
        ("UPDATE h FORCE INDEX (nope) SET b = 'r' WHERE a = 10", "error 1176"),
        ("DELETE FROM h USE INDEX (ka) WHERE a = 30", "error 1064"),
        ("DELETE x FROM h x USE INDEX (ka) WHERE a = 30", "ok 1"),
        ("DELETE x FROM h x USE INDEX (nope) WHERE a = 20", "error 1176"),
        ("SELECT * FROM h ORDER BY id", "1,10,q 2,20,y 4,NULL,NULL"),
        ("SELECT 'x USE INDEX (nope)', `use index` FROM (SELECT 1 AS `use index`) d", "x USE INDEX (nope),1"),
        ("PREPARE s FROM 'SELECT id FROM h USE INDEX (ka) WHERE a = ?'", "ok 0"),
        ("SET @a = 20", "ok 0"),
        ("EXECUTE s USING @a", "2"),
        ("PREPARE s FROM 'SELECT id FROM h USE INDEX (nope) WHERE a = ?'", "error 1176"),
    ])
    .await;
}

/// `STRAIGHT_JOIN`, the modifiers of a `SELECT`, and optimizer hints.
#[tokio::test(flavor = "multi_thread")]
async fn modifiers_and_straight_join() {
    check(&[
        ("CREATE TABLE a (id INT, v INT)", "ok 0"),
        ("CREATE TABLE b (id INT, w INT)", "ok 0"),
        ("INSERT INTO a VALUES (1,1),(2,2),(2,3)", "ok 3"),
        ("INSERT INTO b VALUES (2,7),(3,8)", "ok 2"),
        ("SELECT a.v, b.w FROM a STRAIGHT_JOIN b ON a.id = b.id ORDER BY 1", "2,7 3,7"),
        ("SELECT COUNT(*) FROM a STRAIGHT_JOIN b", "6"),
        ("SELECT STRAIGHT_JOIN a.v FROM a JOIN b USING (id) ORDER BY 1", "2 3"),
        ("SELECT SQL_NO_CACHE HIGH_PRIORITY SQL_BIG_RESULT DISTINCT SQL_BUFFER_RESULT id FROM a ORDER BY id", "1 2"),
        ("SELECT DISTINCTROW id FROM a ORDER BY id", "1 2"),
        ("SELECT DISTINCT DISTINCT id FROM a ORDER BY id", "1 2"),
        ("SELECT ALL SQL_SMALL_RESULT id FROM a ORDER BY id", "1 2 2"),
        ("SELECT ALL DISTINCT id FROM a", "error 1221"),
        ("SELECT DISTINCT STRAIGHT_JOIN ALL id FROM a", "error 1221"),
        ("SELECT id FROM a WHERE id IN (SELECT SQL_NO_CACHE STRAIGHT_JOIN id FROM b) ORDER BY v", "2 2"),
        ("SELECT id FROM a WHERE id IN (SELECT HIGH_PRIORITY id FROM b)", "error 1234"),
        ("SELECT id FROM a UNION SELECT SQL_BUFFER_RESULT id FROM b", "error 1234"),
        ("SELECT id FROM a UNION SELECT SQL_CALC_FOUND_ROWS id FROM b", "error 1234"),
        ("SELECT (SELECT SQL_CALC_FOUND_ROWS 1)", "error 1234"),
        ("SELECT /*+ MAX_EXECUTION_TIME(1000) NO_SUCH_HINT(a) */ v FROM a WHERE id = 1", "1"),
        ("UPDATE /*+ NO_MERGE(a) */ a SET v = 9 WHERE id = 1", "ok 1"),
        ("SELECT 'SQL_NO_CACHE' FROM a WHERE v = 9", "SQL_NO_CACHE"),
    ])
    .await;
}

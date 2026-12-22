//! `FOUND_ROWS()`. Every expected answer is MySQL 8.4.3's.

use super::recorded::check;

/// With `SQL_CALC_FOUND_ROWS`, the rows there are without the LIMIT.
#[tokio::test(flavor = "multi_thread")]
async fn all_rows_are_counted() {
    check(&[
        ("CREATE TABLE f (id INT PRIMARY KEY, a INT)", "ok 0"),
        ("INSERT INTO f VALUES (1,1),(2,1),(3,2),(4,2),(5,3),(6,3),(7,3)", "ok 7"),
        ("SELECT SQL_CALC_FOUND_ROWS id FROM f ORDER BY id LIMIT 2", "1 2"),
        ("SELECT FOUND_ROWS()", "7"),
        ("SELECT FOUND_ROWS()", "1"),
        ("SELECT SQL_CALC_FOUND_ROWS id FROM f WHERE id > 2 ORDER BY id DESC LIMIT 2 OFFSET 1", "6 5"),
        ("SELECT FOUND_ROWS(), FOUND_ROWS()", "5,5"),
        ("SELECT SQL_CALC_FOUND_ROWS id FROM f LIMIT 0", ""),
        ("SELECT FOUND_ROWS()", "7"),
        ("SELECT SQL_CALC_FOUND_ROWS id FROM f ORDER BY id LIMIT 100, 2", ""),
        ("SELECT FOUND_ROWS()", "7"),
        ("SELECT DISTINCT SQL_CALC_FOUND_ROWS a FROM f ORDER BY a LIMIT 1", "1"),
        ("SELECT FOUND_ROWS()", "3"),
        ("SELECT SQL_CALC_FOUND_ROWS a, COUNT(*) FROM f GROUP BY a HAVING COUNT(*) < 3 ORDER BY a LIMIT 1", "1,2"),
        ("SELECT FOUND_ROWS()", "2"),
        ("SELECT SQL_CALC_FOUND_ROWS id FROM f UNION ALL SELECT id FROM f ORDER BY id LIMIT 3", "1 1 2"),
        ("SELECT FOUND_ROWS()", "14"),
        ("(SELECT SQL_CALC_FOUND_ROWS id FROM f LIMIT 3) UNION ALL (SELECT id FROM f LIMIT 2) LIMIT 1", "1"),
        ("SELECT FOUND_ROWS()", "5"),
        ("(SELECT SQL_CALC_FOUND_ROWS id FROM f ORDER BY id LIMIT 3) LIMIT 2", "1 2"),
        ("SELECT FOUND_ROWS()", "7"),
        ("WITH c AS (SELECT * FROM f) SELECT SQL_CALC_FOUND_ROWS id FROM c ORDER BY id LIMIT 2", "1 2"),
        ("SELECT FOUND_ROWS()", "7"),
        ("SELECT SQL_CALC_FOUND_ROWS x.id FROM f x JOIN f y ON x.a = y.a ORDER BY x.id LIMIT 1", "1"),
        ("SELECT FOUND_ROWS()", "17"),
        ("SELECT SQL_CALC_FOUND_ROWS id INTO @x FROM f ORDER BY id LIMIT 1", "ok 1"),
        ("SELECT FOUND_ROWS(), @x", "7,1"),
        ("PREPARE s FROM 'SELECT SQL_CALC_FOUND_ROWS id FROM f WHERE id > ? ORDER BY id LIMIT ?'", "ok 0"),
        ("SET @a = 1, @b = 2", "ok 0"),
        ("EXECUTE s USING @a, @b", "2 3"),
        ("SELECT FOUND_ROWS()", "6"),
        ("CREATE PROCEDURE p() BEGIN SELECT SQL_CALC_FOUND_ROWS id FROM f ORDER BY id LIMIT 1; SET @in = FOUND_ROWS(); END", "ok 0"),
        ("CALL p()", "1"),
        ("SELECT @in, FOUND_ROWS()", "7,7"),
    ])
    .await;
}

/// Without it, the rows returned and those the OFFSET left out.
#[tokio::test(flavor = "multi_thread")]
async fn the_rows_returned_are_counted() {
    check(&[
        ("SELECT FOUND_ROWS()", "0"),
        ("CREATE TABLE f (id INT PRIMARY KEY, a INT)", "ok 0"),
        (
            "INSERT INTO f VALUES (1,1),(2,1),(3,2),(4,2),(5,3),(6,3),(7,3)",
            "ok 7",
        ),
        ("SELECT id FROM f WHERE id < 6 ORDER BY id", "1 2 3 4 5"),
        ("SELECT FOUND_ROWS()", "5"),
        ("SELECT id FROM f ORDER BY id LIMIT 2, 3", "3 4 5"),
        ("SELECT FOUND_ROWS()", "5"),
        ("SELECT id FROM f ORDER BY id LIMIT 100, 3", ""),
        ("SELECT FOUND_ROWS()", "7"),
        ("SELECT id FROM f ORDER BY a DESC, id LIMIT 100, 3", ""),
        ("SELECT FOUND_ROWS()", "7"),
        ("SELECT id FROM f LIMIT 0", ""),
        ("SELECT FOUND_ROWS()", "0"),
        (
            "SELECT id FROM f UNION ALL SELECT id FROM f ORDER BY id LIMIT 2",
            "1 1",
        ),
        ("SELECT FOUND_ROWS()", "2"),
        ("SELECT id FROM f WHERE id < 5 ORDER BY id", "1 2 3 4"),
        ("SET @n = FOUND_ROWS(), @m = FOUND_ROWS() * 2", "ok 0"),
        ("SELECT @n, @m", "4,8"),
        ("SELECT id FROM f WHERE id < 5 ORDER BY id", "1 2 3 4"),
        ("SELECT nosuch FROM f", "error 1054"),
        (
            "SELECT id, FOUND_ROWS() FROM f ORDER BY id LIMIT 2",
            "1,4 2,4",
        ),
        ("UPDATE f SET a = 1 WHERE id < 4", "ok 1"),
        ("SELECT FOUND_ROWS()", "3"),
        ("SELECT id FROM f WHERE id < 5 ORDER BY id", "1 2 3 4"),
        ("DELETE FROM f WHERE id = 1", "ok 1"),
        ("SELECT FOUND_ROWS()", "4"),
        ("CREATE TABLE g (id INT)", "ok 0"),
        ("INSERT INTO g SELECT id FROM f WHERE id < 4", "ok 2"),
        ("SELECT FOUND_ROWS()", "2"),
        ("SHOW TABLES LIKE 'g'", "g"),
        ("SELECT FOUND_ROWS()", "1"),
    ])
    .await;
}

/// The ORDER BY and LIMIT after a query in parentheses are its result's.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_in_parentheses_is_ordered_and_limited() {
    check(&[
        ("CREATE TABLE f (id INT PRIMARY KEY, a INT)", "ok 0"),
        ("INSERT INTO f VALUES (1,1),(2,1),(3,2),(4,2)", "ok 4"),
        ("(SELECT id FROM f ORDER BY id) LIMIT 2", "1 2"),
        ("(SELECT id FROM f ORDER BY id LIMIT 3) LIMIT 2", "1 2"),
        ("(SELECT id FROM f) ORDER BY id DESC", "4 3 2 1"),
        (
            "(SELECT id FROM f ORDER BY id LIMIT 3) ORDER BY id DESC LIMIT 2",
            "3 2",
        ),
        (
            "SELECT * FROM ((SELECT id FROM f ORDER BY id LIMIT 2) LIMIT 1) d",
            "1",
        ),
    ])
    .await;
}

/// A `SET` reads the session as a `SELECT` does.
#[tokio::test(flavor = "multi_thread")]
async fn set_reads_the_session() {
    check(&[
        (
            "CREATE TABLE t (id INT AUTO_INCREMENT PRIMARY KEY, a INT)",
            "ok 0",
        ),
        ("INSERT INTO t (a) VALUES (1),(2),(3)", "ok 3"),
        ("SET @l = LAST_INSERT_ID(), @r = ROW_COUNT()", "ok 0"),
        ("SELECT @l, @r", "1,3"),
        ("INSERT INTO t (a) VALUES (1),(2)", "ok 2"),
        ("SET @r = ROW_COUNT()", "ok 0"),
        ("SELECT @r", "2"),
        ("INSERT INTO t (a) VALUES (1)", "ok 1"),
        ("SET @l = LAST_INSERT_ID() + 1", "ok 0"),
        ("SELECT @l", "7"),
        ("SET @d = DATABASE() IS NOT NULL", "ok 0"),
        ("SELECT @d", "1"),
        ("SET @s = (SELECT MAX(a) FROM t)", "ok 0"),
        ("SELECT @s", "3"),
    ])
    .await;
}

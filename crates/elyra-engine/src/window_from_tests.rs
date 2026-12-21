//! Window functions over every FROM -- a derived table, a CTE, a view, a
//! join, none -- and what goes with them. Every expected value is one MySQL
//! 8.4.3 returned for the same statement.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, g INT, v INT, s VARCHAR(20), d DECIMAL(10,2), f DOUBLE, dt DATE, big BIGINT UNSIGNED NOT NULL DEFAULT 7, tm DATETIME, b VARCHAR(10) COLLATE utf8mb4_bin)",
        "INSERT INTO t VALUES (1,1,10,'a',1.50,0.5,'2024-01-01',1,'2024-01-01 10:00:00','x'),(2,1,20,'b',2.25,1.5,'2024-01-02',2,'2024-01-01 11:00:00','X'),(3,2,20,'c',NULL,2.5,'2024-01-04',3,'2024-01-02 10:00:00','y'),(4,2,NULL,NULL,4.00,NULL,NULL,4,NULL,'x'),(5,3,5,'A',-1.00,-3,'2024-01-04',5,'2024-01-04 10:00:00',NULL)",
        "CREATE TABLE u (id INT PRIMARY KEY, t_id INT, n INT)",
        "INSERT INTO u VALUES (1,1,100),(2,1,200),(3,2,300),(4,9,400)",
        "CREATE TABLE w (id INT, w1 VARCHAR(5))",
        "INSERT INTO w VALUES (1,'p'),(2,'q'),(2,'r'),(7,'z')",
        "CREATE TABLE e (a INT, b INT NOT NULL)",
        "CREATE VIEW vt AS SELECT id, g, v FROM t",
        "CREATE VIEW vw AS SELECT id, g, ROW_NUMBER() OVER (PARTITION BY g ORDER BY id) rn, SUM(v) OVER (ORDER BY id) sv FROM t",
        "CREATE VIEW va AS SELECT g, COUNT(*) c FROM t GROUP BY g",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let results = e.execute(sql, Privilege::Admin, s).await?;
    let Some(QueryResult::Rows(mut stream)) = results.into_iter().last() else {
        return Ok(Vec::new());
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

async fn check(cases: &[(&str, &[&str])]) {
    let (e, s) = engine().await;
    for (sql, want) in cases {
        // Twice: the second time through the plan cache.
        for _ in 0..2 {
            let got = rows(&e, &s, sql)
                .await
                .unwrap_or_else(|err| panic!("{sql}: {err}"));
            assert_eq!(got, *want, "{sql}");
        }
    }
}

/// Each statement's error code, and what its message holds.
async fn refused(cases: &[(&str, u16, &str)]) {
    let (e, s) = engine().await;
    for (sql, code, message) in cases {
        for _ in 0..2 {
            match rows(&e, &s, sql).await {
                Ok(got) => panic!("{sql}: answered {got:?}"),
                Err(err) => {
                    assert_eq!(err.mysql_code(), *code, "{sql}: {err}");
                    assert!(err.to_string().contains(message), "{sql}: {err}");
                }
            }
        }
    }
}

/// The rows of any FROM, not of a stored table alone.
#[tokio::test]
async fn a_window_runs_over_every_from() {
    check(&[
        (
            "SELECT id, COUNT(*) OVER () FROM (SELECT * FROM t) q ORDER BY id",
            &["1 5", "2 5", "3 5", "4 5", "5 5"],
        ),
        (
            "SELECT id, SUM(id) OVER (ORDER BY id) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 1", "2 3", "3 6", "4 10", "5 15"],
        ),
        (
            "SELECT id, ROW_NUMBER() OVER (ORDER BY v DESC, id) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 3", "2 1", "3 2", "4 5", "5 4"],
        ),
        (
            "SELECT id, LAG(id) OVER (ORDER BY id), LEAD(id, 2, 0) OVER (ORDER BY id) FROM (SELECT id FROM t UNION ALL SELECT 9) q ORDER BY id",
            &["1 NULL 3", "2 1 4", "3 2 5", "4 3 9", "5 4 0", "9 5 0"],
        ),
        (
            "SELECT id, COUNT(*) OVER (PARTITION BY id) FROM (SELECT id FROM t UNION SELECT t_id FROM u) q ORDER BY id",
            &["1 1", "2 1", "3 1", "4 1", "5 1", "9 1"],
        ),
        (
            "WITH c AS (SELECT id, g, v FROM t) SELECT id, RANK() OVER (PARTITION BY g ORDER BY v DESC) FROM c ORDER BY id",
            &["1 2", "2 1", "3 1", "4 2", "5 1"],
        ),
        (
            "WITH RECURSIVE r AS (SELECT 1 n UNION ALL SELECT n + 1 FROM r WHERE n < 4) SELECT n, SUM(n) OVER (ORDER BY n DESC) FROM r ORDER BY n",
            &["1 10", "2 9", "3 7", "4 4"],
        ),
        (
            "SELECT id, SUM(v) OVER (PARTITION BY g) FROM vt ORDER BY id",
            &["1 30", "2 30", "3 20", "4 20", "5 5"],
        ),
        (
            "SELECT id, rn, SUM(rn) OVER (ORDER BY id) FROM vw ORDER BY id",
            &["1 1 1", "2 2 3", "3 1 4", "4 2 6", "5 1 7"],
        ),
        (
            "SELECT t.id, u.n, ROW_NUMBER() OVER (PARTITION BY t.id ORDER BY u.n) FROM t JOIN u ON u.t_id = t.id ORDER BY 1, 2",
            &["1 100 1", "1 200 2", "2 300 1"],
        ),
        (
            "SELECT t.id, u.n, SUM(u.n) OVER (ORDER BY t.id, u.n) FROM t LEFT JOIN u ON u.t_id = t.id ORDER BY 1, 2",
            &["1 100 100", "1 200 300", "2 300 600", "3 NULL 600", "4 NULL 600", "5 NULL 600"],
        ),
        (
            "SELECT id, w1, COUNT(*) OVER (PARTITION BY id) FROM t JOIN w USING (id) ORDER BY id, w1",
            &["1 p 1", "2 q 2", "2 r 2"],
        ),
        (
            "SELECT id, COUNT(w1) OVER (ORDER BY id) FROM t NATURAL LEFT JOIN w ORDER BY id, w1",
            &["1 1", "2 3", "2 3", "3 3", "4 3", "5 3"],
        ),
        (
            "SELECT COUNT(*) OVER () FROM t, u LIMIT 1",
            &["20"],
        ),
        (
            "SELECT COUNT(*) OVER (), ROW_NUMBER() OVER ()",
            &["1 1"],
        ),
        (
            "SELECT ORDINAL_POSITION p, LAG(COLUMN_NAME) OVER (ORDER BY ORDINAL_POSITION) FROM information_schema.COLUMNS WHERE TABLE_NAME = 'u' AND TABLE_SCHEMA = DATABASE() ORDER BY p",
            &["1 NULL", "2 id", "3 t_id"],
        ),
        (
            "SELECT q.*, ROW_NUMBER() OVER (ORDER BY q.id) rn FROM (SELECT id, v FROM t) q WHERE v > 5 ORDER BY rn DESC",
            &["3 20 3", "2 20 2", "1 10 1"],
        ),
    ])
    .await;
}

#[tokio::test]
async fn each_function_gives_mysqls_values() {
    check(&[
        (
            "SELECT id, ROW_NUMBER() OVER w, RANK() OVER w, DENSE_RANK() OVER w, PERCENT_RANK() OVER w, CUME_DIST() OVER w, NTILE(2) OVER w FROM t WINDOW w AS (ORDER BY v) ORDER BY id",
            &["1 3 3 3 0.5 0.6 1", "2 4 4 4 0.75 1 2", "3 5 4 4 0.75 1 2", "4 1 1 1 0 0.2 1", "5 2 2 2 0.25 0.4 1"],
        ),
        (
            "SELECT id, FIRST_VALUE(s) OVER w, LAST_VALUE(s) OVER w, NTH_VALUE(s, 2) OVER w FROM (SELECT * FROM t) q WINDOW w AS (ORDER BY id) ORDER BY id",
            &["1 a a NULL", "2 a b b", "3 a c b", "4 a NULL b", "5 a A b"],
        ),
        (
            "SELECT id, LAG(v, 0) OVER w, LAG(v, 1, id * 100) OVER w, LEAD(d, 1, 0) OVER w, LAG(big, 1, 0) OVER w, LAG(v, 1, 1.5) OVER w FROM t WINDOW w AS (ORDER BY id) ORDER BY id",
            &["1 10 100 2.25 0 1.5", "2 20 10 NULL 1 10.0", "3 20 20 4.00 2 20.0", "4 NULL 20 -1.00 3 20.0", "5 5 NULL 0.00 4 NULL"],
        ),
        (
            "SELECT id, STDDEV(v) OVER w, VAR_SAMP(v) OVER w, VAR_POP(v) OVER w, STDDEV_SAMP(v) OVER w FROM t WINDOW w AS (ORDER BY id) ORDER BY id",
            &["1 0 NULL 0 NULL", "2 5 50 25 7.0710678118654755", "3 4.714045207910316 33.33333333333333 22.222222222222218 5.773502691896257", "4 4.714045207910316 33.33333333333333 22.222222222222218 5.773502691896257", "5 6.49519052838329 56.25 42.1875 7.5"],
        ),
        (
            "SELECT id, BIT_AND(id) OVER w, BIT_OR(id) OVER w, BIT_XOR(id) OVER w FROM t WINDOW w AS (ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING) ORDER BY id",
            &["1 18446744073709551615 0 0", "2 1 1 1", "3 0 3 3", "4 2 3 1", "5 0 7 7"],
        ),
        (
            "SELECT id, JSON_ARRAYAGG(v) OVER w, JSON_OBJECTAGG(id, s) OVER w FROM t WINDOW w AS (ORDER BY id ROWS 1 PRECEDING) ORDER BY id",
            &["1 [10] {\"1\": \"a\"}", "2 [10, 20] {\"1\": \"a\", \"2\": \"b\"}", "3 [20, 20] {\"2\": \"b\", \"3\": \"c\"}", "4 [20, null] {\"3\": \"c\", \"4\": null}", "5 [null, 5] {\"4\": null, \"5\": \"A\"}"],
        ),
        (
            "SELECT id, SUM(dt) OVER w, AVG(d) OVER w, SUM(f) OVER w, MIN(s) OVER w, MAX(b) OVER w FROM t WINDOW w AS (ORDER BY id) ORDER BY id",
            &["1 20240101 1.500000 0.5 a x", "2 40480203 1.875000 2 a x", "3 60720307 1.875000 4.5 a y", "4 60720307 2.583333 4.5 a y", "5 80960411 1.687500 1.5 a y"],
        ),
        (
            "SELECT id, NTILE(3) OVER (ORDER BY id), NTILE(100000000000) OVER (ORDER BY id) FROM t ORDER BY id",
            &["1 1 1", "2 1 2", "3 2 3", "4 2 4", "5 3 5"],
        ),
    ])
    .await;
}

#[tokio::test]
async fn a_frame_is_mysqls() {
    check(&[
        (
            "SELECT id, SUM(v) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING), COUNT(v) OVER (ORDER BY id ROWS BETWEEN 9 PRECEDING AND 2 PRECEDING), COUNT(*) OVER (ORDER BY id ROWS BETWEEN 2 FOLLOWING AND 9 FOLLOWING) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 30 0 3", "2 50 0 2", "3 40 1 1", "4 25 2 0", "5 5 3 0"],
        ),
        (
            "SELECT id, SUM(v) OVER (ORDER BY v RANGE BETWEEN 10 PRECEDING AND CURRENT ROW), COUNT(*) OVER (ORDER BY v DESC RANGE BETWEEN 5 PRECEDING AND 5 FOLLOWING), COUNT(*) OVER (ORDER BY v RANGE BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 15 2 2", "2 50 2 0", "3 50 2 0", "4 NULL 1 5", "5 5 2 3"],
        ),
        (
            "SELECT id, COUNT(*) OVER (ORDER BY dt RANGE BETWEEN INTERVAL 2 DAY PRECEDING AND CURRENT ROW), COUNT(*) OVER (ORDER BY tm RANGE BETWEEN CURRENT ROW AND INTERVAL '1 1' DAY_HOUR FOLLOWING) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 1 3", "2 2 2", "3 3 1", "4 1 1", "5 3 1"],
        ),
        (
            "SELECT id, COUNT(*) OVER (ORDER BY d RANGE BETWEEN 0.75 PRECEDING AND 0.75 FOLLOWING), COUNT(*) OVER (ORDER BY f RANGE BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 2 2", "2 2 3", "3 1 2", "4 1 1", "5 1 1"],
        ),
        (
            "SELECT id, FIRST_VALUE(v) OVER (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING), LAST_VALUE(v) OVER (ORDER BY id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING), MAX(v) OVER (ORDER BY id ROWS BETWEEN 3 PRECEDING AND 2 PRECEDING) FROM (SELECT * FROM t) q ORDER BY id",
            &["1 20 20 NULL", "2 20 NULL NULL", "3 NULL 5 10", "4 5 5 20", "5 NULL NULL 20"],
        ),
        (
            "SELECT x, SUM(x) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM (SELECT 1 id, 9007199254740993 x UNION ALL SELECT 2, 1 UNION ALL SELECT 3, 9007199254740993) q ORDER BY id",
            &["9007199254740993 9007199254740993", "1 9007199254740994", "9007199254740993 9007199254740994"],
        ),
        (
            "SELECT id, SUM(x) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) - 1e20 * (id < 3) d FROM (SELECT 1 id, 1e20 x UNION ALL SELECT 2, 1e0 UNION ALL SELECT 3, 2e0) q ORDER BY id",
            &["1 0", "2 0", "3 3"],
        ),
    ])
    .await;
}

#[tokio::test]
async fn a_window_goes_with_every_clause() {
    check(&[
        (
            "SELECT id, COUNT(*) OVER () FROM (SELECT * FROM t) q WHERE v >= 10 ORDER BY id",
            &["1 3", "2 3", "3 3"],
        ),
        (
            "SELECT g, SUM(v) s, SUM(SUM(v)) OVER () a FROM (SELECT * FROM t) q GROUP BY g HAVING SUM(v) > 10 ORDER BY g",
            &["1 30 50", "2 20 50"],
        ),
        (
            "SELECT g, COUNT(*) c, RANK() OVER (ORDER BY COUNT(*) DESC, g) FROM vt GROUP BY g ORDER BY g",
            &["1 2 1", "2 2 2", "3 1 3"],
        ),
        (
            "SELECT g, id, SUM(v) s, SUM(SUM(v)) OVER (PARTITION BY g) r, GROUPING(g) x FROM (SELECT * FROM t) q GROUP BY g, id WITH ROLLUP",
            &["NULL NULL 55 55 1", "1 1 10 60 0", "1 2 20 60 0", "1 NULL 30 60 0", "2 3 20 40 0", "2 4 NULL 40 0", "2 NULL 20 40 0", "3 5 5 10 0", "3 NULL 5 10 0"],
        ),
        (
            "SELECT DISTINCT g, COUNT(*) OVER (PARTITION BY g) c FROM (SELECT * FROM t) q ORDER BY g",
            &["1 2", "2 2", "3 1"],
        ),
        (
            "SELECT DISTINCT COUNT(*) OVER (PARTITION BY g) c FROM (SELECT * FROM t) q ORDER BY c",
            &["1", "2"],
        ),
        (
            "SELECT id, ROW_NUMBER() OVER (ORDER BY id DESC) r FROM (SELECT * FROM t) q ORDER BY r LIMIT 2 OFFSET 1",
            &["4 2", "3 3"],
        ),
        (
            "SELECT id FROM (SELECT * FROM t) q ORDER BY SUM(id) OVER (ORDER BY id DESC)",
            &["5", "4", "3", "2", "1"],
        ),
        (
            "SELECT id, SUM(v) OVER w1 a, COUNT(*) OVER (w2 ROWS 1 PRECEDING) b FROM (SELECT * FROM t) q WINDOW w1 AS (PARTITION BY g), w2 AS (w1 ORDER BY id) ORDER BY id",
            &["1 30 1", "2 30 2", "3 20 1", "4 20 2", "5 5 1"],
        ),
        (
            "SELECT id, v FROM t HAVING v > 5 ORDER BY ROW_NUMBER() OVER (ORDER BY id DESC)",
            &["3 20", "2 20", "1 10"],
        ),
        (
            "SELECT id, COUNT(*) OVER () c FROM t HAVING id > 2 ORDER BY id",
            &["3 3", "4 3", "5 3"],
        ),
        (
            "SELECT id, ROW_NUMBER() OVER (ORDER BY v DESC) FROM (SELECT * FROM t) q",
            &["2 1", "3 2", "1 3", "5 4", "4 5"],
        ),
        (
            "SELECT id, RANK() OVER (ORDER BY g DESC) FROM t LIMIT 3",
            &["5 1", "3 2", "4 2"],
        ),
        (
            "(SELECT id, ROW_NUMBER() OVER (ORDER BY id DESC) r FROM t ORDER BY id LIMIT 2) UNION ALL (SELECT id, COUNT(*) OVER () FROM (SELECT * FROM u) z ORDER BY id LIMIT 2)",
            &["1 5", "2 4", "1 4", "2 4"],
        ),
    ])
    .await;
}

#[tokio::test]
async fn a_window_stands_inside_an_expression_and_a_subquery() {
    check(&[
        (
            "SELECT id, SUM(id) OVER () / COUNT(*) OVER () a, SUM(id) OVER (ORDER BY id) - id b, CONCAT(ROW_NUMBER() OVER (ORDER BY id), '-', s) c FROM (SELECT * FROM t) q ORDER BY id",
            &["1 3.0000 0 1-a", "2 3.0000 1 2-b", "3 3.0000 3 3-c", "4 3.0000 6 NULL", "5 3.0000 10 5-A"],
        ),
        (
            "SELECT id, COALESCE(LAG(d) OVER (ORDER BY id), 0) a, CASE WHEN LAG(g) OVER (ORDER BY id) = g THEN 'same' ELSE 'new' END b FROM (SELECT * FROM t) q ORDER BY id",
            &["1 0.00 new", "2 1.50 same", "3 2.25 new", "4 0.00 same", "5 4.00 new"],
        ),
        (
            "SELECT id FROM t WHERE id IN (SELECT rn FROM (SELECT ROW_NUMBER() OVER (ORDER BY id) rn FROM t) z WHERE rn < 3) ORDER BY id",
            &["1", "2"],
        ),
        (
            "SELECT id, (SELECT COUNT(*) OVER () FROM u WHERE u.t_id = t.id LIMIT 1) c FROM t ORDER BY id",
            &["1 2", "2 1", "3 NULL", "4 NULL", "5 NULL"],
        ),
        (
            "SELECT id, SUM((SELECT COUNT(*) FROM u WHERE u.t_id = t.id)) OVER (ORDER BY id) c FROM t ORDER BY id",
            &["1 2", "2 3", "3 3", "4 3", "5 3"],
        ),
        (
            "SELECT id, COUNT(*) OVER () = (SELECT COUNT(*) FROM t) x FROM (SELECT * FROM t) q ORDER BY id",
            &["1 1", "2 1", "3 1", "4 1", "5 1"],
        ),
        (
            "SELECT MAX(r) FROM (SELECT ROW_NUMBER() OVER () r FROM t UNION ALL SELECT 2 * COUNT(*) OVER () FROM u) z",
            &["8"],
        ),
    ])
    .await;
}

/// A join by a key looked its bytes up: a `ROW_NUMBER()`, a BIGINT UNSIGNED,
/// found no INT.
#[tokio::test]
async fn a_number_of_another_type_finds_its_key() {
    check(&[
        (
            "SELECT a.id, u.id FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY id) rn FROM t) a JOIN u ON u.id = a.rn ORDER BY 1",
            &["1 1", "2 2", "3 3", "4 4"],
        ),
        (
            "SELECT a.id, u.id FROM t a JOIN u ON u.id = a.big ORDER BY 1",
            &["1 1", "2 2", "3 3", "4 4"],
        ),
        (
            "SELECT a.id, u.id FROM (SELECT id, SUM(1) OVER (ORDER BY id) s FROM t) a JOIN u ON u.id = a.s ORDER BY 1",
            &["1 1", "2 2", "3 3", "4 4"],
        ),
        (
            "SELECT a.id, u.id FROM (SELECT id, id + 0e0 s FROM t) a JOIN u ON u.id = a.s ORDER BY 1",
            &["1 1", "2 2", "3 3", "4 4"],
        ),
        (
            "SELECT a.id, u.id FROM (SELECT id, id + 0.5 s FROM t) a LEFT JOIN u ON u.id = a.s ORDER BY 1",
            &["1 NULL", "2 NULL", "3 NULL", "4 NULL", "5 NULL"],
        ),
    ])
    .await;
}

/// What MySQL refuses is refused, never answered without the window.
#[tokio::test]
async fn a_window_that_mysql_refuses_is_refused() {
    refused(&[
        ("SELECT id FROM t WHERE ROW_NUMBER() OVER () = 1", 3593, "You cannot use the window function 'row_number' in this context.'"),
        ("SELECT id FROM t GROUP BY ROW_NUMBER() OVER ()", 3593, "You cannot use the window function 'row_number' in this context.'"),
        ("SELECT id FROM t HAVING COUNT(*) OVER () = 1", 3593, "You cannot use the window function 'count' in this context.'"),
        ("SELECT id, ROW_NUMBER() OVER () rn FROM t HAVING rn = 1", 3594, "You cannot use the alias 'rn' of an expression containing a window function in this context.'"),
        ("SELECT SUM(ROW_NUMBER() OVER ()) FROM (SELECT * FROM t) q", 3593, "You cannot use the window function 'row_number' in this context.'"),
        ("SELECT t.id FROM t JOIN u ON COUNT(*) OVER () = u.id", 3593, "You cannot use the window function 'count' in this context.'"),
        ("SELECT ROW_NUMBER() OVER (ORDER BY ROW_NUMBER() OVER ()) FROM t", 3595, "You cannot nest a window function in the specification of window '<unnamed window>'."),
        ("SELECT SUM(v) OVER nope FROM (SELECT * FROM t) q", 3579, "Window name 'nope' is not defined."),
        ("SELECT id FROM t WINDOW w AS (PARTITION BY g), w AS (ORDER BY id)", 3591, "Window 'w' is defined twice."),
        ("SELECT SUM(v) OVER w2 FROM t WINDOW w AS (w2), w2 AS (w)", 3580, "There is a circularity in the window dependency graph."),
        ("SELECT SUM(v) OVER (w PARTITION BY v) FROM t WINDOW w AS (ORDER BY id)", 3581, "A window which depends on another cannot define partitioning."),
        ("SELECT SUM(v) OVER (w) FROM t WINDOW w AS (PARTITION BY g ROWS 1 PRECEDING)", 3582, "Window 'w' has a frame definition, so cannot be referenced by another window."),
        ("SELECT SUM(v) OVER (w ORDER BY v) FROM t WINDOW w AS (ORDER BY id)", 3583, "Window '<unnamed window>' cannot inherit 'w' since both contain an ORDER BY clause."),
        ("SELECT SUM(v) OVER (ROWS BETWEEN CURRENT ROW AND 1 PRECEDING) FROM t", 3586, "Window '<unnamed window>': frame start or end is negative, NULL or of non-integral type"),
        ("SELECT SUM(v) OVER (ORDER BY s RANGE 1 PRECEDING) FROM (SELECT * FROM t) q", 3587, "Window '<unnamed window>' with RANGE N PRECEDING/FOLLOWING frame requires exactly one ORDER BY expression, of numeric or temporal type"),
        ("SELECT SUM(v) OVER (ORDER BY dt RANGE 1 PRECEDING) FROM (SELECT * FROM t) q", 3588, "Window '<unnamed window>' with RANGE frame has ORDER BY expression of datetime type. Only INTERVAL bound value allowed."),
        ("SELECT SUM(v) OVER (ORDER BY id RANGE INTERVAL 1 DAY PRECEDING) FROM (SELECT * FROM t) q", 3589, "Window '<unnamed window>' with RANGE frame has ORDER BY expression of numeric type, INTERVAL bound value not allowed."),
        ("SELECT SUM(v) OVER (ORDER BY id ROWS INTERVAL 1 DAY PRECEDING) FROM t", 3596, "Window '<unnamed window>': INTERVAL can only be used with RANGE frames."),
        ("SELECT NTILE(0) OVER () FROM t", 1210, "Incorrect arguments to ntile"),
        ("SELECT NTH_VALUE(v, 0) OVER () FROM t", 1210, "Incorrect arguments to nth_value"),
        ("SELECT COUNT(DISTINCT v) OVER () FROM (SELECT * FROM t) q", 1235, "This version of MySQL doesn't yet support '<window function>(DISTINCT ..)'"),
        ("SELECT GROUP_CONCAT(v) OVER () FROM (SELECT * FROM t) q", 1235, "This version of MySQL doesn't yet support 'group_concat as window function'"),
        ("SELECT LAG(v) IGNORE NULLS OVER (ORDER BY id) FROM t", 1235, "This version of MySQL doesn't yet support 'IGNORE NULLS'"),
        ("SELECT id, v FROM t UNION SELECT id, n FROM u ORDER BY COUNT(*) OVER ()", 3028, "Expression #1 of ORDER BY contains aggregate function and applies to a UNION, EXCEPT or INTERSECT"),
        ("WITH RECURSIVE r AS (SELECT 1 n UNION ALL SELECT n + COUNT(*) OVER () FROM r WHERE n < 4) SELECT n FROM r", 3575, "Recursive Common Table Expression 'r' can contain neither aggregation nor window functions in recursive query block"),
        ("SELECT ROW_NUMBER() FROM t", 1064, ""),
        ("SELECT RANK(1) OVER () FROM t", 1064, ""),
        ("SELECT LAG(v, -1) OVER () FROM t", 1064, ""),
        ("SELECT UPPER(s) OVER () FROM t", 1064, ""),
        ("SELECT NTILE(id) OVER () FROM t", 1327, "Undeclared variable: id"),
        ("UPDATE t SET v = ROW_NUMBER() OVER ()", 3593, "You cannot use the window function 'row_number' in this context.'"),
        ("DELETE FROM t WHERE COUNT(*) OVER () = 0", 3593, "You cannot use the window function 'count' in this context.'"),
        ("INSERT INTO e VALUES (SUM(1) OVER (), 1)", 3593, "You cannot use the window function 'sum' in this context.'"),
        ("SET @x = ROW_NUMBER() OVER ()", 3593, "You cannot use the window function 'row_number' in this context.'"),
        ("CREATE TABLE gx (a INT, b INT AS (ROW_NUMBER() OVER ()))", 3593, "You cannot use the window function 'row_number' in this context.'"),
    ])
    .await;
}

#[tokio::test]
async fn a_window_fills_a_table() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE c1 AS SELECT id, ROW_NUMBER() OVER (ORDER BY id DESC) rn, \
         SUM(v) OVER (ORDER BY id) x FROM (SELECT * FROM t) q",
        "INSERT INTO e SELECT SUM(v) OVER (ORDER BY id), COUNT(*) OVER () FROM (SELECT * FROM t) q",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    assert_eq!(
        rows(&e, &s, "SELECT * FROM c1 ORDER BY id").await.unwrap(),
        ["1 5 10", "2 4 30", "3 3 50", "4 2 50", "5 1 55"]
    );
    assert_eq!(
        rows(&e, &s, "SELECT * FROM e ORDER BY a").await.unwrap(),
        ["10 5", "30 5", "50 5", "50 5", "55 5"]
    );
}

#[tokio::test]
async fn a_prepared_window_reads_its_parameters() {
    let (e, s) = engine().await;
    e.execute(
        "PREPARE p FROM 'SELECT id, NTILE(?) OVER (ORDER BY id), LAG(id, ?, ?) OVER (ORDER BY id) \
         FROM (SELECT * FROM t) q WHERE id < ?'",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap();
    rows(&e, &s, "SET @a = 2, @b = 1, @c = 77, @d = 5")
        .await
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            rows(&e, &s, "EXECUTE p USING @a, @b, @c, @d")
                .await
                .unwrap(),
            ["1 1 77", "2 1 1", "3 2 2", "4 2 3"]
        );
    }
    rows(&e, &s, "SET @a = 0").await.unwrap();
    let err = rows(&e, &s, "EXECUTE p USING @a, @b, @c, @d")
        .await
        .unwrap_err();
    assert_eq!(err.mysql_code(), 1210, "{err}");
}

/// A moving frame over many floats is not summed from its first row for
/// every row, nor one of many rows held up by its size.
#[tokio::test]
async fn a_wide_frame_over_many_rows_is_quick() {
    let (e, s) = engine().await;
    let got = rows(
        &e,
        &s,
        "WITH RECURSIVE n AS (SELECT 1 i UNION ALL SELECT i + 1 FROM n WHERE i < 900) \
         SELECT MAX(x), MIN(y), MAX(z) FROM (SELECT \
         SUM(1e0) OVER (ORDER BY a.i, b.i ROWS BETWEEN 20000 PRECEDING AND CURRENT ROW) x, \
         MIN(b.i) OVER (ORDER BY a.i, b.i ROWS BETWEEN 20000 PRECEDING AND CURRENT ROW) y, \
         NTILE(4) OVER (ORDER BY a.i) z FROM n a JOIN n b ON b.i <= 50) q",
    )
    .await
    .unwrap();
    assert_eq!(got, ["20001 1 4"]);
}

/// Keys of every kind, and keys and arguments of two (`IF(x, 1, 'a')`), which
/// are text.
#[tokio::test]
async fn a_window_sorts_any_key() {
    check(&[
        (
            "SELECT id, MAX(IF(id%2,id,s)) OVER (ORDER BY id) x, MIN(IF(id%2,id,s)) OVER () y FROM t ORDER BY id",
            &["1 1 1", "2 b 1", "3 b 1", "4 b 1", "5 b 1"],
        ),
        (
            "SELECT a.id, ROW_NUMBER() OVER (ORDER BY IF(a.id % 3 = 0, a.id + b.id, CONCAT(a.s, b.id)), a.id, b.id) x FROM t a JOIN u b ORDER BY 1, 2",
            &["1 9", "1 11", "1 13", "1 15", "2 17", "2 18", "2 19", "2 20", "3 5", "3 6", "3 7", "3 8", "4 1", "4 2", "4 3", "4 4", "5 10", "5 12", "5 14", "5 16"],
        ),
        (
            "SELECT id, RANK() OVER (PARTITION BY s ORDER BY b) x, DENSE_RANK() OVER (ORDER BY s DESC) y, ROW_NUMBER() OVER (ORDER BY g DESC, v, id DESC) z, RANK() OVER (ORDER BY f) w FROM t ORDER BY id",
            &["1 2 3 4 3", "2 1 2 5 4", "3 1 1 3 5", "4 1 4 2 1", "5 1 3 1 2"],
        ),
    ])
    .await;
}

/// `RANK() OVER (ORDER BY v)` tells how `v` sorts: an account without SELECT
/// on that column got the ranks (MySQL 1143).
#[tokio::test]
async fn a_window_reads_only_granted_columns() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER pw IDENTIFIED BY 'pw-secret-1'",
        "GRANT SELECT (id, g) ON t TO pw",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    let user = e.session();
    for (sql, code) in [
        (
            "SELECT id, RANK() OVER (PARTITION BY g ORDER BY id) FROM t",
            None,
        ),
        ("SELECT id, RANK() OVER (ORDER BY v) FROM t", Some(1143)),
        (
            "SELECT id, COUNT(*) OVER (PARTITION BY v) FROM t",
            Some(1143),
        ),
        (
            "SELECT id, RANK() OVER w FROM t WINDOW w AS (ORDER BY v)",
            Some(1143),
        ),
        (
            "SELECT id FROM t ORDER BY RANK() OVER (ORDER BY v)",
            Some(1143),
        ),
        // The order of an aggregate tells the same.
        ("SELECT GROUP_CONCAT(id ORDER BY id DESC) FROM t", None),
        ("SELECT GROUP_CONCAT(id ORDER BY v) FROM t", Some(1143)),
        (
            "SELECT g, GROUP_CONCAT(DISTINCT id ORDER BY v + 0 DESC SEPARATOR ';') FROM t GROUP BY g",
            Some(1143),
        ),
    ] {
        let got = e.execute_as(sql, Privilege::Read, "pw", &user).await;
        assert_eq!(got.err().map(|err| err.mysql_code()), code, "{sql}");
    }
}

/// A join that looks its rows up by an index answers as one that compares
/// them. A key of another type than the column's found no row: text, or a
/// DATE beside a DATETIME, joined nothing.
#[tokio::test]
async fn an_index_join_compares_other_types() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE ji (id INT PRIMARY KEY, k INT)",
        "INSERT INTO ji VALUES (1,1),(2,2),(3,7)",
        "CREATE TABLE jik (id INT PRIMARY KEY, k INT, KEY (k))",
        "INSERT INTO jik VALUES (1,1),(2,2),(3,7)",
        "CREATE TABLE jb (id INT PRIMARY KEY, k BIGINT)",
        "INSERT INTO jb VALUES (1,1),(2,9007199254740993),(3,7)",
        "CREATE TABLE jbk (id INT PRIMARY KEY, k BIGINT, KEY (k))",
        "INSERT INTO jbk VALUES (1,1),(2,9007199254740993),(3,7)",
        "CREATE TABLE ju (id INT PRIMARY KEY, k BIGINT UNSIGNED)",
        "INSERT INTO ju VALUES (1,1),(2,18446744073709551615),(3,7)",
        "CREATE TABLE juk (id INT PRIMARY KEY, k BIGINT UNSIGNED, KEY (k))",
        "INSERT INTO juk VALUES (1,1),(2,18446744073709551615),(3,7)",
        "CREATE TABLE jd (id INT PRIMARY KEY, k DECIMAL(12,2))",
        "INSERT INTO jd VALUES (1,1),(2,1.5),(3,7)",
        "CREATE TABLE jdk (id INT PRIMARY KEY, k DECIMAL(12,2), KEY (k))",
        "INSERT INTO jdk VALUES (1,1),(2,1.5),(3,7)",
        "CREATE TABLE jf (id INT PRIMARY KEY, k DOUBLE)",
        "INSERT INTO jf VALUES (1,1),(2,1.5),(3,7)",
        "CREATE TABLE jfk (id INT PRIMARY KEY, k DOUBLE, KEY (k))",
        "INSERT INTO jfk VALUES (1,1),(2,1.5),(3,7)",
        "CREATE TABLE jv (id INT PRIMARY KEY, k VARCHAR(30))",
        "INSERT INTO jv VALUES (1,'1'),(2,'01'),(3,'1.5'),(4,'9007199254740993'),(5,'2024-01-05'),(6,'2024-1-5'),(7,'x')",
        "CREATE TABLE jvk (id INT PRIMARY KEY, k VARCHAR(30), KEY (k))",
        "INSERT INTO jvk VALUES (1,'1'),(2,'01'),(3,'1.5'),(4,'9007199254740993'),(5,'2024-01-05'),(6,'2024-1-5'),(7,'x')",
        "CREATE TABLE ja (id INT PRIMARY KEY, k DATE)",
        "INSERT INTO ja VALUES (1,'2024-01-05'),(2,'2024-02-01')",
        "CREATE TABLE jak (id INT PRIMARY KEY, k DATE, KEY (k))",
        "INSERT INTO jak VALUES (1,'2024-01-05'),(2,'2024-02-01')",
        "CREATE TABLE jt (id INT PRIMARY KEY, k DATETIME)",
        "INSERT INTO jt VALUES (1,'2024-01-05'),(2,'2024-02-01 10:00:00')",
        "CREATE TABLE jtk (id INT PRIMARY KEY, k DATETIME, KEY (k))",
        "INSERT INTO jtk VALUES (1,'2024-01-05'),(2,'2024-02-01 10:00:00')",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    for (sql, want) in [
        ("SELECT a.id, b.id FROM ji a LEFT JOIN jbk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ji LIMIT 9) a JOIN jbk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ji a LEFT JOIN juk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ji LIMIT 9) a JOIN juk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ji a LEFT JOIN jdk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ji LIMIT 9) a JOIN jdk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ji a LEFT JOIN jfk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ji LIMIT 9) a JOIN jfk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ji a LEFT JOIN jvk b ON b.k = a.k ORDER BY 1, 2", "1 1;1 2;2 NULL;3 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ji LIMIT 9) a JOIN jvk b ON a.k = b.k ORDER BY 1, 2", "1 1;1 2"),
        ("SELECT a.id, b.id FROM jb a LEFT JOIN jik b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jb LIMIT 9) a JOIN jik b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jb a LEFT JOIN juk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jb LIMIT 9) a JOIN juk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jb a LEFT JOIN jdk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jb LIMIT 9) a JOIN jdk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jb a LEFT JOIN jfk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jb LIMIT 9) a JOIN jfk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jb a LEFT JOIN jvk b ON b.k = a.k ORDER BY 1, 2", "1 1;1 2;2 4;3 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jb LIMIT 9) a JOIN jvk b ON a.k = b.k ORDER BY 1, 2", "1 1;1 2;2 4"),
        ("SELECT a.id, b.id FROM ju a LEFT JOIN jik b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ju LIMIT 9) a JOIN jik b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ju a LEFT JOIN jbk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ju LIMIT 9) a JOIN jbk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ju a LEFT JOIN jdk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ju LIMIT 9) a JOIN jdk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ju a LEFT JOIN jfk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ju LIMIT 9) a JOIN jfk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM ju a LEFT JOIN jvk b ON b.k = a.k ORDER BY 1, 2", "1 1;1 2;2 NULL;3 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ju LIMIT 9) a JOIN jvk b ON a.k = b.k ORDER BY 1, 2", "1 1;1 2"),
        ("SELECT a.id, b.id FROM jd a LEFT JOIN jik b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jd LIMIT 9) a JOIN jik b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jd a LEFT JOIN jbk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jd LIMIT 9) a JOIN jbk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jd a LEFT JOIN juk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jd LIMIT 9) a JOIN juk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jd a LEFT JOIN jfk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 2;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jd LIMIT 9) a JOIN jfk b ON a.k = b.k ORDER BY 1, 2", "1 1;2 2;3 3"),
        ("SELECT a.id, b.id FROM jd a LEFT JOIN jvk b ON b.k = a.k ORDER BY 1, 2", "1 1;1 2;2 3;3 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jd LIMIT 9) a JOIN jvk b ON a.k = b.k ORDER BY 1, 2", "1 1;1 2;2 3"),
        ("SELECT a.id, b.id FROM jf a LEFT JOIN jik b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jf LIMIT 9) a JOIN jik b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jf a LEFT JOIN jbk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jf LIMIT 9) a JOIN jbk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jf a LEFT JOIN juk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jf LIMIT 9) a JOIN juk b ON a.k = b.k ORDER BY 1, 2", "1 1;3 3"),
        ("SELECT a.id, b.id FROM jf a LEFT JOIN jdk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 2;3 3"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jf LIMIT 9) a JOIN jdk b ON a.k = b.k ORDER BY 1, 2", "1 1;2 2;3 3"),
        ("SELECT a.id, b.id FROM jf a LEFT JOIN jvk b ON b.k = a.k ORDER BY 1, 2", "1 1;1 2;2 3;3 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jf LIMIT 9) a JOIN jvk b ON a.k = b.k ORDER BY 1, 2", "1 1;1 2;2 3"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN jik b ON b.k = a.k ORDER BY 1, 2", "1 1;2 1;3 NULL;4 NULL;5 NULL;6 NULL;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jv LIMIT 9) a JOIN jik b ON a.k = b.k ORDER BY 1, 2", "1 1;2 1"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN jbk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 1;3 NULL;4 2;5 NULL;6 NULL;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jv LIMIT 9) a JOIN jbk b ON a.k = b.k ORDER BY 1, 2", "1 1;2 1;4 2"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN juk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 1;3 NULL;4 NULL;5 NULL;6 NULL;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jv LIMIT 9) a JOIN juk b ON a.k = b.k ORDER BY 1, 2", "1 1;2 1"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN jdk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 1;3 2;4 NULL;5 NULL;6 NULL;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jv LIMIT 9) a JOIN jdk b ON a.k = b.k ORDER BY 1, 2", "1 1;2 1;3 2"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN jfk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 1;3 2;4 NULL;5 NULL;6 NULL;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jv LIMIT 9) a JOIN jfk b ON a.k = b.k ORDER BY 1, 2", "1 1;2 1;3 2"),
        ("SELECT a.id, b.id FROM ja a LEFT JOIN jtk b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM ja LIMIT 9) a JOIN jtk b ON a.k = b.k ORDER BY 1, 2", "1 1"),
        ("SELECT a.id, b.id FROM jt a LEFT JOIN jak b ON b.k = a.k ORDER BY 1, 2", "1 1;2 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jt LIMIT 9) a JOIN jak b ON a.k = b.k ORDER BY 1, 2", "1 1"),
        ("SELECT a.id, b.id FROM jt a LEFT JOIN jvk b ON b.k = a.k ORDER BY 1, 2", "1 5;1 6;2 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jt LIMIT 9) a JOIN jvk b ON a.k = b.k ORDER BY 1, 2", "1 5;1 6"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN jtk b ON b.k = a.k ORDER BY 1, 2", "1 NULL;2 NULL;3 NULL;4 NULL;5 1;6 1;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, k FROM jv LIMIT 9) a JOIN jtk b ON a.k = b.k ORDER BY 1, 2", "5 1;6 1"),
        ("SELECT a.id, b.id FROM jv a LEFT JOIN jik b ON b.k = a.k LIMIT 9", "1 1;2 1;3 NULL;4 NULL;5 NULL;6 NULL;7 NULL"),
        ("SELECT a.id, b.id FROM (SELECT id, CAST(id AS CHAR) s FROM ji) a JOIN jik b ON b.id = a.s ORDER BY 1", "1 1;2 2;3 3"),
    ] {
        let got = rows(&e, &s, sql).await.unwrap().join(";");
        assert_eq!(got, want, "{sql}");
    }
}

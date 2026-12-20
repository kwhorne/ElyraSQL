//! Subqueries that read a grouped query's group (an outer column, or an
//! aggregate of the outer query inside them), window functions in the
//! shapes the grouped window path refused, and the names MySQL's GROUP BY
//! and HAVING read over merged derived tables. Every expected value is one
//! MySQL 8.4.3 returned for the same statement (sql_mode
//! STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION), and every statement again
//! under MySQL 8.4's default sql_mode, with ONLY_FULL_GROUP_BY.

use super::{Engine, Privilege, QueryResult, Session};

/// The tables, in a session with the `sql_mode` the values were measured
/// in (see the module's comment).
async fn engine() -> (Engine, Session) {
    let (e, s) = engine_default_mode().await;
    e.execute(
        "SET SESSION sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap();
    (e, s)
}

/// The tables, in a session with the default `sql_mode` (MySQL 8.4's, with
/// `ONLY_FULL_GROUP_BY`).
async fn engine_default_mode() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, a VARCHAR(5), b INT, k INT)",
        "INSERT INTO t VALUES (1,'x',10,3),(2,'x',20,5),(3,'y',5,1),(4,'y',7,2),(5,'z',100,4)",
        "CREATE TABLE u (id INT PRIMARY KEY, x INT, k INT)",
        "INSERT INTO u VALUES (1,5,1),(2,15,2),(3,30,3),(4,50,4),(5,200,5)",
        "CREATE TABLE w (id INT, c INT, n INT)",
        "INSERT INTO w VALUES (1, 1, 10), (2, 1, 20), (3, 2, 30), (4, 2, 2), (5, 3, 1)",
        "CREATE TABLE w2 (c INT, z INT)",
        "INSERT INTO w2 VALUES (1, 100), (2, 200), (3, 300)",
        "CREATE TABLE g (id INT PRIMARY KEY, c VARCHAR(3), n INT)",
        "INSERT INTO g VALUES (1,'a',1),(2,'a',2),(3,'b',1),(4,'b',1),(5,'c',2)",
        "CREATE TABLE wg (id INT PRIMARY KEY, k INT)",
        "INSERT INTO wg VALUES (1,1),(2,2),(3,3),(4,4),(5,5)",
        "CREATE TABLE ug (id INT PRIMARY KEY, x INT, g INT)",
        "INSERT INTO ug VALUES (1,5,1),(2,15,1),(3,30,2),(4,50,2),(5,200,2)",
        "CREATE TABLE td (id INT PRIMARY KEY, k INT, d DATE)",
        "INSERT INTO td VALUES (1, 1, '2024-01-01'), (2, 1, '2024-01-11'), (3, 2, '2024-03-01')",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let results = e.execute(sql, Privilege::Admin, s).await?;
    let Some(QueryResult::Rows(mut stream)) = results.into_iter().last() else {
        panic!("{sql}: no rows");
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

/// An aggregate inside a subquery whose columns are all the outer query's
/// is the outer query's, computed over its groups (and makes a query
/// without GROUP BY one group); a column of the outer query reads the
/// group's row. In an implicit group over no rows the select list reads
/// such a subquery as NULL.
#[tokio::test]
async fn an_outer_aggregate_in_a_subquery_is_the_groups() {
    check(&[
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a ORDER BY a",
            &["x 2", "y 1", "z 4"],
        ),
        (
            "SELECT a FROM t GROUP BY a HAVING (SELECT COUNT(*) FROM u WHERE u.k = MAX(t.k)) > 0 ORDER BY a",
            &["x", "y", "z"],
        ),
        (
            "SELECT a FROM t GROUP BY a HAVING MAX(b) > (SELECT MIN(t.b) * 2) ORDER BY a",
            &[],
        ),
        (
            "SELECT a, (SELECT u.x FROM u WHERE u.k = MAX(t.k)) FROM t GROUP BY a ORDER BY a",
            &["x 200", "y 15", "z 50"],
        ),
        (
            "SELECT (SELECT SUM(t.b)) FROM t",
            &["142"],
        ),
        (
            "SELECT (SELECT SUM(t.b) FROM u LIMIT 1) FROM t",
            &["142"],
        ),
        (
            "SELECT (SELECT SUM(u.x) + SUM(t.b) FROM u) FROM t",
            &["442"],
        ),
        (
            "SELECT (SELECT SUM(t.b) + COUNT(*) FROM u) FROM t",
            &["147"],
        ),
        (
            "SELECT (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t",
            &["4"],
        ),
        (
            "SELECT (SELECT SUM(t.b + u.x) FROM u) FROM t ORDER BY id",
            &["350", "400", "325", "335", "800"],
        ),
        (
            "SELECT a, (SELECT MAX(t.b)) FROM t GROUP BY a ORDER BY a",
            &["x 20", "y 7", "z 100"],
        ),
        (
            "SELECT a, (SELECT SUM(t.b) FROM u WHERE u.k = 1) FROM t GROUP BY a ORDER BY a",
            &["x 30", "y 12", "z 100"],
        ),
        (
            "SELECT a, (SELECT (SELECT SUM(t.b)) FROM u WHERE u.id = 1) FROM t GROUP BY a ORDER BY a",
            &["x 30", "y 12", "z 100"],
        ),
        (
            "SELECT a FROM t GROUP BY a ORDER BY (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) DESC, a",
            &["z", "x", "y"],
        ),
        (
            "SELECT a, EXISTS (SELECT 1 FROM u WHERE u.x = SUM(t.b)) FROM t GROUP BY a ORDER BY a",
            &["x 1", "y 0", "z 0"],
        ),
        (
            "SELECT a, (SELECT GROUP_CONCAT(u.x ORDER BY u.x) FROM u WHERE u.x < MAX(t.b)) FROM t GROUP BY a ORDER BY a",
            &["x 5,15", "y 5", "z 5,15,30,50"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE x < SUM(b)) FROM t GROUP BY a ORDER BY a",
            &["x 2", "y 1", "z 4"],
        ),
        (
            "SELECT a, (SELECT SUM(k) FROM u) FROM t GROUP BY a ORDER BY a",
            &["x 15", "y 15", "z 15"],
        ),
        (
            "SELECT a, (SELECT MAX(u.x) FROM u WHERE u.k < COUNT(*) + 2) FROM t GROUP BY a ORDER BY a",
            &["x 30", "y 30", "z 15"],
        ),
        (
            "SELECT a, COUNT(*) FROM t GROUP BY a ORDER BY (SELECT u.x FROM u WHERE u.k = COUNT(*)) DESC, a",
            &["x 2", "y 2", "z 1"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b) AND u.k > t.id) FROM t GROUP BY a ORDER BY a",
            &["x 1", "y 0", "z 0"],
        ),
        (
            "SELECT a, (SELECT x FROM u WHERE u.k = (SELECT COUNT(t.id))) FROM t GROUP BY a ORDER BY a",
            &["x 15", "y 15", "z 5"],
        ),
        (
            "SELECT a, (SELECT 1 FROM u WHERE u.id = 1 HAVING SUM(t.b) > 20) FROM t GROUP BY a ORDER BY a",
            &["x 1", "y NULL", "z 1"],
        ),
        (
            "SELECT a, (SELECT u.x FROM u ORDER BY ABS(u.x - SUM(t.b)) LIMIT 1) FROM t GROUP BY a ORDER BY a",
            &["x 30", "y 15", "z 50"],
        ),
        (
            "SELECT a, SUM(b), (SELECT COUNT(*) FROM u WHERE u.x > SUM(t.b)) FROM t GROUP BY a ORDER BY a",
            &["x 30 2", "y 12 4", "z 100 1"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) AS s FROM t GROUP BY a ORDER BY s, a",
            &["y 1", "x 2", "z 4"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a ORDER BY a LIMIT 1, 1",
            &["y 1"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a WITH ROLLUP",
            &["x 2", "y 1", "z 4", "NULL 4"],
        ),
        (
            "SELECT * FROM (SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) AS c FROM t GROUP BY a) d ORDER BY a",
            &["x 2", "y 1", "z 4"],
        ),
        (
            "SELECT t.a, (SELECT COUNT(*) FROM u WHERE u.k <= COUNT(t.id)) FROM t JOIN u ON u.id = t.id GROUP BY t.a ORDER BY t.a",
            &["x 2", "y 2", "z 1"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.k < t.k) FROM t GROUP BY a ORDER BY a",
            &["x 2", "y 0", "z 3"],
        ),
        (
            "SELECT a, COUNT(*) FROM t GROUP BY a HAVING (SELECT COUNT(*) FROM u WHERE u.x > LENGTH(t.a) * 40) > 1 ORDER BY a",
            &["x 2", "y 2", "z 1"],
        ),
        (
            "SELECT (SELECT COUNT(*) FROM u WHERE u.x < MAX(t.b)), COUNT(*) FROM t WHERE id > 10",
            &["NULL 0"],
        ),
        (
            "SELECT COUNT(*), (SELECT COUNT(*) FROM u WHERE u.x < t.b) FROM t WHERE id > 10",
            &["0 NULL"],
        ),
        (
            "SELECT COUNT(*), (SELECT COUNT(*) FROM u WHERE u.x < 5) FROM t WHERE id > 10",
            &["0 0"],
        ),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t WHERE id > 10 GROUP BY a",
            &[],
        ),
        (
            "SELECT COUNT(*) FROM t WHERE id > 10 HAVING (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) IS NULL",
            &[],
        ),
        (
            "SELECT id FROM t WHERE b >= (SELECT AVG(t.b)) ORDER BY id",
            &["1", "2", "3", "4", "5"],
        ),
        (
            "SELECT AVG(10), COUNT(*), SUM(NULL)",
            &["10.0000 1 NULL"],
        ),
        (
            "SELECT AVG(10)",
            &["10.0000"],
        ),
        (
            "SELECT COUNT(*)",
            &["1"],
        ),
        (
            "SELECT COUNT(*) WHERE 1 = 0",
            &["0"],
        ),
        (
            "SELECT SUM(2) + 1 AS s",
            &["3"],
        ),
        (
            "SELECT MAX('a'), MIN(3)",
            &["a 3"],
        ),
        (
            "SELECT GROUP_CONCAT(5)",
            &["5"],
        ),
        (
            "SELECT COUNT(*) HAVING COUNT(*) > 1",
            &[],
        ),
        (
            "SELECT COUNT(*) HAVING SUM(1) > 0",
            &["1"],
        ),
        (
            "SELECT COUNT(*) AS c HAVING c > 0",
            &["1"],
        ),
    ])
    .await;
}

/// The window shapes the grouped path refused (1235): a correlated
/// subquery beside windows, a window in ORDER BY, a subquery inside a
/// window; and without grouping a window with a correlated subquery, a
/// window only in ORDER BY, a correlated subquery only in ORDER BY.
#[tokio::test]
async fn windows_and_correlated_subqueries_over_the_groups() {
    check(&[
        (
            "SELECT c, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, SUM(COUNT(*)) OVER () FROM w GROUP BY c ORDER BY c",
            &["1 100 5", "2 200 5", "3 300 5"],
        ),
        (
            "SELECT c, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, ROW_NUMBER() OVER (ORDER BY c DESC) FROM w GROUP BY c ORDER BY c",
            &["1 100 3", "2 200 2", "3 300 1"],
        ),
        (
            "SELECT c, COUNT(*) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY c DESC)",
            &["3 1", "2 2", "1 2"],
        ),
        (
            "SELECT c, COUNT(*) FROM w GROUP BY c ORDER BY SUM(COUNT(*)) OVER (ORDER BY c DESC), c",
            &["3 1", "2 2", "1 2"],
        ),
        (
            "SELECT c, SUM(COUNT(*)) OVER () FROM w GROUP BY c ORDER BY RANK() OVER (ORDER BY c DESC)",
            &["3 5", "2 5", "1 5"],
        ),
        (
            "SELECT c, SUM(n) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY SUM(n))",
            &["3 1", "1 30", "2 32"],
        ),
        (
            "SELECT c, SUM(n) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY SUM(n)) LIMIT 2",
            &["3 1", "1 30"],
        ),
        (
            "SELECT c, COUNT(*) FROM w GROUP BY c HAVING COUNT(*) > 1 ORDER BY LAG(c) OVER (ORDER BY c) DESC",
            &["2 2", "1 2"],
        ),
        (
            "SELECT c, COUNT(*), ROW_NUMBER() OVER (ORDER BY c DESC) AS rn, (SELECT COUNT(*) FROM w2 WHERE w2.z > MIN(w.n) * 10) AS s FROM w GROUP BY c ORDER BY c",
            &["1 2 3 2", "2 2 2 3", "3 1 1 3"],
        ),
        (
            "SELECT c, SUM(n), RANK() OVER (ORDER BY SUM(n)) AS r FROM w GROUP BY c ORDER BY (SELECT MAX(w2.z) FROM w2 WHERE w2.c <= MAX(w.c)) DESC",
            &["3 1 1", "2 32 3", "1 30 2"],
        ),
        (
            "SELECT c, ROW_NUMBER() OVER (ORDER BY (SELECT z FROM w2 WHERE w2.c = 4 - w.c)) AS rn FROM w GROUP BY c ORDER BY c",
            &["1 3", "2 2", "3 1"],
        ),
        (
            "SELECT id, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, ROW_NUMBER() OVER (ORDER BY n DESC) AS rn FROM w ORDER BY id",
            &["1 100 3", "2 100 2", "3 200 1", "4 200 4", "5 300 5"],
        ),
        (
            "SELECT id, RANK() OVER (ORDER BY (SELECT COUNT(*) FROM w2 WHERE w2.z > w.n * 10)) AS r FROM w ORDER BY id",
            &["1 3", "2 2", "3 1", "4 4", "5 4"],
        ),
        (
            "SELECT id FROM w ORDER BY ROW_NUMBER() OVER (ORDER BY n DESC)",
            &["3", "2", "1", "4", "5"],
        ),
        (
            "SELECT id FROM w ORDER BY (SELECT z FROM w2 WHERE w2.c = w.c) DESC, id",
            &["5", "3", "4", "1", "2"],
        ),
    ])
    .await;
}

/// `GROUP BY c` / `HAVING c` where the select list's `c` is another item:
/// MySQL takes the item when it is a plain column of a derived table it
/// merges (a CTE too), the FROM's column otherwise.
#[tokio::test]
async fn group_by_and_having_names_over_merged_derived_tables() {
    check(&[
        (
            "SELECT n AS c, COUNT(*) FROM g GROUP BY c ORDER BY 1, 2",
            &["1 2", "1 2", "2 1"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY (c) ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "SELECT d.n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "WITH q AS (SELECT c, n FROM g) SELECT n AS c, COUNT(*) FROM q GROUP BY c ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM (SELECT c, n FROM g) e) d GROUP BY c ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g LIMIT 10) d GROUP BY c ORDER BY 1, 2",
            &["1 2", "1 2", "2 1"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT DISTINCT id, c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 2", "1 2", "2 1"],
        ),
        (
            "SELECT n + 0 AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 2", "1 2", "2 1"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n + 0 AS n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 2", "1 2", "2 1"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, 1 AS n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 1", "1 2", "1 2"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c HAVING c > 1 ORDER BY 1, 2",
            &["2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY d.c HAVING c > 'a' ORDER BY 1, 2",
            &["1 2", "2 1"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c WITH ROLLUP",
            &["1 3", "2 2", "NULL 5"],
        ),
        (
            "SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            &["1 3 1", "2 2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*) FROM g GROUP BY c HAVING c > 'a' ORDER BY 1, 2",
            &["1 2", "2 1"],
        ),
        (
            "SELECT c AS n, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY n ORDER BY 1, 2",
            &["a 2", "b 2", "c 1"],
        ),
        (
            "SELECT COUNT(*) FROM g GROUP BY c HAVING c > 'a' ORDER BY 1",
            &["1", "2"],
        ),
        (
            "SELECT COUNT(*) AS k FROM g GROUP BY c HAVING c <> 'b' ORDER BY k",
            &["1", "2"],
        ),
        (
            "SELECT SUM(n) FROM g GROUP BY c, n HAVING c = 'a' AND n > 1",
            &["2"],
        ),
        (
            "SELECT COUNT(*) FROM g GROUP BY g.c HAVING c IN ('a', 'c') ORDER BY 1",
            &["1", "2"],
        ),
        (
            "SELECT COUNT(*) FROM g GROUP BY c WITH ROLLUP HAVING c IS NULL",
            &["5"],
        ),
    ])
    .await;
}

/// What MySQL refuses: a subquery's aggregate of a query that is not
/// aggregated otherwise, in its ORDER BY (3029); a subquery of the group
/// that returns more than one row (1242).
#[tokio::test]
async fn outer_aggregate_errors() {
    let (e, s) = engine().await;
    for (sql, code) in [
        ("SELECT id FROM t ORDER BY (SELECT SUM(t.b))", 3029),
        (
            "SELECT a, (SELECT SUM(t.k + 0) FROM u WHERE u.id < 3) FROM t GROUP BY a ORDER BY a",
            1242,
        ),
    ] {
        let err = rows(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), code, "{sql}: {err}");
    }
}

/// Shapes a review of these paths found, with MySQL's values: an aggregate
/// of the outer query only where that query takes one (in a WHERE or ON
/// the subquery's own); a function's unit word (`DAY`) is no column; a
/// subquery's alias names nothing in its WHERE (the outer column does);
/// a column-less aggregate in a nested subquery's WHERE is the outermost
/// query's; HAVING's outer aggregate without GROUP BY; named windows in
/// ORDER BY; a derived table's GROUP BY names over another derived table.
#[tokio::test]
async fn shapes_found_in_review() {
    check(&[
        (
            "SELECT a FROM t WHERE t.b > (SELECT SUM(t.b) FROM u LIMIT 1)",
            &[],
        ),
        (
            "SELECT a FROM t JOIN u ON u.x < (SELECT SUM(t.b)) GROUP BY a ORDER BY a",
            &["x", "y", "z"],
        ),
        (
            "SELECT a FROM t GROUP BY a HAVING EXISTS (SELECT 1 FROM u WHERE u.x < SUM(t.b)) ORDER BY a",
            &["x", "y", "z"],
        ),
        (
            "SELECT k, TIMESTAMPDIFF(DAY, MIN(d), MAX(d)), (SELECT COUNT(*) FROM u WHERE u.k = td.k) FROM td GROUP BY k ORDER BY k",
            &["1 10 1", "2 0 1"],
        ),
        (
            "SELECT k, TIMESTAMPADD(MONTH, 1, MIN(d)), ROW_NUMBER() OVER (ORDER BY k DESC) FROM td GROUP BY k ORDER BY k",
            &["1 2024-02-01 2", "2 2024-04-01 1"],
        ),
        (
            "SELECT k FROM td GROUP BY k HAVING TIMESTAMPDIFF(DAY, MIN(d), MAX(d)) > (SELECT 1) ORDER BY k",
            &["1"],
        ),
        (
            "SELECT id, TIMESTAMPDIFF(DAY, d, '2024-02-01') FROM td ORDER BY id",
            &["1 31", "2 21", "3 -29"],
        ),
        (
            "SELECT id FROM t WINDOW w AS (ORDER BY b) ORDER BY ROW_NUMBER() OVER w",
            &["3", "4", "1", "2", "5"],
        ),
        (
            "SELECT id FROM t WINDOW w AS (ORDER BY b) ORDER BY ROW_NUMBER() OVER w DESC LIMIT 2",
            &["5", "2"],
        ),
        (
            "SELECT b, (SELECT u.x AS b FROM u WHERE u.x = b LIMIT 1) FROM t GROUP BY b ORDER BY b",
            &["5 5", "7 NULL", "10 NULL", "20 NULL", "100 NULL"],
        ),
        (
            "SELECT b, (SELECT u.x AS b FROM u WHERE u.x = b ORDER BY u.x DESC LIMIT 1) FROM t GROUP BY b, a ORDER BY b",
            &["5 5", "7 NULL", "10 NULL", "20 NULL", "100 NULL"],
        ),
        (
            "SELECT k, (SELECT MAX(u.x) AS k FROM u HAVING k > 100) FROM t GROUP BY k ORDER BY k",
            &["1 200", "2 200", "3 200", "4 200", "5 200"],
        ),
        (
            "SELECT a, (SELECT (SELECT COUNT(*) FROM wg WHERE wg.k < COUNT(*)) FROM ug GROUP BY ug.g ORDER BY 1 LIMIT 1) FROM t GROUP BY a ORDER BY a",
            &["x 1", "y 1", "z 0"],
        ),
        (
            "SELECT a, (SELECT MAX((SELECT COUNT(*) FROM wg WHERE wg.k < COUNT(*))) FROM ug GROUP BY ug.g ORDER BY 1 LIMIT 1) FROM t GROUP BY a ORDER BY a",
            &["x 1", "y 1", "z 0"],
        ),
        (
            "SELECT 1 FROM t HAVING (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) > 0",
            &["1"],
        ),
        (
            "SELECT COUNT(*) FROM t HAVING (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) > 3",
            &["5"],
        ),
        (
            "SELECT 1 AS one FROM t HAVING (SELECT MAX(u.x) FROM u WHERE u.k < COUNT(*)) > 20",
            &["1"],
        ),
        (
            "SELECT id FROM t HAVING (SELECT MAX(u.x) FROM u) > id * 30 ORDER BY id",
            &["1", "2", "3", "4", "5"],
        ),
        (
            "SELECT * FROM (SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) e GROUP BY c) d ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "WITH q AS (SELECT n AS c, COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c) SELECT * FROM q ORDER BY 1, 2",
            &["1 3", "2 2"],
        ),
        (
            "SELECT * FROM (SELECT c, COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY c DESC) LIMIT 2) d ORDER BY c",
            &["b 2", "c 1"],
        ),
        (
            "SELECT * FROM (SELECT COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c HAVING c > 'a') d ORDER BY k",
            &["1", "2"],
        ),
        (
            "SELECT * FROM (SELECT c, COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c HAVING c > 'a') d ORDER BY c",
            &["b 2", "c 1"],
        ),
    ])
    .await;
}

/// An aggregate of the outer query where it takes none: MySQL's 1111. A
/// FROM the query cannot read is its own error, not one of the grouped path.
#[tokio::test]
async fn outer_aggregates_where_the_outer_query_takes_none() {
    let (e, s) = engine().await;
    for (sql, code) in [
        (
            "SELECT a FROM t WHERE EXISTS (SELECT 1 FROM u WHERE u.x < SUM(t.b))",
            1111,
        ),
        (
            "SELECT a FROM t WHERE t.a IN (SELECT u.id FROM u WHERE COUNT(*) > 0)",
            1111,
        ),
        (
            "UPDATE t SET b = b WHERE EXISTS (SELECT 1 FROM u WHERE u.x < SUM(t.b))",
            1111,
        ),
        ("SELECT a FROM t WHERE SUM(b) > 1", 1111),
        ("SELECT a, (SELECT 1) FROM nosuch GROUP BY a", 1146),
        (
            "SELECT a, (SELECT COUNT(*) FROM u WHERE u.k = t.k) FROM nosuch t GROUP BY a",
            1146,
        ),
    ] {
        let err = e.execute(sql, Privilege::Admin, &s).await;
        let Err(err) = err else { panic!("{sql}: ran") };
        assert_eq!(err.mysql_code(), code, "{sql}: {err}");
    }
}

/// Every statement above under MySQL 8.4's default `sql_mode`, as MySQL
/// 8.4.3 answered it there: the rows, or `ONLY_FULL_GROUP_BY`'s 1055 / 1140
/// where a column of the outer query that is not grouped is read (an outer
/// aggregate in a subquery is not such a column).
#[tokio::test]
async fn under_the_default_sql_mode() {
    let (e, s) = engine_default_mode().await;
    let cases: &[(&str, Result<&[&str], u16>)] = &[
        // `GROUP BY c` takes the alias of a merged derived table's or
        // CTE's other plain column, so that column is grouped; not over a
        // derived table MySQL does not merge, nor for an expression item.
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g LIMIT 10) d GROUP BY c ORDER BY 1, 2",
            Err(1055),
        ),
        (
            "SELECT n + 0 AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            Err(1055),
        ),
        ("SELECT n AS c, COUNT(*) FROM g GROUP BY c ORDER BY 1, 2", Err(1055)),
        (
            "WITH d AS (SELECT c, n FROM g) SELECT n AS c, COUNT(*) FROM d GROUP BY c ORDER BY 1, 2",
            Ok(&["1 3", "2 2"]),
        ),
        (
            "SELECT d.n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            Ok(&["1 3", "2 2"]),
        ),
        (
            "SELECT n AS c, COUNT(*) FROM (SELECT DISTINCT c, n FROM g) d GROUP BY c ORDER BY 1, 2",
            Err(1055),
        ),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a ORDER BY a", Ok(&["x 2", "y 1", "z 4"])),
        ("SELECT a FROM t GROUP BY a HAVING (SELECT COUNT(*) FROM u WHERE u.k = MAX(t.k)) > 0 ORDER BY a", Ok(&["x", "y", "z"])),
        ("SELECT a FROM t GROUP BY a HAVING MAX(b) > (SELECT MIN(t.b) * 2) ORDER BY a", Ok(&[])),
        ("SELECT a, (SELECT u.x FROM u WHERE u.k = MAX(t.k)) FROM t GROUP BY a ORDER BY a", Ok(&["x 200", "y 15", "z 50"])),
        ("SELECT (SELECT SUM(t.b)) FROM t", Ok(&["142"])),
        ("SELECT (SELECT SUM(t.b) FROM u LIMIT 1) FROM t", Ok(&["142"])),
        ("SELECT (SELECT SUM(u.x) + SUM(t.b) FROM u) FROM t", Ok(&["442"])),
        ("SELECT (SELECT SUM(t.b) + COUNT(*) FROM u) FROM t", Ok(&["147"])),
        ("SELECT (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t", Ok(&["4"])),
        ("SELECT (SELECT SUM(t.b + u.x) FROM u) FROM t ORDER BY id", Ok(&["350", "400", "325", "335", "800"])),
        ("SELECT a, (SELECT MAX(t.b)) FROM t GROUP BY a ORDER BY a", Ok(&["x 20", "y 7", "z 100"])),
        ("SELECT a, (SELECT SUM(t.b) FROM u WHERE u.k = 1) FROM t GROUP BY a ORDER BY a", Ok(&["x 30", "y 12", "z 100"])),
        ("SELECT a, (SELECT (SELECT SUM(t.b)) FROM u WHERE u.id = 1) FROM t GROUP BY a ORDER BY a", Ok(&["x 30", "y 12", "z 100"])),
        ("SELECT a FROM t GROUP BY a ORDER BY (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) DESC, a", Ok(&["z", "x", "y"])),
        ("SELECT a, EXISTS (SELECT 1 FROM u WHERE u.x = SUM(t.b)) FROM t GROUP BY a ORDER BY a", Ok(&["x 1", "y 0", "z 0"])),
        ("SELECT a, (SELECT GROUP_CONCAT(u.x ORDER BY u.x) FROM u WHERE u.x < MAX(t.b)) FROM t GROUP BY a ORDER BY a", Ok(&["x 5,15", "y 5", "z 5,15,30,50"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE x < SUM(b)) FROM t GROUP BY a ORDER BY a", Ok(&["x 2", "y 1", "z 4"])),
        ("SELECT a, (SELECT SUM(k) FROM u) FROM t GROUP BY a ORDER BY a", Ok(&["x 15", "y 15", "z 15"])),
        ("SELECT a, (SELECT MAX(u.x) FROM u WHERE u.k < COUNT(*) + 2) FROM t GROUP BY a ORDER BY a", Ok(&["x 30", "y 30", "z 15"])),
        ("SELECT a, COUNT(*) FROM t GROUP BY a ORDER BY (SELECT u.x FROM u WHERE u.k = COUNT(*)) DESC, a", Ok(&["x 2", "y 2", "z 1"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b) AND u.k > t.id) FROM t GROUP BY a ORDER BY a", Err(1055)),
        ("SELECT a, (SELECT x FROM u WHERE u.k = (SELECT COUNT(t.id))) FROM t GROUP BY a ORDER BY a", Ok(&["x 15", "y 15", "z 5"])),
        ("SELECT a, (SELECT 1 FROM u WHERE u.id = 1 HAVING SUM(t.b) > 20) FROM t GROUP BY a ORDER BY a", Ok(&["x 1", "y NULL", "z 1"])),
        ("SELECT a, (SELECT u.x FROM u ORDER BY ABS(u.x - SUM(t.b)) LIMIT 1) FROM t GROUP BY a ORDER BY a", Ok(&["x 30", "y 15", "z 50"])),
        ("SELECT a, SUM(b), (SELECT COUNT(*) FROM u WHERE u.x > SUM(t.b)) FROM t GROUP BY a ORDER BY a", Ok(&["x 30 2", "y 12 4", "z 100 1"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) AS s FROM t GROUP BY a ORDER BY s, a", Ok(&["y 1", "x 2", "z 4"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a ORDER BY a LIMIT 1, 1", Ok(&["y 1"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t GROUP BY a WITH ROLLUP", Ok(&["x 2", "y 1", "z 4", "NULL 4"])),
        ("SELECT * FROM (SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) AS c FROM t GROUP BY a) d ORDER BY a", Ok(&["x 2", "y 1", "z 4"])),
        ("SELECT t.a, (SELECT COUNT(*) FROM u WHERE u.k <= COUNT(t.id)) FROM t JOIN u ON u.id = t.id GROUP BY t.a ORDER BY t.a", Ok(&["x 2", "y 2", "z 1"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.k < t.k) FROM t GROUP BY a ORDER BY a", Err(1055)),
        ("SELECT a, COUNT(*) FROM t GROUP BY a HAVING (SELECT COUNT(*) FROM u WHERE u.x > LENGTH(t.a) * 40) > 1 ORDER BY a", Ok(&["x 2", "y 2", "z 1"])),
        ("SELECT (SELECT COUNT(*) FROM u WHERE u.x < MAX(t.b)), COUNT(*) FROM t WHERE id > 10", Ok(&["NULL 0"])),
        ("SELECT COUNT(*), (SELECT COUNT(*) FROM u WHERE u.x < t.b) FROM t WHERE id > 10", Err(1140)),
        ("SELECT COUNT(*), (SELECT COUNT(*) FROM u WHERE u.x < 5) FROM t WHERE id > 10", Ok(&["0 0"])),
        ("SELECT a, (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) FROM t WHERE id > 10 GROUP BY a", Ok(&[])),
        ("SELECT COUNT(*) FROM t WHERE id > 10 HAVING (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) IS NULL", Ok(&[])),
        ("SELECT id FROM t WHERE b >= (SELECT AVG(t.b)) ORDER BY id", Ok(&["1", "2", "3", "4", "5"])),
        ("SELECT AVG(10), COUNT(*), SUM(NULL)", Ok(&["10.0000 1 NULL"])),
        ("SELECT AVG(10)", Ok(&["10.0000"])),
        ("SELECT COUNT(*)", Ok(&["1"])),
        ("SELECT COUNT(*) WHERE 1 = 0", Ok(&["0"])),
        ("SELECT SUM(2) + 1 AS s", Ok(&["3"])),
        ("SELECT MAX('a'), MIN(3)", Ok(&["a 3"])),
        ("SELECT GROUP_CONCAT(5)", Ok(&["5"])),
        ("SELECT COUNT(*) HAVING COUNT(*) > 1", Ok(&[])),
        ("SELECT COUNT(*) HAVING SUM(1) > 0", Ok(&["1"])),
        ("SELECT COUNT(*) AS c HAVING c > 0", Ok(&["1"])),
        ("SELECT c, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, SUM(COUNT(*)) OVER () FROM w GROUP BY c ORDER BY c", Ok(&["1 100 5", "2 200 5", "3 300 5"])),
        ("SELECT c, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, ROW_NUMBER() OVER (ORDER BY c DESC) FROM w GROUP BY c ORDER BY c", Ok(&["1 100 3", "2 200 2", "3 300 1"])),
        ("SELECT c, COUNT(*) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY c DESC)", Ok(&["3 1", "2 2", "1 2"])),
        ("SELECT c, COUNT(*) FROM w GROUP BY c ORDER BY SUM(COUNT(*)) OVER (ORDER BY c DESC), c", Ok(&["3 1", "2 2", "1 2"])),
        ("SELECT c, SUM(COUNT(*)) OVER () FROM w GROUP BY c ORDER BY RANK() OVER (ORDER BY c DESC)", Ok(&["3 5", "2 5", "1 5"])),
        ("SELECT c, SUM(n) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY SUM(n))", Ok(&["3 1", "1 30", "2 32"])),
        ("SELECT c, SUM(n) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY SUM(n)) LIMIT 2", Ok(&["3 1", "1 30"])),
        ("SELECT c, COUNT(*) FROM w GROUP BY c HAVING COUNT(*) > 1 ORDER BY LAG(c) OVER (ORDER BY c) DESC", Ok(&["2 2", "1 2"])),
        ("SELECT c, COUNT(*), ROW_NUMBER() OVER (ORDER BY c DESC) AS rn, (SELECT COUNT(*) FROM w2 WHERE w2.z > MIN(w.n) * 10) AS s FROM w GROUP BY c ORDER BY c", Ok(&["1 2 3 2", "2 2 2 3", "3 1 1 3"])),
        ("SELECT c, SUM(n), RANK() OVER (ORDER BY SUM(n)) AS r FROM w GROUP BY c ORDER BY (SELECT MAX(w2.z) FROM w2 WHERE w2.c <= MAX(w.c)) DESC", Ok(&["3 1 1", "2 32 3", "1 30 2"])),
        ("SELECT c, ROW_NUMBER() OVER (ORDER BY (SELECT z FROM w2 WHERE w2.c = 4 - w.c)) AS rn FROM w GROUP BY c ORDER BY c", Ok(&["1 3", "2 2", "3 1"])),
        ("SELECT id, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, ROW_NUMBER() OVER (ORDER BY n DESC) AS rn FROM w ORDER BY id", Ok(&["1 100 3", "2 100 2", "3 200 1", "4 200 4", "5 300 5"])),
        ("SELECT id, RANK() OVER (ORDER BY (SELECT COUNT(*) FROM w2 WHERE w2.z > w.n * 10)) AS r FROM w ORDER BY id", Ok(&["1 3", "2 2", "3 1", "4 4", "5 4"])),
        ("SELECT id FROM w ORDER BY ROW_NUMBER() OVER (ORDER BY n DESC)", Ok(&["3", "2", "1", "4", "5"])),
        ("SELECT id FROM w ORDER BY (SELECT z FROM w2 WHERE w2.c = w.c) DESC, id", Ok(&["5", "3", "4", "1", "2"])),
        ("SELECT n AS c, COUNT(*) FROM g GROUP BY c ORDER BY 1, 2", Err(1055)),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY (c) ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("SELECT d.n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("WITH q AS (SELECT c, n FROM g) SELECT n AS c, COUNT(*) FROM q GROUP BY c ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM (SELECT c, n FROM g) e) d GROUP BY c ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g LIMIT 10) d GROUP BY c ORDER BY 1, 2", Err(1055)),
        ("SELECT n AS c, COUNT(*) FROM (SELECT DISTINCT id, c, n FROM g) d GROUP BY c ORDER BY 1, 2", Err(1055)),
        ("SELECT n + 0 AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2", Err(1055)),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n + 0 AS n FROM g) d GROUP BY c ORDER BY 1, 2", Err(1055)),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, 1 AS n FROM g) d GROUP BY c ORDER BY 1, 2", Ok(&["1 1", "1 2", "1 2"])),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c HAVING c > 1 ORDER BY 1, 2", Ok(&["2 2"])),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY d.c HAVING c > 'a' ORDER BY 1, 2", Err(1055)),
        ("SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY c WITH ROLLUP", Ok(&["1 3", "2 2", "NULL 5"])),
        ("SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM (SELECT c, n FROM g) d GROUP BY c ORDER BY 1, 2", Ok(&["1 3 1", "2 2 2"])),
        ("SELECT n AS c, COUNT(*) FROM g GROUP BY c HAVING c > 'a' ORDER BY 1, 2", Err(1055)),
        ("SELECT c AS n, COUNT(*) FROM (SELECT c, n FROM g) d GROUP BY n ORDER BY 1, 2", Ok(&["a 2", "b 2", "c 1"])),
        ("SELECT COUNT(*) FROM g GROUP BY c HAVING c > 'a' ORDER BY 1", Ok(&["1", "2"])),
        ("SELECT COUNT(*) AS k FROM g GROUP BY c HAVING c <> 'b' ORDER BY k", Ok(&["1", "2"])),
        ("SELECT SUM(n) FROM g GROUP BY c, n HAVING c = 'a' AND n > 1", Ok(&["2"])),
        ("SELECT COUNT(*) FROM g GROUP BY g.c HAVING c IN ('a', 'c') ORDER BY 1", Ok(&["1", "2"])),
        ("SELECT COUNT(*) FROM g GROUP BY c WITH ROLLUP HAVING c IS NULL", Ok(&["5"])),
        ("SELECT a FROM t WHERE t.b > (SELECT SUM(t.b) FROM u LIMIT 1)", Ok(&[])),
        ("SELECT a FROM t JOIN u ON u.x < (SELECT SUM(t.b)) GROUP BY a ORDER BY a", Ok(&["x", "y", "z"])),
        ("SELECT a FROM t GROUP BY a HAVING EXISTS (SELECT 1 FROM u WHERE u.x < SUM(t.b)) ORDER BY a", Ok(&["x", "y", "z"])),
        ("SELECT k, TIMESTAMPDIFF(DAY, MIN(d), MAX(d)), (SELECT COUNT(*) FROM u WHERE u.k = td.k) FROM td GROUP BY k ORDER BY k", Ok(&["1 10 1", "2 0 1"])),
        ("SELECT k, TIMESTAMPADD(MONTH, 1, MIN(d)), ROW_NUMBER() OVER (ORDER BY k DESC) FROM td GROUP BY k ORDER BY k", Ok(&["1 2024-02-01 2", "2 2024-04-01 1"])),
        ("SELECT k FROM td GROUP BY k HAVING TIMESTAMPDIFF(DAY, MIN(d), MAX(d)) > (SELECT 1) ORDER BY k", Ok(&["1"])),
        ("SELECT id, TIMESTAMPDIFF(DAY, d, '2024-02-01') FROM td ORDER BY id", Ok(&["1 31", "2 21", "3 -29"])),
        ("SELECT id FROM t WINDOW w AS (ORDER BY b) ORDER BY ROW_NUMBER() OVER w", Ok(&["3", "4", "1", "2", "5"])),
        ("SELECT id FROM t WINDOW w AS (ORDER BY b) ORDER BY ROW_NUMBER() OVER w DESC LIMIT 2", Ok(&["5", "2"])),
        ("SELECT b, (SELECT u.x AS b FROM u WHERE u.x = b LIMIT 1) FROM t GROUP BY b ORDER BY b", Ok(&["5 5", "7 NULL", "10 NULL", "20 NULL", "100 NULL"])),
        ("SELECT b, (SELECT u.x AS b FROM u WHERE u.x = b ORDER BY u.x DESC LIMIT 1) FROM t GROUP BY b, a ORDER BY b", Ok(&["5 5", "7 NULL", "10 NULL", "20 NULL", "100 NULL"])),
        ("SELECT k, (SELECT MAX(u.x) AS k FROM u HAVING k > 100) FROM t GROUP BY k ORDER BY k", Ok(&["1 200", "2 200", "3 200", "4 200", "5 200"])),
        ("SELECT a, (SELECT (SELECT COUNT(*) FROM wg WHERE wg.k < COUNT(*)) FROM ug GROUP BY ug.g ORDER BY 1 LIMIT 1) FROM t GROUP BY a ORDER BY a", Ok(&["x 1", "y 1", "z 0"])),
        ("SELECT a, (SELECT MAX((SELECT COUNT(*) FROM wg WHERE wg.k < COUNT(*))) FROM ug GROUP BY ug.g ORDER BY 1 LIMIT 1) FROM t GROUP BY a ORDER BY a", Ok(&["x 1", "y 1", "z 0"])),
        ("SELECT 1 FROM t HAVING (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) > 0", Ok(&["1"])),
        ("SELECT COUNT(*) FROM t HAVING (SELECT COUNT(*) FROM u WHERE u.x < SUM(t.b)) > 3", Ok(&["5"])),
        ("SELECT 1 AS one FROM t HAVING (SELECT MAX(u.x) FROM u WHERE u.k < COUNT(*)) > 20", Ok(&["1"])),
        ("SELECT id FROM t HAVING (SELECT MAX(u.x) FROM u) > id * 30 ORDER BY id", Ok(&["1", "2", "3", "4", "5"])),
        ("SELECT * FROM (SELECT n AS c, COUNT(*) FROM (SELECT c, n FROM g) e GROUP BY c) d ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("WITH q AS (SELECT n AS c, COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c) SELECT * FROM q ORDER BY 1, 2", Ok(&["1 3", "2 2"])),
        ("SELECT * FROM (SELECT c, COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY c DESC) LIMIT 2) d ORDER BY c", Ok(&["b 2", "c 1"])),
        ("SELECT * FROM (SELECT COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c HAVING c > 'a') d ORDER BY k", Ok(&["1", "2"])),
        ("SELECT * FROM (SELECT c, COUNT(*) AS k FROM (SELECT c, n FROM g) e GROUP BY c HAVING c > 'a') d ORDER BY c", Ok(&["b 2", "c 1"])),
    ];
    for (sql, want) in cases {
        match (rows(&e, &s, sql).await, want) {
            (Ok(got), Ok(rows)) => assert_eq!(got, *rows, "{sql}"),
            (Err(err), Err(code)) => assert_eq!(err.mysql_code(), *code, "{sql}: {err}"),
            (got, _) => panic!("{sql}: {got:?}, want {want:?}"),
        }
    }
}

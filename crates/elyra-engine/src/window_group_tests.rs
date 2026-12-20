//! Window functions over a grouped query: after the grouping, one row a
//! group, with aggregates inside the windows. Every expected value is one
//! MySQL 8.4.3 returned for the same statement.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE g (id INT PRIMARY KEY, c VARCHAR(5), n INT)",
        "INSERT INTO g VALUES (1,'a',1),(2,'b',2),(3,'a',3),(4,'b',4),(5,'a',5)",
        "CREATE TABLE h (id INT PRIMARY KEY, c VARCHAR(5), w INT)",
        "INSERT INTO h VALUES (1,'x',10),(2,'y',20),(3,'x',30),(4,'y',40),(5,'x',50)",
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

#[tokio::test]
async fn a_window_runs_over_the_groups() {
    check(&[
        // A row for each source row, numbered over them.
        (
            "SELECT c, ROW_NUMBER() OVER (ORDER BY c) FROM g GROUP BY c ORDER BY 1",
            &["a 1", "b 2"],
        ),
        (
            "SELECT c, COUNT(*) OVER () FROM g GROUP BY c ORDER BY c",
            &["a 2", "b 2"],
        ),
        (
            "SELECT n % 2 AS p, c, COUNT(*), ROW_NUMBER() OVER (PARTITION BY n % 2 ORDER BY c) \
             FROM g GROUP BY n % 2, c ORDER BY 1, 2",
            &["0 b 2 1", "1 a 3 1"],
        ),
        (
            "SELECT g.c, h.c, SUM(w), RANK() OVER (PARTITION BY g.c ORDER BY SUM(w) DESC) \
             FROM g JOIN h ON g.id = h.id GROUP BY g.c, h.c ORDER BY 1, 2",
            &["a x 90 1", "b y 60 1"],
        ),
        (
            "SELECT c, ROW_NUMBER() OVER (ORDER BY c) FROM g GROUP BY 1 ORDER BY 1",
            &["a 1", "b 2"],
        ),
        (
            "SELECT * FROM (SELECT c, ROW_NUMBER() OVER (ORDER BY COUNT(*) DESC) AS r \
             FROM g GROUP BY c) z ORDER BY r",
            &["a 1", "b 2"],
        ),
    ])
    .await;
}

#[tokio::test]
async fn an_aggregate_inside_a_window_is_the_groups() {
    check(&[
        ("SELECT c, SUM(COUNT(*)) OVER () FROM g GROUP BY c ORDER BY 1", &["a 5", "b 5"]),
        (
            "SELECT c, COUNT(*) AS k, SUM(COUNT(*)) OVER () AS tot, \
             COUNT(*) / SUM(COUNT(*)) OVER () AS share FROM g GROUP BY c ORDER BY c",
            &["a 3 5 0.6000", "b 2 5 0.4000"],
        ),
        (
            "SELECT c, SUM(n), RANK() OVER (ORDER BY SUM(n)) FROM g GROUP BY c ORDER BY 1",
            &["a 9 2", "b 6 1"],
        ),
        (
            "SELECT c, SUM(n), RANK() OVER (ORDER BY SUM(n) DESC) AS r FROM g GROUP BY c ORDER BY r",
            &["a 9 1", "b 6 2"],
        ),
        (
            "SELECT c, MAX(n), DENSE_RANK() OVER (PARTITION BY COUNT(*) ORDER BY MAX(n)) \
             FROM g GROUP BY c ORDER BY 1",
            &["a 5 1", "b 4 1"],
        ),
        (
            "SELECT c, COUNT(*), LAG(COUNT(*)) OVER (ORDER BY c), \
             LEAD(SUM(n), 1, 0) OVER (ORDER BY c) FROM g GROUP BY c ORDER BY c",
            &["a 3 NULL 6", "b 2 3 0"],
        ),
        (
            "SELECT c, COUNT(*), ROW_NUMBER() OVER w FROM g GROUP BY c \
             WINDOW w AS (ORDER BY COUNT(*)) ORDER BY 1",
            &["a 3 2", "b 2 1"],
        ),
        (
            "SELECT c, FIRST_VALUE(SUM(n)) OVER (ORDER BY c ROWS BETWEEN UNBOUNDED PRECEDING \
             AND UNBOUNDED FOLLOWING) FROM g GROUP BY c ORDER BY c",
            &["a 9", "b 9"],
        ),
        (
            "SELECT c, SUM(n) + ROW_NUMBER() OVER (ORDER BY c) FROM g GROUP BY c ORDER BY c",
            &["a 10", "b 8"],
        ),
        (
            "SELECT c, ROW_NUMBER() OVER (ORDER BY MIN(id)) FROM g GROUP BY c ORDER BY c",
            &["a 1", "b 2"],
        ),
        (
            "SELECT UPPER(c) AS u, COUNT(*), ROW_NUMBER() OVER (ORDER BY COUNT(*)) \
             FROM g GROUP BY u ORDER BY u",
            &["A 3 2", "B 2 1"],
        ),
        // No GROUP BY: one group.
        ("SELECT COUNT(*), ROW_NUMBER() OVER () FROM g", &["5 1"]),
        ("SELECT SUM(n), SUM(SUM(n)) OVER () FROM g", &["15 15"]),
    ])
    .await;
}

#[tokio::test]
async fn windows_with_having_rollup_distinct_order_and_limit() {
    check(&[
        (
            "SELECT c, SUM(n), ROW_NUMBER() OVER (ORDER BY c) FROM g GROUP BY c HAVING SUM(n) > 6",
            &["a 9 1"],
        ),
        (
            "SELECT c, SUM(n) AS s, ROW_NUMBER() OVER (ORDER BY c) FROM g GROUP BY c \
             HAVING s > 5 ORDER BY c",
            &["a 9 1", "b 6 2"],
        ),
        (
            "SELECT c, SUM(n), ROW_NUMBER() OVER (ORDER BY c) AS r FROM g GROUP BY c \
             WITH ROLLUP ORDER BY r",
            &["NULL 15 1", "a 9 2", "b 6 3"],
        ),
        (
            "SELECT c, SUM(n), SUM(SUM(n)) OVER (ORDER BY c) AS run FROM g GROUP BY c \
             WITH ROLLUP ORDER BY run",
            &["NULL 15 15", "a 9 24", "b 6 30"],
        ),
        (
            "SELECT c, GROUPING(c), SUM(n), RANK() OVER (ORDER BY GROUPING(c), c) AS r \
             FROM g GROUP BY c WITH ROLLUP ORDER BY r",
            &["a 0 9 1", "b 0 6 2", "NULL 1 15 3"],
        ),
        ("SELECT DISTINCT COUNT(*) OVER () FROM g GROUP BY c", &["2"]),
        (
            "SELECT DISTINCT c, COUNT(*) OVER (PARTITION BY c) FROM g GROUP BY c, n ORDER BY c",
            &["a 3", "b 2"],
        ),
        (
            "SELECT DISTINCT SUM(COUNT(*)) OVER () FROM g GROUP BY n",
            &["5"],
        ),
        (
            "SELECT c, n, ROW_NUMBER() OVER (ORDER BY n DESC) FROM g GROUP BY c, n \
             ORDER BY n LIMIT 2",
            &["a 1 5", "b 2 4"],
        ),
        (
            "SELECT c, n, ROW_NUMBER() OVER (ORDER BY n DESC) AS rn FROM g GROUP BY c, n \
             ORDER BY rn LIMIT 2 OFFSET 1",
            &["b 4 2", "a 3 3"],
        ),
        (
            "SELECT c, ROW_NUMBER() OVER (ORDER BY c) FROM g GROUP BY c ORDER BY SUM(n) DESC",
            &["a 1", "b 2"],
        ),
        (
            "SELECT c, (SELECT COUNT(*) FROM h) AS hc, ROW_NUMBER() OVER (ORDER BY c) \
             FROM g GROUP BY c ORDER BY c",
            &["a 5 1", "b 5 2"],
        ),
    ])
    .await;
}

#[tokio::test]
async fn an_aggregate_inside_an_aggregate_is_1111() {
    let (e, s) = engine().await;
    let err = rows(&e, &s, "SELECT SUM(SUM(n)) FROM g GROUP BY c")
        .await
        .unwrap_err();
    assert_eq!(err.mysql_code(), 1111, "{err}");
}

/// The tables of the shapes below: `w.c` repeats, `n` does not follow it.
async fn engine_w() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        // Measured on MySQL with ONLY_FULL_GROUP_BY off: these group by a
        // constant or read columns the groups do not determine (1055 with it).
        "SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
        "CREATE TABLE w (id INT, c INT, n INT)",
        "INSERT INTO w VALUES (1, 1, 10), (2, 1, 20), (3, 2, 30), (4, 2, 2), (5, 3, 1)",
        "CREATE TABLE w2 (c INT, z INT)",
        "INSERT INTO w2 VALUES (1, 100), (2, 200), (3, 300)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

async fn check_w(cases: &[(&str, &[&str])]) {
    let (e, s) = engine_w().await;
    for (sql, want) in cases {
        for _ in 0..2 {
            let got = rows(&e, &s, sql)
                .await
                .unwrap_or_else(|err| panic!("{sql}: {err}"));
            assert_eq!(got, *want, "{sql}");
        }
    }
}

#[tokio::test]
async fn a_star_and_an_uncorrelated_subquery_over_the_groups() {
    check_w(&[
        (
            "SELECT *, SUM(COUNT(*)) OVER () FROM w GROUP BY id ORDER BY id",
            &["1 1 10 5", "2 1 20 5", "3 2 30 5", "4 2 2 5", "5 3 1 5"],
        ),
        (
            "SELECT w.*, RANK() OVER (ORDER BY COUNT(*) DESC, w.c) FROM w GROUP BY id ORDER BY id",
            &["1 1 10 1", "2 1 20 1", "3 2 30 3", "4 2 2 3", "5 3 1 5"],
        ),
        (
            "SELECT *, COUNT(*), ROW_NUMBER() OVER (ORDER BY c) FROM w2 GROUP BY c ORDER BY c",
            &["1 100 1 1", "2 200 1 2", "3 300 1 3"],
        ),
        (
            "SELECT *, SUM(COUNT(*)) OVER (ORDER BY w.id) FROM w JOIN w2 ON w.c = w2.c \
             GROUP BY w.id ORDER BY w.id",
            &[
                "1 1 10 1 100 1",
                "2 1 20 1 100 2",
                "3 2 30 2 200 3",
                "4 2 2 2 200 4",
                "5 3 1 3 300 5",
            ],
        ),
        (
            "SELECT *, COUNT(*) OVER () FROM w JOIN w2 USING (c) GROUP BY id ORDER BY id",
            &[
                "1 1 10 100 5",
                "1 2 20 100 5",
                "2 3 30 200 5",
                "2 4 2 200 5",
                "3 5 1 300 5",
            ],
        ),
        (
            "SELECT w2.*, SUM(COUNT(*)) OVER (ORDER BY w2.c) FROM w JOIN w2 ON w.c = w2.c \
             GROUP BY w2.c ORDER BY w2.c",
            &["1 100 2", "2 200 4", "3 300 5"],
        ),
        (
            "SELECT c, ROW_NUMBER() OVER (ORDER BY c) FROM w GROUP BY c ORDER BY (SELECT 1), c",
            &["1 1", "2 2", "3 3"],
        ),
        (
            "SELECT c, (SELECT MAX(z) FROM w2) AS m, SUM(COUNT(*)) OVER () FROM w \
             GROUP BY c ORDER BY c",
            &["1 300 5", "2 300 5", "3 300 5"],
        ),
    ])
    .await;
}

/// `HAVING c` where `GROUP BY c` is the table's column and the select
/// list's `c` is another: the column, as in MySQL (which warns 1052).
#[tokio::test]
async fn having_reads_the_column_group_by_takes() {
    check_w(&[
        (
            "SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM w \
             GROUP BY c HAVING c > 1 ORDER BY 1",
            &["1 1 1", "30 2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM w \
             GROUP BY w.c HAVING c > 1 ORDER BY 1",
            &["1 1 1", "30 2 2"],
        ),
        (
            "SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM w \
             GROUP BY c, n HAVING c > 1 ORDER BY 1",
            &["1 1 1", "2 1 2", "30 1 3"],
        ),
        (
            "SELECT n AS c, SUM(COUNT(*)) OVER () FROM w \
             GROUP BY c HAVING c > 1 AND COUNT(*) > 1 ORDER BY 1",
            &["30 2"],
        ),
        (
            "SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM w \
             GROUP BY c HAVING SUM(c) > 2 ORDER BY 1",
            &["1 1 1", "30 2 2"],
        ),
        (
            "SELECT COUNT(*), ROW_NUMBER() OVER (ORDER BY COUNT(*)) FROM w \
             GROUP BY c HAVING c > 1 ORDER BY 1",
            &["1 1", "2 2"],
        ),
        // `GROUP BY` names no column by it: the select list's item.
        (
            "SELECT n AS c, COUNT(*), ROW_NUMBER() OVER (ORDER BY n) FROM w \
             GROUP BY n HAVING c > 1 ORDER BY 1",
            &["2 1 1", "10 1 2", "20 1 3", "30 1 4"],
        ),
        (
            "SELECT c, COUNT(*) AS k, ROW_NUMBER() OVER (ORDER BY c) FROM w \
             GROUP BY c HAVING k > 1 ORDER BY 1",
            &["1 2 1", "2 2 2"],
        ),
        (
            "SELECT c + 0 AS k, COUNT(*), ROW_NUMBER() OVER (ORDER BY c) FROM w \
             GROUP BY c HAVING k > 1 ORDER BY 1",
            &["2 2 1", "3 1 2"],
        ),
        (
            "SELECT c, n AS c2, SUM(n) OVER (PARTITION BY c) FROM w \
             GROUP BY c, n HAVING c2 > 2 ORDER BY 1, 2",
            &["1 10 30", "1 20 30", "2 30 30"],
        ),
        (
            "SELECT c, SUM(COUNT(*)) OVER () FROM w GROUP BY c WITH ROLLUP \
             HAVING c > 1 OR c IS NULL",
            &["2 8", "3 8", "NULL 8"],
        ),
    ])
    .await;
}

/// What the grouped window path does not take is refused, not run over the
/// table's rows (where an aggregate inside a window was `unknown function`).
#[tokio::test]
async fn shapes_not_taken_are_refused() {
    let (e, s) = engine_w().await;
    for sql in [
        "SELECT c, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, SUM(COUNT(*)) OVER () \
         FROM w GROUP BY c",
        "SELECT c, (SELECT z FROM w2 WHERE w2.c = w.c) AS zz, ROW_NUMBER() OVER (ORDER BY c) \
         FROM w GROUP BY c",
        "SELECT c, COUNT(*) FROM w GROUP BY c ORDER BY ROW_NUMBER() OVER (ORDER BY c DESC)",
        "SELECT c, COUNT(*) FROM w GROUP BY c ORDER BY SUM(COUNT(*)) OVER (ORDER BY c DESC), c",
        "SELECT c, SUM(COUNT(*)) OVER () FROM w GROUP BY c ORDER BY RANK() OVER (ORDER BY c DESC)",
    ] {
        let err = rows(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), 1235, "{sql}: {err}");
        let message = err.to_string();
        assert!(
            message.contains("grouped query") && !message.contains("unknown function"),
            "{sql}: {message}"
        );
    }
}

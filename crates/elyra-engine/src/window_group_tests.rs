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

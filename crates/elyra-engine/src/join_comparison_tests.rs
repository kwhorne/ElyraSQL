//! A join condition comparing a column of each side, written with the right
//! side's column first (`d.x > t.a`). The nested-loop join's fast path swaps
//! such a comparison's operands; it must mirror the operator as well. Every
//! expected value is one MySQL 8.4.3 returned for the same statement.

use super::{Engine, Privilege, QueryResult, Session};

const SETUP: &[&str] = &[
    "CREATE TABLE t (a INT)",
    "INSERT INTO t VALUES (1),(4),(7),(NULL)",
    "CREATE TABLE s (x INT, y INT)",
    "INSERT INTO s VALUES (5,50),(5,51),(3,30),(NULL,0)",
    "CREATE TABLE cb (s VARCHAR(5) COLLATE utf8mb4_bin)",
    "INSERT INTO cb VALUES ('a'),('B')",
    "CREATE TABLE cc (s VARCHAR(5))",
    "INSERT INTO cc VALUES ('A'),('b')",
];

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        e.execute_text(sql, Privilege::Admin, "", &s).await.unwrap();
    }
    (e, s)
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    for result in e.execute_text(sql, Privilege::Admin, "", s).await.unwrap() {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(1024).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" ")
                }));
            }
        }
    }
    out
}

#[tokio::test]
async fn a_comparison_written_right_side_first_keeps_its_direction() {
    let (e, s) = engine().await;
    let cases: &[(&str, &[&str])] = &[
        (
            "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d ON d.x > t.a ORDER BY 1,2",
            &["NULL NULL","1 5","1 5","4 5","4 5","7 NULL"],
        ),
        (
            "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d ON t.a < d.x ORDER BY 1,2",
            &["NULL NULL","1 5","1 5","4 5","4 5","7 NULL"],
        ),
        (
            "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s) d ON d.x > t.a ORDER BY 1,2",
            &["1 3","1 5","1 5","4 5","4 5"],
        ),
        (
            "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s) d ON d.x >= t.a ORDER BY 1,2",
            &["1 3","1 5","1 5","4 5","4 5"],
        ),
        (
            "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s) d ON d.x < t.a ORDER BY 1,2",
            &["4 3","7 3","7 5","7 5"],
        ),
        (
            "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s) d ON d.x <= t.a ORDER BY 1,2",
            &["4 3","7 3","7 5","7 5"],
        ),
        (
            "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s) d ON d.x = t.a ORDER BY 1,2",
            &[],
        ),
        (
            "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s) d ON d.x <> t.a ORDER BY 1,2",
            &["1 3","1 5","1 5","4 3","4 5","4 5","7 3","7 5","7 5"],
        ),
        (
            "SELECT t.a, d.x FROM t RIGHT JOIN (SELECT x FROM s) d ON d.x > t.a ORDER BY 1,2",
            &["NULL NULL","1 3","1 5","1 5","4 5","4 5"],
        ),
        (
            "WITH d AS (SELECT x FROM s WHERE x = 5) SELECT t.a, d.x FROM t LEFT JOIN d ON d.x > t.a ORDER BY 1,2",
            &["NULL NULL","1 5","1 5","4 5","4 5","7 NULL"],
        ),
        (
            "SELECT d1.x, d2.a FROM (SELECT x FROM s) d1 LEFT JOIN (SELECT a FROM t) d2 ON d2.a < d1.x ORDER BY 1,2",
            &["NULL NULL","3 1","5 1","5 1","5 4","5 4"],
        ),
        (
            "SELECT cc.s, d.s FROM cc LEFT JOIN (SELECT s FROM cb) d ON d.s > cc.s ORDER BY 1,2",
            &["A B","A a","b NULL"],
        ),
        (
            "SELECT cb.s, d.s FROM cb LEFT JOIN (SELECT s FROM cc) d ON d.s > cb.s ORDER BY 1,2",
            &["B b","a b"],
        ),
    ];
    for (sql, want) in cases {
        assert_eq!(rows(&e, &s, sql).await, *want, "{sql}");
    }
}

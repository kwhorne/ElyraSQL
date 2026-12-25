//! `SLEEP` and `BENCHMARK` under `ELYRASQL_QUERY_TIMEOUT_MS`, which is read
//! once in a process: a test binary of its own.

#[allow(dead_code)]
mod common;

use std::time::{Duration, Instant};

use mysql_async::prelude::Queryable;

#[tokio::test(flavor = "multi_thread")]
async fn a_sleep_ends_at_the_query_timeout() {
    std::env::set_var("ELYRASQL_QUERY_TIMEOUT_MS", "500");
    let srv = common::TestServer::start().await;
    let mut conn = srv.conn().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, a INT)",
        "INSERT INTO t VALUES (1, 1), (2, 2)",
    ] {
        conn.query_drop(sql).await.unwrap();
    }
    for sql in [
        "SELECT SLEEP(50)",
        "DO SLEEP(50)",
        "SET @a = SLEEP(50)",
        // Its rows are read after the statement.
        "SELECT id, SLEEP(50) FROM t",
        "SELECT id FROM t WHERE SLEEP(50) = 0",
        "SELECT id FROM t ORDER BY SLEEP(50)",
        "UPDATE t SET a = SLEEP(50)",
        "SELECT BENCHMARK(1000000000000, MD5('a'))",
    ] {
        let start = Instant::now();
        let run = conn.query::<mysql_async::Row, _>(sql);
        let error = tokio::time::timeout(Duration::from_secs(30), run)
            .await
            .expect(sql)
            .expect_err(sql)
            .to_string();
        assert!(
            error.contains("ELYRASQL_QUERY_TIMEOUT_MS"),
            "{sql}: {error}"
        );
        assert!(start.elapsed() >= Duration::from_millis(400), "{sql}");
    }
    // One that is shorter is let be.
    let slept: Option<i64> = conn.query_first("SELECT SLEEP(0.05)").await.unwrap();
    assert_eq!(slept, Some(0));
    let sum: Option<i64> = conn.query_first("SELECT SUM(a) FROM t").await.unwrap();
    assert_eq!(sum, Some(3));
}

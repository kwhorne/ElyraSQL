//! An aggregate over a table reads it in batches of 8192 rows. Within a
//! transaction, one that ends with a full batch used to lose the last batches:
//! `COUNT(*)` of 8192 rows was 0.

#[allow(dead_code)]
mod common;

use common::TestServer;
use mysql_async::prelude::Queryable;

#[tokio::test]
async fn aggregates_in_a_transaction_count_every_batch() {
    let srv = TestServer::start().await;
    let mut conn = srv.conn().await;
    for sql in [
        "SET SESSION cte_max_recursion_depth = 100000",
        "CREATE TABLE t (id INT PRIMARY KEY, a INT)",
        "INSERT INTO t WITH RECURSIVE c (i) AS \
         (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < 16385) SELECT i, 1 FROM c",
    ] {
        conn.query_drop(sql).await.unwrap();
    }
    for rows in [16385i64, 16384, 16383, 8193, 8192, 8191, 1, 0] {
        let delete = format!("DELETE FROM t WHERE id > {rows}");
        conn.query_drop(delete).await.unwrap();
        for begin in ["BEGIN", "DO 0"] {
            conn.query_drop(begin).await.unwrap();
            let row: (i64, Option<i64>, Option<i64>) = conn
                .query_first("SELECT COUNT(*), SUM(a), MAX(id) FROM t")
                .await
                .unwrap()
                .unwrap();
            let some = (rows > 0).then_some(rows);
            assert_eq!(row, (rows, some, some), "{begin}");
            conn.query_drop("ROLLBACK").await.unwrap();
        }
    }
}

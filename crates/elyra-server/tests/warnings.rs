//! The warning count of the packet that ends a statement, over the text and
//! the binary protocol, as `mysql_async` reads it. MySQL 8.4.3 sends the
//! same counts for the same statements.

#[allow(dead_code)]
mod common;

use common::TestServer;
use mysql_async::prelude::*;

const OVERFLOW: &str = "DATE_ADD('9999-12-31', INTERVAL 1 DAY)";

async fn shown(c: &mut mysql_async::Conn) -> Vec<(String, u16, String)> {
    c.query("SHOW WARNINGS").await.unwrap()
}

#[tokio::test]
async fn the_text_protocol_counts_warnings_in_eof_and_ok_packets() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let value: Option<String> = c
        .query_first(format!("SELECT {OVERFLOW}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, None);
    assert_eq!(c.get_warnings(), 1);
    assert_eq!(
        shown(&mut c).await,
        [(
            "Warning".to_string(),
            1441,
            "Datetime function: datetime field overflow".to_string()
        )]
    );
    // SHOW WARNINGS counts none of its own, and leaves the area.
    assert_eq!(c.get_warnings(), 0);
    let count: u64 = c
        .query_first("SHOW COUNT(*) WARNINGS")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 1);
    let count: u64 = c
        .query_first("SELECT @@warning_count")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count, 1);
    c.query_drop("SELECT 1").await.unwrap();
    assert_eq!(c.get_warnings(), 0);

    c.query_drop("CREATE TABLE t (v VARCHAR(3))").await.unwrap();
    c.query_drop("INSERT IGNORE INTO t VALUES ('abcd'), ('efgh')")
        .await
        .unwrap();
    assert_eq!(c.get_warnings(), 2);
    assert_eq!(
        c.info().to_string(),
        "Records: 2  Duplicates: 0  Warnings: 2"
    );
    c.query_drop("UPDATE IGNORE t SET v = 'xyzw'")
        .await
        .unwrap();
    assert_eq!(c.get_warnings(), 2);
    assert_eq!(
        c.info().to_string(),
        "Rows matched: 2  Changed: 2  Warnings: 2"
    );
    c.query_drop("DROP TABLE IF EXISTS nosuch").await.unwrap();
    assert_eq!(c.get_warnings(), 1);
}

#[tokio::test]
async fn the_binary_protocol_counts_warnings_too() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    let value: Option<String> = c
        .exec_first("SELECT DATE_ADD(?, INTERVAL 1 DAY)", ("9999-12-31",))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, None);
    assert_eq!(c.get_warnings(), 1);
    assert_eq!(shown(&mut c).await.len(), 1);

    c.query_drop("CREATE TABLE d (d DATE)").await.unwrap();
    c.exec_drop(
        "INSERT IGNORE INTO d VALUES (DATE_ADD(?, INTERVAL 1 DAY))",
        ("9999-12-31",),
    )
    .await
    .unwrap();
    assert_eq!(c.get_warnings(), 1);
    // In strict mode the same write is error 1441.
    let error = c
        .exec_drop(
            "INSERT INTO d VALUES (DATE_ADD(?, INTERVAL 1 DAY))",
            ("9999-12-31",),
        )
        .await
        .unwrap_err();
    match error {
        mysql_async::Error::Server(error) => assert_eq!(error.code, 1441),
        other => panic!("expected a server error, got {other:?}"),
    }
    assert_eq!(
        shown(&mut c).await,
        [(
            "Error".to_string(),
            1441,
            "Datetime function: datetime field overflow".to_string()
        )]
    );
}

#[tokio::test]
async fn a_call_and_each_statement_of_a_batch_count_their_own() {
    let srv = TestServer::start().await;
    let mut c = srv.conn().await;

    c.query_drop(format!(
        "CREATE PROCEDURE p() BEGIN SELECT 1; SELECT {OVERFLOW}; END"
    ))
    .await
    .unwrap();
    let mut result = c.query_iter("CALL p()").await.unwrap();
    while !result.is_empty() {
        let _: Vec<mysql_async::Row> = result.collect().await.unwrap();
    }
    drop(result);
    assert_eq!(c.get_warnings(), 1);

    let mut result = c
        .query_iter(format!(
            "SELECT {OVERFLOW}; SELECT 'a' + 1, 'b' + 1; SELECT 1"
        ))
        .await
        .unwrap();
    let mut counts = Vec::new();
    while !result.is_empty() {
        let _: Vec<mysql_async::Row> = result.collect().await.unwrap();
        counts.push(result.warnings());
    }
    drop(result);
    // Each statement of the batch clears the area and counts its own.
    assert_eq!(counts, [1, 2, 0]);
    assert_eq!(c.get_warnings(), 0);
}

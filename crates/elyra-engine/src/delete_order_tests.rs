//! `DELETE` and `UPDATE` with `ORDER BY` and `LIMIT`. Every expected result is
//! what MySQL 8.4.3 did with the same statements.

use super::{Engine, Privilege, QueryResult, Session};

async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<u64> {
    let mut affected = 0;
    for result in e.execute(sql, Privilege::Admin, s).await? {
        match result {
            QueryResult::Affected(n)
            | QueryResult::AffectedInfo {
                affected_rows: n, ..
            } => affected = n,
            _ => {}
        }
    }
    Ok(affected)
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> String {
    let result = e.execute(sql, Privilege::Admin, s).await.unwrap().pop();
    let Some(QueryResult::Rows(mut stream)) = result else {
        panic!("{sql} returns no rows");
    };
    let mut out = Vec::new();
    loop {
        let batch = stream.next_batch(1024).await.unwrap();
        if batch.is_empty() {
            return out.join(" ");
        }
        out.extend(batch.into_iter().map(|row| {
            row.iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(",")
        }));
    }
}

async fn engine(setup: &[&str]) -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in setup {
        run(&e, &s, sql).await.unwrap();
    }
    (e, s)
}

const O: &str = "CREATE TABLE o (id INT PRIMARY KEY, v INT, \
                 s VARCHAR(10) COLLATE utf8mb4_bin, d DATE, KEY kv (v))";
const O_ROWS: &str = "INSERT INTO o VALUES (1,30,'b','2024-01-03'),(2,10,'B','2024-01-01'),\
                      (3,20,'a','2024-01-02'),(4,NULL,'A',NULL),(5,10,'c','2024-01-05'),\
                      (6,50,'C','2024-01-06'),(7,60,'d','2024-01-07'),(8,70,'D','2024-01-08')";
const IDS: &str = "SELECT id FROM o ORDER BY id";

#[tokio::test(flavor = "multi_thread")]
async fn delete_takes_the_first_rows_of_its_order() {
    for (sql, left) in [
        ("DELETE FROM o ORDER BY v LIMIT 1", "1 2 3 5 6 7 8"),
        ("DELETE FROM o ORDER BY v DESC LIMIT 1", "1 2 3 4 5 6 7"),
        ("DELETE FROM o ORDER BY v DESC LIMIT 3", "1 2 3 4 5"),
        ("DELETE FROM o ORDER BY s LIMIT 2", "1 3 5 6 7 8"),
        ("DELETE FROM o ORDER BY id LIMIT 2", "3 4 5 6 7 8"),
        ("DELETE FROM o ORDER BY id DESC LIMIT 2", "1 2 3 4 5 6"),
        ("DELETE FROM o ORDER BY v + 0 DESC LIMIT 1", "1 2 3 4 5 6 7"),
        // Found through the index on `v`.
        (
            "DELETE FROM o WHERE v = 10 ORDER BY id DESC LIMIT 1",
            "1 2 3 4 6 7 8",
        ),
        (
            "DELETE FROM o WHERE v IN (10, 20, 30) ORDER BY d DESC, id LIMIT 2",
            "2 3 4 6 7 8",
        ),
        (
            "DELETE FROM o AS x WHERE x.v > 10 ORDER BY x.d LIMIT 1",
            "1 2 4 5 6 7 8",
        ),
        // Found by reading the table.
        (
            "DELETE FROM o WHERE d > '2024-01-02' ORDER BY id LIMIT 2",
            "2 3 4 6 7 8",
        ),
        (
            "DELETE FROM o WHERE d > '2024-01-02' ORDER BY s DESC LIMIT 2",
            "1 2 3 4 6 8",
        ),
        ("DELETE FROM o ORDER BY v LIMIT 0", "1 2 3 4 5 6 7 8"),
        ("DELETE FROM o WHERE id < 7 ORDER BY v", "7 8"),
    ] {
        for transaction in [false, true] {
            let (e, s) = engine(&[O, O_ROWS]).await;
            if transaction {
                run(&e, &s, "BEGIN").await.unwrap();
            }
            let deleted = run(&e, &s, sql).await.unwrap();
            assert_eq!(rows(&e, &s, IDS).await, left, "{sql}");
            assert_eq!(deleted as usize, 8 - left.split(' ').count(), "{sql}");
            if transaction {
                run(&e, &s, "COMMIT").await.unwrap();
                assert_eq!(rows(&e, &s, IDS).await, left, "{sql}");
            }
        }
    }
}

/// More rows than the scan keeps at a time, in an order unlike the key's.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_rows_of_a_large_table() {
    let (e, s) = engine(&["CREATE TABLE big (id INT PRIMARY KEY, v INT, w INT)"]).await;
    let n = 20_000;
    // `v` is the ids in another order, `w` has each value many times.
    let values: Vec<String> = (0..n)
        .map(|id| format!("({id},{},{})", (id * 7919) % n, id % 7))
        .collect();
    run(
        &e,
        &s,
        &format!("INSERT INTO big VALUES {}", values.join(",")),
    )
    .await
    .unwrap();
    let count = "SELECT COUNT(*), MIN(v), MAX(v) FROM big";
    run(&e, &s, "DELETE FROM big ORDER BY v LIMIT 10")
        .await
        .unwrap();
    assert_eq!(rows(&e, &s, count).await, "19990,10,19999");
    run(&e, &s, "DELETE FROM big ORDER BY v DESC LIMIT 6000")
        .await
        .unwrap();
    assert_eq!(rows(&e, &s, count).await, "13990,10,13999");
    run(&e, &s, "UPDATE big SET w = 100 ORDER BY v LIMIT 5")
        .await
        .unwrap();
    assert_eq!(
        rows(&e, &s, "SELECT v FROM big WHERE w = 100 ORDER BY v").await,
        "10 11 12 13 14"
    );
    // Rows that sort alike are taken in key order.
    let first = rows(&e, &s, "SELECT id FROM big WHERE w = 0 ORDER BY id LIMIT 3").await;
    run(&e, &s, "UPDATE big SET w = -1 ORDER BY w LIMIT 3")
        .await
        .unwrap();
    assert_eq!(
        rows(&e, &s, "SELECT id FROM big WHERE w = -1 ORDER BY id").await,
        first
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_or_condition_may_be_a_subquery() {
    let (e, s) = engine(&[
        O,
        "INSERT INTO o VALUES (1,1,'a',NULL),(3,2,'b',NULL),(6,3,'c',NULL),\
         (12,4,'d',NULL),(14,5,'e',NULL)",
        "CREATE TABLE o2 (id INT PRIMARY KEY, w INT)",
        "INSERT INTO o2 VALUES (1,9),(3,1),(6,5),(12,7),(14,2)",
    ])
    .await;
    for (sql, left) in [
        (
            "DELETE FROM o ORDER BY (SELECT w FROM o2 WHERE o2.id = o.id) LIMIT 2",
            "1 6 12",
        ),
        (
            "DELETE FROM o ORDER BY (SELECT MAX(w) FROM o2), id DESC LIMIT 1",
            "1 6",
        ),
        // It deleted one row.
        (
            "DELETE FROM o WHERE EXISTS (SELECT 1 FROM o2 WHERE o2.id = o.id) LIMIT 0",
            "1 6",
        ),
        (
            "DELETE FROM o WHERE EXISTS (SELECT 1 FROM o2 WHERE o2.id = o.id) \
             ORDER BY v DESC LIMIT 1",
            "1",
        ),
    ] {
        run(&e, &s, sql).await.unwrap();
        assert_eq!(rows(&e, &s, IDS).await, left, "{sql}");
    }
}

/// `LIMIT` was dropped from a DELETE of several tables, which deleted every
/// row it found.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_table_delete_has_no_order_or_limit() {
    let (e, s) = engine(&[
        O,
        O_ROWS,
        "CREATE TABLE o2 (id INT PRIMARY KEY)",
        "INSERT INTO o2 VALUES (1),(2),(3)",
    ])
    .await;
    for (sql, code) in [
        (
            "DELETE o FROM o JOIN o2 ON o.id = o2.id ORDER BY o.id LIMIT 1",
            1064,
        ),
        ("DELETE o FROM o JOIN o2 ON o.id = o2.id LIMIT 1", 1064),
        ("DELETE o FROM o ORDER BY id LIMIT 1", 1064),
        (
            "DELETE FROM o USING o JOIN o2 ON o.id = o2.id LIMIT 1",
            1064,
        ),
        ("DELETE FROM o ORDER BY nosuch LIMIT 1", 1054),
        ("DELETE FROM o ORDER BY 1 LIMIT 1", 1054),
        ("UPDATE o SET v = 1 ORDER BY 1 LIMIT 1", 1054),
    ] {
        let error = run(&e, &s, sql).await.unwrap_err();
        assert_eq!(error.mysql_code(), code, "{sql}: {error}");
    }
    assert_eq!(rows(&e, &s, IDS).await, "1 2 3 4 5 6 7 8");
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_go_in_order_for_triggers_and_foreign_keys() {
    let (e, s) = engine(&[
        "CREATE TABLE tr (id INT PRIMARY KEY, v INT)",
        "CREATE TABLE ol (n INT AUTO_INCREMENT PRIMARY KEY, id INT)",
        "INSERT INTO tr VALUES (1,3),(2,1),(3,2),(4,9)",
        "CREATE TRIGGER trd AFTER DELETE ON tr FOR EACH ROW INSERT INTO ol (id) VALUES (OLD.id)",
        "DELETE FROM tr WHERE id < 4 ORDER BY v",
        "CREATE TABLE tree (id INT PRIMARY KEY, p INT, FOREIGN KEY (p) REFERENCES tree (id))",
        "INSERT INTO tree VALUES (1,NULL),(2,1),(3,2)",
    ])
    .await;
    assert_eq!(rows(&e, &s, "SELECT id FROM ol ORDER BY n").await, "2 3 1");

    let refused = |error: elyra_core::Error| assert_eq!(error.mysql_code(), 1451, "{error}");
    refused(
        run(&e, &s, "DELETE FROM tree ORDER BY id")
            .await
            .unwrap_err(),
    );
    refused(
        run(&e, &s, "DELETE FROM tree WHERE id < 3 ORDER BY id DESC")
            .await
            .unwrap_err(),
    );
    assert_eq!(
        run(&e, &s, "DELETE FROM tree ORDER BY id DESC")
            .await
            .unwrap(),
        3
    );
    // A row that references itself keeps itself.
    run(&e, &s, "INSERT INTO tree VALUES (1,1)").await.unwrap();
    refused(
        run(&e, &s, "DELETE FROM tree WHERE id = 1")
            .await
            .unwrap_err(),
    );
}

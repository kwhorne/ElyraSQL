//! A definition that changes beside writes, in transactions and in programs.

use super::*;

/// Every row holds its own name in every column, so a value stored by the
/// old order shows.
#[tokio::test(flavor = "multi_thread")]
async fn writes_beside_a_reordering_alter_land_in_their_columns() {
    let (e, s) =
        engine(&["CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, a VARCHAR(5), b VARCHAR(5))"])
            .await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writers: Vec<_> = (0..3)
        .map(|_| {
            let (e, stop) = (e.clone(), stop.clone());
            tokio::spawn(async move {
                let s = e.session();
                let mut stored = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match answer(&e, &s, "INSERT INTO t (a, b) VALUES ('a', 'b')")
                        .await
                        .as_str()
                    {
                        "ok" => stored += 1,
                        "ERR 1213" | "ERR 1205" => {}
                        other => panic!("{other}"),
                    }
                }
                stored
            })
        })
        .collect();
    for at in 0..20 {
        let sql = match at % 2 {
            0 => "ALTER TABLE t MODIFY b VARCHAR(5) FIRST",
            _ => "ALTER TABLE t MODIFY b VARCHAR(5) AFTER a",
        };
        assert_eq!(answer(&e, &s, sql).await, "ok");
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut stored = 0;
    for writer in writers {
        stored += writer.await.unwrap();
    }
    let counts = "SELECT COUNT(*), SUM(a = 'a' AND b = 'b') FROM t";
    let want = match stored {
        0 => "0 | NULL".into(),
        n => format!("{n} | {n}"),
    };
    assert_eq!(answer(&e, &s, counts).await, want);
    assert_eq!(
        answer(&e, &s, "CHECK TABLE t").await,
        "elyra.t | check | status | OK"
    );
}

/// A query beside such an ALTER reads its rows by the definition they were
/// stored by. (It read the values of another column, one time in hundreds.)
#[tokio::test(flavor = "multi_thread")]
async fn reads_beside_a_reordering_alter_find_their_columns() {
    let (e, s) = engine(&[
        "CREATE TABLE t (id INT PRIMARY KEY, a VARCHAR(5), b VARCHAR(5), n INT, KEY (n))",
        "INSERT INTO t VALUES (1, 'a', 'b', 1), (2, 'a', 'b', 1), (3, 'a', 'b', 2)",
    ])
    .await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = [
        ("SELECT a, b FROM t WHERE id < 4", "a | b\na | b\na | b"),
        ("SELECT a, b FROM t WHERE n = 1", "a | b\na | b"),
        ("SELECT a, b, SUM(n) FROM t GROUP BY a, b", "a | b | 4"),
        (
            "SELECT x.a, y.b FROM t x JOIN t y ON x.id = y.id WHERE x.n = 2",
            "a | b",
        ),
    ]
    .into_iter()
    .map(|(sql, want)| {
        let (e, stop) = (e.clone(), stop.clone());
        tokio::spawn(async move {
            let s = e.session();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                assert_eq!(answer(&e, &s, sql).await, want, "{sql}");
            }
        })
    })
    .collect();
    for at in 0..100 {
        let sql = match at % 2 {
            0 => "ALTER TABLE t MODIFY b VARCHAR(5) FIRST",
            _ => "ALTER TABLE t MODIFY b VARCHAR(5) AFTER a",
        };
        assert_eq!(answer(&e, &s, sql).await, "ok");
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for reader in readers {
        reader.await.unwrap();
    }
}

/// A transaction that wrote rows by a definition that is gone is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_does_not_commit_rows_of_an_old_definition() {
    let (e, s) = engine(&["CREATE TABLE t (a INT, b INT)"]).await;
    let other = e.session();
    answer(&e, &s, "BEGIN").await;
    answer(&e, &s, "INSERT INTO t VALUES (1, 2)").await;
    let alter = "ALTER TABLE t MODIFY b INT FIRST";
    assert_eq!(answer(&e, &other, alter).await, "ok");
    assert_eq!(answer(&e, &s, "COMMIT").await, "ERR 1213");
    assert_eq!(answer(&e, &s, "SELECT COUNT(*) FROM t").await, "0");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_alter_that_fails_leaves_nothing() {
    let (e, s) = engine(&[
        "CREATE TABLE t (a INT, b INT, KEY (a))",
        "INSERT INTO t VALUES (1, 2), (1, 3)",
    ])
    .await;
    let before = answer(&e, &s, "SHOW CREATE TABLE t").await;
    for sql in [
        "ALTER TABLE t MODIFY b INT FIRST, ADD UNIQUE KEY (a)",
        "ALTER TABLE t ADD c INT FIRST, MODIFY a INT AFTER nope",
        "ALTER TABLE t ADD (c INT, d INT), DROP nope",
    ] {
        assert!(answer(&e, &s, sql).await.starts_with("ERR"), "{sql}");
        assert_eq!(answer(&e, &s, "SHOW CREATE TABLE t").await, before);
        assert_eq!(answer(&e, &s, "SELECT * FROM t").await, "1 | 2\n1 | 3");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn statements_run_prepared_and_in_procedures() {
    let (e, s) = engine(&[
        "CREATE TABLE t (a INT, b INT)",
        "INSERT INTO t VALUES (1, 2)",
        "CREATE PROCEDURE p() BEGIN ALTER TABLE t MODIFY b INT FIRST; \
         RENAME TABLE t TO u; END",
        "CALL p()",
        "PREPARE q FROM 'INSERT INTO u VALUES (?, ?)'",
        "SET @x = 5, @y = 6",
        "EXECUTE q USING @x, @y",
        "ALTER TABLE u MODIFY b INT AFTER a",
        "EXECUTE q USING @x, @y",
    ])
    .await;
    assert_eq!(
        answer(&e, &s, "SELECT a, b FROM u").await,
        "1 | 2\n6 | 5\n5 | 6"
    );
}

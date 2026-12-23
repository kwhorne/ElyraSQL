//! The order a table's triggers run in, and whose rights they have. Every
//! expected result is what MySQL 8.4.3 did with the same statements, but where
//! a comment says that ElyraSQL differs.

use super::{Engine, Privilege, QueryResult, Session};

async fn run(e: &Engine, s: &Session, sql: &str) -> Result<String, (u16, String)> {
    let results = e
        .execute(sql, Privilege::Admin, s)
        .await
        .map_err(|error| (error.mysql_code(), error.to_string()))?;
    let mut out = Vec::new();
    for result in results {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(64).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(",")
                }));
            }
        }
    }
    Ok(out.join(" "))
}

async fn all(e: &Engine, s: &Session, statements: &[&str]) {
    for sql in statements {
        run(e, s, sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}\n  -> {error:?}"));
    }
}

const ORDER: &str = "SELECT TRIGGER_NAME, ACTION_ORDER FROM information_schema.triggers \
                     WHERE ACTION_TIMING = 'AFTER' ORDER BY ACTION_ORDER";

const SETUP: &[&str] = &[
    "CREATE TABLE t (id INT, v INT)",
    "CREATE TABLE l (n INT AUTO_INCREMENT PRIMARY KEY, w VARCHAR(80))",
    "CREATE TRIGGER t1 AFTER INSERT ON t FOR EACH ROW INSERT INTO l (w) VALUES ('one')",
    "CREATE TRIGGER t2 AFTER INSERT ON t FOR EACH ROW PRECEDES t1 INSERT INTO l (w) VALUES ('two')",
    "CREATE TRIGGER t3 AFTER INSERT ON t FOR EACH ROW FOLLOWS `T2` INSERT INTO l (w) VALUES ('three')",
    "CREATE TRIGGER a4 AFTER INSERT ON t FOR EACH ROW INSERT INTO l (w) VALUES ('four')",
    "CREATE TRIGGER b1 BEFORE INSERT ON t FOR EACH ROW SET NEW.v = NEW.v * 10",
    "CREATE TRIGGER b2 BEFORE INSERT ON t FOR EACH ROW PRECEDES b1 SET NEW.v = NEW.v + 1",
];

#[tokio::test(flavor = "multi_thread")]
async fn triggers_run_in_the_order_they_are_put_in() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    all(&e, &s, SETUP).await;
    all(&e, &s, &["INSERT INTO t VALUES (1, 2)"]).await;
    for (sql, expected) in [
        ("SELECT v FROM t", "30"),
        ("SELECT w FROM l ORDER BY n", "two three one four"),
        (ORDER, "t2,1 t3,2 t1,3 a4,4"),
        // The clause is no part of the statement kept.
        (
            "SELECT ACTION_STATEMENT FROM information_schema.triggers WHERE TRIGGER_NAME = 'b2'",
            "SET NEW.v = NEW.v + 1",
        ),
    ] {
        assert_eq!(run(&e, &s, sql).await.unwrap(), expected, "{sql}");
    }
    let shown = run(&e, &s, "SHOW TRIGGERS").await.unwrap();
    let names: Vec<&str> = shown
        .split(' ')
        .filter_map(|word| word.split_once(",INSERT,t,").map(|(name, _)| name))
        .collect();
    assert_eq!(names, ["b2", "b1", "t2", "t3", "t1", "a4"]);

    // One that goes leaves no gap, whatever was put beside it.
    all(&e, &s, &["DROP TRIGGER t2", "RENAME TABLE t TO u"]).await;
    assert_eq!(run(&e, &s, ORDER).await.unwrap(), "t3,1 t1,2 a4,3");
    all(&e, &s, &["DELETE FROM l", "INSERT INTO u VALUES (1, 2)"]).await;
    let ran = run(&e, &s, "SELECT w FROM l ORDER BY n").await.unwrap();
    assert_eq!(ran, "three one four");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trigger_is_put_beside_one_of_its_own() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    all(&e, &s, SETUP).await;
    all(&e, &s, &["CREATE TABLE o (id INT, v INT)"]).await;
    for (sql, code, message) in [
        (
            "CREATE TRIGGER x AFTER INSERT ON t FOR EACH ROW FOLLOWS nosuch SET @a = 1",
            3011,
            "Referenced trigger 'nosuch' for the given action time and event type does not exist.",
        ),
        (
            "CREATE TRIGGER x AFTER UPDATE ON t FOR EACH ROW FOLLOWS t1 SET @a = 1",
            3011,
            "Referenced trigger 't1' for the given action time and event type does not exist.",
        ),
        (
            "CREATE TRIGGER x BEFORE INSERT ON t FOR EACH ROW PRECEDES t1 SET @a = 1",
            3011,
            "Referenced trigger 't1' for the given action time and event type does not exist.",
        ),
        (
            "CREATE TRIGGER x AFTER INSERT ON o FOR EACH ROW PRECEDES t1 SET @a = 1",
            3011,
            "Referenced trigger 't1' for the given action time and event type does not exist.",
        ),
        (
            "CREATE TRIGGER t1 AFTER INSERT ON t FOR EACH ROW FOLLOWS nosuch SET @a = 1",
            1359,
            "Trigger already exists",
        ),
        (
            "CREATE TRIGGER x AFTER INSERT ON t FOR EACH ROW FOLLOWS t1 PRECEDES t2 SET @a = 1",
            1064,
            "You have an error in your SQL syntax; check the manual that corresponds to your MySQL \
             server version for the right syntax to use near 'PRECEDES t2 SET @a = 1' at line 1",
        ),
        (
            "CREATE TRIGGER x BEFORE INSERT ON t FOR EACH ROW FOLLOWS SET NEW.v = 1",
            1064,
            "You have an error in your SQL syntax; check the manual that corresponds to your MySQL \
             server version for the right syntax to use near 'SET NEW.v = 1' at line 1",
        ),
    ] {
        let answer = run(&e, &s, sql).await;
        assert_eq!(answer, Err((code, message.to_string())), "{sql}");
    }
}

/// Across a restart; and those from before an order was recorded keep theirs,
/// by name.
#[tokio::test(flavor = "multi_thread")]
async fn the_order_is_kept() {
    let dir = std::env::temp_dir().join(format!("elyra-trigger-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("e.db");
    {
        let e = Engine::new(elyra_storage::Db::open(&path).unwrap());
        let s = e.session();
        all(&e, &s, SETUP).await;
        all(&e, &s, &["CREATE TABLE o (id INT)"]).await;
        for name in ["z", "m", "c"] {
            let sql = format!(
                "CREATE TRIGGER {name} AFTER INSERT ON o FOR EACH ROW INSERT INTO l (w) VALUES ('{name}')"
            );
            all(&e, &s, &[&sql]).await;
        }
        // As 1.13.41 stored them.
        for (key, t) in crate::catalog::stored_triggers(&s, "o").await.unwrap() {
            let then = (t.name, t.table, t.before, t.event, t.body, t.sql_mode);
            let then = bincode::serialize(&then).unwrap();
            s.commit_write(vec![(key, then)], vec![]).await.unwrap();
        }
    }
    // The engine's own work may hold the file a moment longer.
    let db = loop {
        match elyra_storage::Db::open(&path) {
            Err(elyra_core::Error::StorageLocked(_)) => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            db => break db.unwrap(),
        }
    };
    let e = Engine::new(db);
    let s = e.session();
    all(
        &e,
        &s,
        &["INSERT INTO t VALUES (1, 2)", "INSERT INTO o VALUES (1)"],
    )
    .await;
    let ran = run(&e, &s, "SELECT w FROM l ORDER BY n").await.unwrap();
    assert_eq!(ran, "two three one four c m z");
    all(
        &e,
        &s,
        &[
            "CREATE TRIGGER a AFTER INSERT ON o FOR EACH ROW FOLLOWS c INSERT INTO l (w) VALUES ('a')",
            "DELETE FROM l",
            "INSERT INTO o VALUES (1)",
        ],
    )
    .await;
    let ran = run(&e, &s, "SELECT w FROM l ORDER BY n").await.unwrap();
    assert_eq!(ran, "c a m z");
    drop((s, e));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `DEFINER` was accepted and ignored: every trigger ran as an administrator.
#[tokio::test(flavor = "multi_thread")]
async fn a_trigger_runs_as_its_definer() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    all(
        &e,
        &s,
        &[
            "CREATE TABLE t (id INT)",
            "CREATE TABLE l (w VARCHAR(80))",
            "CREATE USER a IDENTIFIED BY 'longpassword1'",
            "CREATE DEFINER=a TRIGGER d AFTER INSERT ON t FOR EACH ROW \
             INSERT INTO l VALUES (CURRENT_USER())",
        ],
    )
    .await;
    let refused = "INSERT command denied to user 'a'@'%' for table 'l'";
    let insert = "INSERT INTO t VALUES (1)";
    assert_eq!(run(&e, &s, insert).await, Err((1142, refused.to_string())));
    all(&e, &s, &["GRANT INSERT ON l TO a", insert]).await;
    assert_eq!(run(&e, &s, "SELECT * FROM l").await.unwrap(), "a@%");
    all(&e, &s, &["DROP USER a"]).await;
    let warned = run(&e, &s, "SHOW WARNINGS").await.unwrap();
    assert_eq!(
        warned,
        "Warning,4005,User 'a'@'%' is referenced as a definer account in a trigger."
    );
    let gone = "The user specified as a definer ('a'@'%') does not exist";
    assert_eq!(run(&e, &s, insert).await, Err((1449, gone.to_string())));
}

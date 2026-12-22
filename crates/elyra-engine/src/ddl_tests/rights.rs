//! What the statements ask of an account, as measured on MySQL 8.4.3, and
//! where they may run.

use super::*;
use std::sync::{atomic::AtomicBool, Arc};

async fn as_reader(e: &Engine, s: &Session, sql: &str) -> String {
    answer_as(e, s, Privilege::Read, "", sql).await.join("\n")
}

const TABLES: &[&str] = &[
    "CREATE TABLE a (id INT PRIMARY KEY)",
    "CREATE TABLE b (id INT PRIMARY KEY)",
    "CREATE USER u IDENTIFIED BY 'pw_u12345'",
    "GRANT SELECT ON elyra.b TO u",
];

async fn as_u(e: &Engine, s: &Session, sql: &str) -> String {
    answer_as(e, s, Privilege::Read, "u", sql).await.join("\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_table_needs_rights_on_both_names() {
    let (e, s) = engine(TABLES).await;
    let rename = "RENAME TABLE a TO c";
    for grant in [
        "GRANT ALTER ON elyra.a TO u",
        "GRANT DROP ON elyra.a TO u",
        "GRANT CREATE ON elyra.c TO u",
        "GRANT INSERT ON elyra.c TO u",
    ] {
        assert_eq!(as_u(&e, &s, rename).await, "ERR 1142", "before {grant}");
        answer(&e, &s, grant).await;
    }
    // The second pair is checked before the first is made.
    let both = "RENAME TABLE a TO c, b TO d";
    assert_eq!(as_u(&e, &s, both).await, "ERR 1142");
    assert_eq!(as_u(&e, &s, rename).await, "ok");
    assert_eq!(answer(&e, &s, "SHOW TABLES").await, "b\nc");
}

#[tokio::test(flavor = "multi_thread")]
async fn maintenance_statements_need_rights() {
    let (e, s) = engine(TABLES).await;
    let all = ["CHECK", "CHECKSUM", "OPTIMIZE", "REPAIR", "ANALYZE"];
    for verb in all {
        let sql = format!("{verb} TABLE a");
        assert_eq!(as_u(&e, &s, &sql).await, "ERR 1142", "{sql}");
        let sql = format!("{verb} TABLE b, a");
        assert_eq!(as_u(&e, &s, &sql).await, "ERR 1142", "{sql}");
    }
    answer(&e, &s, "GRANT SELECT ON elyra.a TO u").await;
    for verb in all {
        let sql = format!("{verb} TABLE a");
        let refused = as_u(&e, &s, &sql).await == "ERR 1142";
        assert_eq!(refused, !verb.starts_with("CHECK"), "{sql}");
    }
    answer(&e, &s, "GRANT INSERT ON elyra.a TO u").await;
    for verb in all {
        let sql = format!("{verb} TABLE a");
        assert!(!as_u(&e, &s, &sql).await.starts_with("ERR"), "{sql}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_node_checks_and_does_not_change() {
    let flag = Arc::new(AtomicBool::new(false));
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap()).with_node_read_only(flag.clone());
    let s = e.session();
    answer(&e, &s, "CREATE TABLE a (id INT, x INT)").await;
    // The server caps every connection there at `Read`.
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
    for sql in [
        "RENAME TABLE a TO c",
        "ALTER TABLE a MODIFY x INT FIRST",
        "OPTIMIZE TABLE a",
        "ANALYZE TABLE a",
    ] {
        assert!(as_reader(&e, &s, sql).await.starts_with("ERR"), "{sql}");
    }
    for sql in ["CHECK TABLE a", "CHECKSUM TABLE a"] {
        assert!(!as_reader(&e, &s, sql).await.starts_with("ERR"), "{sql}");
    }
    assert_eq!(answer(&e, &s, "SHOW TABLES").await, "a");
}

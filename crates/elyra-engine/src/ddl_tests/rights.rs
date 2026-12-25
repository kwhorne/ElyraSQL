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

/// Each right alone, on one table, and what it lets the account do: no more
/// than in MySQL, and on no other table.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_grant_lets_an_account_change_that_table() {
    let cases: &[(&[&str], &str)] = &[
        (&["ALTER"], "ALTER TABLE t ADD c INT"),
        (&["ALTER"], "ALTER TABLE t ADD KEY k (v)"),
        (&["INDEX"], "CREATE INDEX k ON t (v)"),
        (&["INDEX"], "DROP INDEX have ON t"),
        (&["DROP"], "DROP TABLE t"),
        (&["DROP"], "TRUNCATE TABLE t"),
        (&["ALTER", "DROP"], "ALTER TABLE part DROP PARTITION p0"),
        (&["ALTER", "DROP"], "ALTER TABLE part TRUNCATE PARTITION p0"),
        (&["CREATE"], "CREATE TABLE n (id INT)"),
        (&["CREATE", "INSERT"], "CREATE TABLE n AS SELECT 1 AS one"),
    ];
    let all = [
        "SELECT", "INSERT", "UPDATE", "CREATE", "DROP", "ALTER", "INDEX",
    ];
    for (needs, sql) in cases {
        let table = ["part", "n", "t"]
            .into_iter()
            .find(|name| sql.split(' ').any(|word| word == *name))
            .unwrap();
        for missing in needs.iter().copied().chain(["nothing"]) {
            let (e, s) = engine(&[
                "CREATE TABLE t (id INT PRIMARY KEY, v INT, w INT, KEY have (w))",
                "CREATE TABLE part (id INT) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (5), PARTITION p1 VALUES LESS THAN MAXVALUE)",
                "CREATE TABLE other (id INT)",
                "CREATE USER u IDENTIFIED BY 'pw_u12345'",
            ])
            .await;
            // Every right but the one that is missing, and all of them on
            // another table.
            for right in all.into_iter().filter(|right| *right != missing) {
                let extra = missing == "nothing" && !needs.contains(&right);
                if !extra {
                    answer(&e, &s, &format!("GRANT {right} ON elyra.{table} TO u")).await;
                }
            }
            answer(&e, &s, "GRANT ALL ON elyra.other TO u").await;
            let want = match missing {
                "nothing" => "ok",
                _ => "ERR 1142",
            };
            assert_eq!(as_u(&e, &s, sql).await, want, "{sql} without {missing}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_table_needs_rights_on_those_it_reads_or_refers_to() {
    let (e, s) = engine(&[
        "CREATE TABLE a (id INT PRIMARY KEY)",
        "CREATE USER u IDENTIFIED BY 'pw_u12345'",
        "GRANT CREATE ON elyra.n TO u",
    ])
    .await;
    let like = "CREATE TABLE n LIKE a";
    assert_eq!(as_u(&e, &s, like).await, "ERR 1142");
    answer(&e, &s, "GRANT SELECT ON elyra.a TO u").await;
    assert_eq!(as_u(&e, &s, like).await, "ok");
    answer(&e, &s, "DROP TABLE n").await;
    let refers = "CREATE TABLE n (a INT, FOREIGN KEY (a) REFERENCES a (id))";
    assert_eq!(as_u(&e, &s, refers).await, "ERR 1142");
    answer(&e, &s, "GRANT REFERENCES ON elyra.a TO u").await;
    assert_eq!(as_u(&e, &s, refers).await, "ok");
}

/// `CREATE VIEW` and the other rights of two words are not `CREATE` or `DROP`.
#[tokio::test(flavor = "multi_thread")]
async fn rights_of_two_words_are_not_their_first() {
    for right in [
        "CREATE VIEW",
        "CREATE USER",
        "CREATE ROLE",
        "CREATE TEMPORARY TABLES",
        "DROP ROLE",
    ] {
        let (e, s) = engine(&[
            "CREATE TABLE a (id INT)",
            "CREATE USER u IDENTIFIED BY 'pw_u12345'",
        ])
        .await;
        assert_eq!(
            answer(&e, &s, &format!("GRANT {right} ON *.* TO u")).await,
            "ok"
        );
        for sql in ["CREATE TABLE n (id INT)", "DROP TABLE a"] {
            assert_eq!(as_u(&e, &s, sql).await, "ERR 1142", "{sql} with {right}");
        }
    }
}

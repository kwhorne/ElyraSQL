//! REPLACE takes DELETE as well as INSERT, and INSERT ... ON DUPLICATE KEY
//! UPDATE takes UPDATE, refused before any row is written whether or not a
//! row collides; and the target's write privileges are checked before the
//! tables a statement reads. Every expected answer was measured on MySQL
//! 8.4.3 with the same statements (its client host there is `localhost`, as
//! here for a session that runs as an account without a login).

use super::{Engine, Privilege, QueryResult, Session};

async fn admin(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

async fn allowed(e: &Engine, s: &Session, user: &str, sql: &str) {
    e.execute_as(sql, Privilege::Read, user, s)
        .await
        .unwrap_or_else(|error| panic!("{user}: {sql}\n  -> {error}"));
}

async fn refused(e: &Engine, s: &Session, user: &str, sql: &str) -> (u16, String) {
    let error = e
        .execute_as(sql, Privilege::Read, user, s)
        .await
        .err()
        .unwrap_or_else(|| panic!("{user}: {sql} was let through"));
    (error.mysql_code(), error.to_string())
}

fn denied(user: &str, privileges: &str, table: &str) -> (u16, String) {
    (
        1142,
        format!("{privileges} command denied to user '{user}'@'localhost' for table '{table}'"),
    )
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    for result in e.execute(sql, Privilege::Admin, s).await.unwrap() {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(256).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" | ")
                }));
            }
        }
    }
    out
}

/// `t` holds (1, 'x'), `s` (1, 's') and (2, 's2'); `w` may only INSERT into `t`.
async fn tables() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(10))",
        "CREATE TABLE s (id INT PRIMARY KEY, v VARCHAR(10))",
        "INSERT INTO t VALUES (1, 'x')",
        "INSERT INTO s VALUES (1, 's'), (2, 's2')",
        "CREATE USER w IDENTIFIED BY 'w-secret-1'",
        "GRANT INSERT ON t TO w",
    ] {
        admin(&e, &s, sql).await;
    }
    (e, s)
}

/// With INSERT only, REPLACE deleted and rewrote an existing row, and ON
/// DUPLICATE KEY UPDATE updated one -- privileges the account did not have.
#[tokio::test]
async fn insert_alone_neither_replaces_nor_updates_a_row() {
    let (e, s) = tables().await;
    for (sql, privilege) in [
        // A row to replace, and none: MySQL refuses both before writing.
        ("REPLACE INTO t VALUES (1, 'y')", "DELETE"),
        ("REPLACE INTO t VALUES (9, 'y')", "DELETE"),
        (
            "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = 'z'",
            "UPDATE",
        ),
        (
            "INSERT INTO t VALUES (8, 'z') ON DUPLICATE KEY UPDATE v = 'z'",
            "UPDATE",
        ),
        (
            "INSERT INTO t VALUES (7, 'q') AS n ON DUPLICATE KEY UPDATE v = n.v",
            "UPDATE",
        ),
        // The target's DELETE before the source's SELECT.
        ("REPLACE INTO t SELECT * FROM s", "DELETE"),
    ] {
        assert_eq!(
            refused(&e, &s, "w", sql).await,
            denied("w", privilege, "t"),
            "{sql}"
        );
    }
    // INSERT ... SELECT takes SELECT on the source.
    assert_eq!(
        refused(&e, &s, "w", "INSERT INTO t SELECT * FROM s").await,
        denied("w", "SELECT", "s")
    );
    // What INSERT alone may do.
    allowed(&e, &s, "w", "INSERT INTO t (id) VALUES (5)").await;
    allowed(&e, &s, "w", "INSERT IGNORE INTO t VALUES (1, 'w')").await;
    assert_eq!(
        rows(&e, &s, "SELECT * FROM t ORDER BY id").await,
        ["1 | x", "5 | NULL"]
    );
}

/// With the second privilege granted the statement runs; revoked, it is
/// refused again. Through a role too.
#[tokio::test]
async fn delete_and_update_let_them_run_until_revoked() {
    let (e, s) = tables().await;
    admin(&e, &s, "GRANT DELETE ON t TO w").await;
    allowed(&e, &s, "w", "REPLACE INTO t VALUES (1, 'y')").await;
    // DELETE is no UPDATE.
    let odku = "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = 'z'";
    assert_eq!(refused(&e, &s, "w", odku).await, denied("w", "UPDATE", "t"));
    admin(&e, &s, "GRANT UPDATE ON t TO w").await;
    allowed(&e, &s, "w", odku).await;
    assert_eq!(rows(&e, &s, "SELECT * FROM t").await, ["1 | z"]);
    // A subquery in the update reads its table.
    assert_eq!(
        refused(
            &e,
            &s,
            "w",
            "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = (SELECT v FROM s WHERE id = 1)"
        )
        .await,
        denied("w", "SELECT", "s")
    );

    admin(&e, &s, "REVOKE DELETE ON t FROM w").await;
    assert_eq!(
        refused(&e, &s, "w", "REPLACE INTO t VALUES (1, 'r')").await,
        denied("w", "DELETE", "t")
    );
    admin(&e, &s, "REVOKE UPDATE ON t FROM w").await;
    assert_eq!(refused(&e, &s, "w", odku).await, denied("w", "UPDATE", "t"));

    // The same privileges from a role, and taken back from the role.
    admin(&e, &s, "CREATE USER rw IDENTIFIED BY 'rw-secret-1'").await;
    admin(&e, &s, "CREATE ROLE rr").await;
    admin(&e, &s, "GRANT INSERT, DELETE ON t TO rr").await;
    admin(&e, &s, "GRANT rr TO rw").await;
    allowed(&e, &s, "rw", "REPLACE INTO t VALUES (1, 'r3')").await;
    assert_eq!(
        refused(&e, &s, "rw", odku).await,
        denied("rw", "UPDATE", "t")
    );
    admin(&e, &s, "REVOKE DELETE ON t FROM rr").await;
    assert_eq!(
        refused(&e, &s, "rw", "REPLACE INTO t VALUES (1, 'r4')").await,
        denied("rw", "DELETE", "t")
    );
    assert_eq!(rows(&e, &s, "SELECT * FROM t").await, ["1 | r3"]);
}

/// The 1142 names what is missing, INSERT first: both when the account has
/// neither, INSERT alone when it has the other.
#[tokio::test]
async fn the_refusal_names_what_is_missing() {
    let (e, s) = tables().await;
    admin(&e, &s, "CREATE USER x IDENTIFIED BY 'x-secret-1'").await;
    admin(&e, &s, "GRANT SELECT ON t TO x").await;
    let replace = "REPLACE INTO t VALUES (1, 'r')";
    let odku = "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = 'z'";
    assert_eq!(
        refused(&e, &s, "x", replace).await,
        denied("x", "INSERT, DELETE", "t")
    );
    assert_eq!(
        refused(&e, &s, "x", odku).await,
        denied("x", "INSERT, UPDATE", "t")
    );
    admin(&e, &s, "GRANT UPDATE, DELETE ON t TO x").await;
    assert_eq!(
        refused(&e, &s, "x", replace).await,
        denied("x", "INSERT", "t")
    );
    assert_eq!(refused(&e, &s, "x", odku).await, denied("x", "INSERT", "t"));

    // Global privileges count the same way.
    admin(&e, &s, "CREATE USER g IDENTIFIED BY 'g-secret-1'").await;
    admin(&e, &s, "GRANT INSERT ON *.* TO g").await;
    assert_eq!(
        refused(&e, &s, "g", replace).await,
        denied("g", "DELETE", "t")
    );
    assert_eq!(refused(&e, &s, "g", odku).await, denied("g", "UPDATE", "t"));
    admin(&e, &s, "GRANT DELETE ON *.* TO g").await;
    allowed(&e, &s, "g", replace).await;
    admin(&e, &s, "REVOKE DELETE ON *.* FROM g").await;
    assert_eq!(
        refused(&e, &s, "g", replace).await,
        denied("g", "DELETE", "t")
    );
}

/// ON DUPLICATE KEY UPDATE with a literal reads nothing of the row, and
/// MySQL asks no SELECT for it; one that reads the row does. MySQL names
/// the column (1143); ElyraSQL refuses it for the table (1142).
#[tokio::test]
async fn an_update_that_reads_the_row_takes_select() {
    let (e, s) = tables().await;
    admin(&e, &s, "GRANT UPDATE ON t TO w").await;
    allowed(
        &e,
        &s,
        "w",
        "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = 'z'",
    )
    .await;
    for sql in [
        "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = VALUES(v)",
        "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = CONCAT(v, '!')",
        "INSERT INTO t VALUES (1, 'z') AS n ON DUPLICATE KEY UPDATE v = n.v",
    ] {
        let (code, message) = refused(&e, &s, "w", sql).await;
        assert!(
            matches!(code, 1142 | 1143)
                && message.starts_with("SELECT command denied to user 'w'@'localhost'"),
            "{sql}: {code} {message}"
        );
    }
    admin(&e, &s, "GRANT SELECT ON t TO w").await;
    allowed(
        &e,
        &s,
        "w",
        "INSERT INTO t VALUES (1, 'z') ON DUPLICATE KEY UPDATE v = CONCAT(v, '!')",
    )
    .await;
    assert_eq!(rows(&e, &s, "SELECT * FROM t").await, ["1 | z!"]);
}

/// `PREPARE` counts the columns of an INSERT, but tells an account without
/// INSERT on the table nothing of them.
#[tokio::test]
async fn prepare_does_not_count_columns_for_an_account_without_insert() {
    let (e, s) = tables().await;
    let wide = |table: &str| format!("PREPARE p FROM 'INSERT INTO {table} VALUES (1, 2, 3)'");
    let (code, _) = refused(&e, &s, "w", &wide("t")).await;
    assert_eq!(code, 1136);
    match e.execute_as(&wide("s"), Privilege::Read, "w", &s).await {
        Ok(_) => assert_eq!(refused(&e, &s, "w", "EXECUTE p").await.0, 1142),
        Err(error) => assert_eq!(error.mysql_code(), 1142, "{error}"),
    }
}

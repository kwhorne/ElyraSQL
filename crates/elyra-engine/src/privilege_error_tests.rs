//! Refused privileges answer as MySQL 8.4.3 does -- 1142, 1143, 1044, 1045
//! and 1227 with MySQL's text -- and the `mysql` grant tables are refused to
//! an account without global SELECT. Every expected answer was measured on
//! MySQL 8.4.3 (its client host there is `localhost`, as here for a session
//! that runs as an account without a login).

use super::{Engine, Privilege, QueryResult, Session};

async fn admin(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

async fn refused(e: &Engine, s: &Session, user: &str, sql: &str) -> (u16, String) {
    let error = e
        .execute_as(sql, Privilege::Read, user, s)
        .await
        .err()
        .unwrap_or_else(|| panic!("{sql} was let through"));
    (error.mysql_code(), error.to_string())
}

async fn first(e: &Engine, s: &Session, user: &str, sql: &str) -> String {
    for result in e
        .execute_as(sql, Privilege::Read, user, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"))
    {
        if let QueryResult::Rows(mut rows) = result {
            let batch = rows.next_batch(4).await.unwrap();
            return batch[0][0].to_wire_string().unwrap_or_default();
        }
    }
    panic!("{sql}: no rows");
}

/// `v` reads `zz` only; `u` is another account; `r` a role.
async fn accounts() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT)",
        "CREATE TABLE zz (a INT)",
        "CREATE TABLE tc (a INT, b INT)",
        "INSERT INTO zz VALUES (1)",
        "CREATE USER u IDENTIFIED BY 'u-secret-1'",
        "CREATE USER v IDENTIFIED BY 'v-secret-1'",
        "CREATE ROLE r",
        "GRANT SELECT ON zz TO v",
        "GRANT SELECT (a) ON tc TO v",
    ] {
        admin(&e, &s, sql).await;
    }
    (e, s)
}

fn denied(table: &str) -> (u16, String) {
    (
        1142,
        format!("SELECT command denied to user 'v'@'localhost' for table '{table}'"),
    )
}

/// Any account could read `mysql.user` and `mysql.db`. Never a password
/// hash -- `authentication_string` has always been empty -- but every
/// account's name and privileges. Now, as in MySQL, they and
/// `mysql.role_edges` / `mysql.default_roles` take global SELECT, however
/// the query reaches them.
#[tokio::test]
async fn the_mysql_grant_tables_take_global_select() {
    let (e, s) = accounts().await;
    // So that INSERT ... SELECT gets as far as its read.
    admin(&e, &s, "GRANT INSERT ON zz TO v").await;
    let v = e.session();
    for (sql, table) in [
        ("SELECT COUNT(*) FROM mysql.user", "user"),
        ("SELECT COUNT(*) FROM mysql.db", "db"),
        ("SELECT COUNT(*) FROM mysql.role_edges", "role_edges"),
        ("SELECT COUNT(*) FROM mysql.default_roles", "default_roles"),
        ("SELECT COUNT(*) FROM MYSQL.USER", "user"),
        ("SELECT * FROM `mysql`.`user`", "user"),
        (
            "SELECT a FROM zz WHERE a IN (SELECT 1 FROM mysql.user)",
            "user",
        ),
        ("SELECT a FROM zz UNION SELECT 1 FROM mysql.db", "db"),
        (
            "WITH x AS (SELECT User FROM mysql.user) SELECT COUNT(*) FROM x",
            "user",
        ),
        ("SELECT * FROM (SELECT User FROM mysql.user) AS d", "user"),
        ("SELECT (SELECT COUNT(*) FROM mysql.user)", "user"),
        ("SELECT a FROM zz JOIN mysql.db ON 1 = 1", "db"),
        ("EXPLAIN SELECT * FROM mysql.user", "user"),
        ("INSERT INTO zz SELECT 1 FROM mysql.user", "user"),
    ] {
        assert_eq!(refused(&e, &v, "v", sql).await, denied(table), "{sql}");
    }
    // A prepared statement is refused when it runs.
    e.execute_as(
        "PREPARE p FROM 'SELECT COUNT(*) FROM mysql.user'",
        Privilege::Read,
        "v",
        &v,
    )
    .await
    .unwrap();
    assert_eq!(refused(&e, &v, "v", "EXECUTE p").await, denied("user"));

    // Global SELECT through a role, while the role is active.
    admin(&e, &s, "GRANT SELECT ON *.* TO r").await;
    admin(&e, &s, "GRANT r TO v").await;
    let v = e.session();
    assert_eq!(
        first(&e, &v, "v", "SELECT COUNT(*) > 0 FROM mysql.user").await,
        "1"
    );
    e.execute_as("SET ROLE NONE", Privilege::Read, "v", &v)
        .await
        .unwrap();
    assert_eq!(
        refused(&e, &v, "v", "SELECT COUNT(*) FROM mysql.user").await,
        denied("user")
    );
    // Its own, until revoked.
    admin(&e, &s, "GRANT SELECT ON *.* TO v").await;
    assert_eq!(
        first(&e, &v, "v", "SELECT COUNT(*) FROM mysql.role_edges").await,
        "1"
    );
    // No password hash, ever.
    assert_eq!(
        first(
            &e,
            &v,
            "v",
            "SELECT COUNT(*) FROM mysql.user WHERE authentication_string <> ''"
        )
        .await,
        "0"
    );
    admin(&e, &s, "REVOKE SELECT ON *.* FROM v").await;
    assert_eq!(
        refused(&e, &v, "v", "SELECT COUNT(*) FROM mysql.db").await,
        denied("db")
    );
    // A view an administrator defines reads them as its definer, as in MySQL.
    admin(&e, &s, "CREATE VIEW vu AS SELECT User FROM mysql.user").await;
    admin(&e, &s, "GRANT SELECT ON vu TO v").await;
    assert_ne!(first(&e, &v, "v", "SELECT COUNT(*) FROM vu").await, "0");
}

/// Statements on a table refused a privilege: 1142 naming the privileges and
/// the table; a column refused, 1143.
#[tokio::test]
async fn a_refused_table_privilege_is_1142() {
    let (e, _) = accounts().await;
    let v = e.session();
    let text = |privileges: &str, table: &str| {
        format!("{privileges} command denied to user 'v'@'localhost' for table '{table}'")
    };
    for (sql, privileges, table) in [
        ("SELECT * FROM t", "SELECT", "t"),
        ("INSERT INTO t VALUES (1)", "INSERT", "t"),
        ("UPDATE t SET a = 1", "UPDATE", "t"),
        ("UPDATE t SET a = 1 WHERE a = 2", "UPDATE", "t"),
        ("DELETE FROM t", "DELETE", "t"),
        ("DELETE FROM t WHERE a = 1", "DELETE", "t"),
        ("REPLACE INTO t VALUES (1)", "INSERT, DELETE", "t"),
        ("INSERT INTO zz VALUES (1)", "INSERT", "zz"),
        ("INSERT INTO zz SELECT * FROM t", "INSERT", "zz"),
        ("CREATE TABLE n (a INT)", "CREATE", "n"),
        ("DROP TABLE t", "DROP", "t"),
        ("ALTER TABLE t ADD b INT", "ALTER", "t"),
        ("TRUNCATE TABLE t", "DROP", "t"),
        ("CREATE INDEX i ON t (a)", "INDEX", "t"),
        ("DROP INDEX i ON t", "INDEX", "t"),
        ("RENAME TABLE t TO t9", "DROP, ALTER", "t"),
        ("CREATE VIEW vv AS SELECT 1", "CREATE VIEW", "vv"),
        ("SELECT * FROM tc", "SELECT", "tc"),
    ] {
        assert_eq!(
            refused(&e, &v, "v", sql).await,
            (1142, text(privileges, table)),
            "{sql}"
        );
    }
    for sql in ["SELECT b FROM tc", "SELECT a FROM tc WHERE b = 1"] {
        assert_eq!(
            refused(&e, &v, "v", sql).await,
            (
                1143,
                "SELECT command denied to user 'v'@'localhost' for column 'b' in table 'tc'".into()
            ),
            "{sql}"
        );
    }
    assert_eq!(first(&e, &v, "v", "SELECT COUNT(a) FROM tc").await, "0");
}

/// Account statements without the privilege they need, as MySQL refuses
/// them: 1227 naming the privilege, 1142 for a table's grants, 1044 for a
/// database's, 1045 for global ones.
#[tokio::test]
async fn a_refused_account_statement_answers_as_mysql() {
    let (e, _) = accounts().await;
    admin(&e, &e.session(), "GRANT UPDATE ON t TO v").await;
    let v = e.session();
    let need = |privileges: &str| {
        (
            1227,
            format!(
                "Access denied; you need (at least one of) the {privileges} privilege(s) for this operation"
            ),
        )
    };
    let table = |privileges: &str, table: &str| {
        (
            1142,
            format!("{privileges} command denied to user 'v'@'localhost' for table '{table}'"),
        )
    };
    for (sql, expected) in [
        ("CREATE USER x IDENTIFIED BY 'x-secret-1'", need("CREATE USER")),
        ("DROP USER u", need("CREATE USER")),
        ("ALTER USER u IDENTIFIED BY 'u-secret-2'", need("CREATE USER")),
        ("CREATE ROLE q", need("CREATE USER, CREATE ROLE")),
        ("DROP ROLE r", need("CREATE USER, DROP ROLE")),
        ("GRANT r TO u", need("WITH ADMIN, ROLE_ADMIN, SUPER")),
        ("REVOKE r FROM u", need("WITH ADMIN, ROLE_ADMIN, SUPER")),
        ("SET DEFAULT ROLE NONE TO u", need("CREATE USER")),
        ("GRANT SELECT ON t TO u", table("SELECT, GRANT", "t")),
        ("GRANT SELECT, INSERT ON t TO u", table("SELECT, INSERT, GRANT", "t")),
        // `v` holds UPDATE on t and SELECT on zz: those are not named.
        (
            "GRANT ALL ON t TO u",
            table(
                "SELECT, INSERT, DELETE, CREATE, DROP, GRANT, REFERENCES, INDEX, ALTER, CREATE VIEW, SHOW VIEW, TRIGGER",
                "t",
            ),
        ),
        (
            "REVOKE ALL PRIVILEGES ON t FROM u",
            table(
                "SELECT, INSERT, DELETE, CREATE, DROP, GRANT, REFERENCES, INDEX, ALTER, CREATE VIEW, SHOW VIEW, TRIGGER",
                "t",
            ),
        ),
        ("REVOKE SELECT ON zz FROM u", table("GRANT", "zz")),
        (
            "GRANT SELECT ON elyra.* TO u",
            (
                1044,
                "Access denied for user 'v'@'%' to database 'elyra'".into(),
            ),
        ),
        (
            "GRANT SELECT ON *.* TO u",
            (
                1045,
                "Access denied for user 'v'@'%' (using password: YES)".into(),
            ),
        ),
        (
            "REVOKE SELECT ON *.* FROM u",
            (
                1045,
                "Access denied for user 'v'@'%' (using password: YES)".into(),
            ),
        ),
        (
            "SET PASSWORD FOR u = 'u-secret-2'",
            (
                1044,
                "Access denied for user 'v'@'%' to database 'mysql'".into(),
            ),
        ),
        ("SHOW GRANTS FOR u", table("SELECT", "user")),
    ] {
        assert_eq!(refused(&e, &v, "v", sql).await, expected, "{sql}");
    }
}

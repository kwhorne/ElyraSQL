//! Who may create, refresh and drop a materialized view. CREATE and REFRESH
//! are gated at WRITE; the DROP TABLE and CREATE TABLE ... AS they run inside
//! needed ADMIN, so a WRITE account was let in and then refused halfway. What
//! the view's query reads is still checked against the caller: a view never
//! shows anyone what they could not read directly.

use super::{Engine, Privilege, QueryResult, Session};

async fn admin(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

/// Run `sql` as `user`, whose own tier is `tier`.
async fn run(
    e: &Engine,
    s: &Session,
    tier: Privilege,
    user: &str,
    sql: &str,
) -> elyra_core::Result<()> {
    e.execute_as(sql, tier, user, s).await.map(drop)
}

async fn ok(e: &Engine, s: &Session, tier: Privilege, user: &str, sql: &str) {
    run(e, s, tier, user, sql)
        .await
        .unwrap_or_else(|error| panic!("{user}: {sql}\n  -> {error}"));
}

async fn denied(e: &Engine, s: &Session, tier: Privilege, user: &str, sql: &str) -> String {
    let error = run(e, s, tier, user, sql)
        .await
        .err()
        .unwrap_or_else(|| panic!("{user}: {sql} ran"));
    let text = error.to_string();
    assert!(
        text.contains("denied") || text.contains("cannot be used"),
        "{user}: {sql}: {text}"
    );
    text
}

/// The first column of every row, as text.
async fn column(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    for result in e.execute(sql, Privilege::Admin, s).await.unwrap() {
        if let QueryResult::Rows(mut rows) = result {
            loop {
                let batch = rows.next_batch(64).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(
                    batch
                        .iter()
                        .map(|row| row[0].to_wire_string().unwrap_or_default()),
                );
            }
        }
    }
    out
}

async fn setup() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
        "INSERT INTO t VALUES (1, 10), (2, 20)",
        "CREATE TABLE secret (id INT PRIMARY KEY, pin INT)",
        "INSERT INTO secret VALUES (1, 1234)",
        // May read t only, create tables, write rows.
        "CREATE USER maker IDENTIFIED BY 'maker-secret1'",
        "GRANT INSERT, CREATE ON *.* TO maker",
        "GRANT SELECT ON t TO maker",
        // May read and write everything, but not create tables.
        "CREATE USER app IDENTIFIED BY 'app-secret1'",
        "GRANT SELECT, INSERT, UPDATE, DELETE ON *.* TO app",
        // May read one column of secret.
        "CREATE USER col IDENTIFIED BY 'col-secret1'",
        "GRANT INSERT, CREATE ON *.* TO col",
        "GRANT SELECT (id) ON secret TO col",
        "CREATE USER reader IDENTIFIED BY 'reader-secret1'",
        "GRANT SELECT ON *.* TO reader",
    ] {
        admin(&e, &s, sql).await;
    }
    (e, s)
}

/// An account configured at startup with `write` creates and refreshes a
/// view; dropping one is DROP TABLE, ADMIN's, as before.
#[tokio::test]
async fn a_write_account_creates_and_refreshes_a_view() {
    let (e, root) = setup().await;
    let s = e.session();
    let w = Privilege::Write;
    ok(
        &e,
        &s,
        w,
        "writer",
        "CREATE MATERIALIZED VIEW mv AS SELECT SUM(v) AS n FROM t",
    )
    .await;
    assert_eq!(column(&e, &root, "SELECT n FROM mv").await, ["30"]);
    admin(&e, &root, "INSERT INTO t VALUES (3, 30)").await;
    ok(&e, &s, w, "writer", "REFRESH MATERIALIZED VIEW mv").await;
    assert_eq!(column(&e, &root, "SELECT n FROM mv").await, ["60"]);
    denied(&e, &s, w, "writer", "DROP MATERIALIZED VIEW mv").await;
    admin(&e, &root, "DROP MATERIALIZED VIEW mv").await;
}

/// A stored account needs CREATE to create one, and SELECT on what it reads.
#[tokio::test]
async fn a_stored_account_needs_create_and_its_own_select() {
    let (e, root) = setup().await;
    let s = e.session();
    let r = Privilege::Read;
    ok(
        &e,
        &s,
        r,
        "maker",
        "CREATE MATERIALIZED VIEW mv1 AS SELECT id, v FROM t",
    )
    .await;
    assert_eq!(column(&e, &root, "SELECT COUNT(*) FROM mv1").await, ["2"]);
    // What it may not read, a view does not read for it.
    denied(
        &e,
        &s,
        r,
        "maker",
        "CREATE MATERIALIZED VIEW mv2 AS SELECT pin FROM secret",
    )
    .await;
    denied(
        &e,
        &s,
        r,
        "maker",
        "CREATE MATERIALIZED VIEW mv2 AS SELECT t.id FROM t JOIN secret ON secret.id = t.id",
    )
    .await;
    denied(
        &e,
        &s,
        r,
        "maker",
        "CREATE MATERIALIZED VIEW mv2 AS SELECT (SELECT MAX(pin) FROM secret) AS p",
    )
    .await;
    // A column grant reaches the granted columns, as a SELECT does.
    denied(
        &e,
        &s,
        r,
        "col",
        "CREATE MATERIALIZED VIEW mv2 AS SELECT * FROM secret",
    )
    .await;
    denied(
        &e,
        &s,
        r,
        "col",
        "CREATE MATERIALIZED VIEW mv2 AS SELECT id FROM secret WHERE pin > 0",
    )
    .await;
    ok(
        &e,
        &s,
        r,
        "col",
        "CREATE MATERIALIZED VIEW mvcol AS SELECT id FROM secret",
    )
    .await;
    // Through a plain view, the view's definer is checked as on a read.
    admin(&e, &root, "CREATE VIEW vsecret AS SELECT pin FROM secret").await;
    let text = denied(
        &e,
        &s,
        r,
        "maker",
        "CREATE MATERIALIZED VIEW mv2 AS SELECT pin FROM vsecret",
    )
    .await;
    assert!(text.contains("vsecret"), "{text}");
    assert_eq!(column(&e, &root, "SELECT COUNT(*) FROM mv1").await, ["2"]);
    for table in ["mv2"] {
        let missing = e
            .execute(&format!("SELECT * FROM {table}"), Privilege::Admin, &root)
            .await;
        assert!(missing.is_err(), "{table} was created");
    }

    // Without CREATE: refused, though it may write rows and read everything.
    let text = denied(
        &e,
        &s,
        r,
        "app",
        "CREATE MATERIALIZED VIEW mv3 AS SELECT id FROM t",
    )
    .await;
    assert!(text.contains("CREATE command denied"), "{text}");
    // A reader holds no WRITE at all.
    denied(
        &e,
        &s,
        r,
        "reader",
        "CREATE MATERIALIZED VIEW mv3 AS SELECT id FROM t",
    )
    .await;
}

/// REFRESH checks the view's query against the caller too, and is refused
/// to an account that cannot write.
#[tokio::test]
async fn refresh_checks_the_query_against_the_caller() {
    let (e, root) = setup().await;
    let s = e.session();
    let r = Privilege::Read;
    admin(
        &e,
        &root,
        "CREATE MATERIALIZED VIEW mt AS SELECT COUNT(*) AS n FROM t",
    )
    .await;
    admin(
        &e,
        &root,
        "CREATE MATERIALIZED VIEW ms AS SELECT COUNT(*) AS n FROM secret",
    )
    .await;
    ok(&e, &s, r, "app", "REFRESH MATERIALIZED VIEW mt").await;
    ok(&e, &s, r, "app", "REFRESH MATERIALIZED VIEW ms").await;
    ok(&e, &s, r, "maker", "REFRESH MATERIALIZED VIEW mt").await;
    denied(&e, &s, r, "maker", "REFRESH MATERIALIZED VIEW ms").await;
    denied(&e, &s, r, "reader", "REFRESH MATERIALIZED VIEW mt").await;
    denied(&e, &s, Privilege::Read, "", "REFRESH MATERIALIZED VIEW mt").await;
    let missing = run(&e, &s, r, "app", "REFRESH MATERIALIZED VIEW nope")
        .await
        .expect_err("no such view");
    assert_eq!(missing.mysql_code(), 1146, "{missing}");
}

/// The privileges a role gives count, and SET ROLE NONE takes them away.
#[tokio::test]
async fn a_role_with_write_counts_and_set_role_none_removes_it() {
    let (e, root) = setup().await;
    for sql in [
        "CREATE ROLE mvmaker",
        "GRANT SELECT, INSERT, CREATE ON *.* TO mvmaker",
        "CREATE USER bob IDENTIFIED BY 'bob-secret1'",
        "GRANT mvmaker TO bob",
    ] {
        admin(&e, &root, sql).await;
    }
    let s = e.session();
    let r = Privilege::Read;
    ok(
        &e,
        &s,
        r,
        "bob",
        "CREATE MATERIALIZED VIEW mb AS SELECT id FROM t",
    )
    .await;
    ok(&e, &s, r, "bob", "SET ROLE NONE").await;
    denied(&e, &s, r, "bob", "REFRESH MATERIALIZED VIEW mb").await;
    denied(
        &e,
        &s,
        r,
        "bob",
        "CREATE MATERIALIZED VIEW mb2 AS SELECT id FROM t",
    )
    .await;
}

/// The name of a view went into `CREATE TABLE `name` AS ...` as it was,
/// run as ADMIN: a backtick in it ended the name, and the rest ran as more
/// statements -- here a DROP TABLE no one granted. It is quoted now.
#[tokio::test]
async fn a_backtick_in_the_name_is_quoted_not_run() {
    let (e, root) = setup().await;
    let s = e.session();
    let w = Privilege::Write;
    let name = "x`\tAS\tSELECT\t1;\tDROP\tTABLE\tsecret;\tCREATE\tTABLE\t`z";
    let quoted = format!("`{}`", name.replace('`', "``"));
    ok(
        &e,
        &s,
        w,
        "writer",
        &format!("CREATE MATERIALIZED VIEW {quoted} AS SELECT COUNT(*) AS n FROM t"),
    )
    .await;
    assert_eq!(
        column(&e, &root, "SELECT COUNT(*) FROM secret").await,
        ["1"]
    );
    assert_eq!(
        column(&e, &root, &format!("SELECT n FROM {quoted}")).await,
        ["2"]
    );
    // Refreshed by hand and on read, and dropped, under the same name.
    ok(
        &e,
        &s,
        w,
        "writer",
        &format!("REFRESH MATERIALIZED VIEW {quoted}"),
    )
    .await;
    admin(&e, &root, "INSERT INTO t VALUES (3, 30)").await;
    assert_eq!(
        column(&e, &root, &format!("SELECT n FROM {quoted}")).await,
        ["3"]
    );
    admin(&e, &root, &format!("DROP MATERIALIZED VIEW {quoted}")).await;
    assert_eq!(
        column(&e, &root, "SELECT COUNT(*) FROM secret").await,
        ["1"]
    );
}

/// Only the first statement of a view's query was checked, and all of it
/// ran as ADMIN, on create and on every refresh. A query is now one SELECT
/// or refused -- also one stored by an earlier version, when refreshed.
#[tokio::test]
async fn a_query_that_is_more_than_one_select_is_refused() {
    let (e, root) = setup().await;
    let s = e.session();
    let r = Privilege::Read;
    for sql in [
        // Not split into statements: it defines a routine.
        "CREATE MATERIALIZED VIEW m1 AS SELECT id FROM t; DROP TABLE secret; \
         CREATE PROCEDURE p() AS BEGIN SELECT 1 END",
        // A version comment runs as code.
        "CREATE MATERIALIZED VIEW m1 AS SELECT id FROM t /*! ; DROP TABLE secret */",
        "CREATE MATERIALIZED VIEW m1 AS DELETE FROM secret",
    ] {
        let error = run(&e, &s, r, "maker", sql).await.expect_err(sql);
        assert_eq!(error.mysql_code(), 1064, "{sql}: {error}");
        let error = e
            .execute(sql, Privilege::Admin, &root)
            .await
            .err()
            .unwrap_or_else(|| panic!("{sql} ran"));
        assert_eq!(error.mysql_code(), 1064, "{sql}: {error}");
        assert_eq!(
            column(&e, &root, "SELECT COUNT(*) FROM secret").await,
            ["1"]
        );
    }

    // As an earlier version may have stored it.
    admin(&e, &root, "CREATE MATERIALIZED VIEW m2 AS SELECT id FROM t").await;
    root.commit_write(
        vec![(
            crate::catalog::matview_key("m2"),
            b"SELECT id FROM t; DROP TABLE secret".to_vec(),
        )],
        vec![],
    )
    .await
    .unwrap();
    for (user, tier) in [("app", r), ("", Privilege::Admin)] {
        let error = run(&e, &s, tier, user, "REFRESH MATERIALIZED VIEW m2")
            .await
            .expect_err("a stored batch is refused");
        assert_eq!(error.mysql_code(), 1064, "{error}");
    }
    // And on read, when a base table changed.
    admin(&e, &root, "INSERT INTO t VALUES (3, 30)").await;
    assert!(run(&e, &s, r, "reader", "SELECT * FROM m2").await.is_err());
    assert_eq!(
        column(&e, &root, "SELECT COUNT(*) FROM secret").await,
        ["1"]
    );
}

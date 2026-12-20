//! A role's host: `CREATE ROLE 'r'@'localhost'` makes `` `r`@`localhost` ``,
//! and every statement that names the role must name that host. The expected
//! answers are MySQL 8.4.3's, measured on it. ElyraSQL holds one account per
//! name, so where MySQL would hold `'r'@'%'` and `'r'@'localhost'` side by
//! side, ElyraSQL refuses the second `CREATE ROLE` with 1396.

use super::{Engine, Privilege, QueryResult, Session};

async fn admin(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

async fn admin_refused(e: &Engine, s: &Session, sql: &str) -> (u16, String) {
    let error = e.execute(sql, Privilege::Admin, s).await.err().expect(sql);
    (error.mysql_code(), error.to_string())
}

async fn run(e: &Engine, s: &Session, user: &str, sql: &str) -> elyra_core::Result<()> {
    e.execute_as(sql, Privilege::Read, user, s).await.map(drop)
}

/// The first column of every row, as text.
async fn column(e: &Engine, s: &Session, user: &str, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    for result in e
        .execute_as(sql, Privilege::Admin, user, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"))
    {
        if let QueryResult::Rows(mut rows) = result {
            loop {
                let batch = rows.next_batch(64).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join("|")
                }));
            }
        }
    }
    out
}

async fn current_role(e: &Engine, s: &Session, user: &str) -> String {
    let mut out = Vec::new();
    for result in e
        .execute_as("SELECT CURRENT_ROLE()", Privilege::Read, user, s)
        .await
        .unwrap()
    {
        if let QueryResult::Rows(mut rows) = result {
            let batch = rows.next_batch(4).await.unwrap();
            out.push(batch[0][0].to_wire_string().unwrap_or_default());
        }
    }
    out.remove(0)
}

/// `rl`@`localhost` reads `t`; `rp`@`%` reads `t2`. `u` is granted `rl`.
async fn accounts() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT)",
        "INSERT INTO t VALUES (1)",
        "CREATE TABLE t2 (a INT)",
        "INSERT INTO t2 VALUES (2)",
        "CREATE USER u IDENTIFIED BY 'u-secret-1'",
        "CREATE ROLE 'rl'@'LocalHost', rp",
        "GRANT SELECT ON t TO 'rl'@'localhost'",
        "GRANT SELECT ON t2 TO rp",
        "GRANT 'rl'@'localhost' TO u",
    ] {
        admin(&e, &s, sql).await;
    }
    (e, s)
}

#[tokio::test]
async fn a_role_keeps_its_host_lower_cased() {
    let (e, s) = accounts().await;
    // MySQL stores 'LocalHost' as localhost, and a role is a locked account.
    assert_eq!(
        column(
            &e,
            &s,
            "",
            "SELECT Host, User, account_locked FROM mysql.user WHERE User IN ('rl', 'rp', 'u') ORDER BY User"
        )
        .await,
        ["localhost|rl|Y", "%|rp|Y", "%|u|N"]
    );
    assert_eq!(
        column(&e, &s, "", "SHOW GRANTS FOR u").await,
        [
            "GRANT USAGE ON *.* TO `u`@`%`",
            "GRANT `rl`@`localhost` TO `u`@`%`"
        ]
    );
    assert_eq!(
        column(&e, &s, "", "SHOW GRANTS FOR 'rl'@'localhost'").await,
        [
            "GRANT USAGE ON *.* TO `rl`@`localhost`",
            "GRANT SELECT ON `t` TO `rl`@`localhost`"
        ]
    );
    assert_eq!(
        admin_refused(&e, &s, "SHOW GRANTS FOR rl").await,
        (
            1141,
            "There is no such grant defined for user 'rl' on host '%'".into()
        )
    );
    assert_eq!(
        admin_refused(&e, &s, "SHOW GRANTS FOR 'rl'@'other'").await,
        (
            1141,
            "There is no such grant defined for user 'rl' on host 'other'".into()
        )
    );
}

#[tokio::test]
async fn set_role_and_current_role_carry_the_host() {
    let (e, s) = accounts().await;
    let u = e.session();
    assert_eq!(current_role(&e, &u, "u").await, "`rl`@`localhost`");
    for (sql, code, text) in [
        ("SET ROLE rl", 3530, "`rl`@`%` is not granted to `u`@`%`"),
        (
            "SET ROLE 'rl'@'other'",
            3530,
            "`rl`@`other` is not granted to `u`@`%`",
        ),
        (
            "SET ROLE 'rl'@'OTHER'",
            3530,
            "`rl`@`other` is not granted to `u`@`%`",
        ),
    ] {
        let error = run(&e, &u, "u", sql).await.expect_err(sql);
        assert_eq!((error.mysql_code(), error.to_string()), (code, text.into()));
    }
    run(&e, &u, "u", "SET ROLE NONE").await.unwrap();
    assert!(run(&e, &u, "u", "SELECT * FROM t").await.is_err());
    run(&e, &u, "u", "SET ROLE 'rl'@'LOCALHOST'").await.unwrap();
    assert_eq!(current_role(&e, &u, "u").await, "`rl`@`localhost`");
    assert!(run(&e, &u, "u", "SELECT * FROM t").await.is_ok());
    assert!(run(&e, &u, "u", "SELECT * FROM t2").await.is_err());
    // EXCEPT names it with its host; without, it is another role.
    run(&e, &u, "u", "SET ROLE ALL EXCEPT rl").await.unwrap();
    assert_eq!(current_role(&e, &u, "u").await, "`rl`@`localhost`");
    run(&e, &u, "u", "SET ROLE ALL EXCEPT 'rl'@'localhost'")
        .await
        .unwrap();
    assert_eq!(current_role(&e, &u, "u").await, "NONE");
    assert!(run(&e, &u, "u", "SELECT * FROM t").await.is_err());

    // SET DEFAULT ROLE too.
    let error = e
        .execute("SET DEFAULT ROLE 'rl'@'other' TO u", Privilege::Admin, &s)
        .await
        .err()
        .unwrap();
    assert_eq!(
        (error.mysql_code(), error.to_string()),
        (3530, "`rl`@`other` is not granted to `u`@`%`".into())
    );
    admin(&e, &s, "SET DEFAULT ROLE 'rl'@'localhost' TO u").await;
    run(&e, &u, "u", "SET ROLE DEFAULT").await.unwrap();
    assert_eq!(current_role(&e, &u, "u").await, "`rl`@`localhost`");
}

/// Hosts in CURRENT_ROLE() and SHOW GRANTS, sorted by name, an empty host and
/// a pattern among them.
#[tokio::test]
async fn hosts_are_shown_as_mysql_shows_them() {
    let (e, s) = accounts().await;
    for sql in [
        "CREATE ROLE 'rk'@'', 'ri'@'10.0.0.%'",
        "GRANT 'rk'@'', 'ri'@'10.0.0.%' TO u",
    ] {
        admin(&e, &s, sql).await;
    }
    assert_eq!(
        column(&e, &s, "", "SHOW GRANTS FOR u").await,
        [
            "GRANT USAGE ON *.* TO `u`@`%`",
            "GRANT `ri`@`10.0.0.%`,`rk`@``,`rl`@`localhost` TO `u`@`%`"
        ]
    );
    let u = e.session();
    run(&e, &u, "u", "SET ROLE ALL").await.unwrap();
    assert_eq!(
        current_role(&e, &u, "u").await,
        "`ri`@`10.0.0.%`,`rk`@``,`rl`@`localhost`"
    );
    run(&e, &u, "u", "SET ROLE 'rk'@''").await.unwrap();
    assert_eq!(current_role(&e, &u, "u").await, "`rk`@``");
    let error = run(&e, &u, "u", "SET ROLE rk").await.unwrap_err();
    assert_eq!(error.to_string(), "`rk`@`%` is not granted to `u`@`%`");
}

/// The account statements name a role with its host, or it is no role:
/// MySQL's 3523 for GRANT and REVOKE, 1396 for DROP.
#[tokio::test]
async fn a_role_named_with_another_host_is_no_role() {
    let (e, s) = accounts().await;
    for (sql, code, text) in [
        ("GRANT rl TO u", 3523, "Unknown authorization ID `rl`@`%`"),
        (
            "GRANT 'rp'@'localhost' TO u",
            3523,
            "Unknown authorization ID `rp`@`localhost`",
        ),
        (
            "GRANT nosuch TO u",
            3523,
            "Unknown authorization ID `nosuch`@`%`",
        ),
        (
            "GRANT rp TO nosuch",
            3523,
            "Unknown authorization ID `nosuch`@`%`",
        ),
        (
            "REVOKE 'rl'@'other' FROM u",
            3523,
            "Unknown authorization ID `rl`@`other`",
        ),
        (
            "DROP ROLE 'rl'@'other'",
            1396,
            "Operation DROP ROLE failed for 'rl'@'other'",
        ),
        (
            "DROP ROLE 'rl'@'NOPE'",
            1396,
            "Operation DROP ROLE failed for 'rl'@'nope'",
        ),
        (
            "DROP USER rl",
            1396,
            "Operation DROP USER failed for 'rl'@'%'",
        ),
        (
            "CREATE ROLE 'rl'@'LOCALHOST'",
            1396,
            "Operation CREATE ROLE failed for 'rl'@'localhost'",
        ),
        // MySQL would make a second role, `rl`@`%`; ElyraSQL has one
        // account per name.
        (
            "CREATE ROLE rl",
            1396,
            "Operation CREATE ROLE failed for 'rl'@'%'",
        ),
    ] {
        assert_eq!(
            admin_refused(&e, &s, sql).await,
            (code, text.into()),
            "{sql}"
        );
    }
    // A privilege granted to the role named without its host goes nowhere.
    assert!(e
        .execute("GRANT SELECT ON t2 TO rl", Privilege::Admin, &s)
        .await
        .is_err());
    let u = e.session();
    assert!(run(&e, &u, "u", "SELECT * FROM t2").await.is_err());
    // A role statement that failed changed nothing.
    assert_eq!(current_role(&e, &u, "u").await, "`rl`@`localhost`");
    assert!(run(&e, &u, "u", "SELECT * FROM t").await.is_ok());

    // A user has no host of its own: any host names it, as before.
    admin(&e, &s, "GRANT rp TO 'u'@'localhost'").await;
    admin(&e, &s, "REVOKE rp FROM 'u'@'%'").await;

    // Named with its host, it goes.
    admin(&e, &s, "REVOKE 'rl'@'localhost' FROM u").await;
    let fresh = e.session();
    assert_eq!(current_role(&e, &fresh, "u").await, "NONE");
    assert!(run(&e, &fresh, "u", "SELECT * FROM t").await.is_err());
    admin(&e, &s, "DROP ROLE 'rl'@'LocalHost'").await;
    admin(&e, &s, "DROP ROLE IF EXISTS 'rp'@'other'").await;
    admin(&e, &s, "DROP USER 'rp'@'%'").await;
    assert_eq!(
        column(
            &e,
            &s,
            "",
            "SELECT User FROM mysql.user WHERE User IN ('rl', 'rp')"
        )
        .await,
        Vec::<String>::new()
    );
}

/// `GRANT ... TO 'u'@'host'` with a quoted host was refused as a syntax error
/// ("invalid GRANT/REVOKE object scope"), every scope; it is MySQL's most
/// common form, and the one a role with a host needs.
#[tokio::test]
async fn a_privilege_grant_to_a_quoted_host_is_no_syntax_error() {
    let (e, s) = accounts().await;
    for sql in [
        "GRANT INSERT ON t TO 'u'@'%'",
        "GRANT SELECT ON *.* TO `u`@`localhost`",
        "GRANT UPDATE ON elyra.* TO \"u\"@\"%\"",
        "REVOKE SELECT ON *.* FROM 'u'@'%'",
        "GRANT SELECT ON t2 TO 'rl'@'localhost'",
        "REVOKE SELECT ON t2 FROM 'rl'@'localhost'",
    ] {
        admin(&e, &s, sql).await;
    }
    assert_eq!(
        column(&e, &s, "", "SHOW GRANTS FOR u").await,
        [
            "GRANT UPDATE ON *.* TO `u`@`%`",
            "GRANT INSERT ON `t` TO `u`@`%`",
            "GRANT `rl`@`localhost` TO `u`@`%`"
        ]
    );
}

/// `mysql.role_edges` and `mysql.default_roles` list who holds which role,
/// with hosts, as MySQL's do; only an account with global SELECT may read
/// them, as in MySQL (1142 there).
#[tokio::test]
async fn mysql_role_tables_list_the_roles_with_hosts() {
    let (e, s) = accounts().await;
    admin(&e, &s, "SET DEFAULT ROLE 'rl'@'localhost' TO u").await;
    admin(&e, &s, "CREATE USER v IDENTIFIED BY 'v-secret-1'").await;
    assert_eq!(
        column(&e, &s, "", "SELECT * FROM mysql.role_edges").await,
        ["localhost|rl|%|u|N"]
    );
    assert_eq!(
        column(&e, &s, "", "SELECT * FROM mysql.default_roles").await,
        ["%|u|localhost|rl"]
    );
    for sql in [
        "SELECT * FROM mysql.role_edges",
        "SELECT COUNT(*) FROM mysql.default_roles",
        "SELECT 1 FROM t WHERE EXISTS (SELECT 1 FROM mysql.role_edges)",
    ] {
        let error = run(&e, &s, "v", sql).await.expect_err(sql);
        assert!(
            error.to_string().contains("SELECT command denied"),
            "{sql}: {error}"
        );
    }
    admin(&e, &s, "GRANT SELECT ON *.* TO v").await;
    assert!(run(&e, &s, "v", "SELECT * FROM mysql.role_edges")
        .await
        .is_ok());
    // A revoked role is no edge and no default role.
    admin(&e, &s, "REVOKE 'rl'@'localhost' FROM u").await;
    assert!(column(&e, &s, "", "SELECT * FROM mysql.role_edges")
        .await
        .is_empty());
    assert!(column(&e, &s, "", "SELECT * FROM mysql.default_roles")
        .await
        .is_empty());
}

/// SHOW GRANTS for another account -- and without FOR, every account -- was
/// shown to anyone, and now lists who holds which role. As in MySQL, an
/// account sees its own grants (FOR itself, FOR CURRENT_USER, or no FOR);
/// another's take global SELECT (MySQL: SELECT on its `mysql` schema; 1142).
#[tokio::test]
async fn show_grants_for_another_account_takes_select() {
    let (e, s) = accounts().await;
    admin(&e, &s, "CREATE USER v IDENTIFIED BY 'v-secret-1'").await;
    admin(&e, &s, "GRANT rp TO v").await;
    let own = [
        "GRANT USAGE ON *.* TO `v`@`%`".to_string(),
        "GRANT `rp`@`%` TO `v`@`%`".to_string(),
    ];
    let as_v = |sql: &'static str| {
        let (e, s) = (&e, &s);
        async move {
            let mut out = Vec::new();
            for result in e.execute_as(sql, Privilege::Read, "v", s).await? {
                if let QueryResult::Rows(mut rows) = result {
                    let batch = rows.next_batch(64).await?;
                    out.extend(
                        batch
                            .iter()
                            .map(|r| r[0].to_wire_string().unwrap_or_default()),
                    );
                }
            }
            elyra_core::Result::Ok(out)
        }
    };
    for sql in [
        "SHOW GRANTS",
        "SHOW GRANTS FOR v",
        "SHOW GRANTS FOR CURRENT_USER",
        "SHOW GRANTS FOR CURRENT_USER()",
    ] {
        assert_eq!(as_v(sql).await.unwrap(), own, "{sql}");
    }
    for sql in ["SHOW GRANTS FOR u", "SHOW GRANTS FOR rp"] {
        let error = as_v(sql).await.expect_err(sql);
        assert_eq!(
            (error.mysql_code(), error.to_string()),
            (
                1142,
                "SELECT command denied to user 'v'@'localhost' for table 'user'".into()
            ),
            "{sql}"
        );
    }
    admin(&e, &s, "GRANT SELECT ON *.* TO v").await;
    assert_eq!(
        as_v("SHOW GRANTS FOR u").await.unwrap(),
        [
            "GRANT USAGE ON *.* TO `u`@`%`",
            "GRANT `rl`@`localhost` TO `u`@`%`"
        ]
    );
    // Taken away again, refused again.
    admin(&e, &s, "REVOKE SELECT ON *.* FROM v").await;
    assert!(as_v("SHOW GRANTS FOR u").await.is_err());
}

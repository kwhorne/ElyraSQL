//! `RENAME USER`, `SHOW CREATE USER` and `CURRENT_USER()` in a view, as MySQL
//! 8.4.3 answered the same statements (its administrator `root`, its database
//! `r38_acct`), but where a comment says that ElyraSQL differs.

use super::{Engine, Identity, Privilege, QueryResult, Session, StartupAccounts};

/// `admin` configured at startup; the statements of `admin` run as it.
async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    e.set_startup_accounts(StartupAccounts {
        tier: std::sync::Arc::new(|_| Some(Privilege::Admin)),
        configured: std::sync::Arc::new(|name: &str| name == "admin"),
        list: StartupAccounts::listing(&["admin"]),
        open: std::sync::Arc::new(|| false),
        root_is_admin: false,
    });
    let s = e.session();
    s.set_identity(Identity {
        user: "admin".into(),
        host: "localhost".into(),
        connection_id: 1,
        configured: true,
        instance: None,
    });
    admin(
        &e,
        &s,
        &[
            "CREATE TABLE t (id INT PRIMARY KEY, a INT)",
            "INSERT INTO t VALUES (1, 2)",
        ],
    )
    .await;
    (e, s)
}

async fn admin(e: &Engine, s: &Session, statements: &[&str]) {
    for sql in statements {
        run(e, s, "admin", sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}\n  -> {error:?}"));
    }
}

type Answer = Result<Vec<String>, (u16, String)>;

/// `sql` as the account `id`, `admin` or a stored one.
async fn run(e: &Engine, s: &Session, id: &str, sql: &str) -> Answer {
    let tier = if id == "admin" {
        Privilege::Admin
    } else {
        Privilege::Read
    };
    let mut out = Vec::new();
    let results = e
        .execute_as(sql, tier, id, s)
        .await
        .map_err(|error| (error.mysql_code(), error.to_string()))?;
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
                        .join(" | ")
                }));
            }
        }
    }
    Ok(out)
}

/// A session logged in as the stored account `id`.
async fn login(e: &Engine, id: &str) -> Session {
    let s = e.session();
    let instance = crate::users::stored_instance(&s, id).await.unwrap();
    assert!(instance.is_some(), "no account {id}");
    s.set_identity(Identity {
        user: id.into(),
        host: "localhost".into(),
        connection_id: 7,
        configured: false,
        instance,
    });
    s
}

fn refused<T>(code: u16, text: &str) -> Result<T, (u16, String)> {
    Err((code, text.into()))
}

fn rows(rows: &[&str]) -> Answer {
    Ok(rows.iter().map(|row| row.to_string()).collect())
}

/// Every key that names the account, with its value.
async fn stored(s: &Session, id: &str) -> usize {
    let mut n = 0;
    for key in crate::users::account_keys(s, id).await.unwrap() {
        n += usize::from(s.get(key).await.unwrap().is_some());
    }
    n
}

#[tokio::test]
async fn grants_roles_lock_and_password_follow_a_renamed_account() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER a IDENTIFIED BY 'Passw0rd1' ACCOUNT LOCK",
            "CREATE ROLE r",
            "GRANT SELECT ON t TO r",
            "GRANT r TO a",
            "SET DEFAULT ROLE r TO a",
            "GRANT INSERT ON t TO a",
            "GRANT UPDATE ON *.* TO a",
        ],
    )
    .await;
    let show = |of: &str| format!("SHOW GRANTS FOR {of}");
    let grants = run(&e, &s, "admin", &show("a")).await.unwrap();
    let create = run(&e, &s, "admin", "SHOW CREATE USER a").await.unwrap();
    assert!(create[0].contains("DEFAULT ROLE `r`@`%`"), "{create:?}");
    assert!(create[0].contains("ACCOUNT LOCK"), "{create:?}");
    admin(&e, &s, &["RENAME USER a TO 'b'@'10.%'"]).await;
    let renamed = |lines: Vec<String>| -> Vec<String> {
        lines
            .iter()
            .map(|line| line.replace("`a`@`%`", "`b`@`10.%`"))
            .collect()
    };
    assert_eq!(
        run(&e, &s, "admin", &show("'b'@'10.%'")).await,
        Ok(renamed(grants))
    );
    // The password's hash is in it.
    assert_eq!(
        run(&e, &s, "admin", "SHOW CREATE USER 'b'@'10.%'").await,
        Ok(renamed(create))
    );
    assert_eq!(
        run(&e, &s, "admin", &show("a")).await,
        refused(
            1141,
            "There is no such grant defined for user 'a' on host '%'"
        )
    );
    assert_eq!(stored(&s, "a").await, 0);
    let id = elyra_core::users::account_id("b", "10.%");
    let c = login(&e, &id).await;
    assert_eq!(run(&e, &c, &id, "SELECT * FROM t").await, rows(&["1 | 2"]));
}

/// In MySQL a renamed account's open session loses its table grants and
/// roles at once and keeps its global privileges. Here it holds nothing, as
/// after `DROP USER`, also when its name is made or renamed back.
#[tokio::test]
async fn an_open_session_does_not_follow_its_renamed_account() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER a IDENTIFIED BY 'Passw0rd1'",
            "GRANT SELECT ON t TO a",
        ],
    )
    .await;
    let c = login(&e, "a").await;
    assert_eq!(run(&e, &c, "a", "SELECT a FROM t").await, rows(&["2"]));
    admin(&e, &s, &["RENAME USER a TO b"]).await;
    let denied = refused(
        1142,
        "SELECT command denied to user 'a'@'localhost' for table 't'",
    );
    assert_eq!(run(&e, &c, "a", "SELECT a FROM t").await, denied);
    assert_eq!(
        run(&e, &c, "a", "SELECT CURRENT_USER()").await,
        rows(&["a@%"])
    );
    // Another account under the old name is not the session's.
    admin(
        &e,
        &s,
        &[
            "CREATE USER a IDENTIFIED BY 'x1234567'",
            "GRANT SELECT ON *.* TO a",
        ],
    )
    .await;
    assert_eq!(run(&e, &c, "a", "SELECT a FROM t").await, denied);
    // Nor is an account renamed to it, or its own renamed back.
    admin(&e, &s, &["DROP USER a", "RENAME USER b TO a"]).await;
    assert_eq!(run(&e, &c, "a", "SELECT a FROM t").await, denied);
    let fresh = login(&e, "a").await;
    assert_eq!(run(&e, &fresh, "a", "SELECT a FROM t").await, rows(&["2"]));
}

/// The pairs are read in order, each seeing those before it, and all are
/// carried out or none.
#[tokio::test]
async fn pairs_are_renamed_in_order_and_all_or_none() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER b IDENTIFIED BY 'Passw0rd1', n IDENTIFIED BY 'Passw0rd2'",
            "GRANT SELECT ON t TO b",
            "GRANT INSERT ON t TO n",
        ],
    )
    .await;
    let failed =
        |of: &str| refused::<Vec<String>>(1396, &format!("Operation RENAME USER failed for {of}"));
    for (sql, want) in [
        ("RENAME USER nosuch TO c", "'nosuch'@'%'"),
        ("RENAME USER b TO n", "'b'@'%'"),
        ("RENAME USER b TO b", "'b'@'%'"),
        ("RENAME USER b TO c, nosuch TO d", "'nosuch'@'%'"),
        ("RENAME USER b TO c, n TO c", "'n'@'%'"),
        ("RENAME USER b TO ''", "'b'@'%'"),
        (
            "RENAME USER nosuch1 TO x, nosuch3 TO y",
            "'nosuch1'@'%','nosuch3'@'%'",
        ),
    ] {
        assert_eq!(run(&e, &s, "admin", sql).await, failed(want), "{sql}");
        for (id, grant) in [("b", "SELECT"), ("n", "INSERT")] {
            let grants = run(&e, &s, "admin", &format!("SHOW GRANTS FOR {id}")).await;
            assert!(
                grants.as_ref().is_ok_and(|g| g[1].contains(grant)),
                "{sql}: {id} {grants:?}"
            );
        }
    }
    // A chain, then a swap.
    admin(&e, &s, &["RENAME USER b TO c, c TO d"]).await;
    admin(&e, &s, &["RENAME USER d TO x, n TO d, x TO n"]).await;
    for (id, grant) in [("n", "SELECT"), ("d", "INSERT")] {
        let grants = run(&e, &s, "admin", &format!("SHOW GRANTS FOR {id}")).await;
        assert!(
            grants.as_ref().is_ok_and(|g| g[1].contains(grant)),
            "{id} {grants:?}"
        );
    }
    for id in ["b", "c", "x"] {
        assert_eq!(stored(&s, id).await, 0, "{id}");
    }
    let long = "a".repeat(33);
    assert_eq!(
        run(&e, &s, "admin", &format!("RENAME USER n TO {long}")).await,
        refused(
            1470,
            &format!("String '{long}' is too long for user name (should be no longer than 32)")
        )
    );
    for sql in [
        "RENAME USER",
        "RENAME USER n",
        "RENAME USER n TO",
        "RENAME USER n TO m junk",
    ] {
        assert_eq!(
            run(&e, &s, "admin", sql).await.unwrap_err().0,
            1064,
            "{sql}"
        );
    }
}

/// An account granted to another is a role in use: 3532, for the whole
/// statement. One granted to nobody is renamed.
#[tokio::test]
async fn a_role_in_use_is_not_renamed() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE ROLE r",
            "CREATE USER a IDENTIFIED BY 'Passw0rd1', b IDENTIFIED BY 'Passw0rd1'",
            "GRANT r TO a",
        ],
    )
    .await;
    let forbidden = refused(3532, "Renaming of a role identifier is forbidden");
    for sql in ["RENAME USER r TO r2", "RENAME USER nosuch TO c, r TO r2"] {
        assert_eq!(run(&e, &s, "admin", sql).await, forbidden, "{sql}");
    }
    admin(
        &e,
        &s,
        &["REVOKE r FROM a", "RENAME USER r TO r2", "GRANT r2 TO b"],
    )
    .await;
}

/// CREATE USER is ElyraSQL's ADMIN; and no account can be renamed to or from
/// one that is configured at startup (ElyraSQL's own rule: 1235).
#[tokio::test]
async fn renaming_takes_the_privilege_and_no_startup_account() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER a IDENTIFIED BY 'Passw0rd1', b IDENTIFIED BY 'Passw0rd1'",
            "GRANT SELECT, INSERT ON *.* TO a",
        ],
    )
    .await;
    let c = login(&e, "a").await;
    for sql in [
        "RENAME USER b TO c",
        "RENAME USER a TO c",
        "RENAME USER nosuch TO c",
    ] {
        assert_eq!(
            run(&e, &c, "a", sql).await,
            refused(
                1227,
                "Access denied; you need (at least one of) the CREATE USER privilege(s) for \
                 this operation"
            ),
            "{sql}"
        );
    }
    for sql in [
        "RENAME USER admin TO c",
        "RENAME USER a TO admin",
        "RENAME USER b TO c, a TO 'admin'@'10.%'",
    ] {
        let (code, text) = run(&e, &s, "admin", sql).await.unwrap_err();
        assert_eq!(code, 1235, "{sql}: {text}");
    }
    assert_ne!(stored(&s, "b").await, 0);
}

/// A server started without accounts: a view whose definer is `root` runs
/// as its administrator once no stored `root` is there.
#[tokio::test]
async fn root_keeps_its_name_on_a_server_without_accounts() {
    // `root` was stored while the server had accounts.
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER root IDENTIFIED BY 'Passw0rd1'",
            "CREATE USER a IDENTIFIED BY 'Passw0rd1'",
        ],
    )
    .await;
    e.set_startup_accounts(StartupAccounts {
        tier: std::sync::Arc::new(|_| Some(Privilege::Admin)),
        configured: std::sync::Arc::new(|_: &str| false),
        list: StartupAccounts::listing(&[]),
        open: std::sync::Arc::new(|| false),
        root_is_admin: true,
    });
    let s = e.session();
    let error = e
        .execute("RENAME USER root TO b", Privilege::Admin, &s)
        .await;
    assert_eq!(error.err().map(|error| error.mysql_code()), Some(1235));
    e.execute("RENAME USER a TO b", Privilege::Admin, &s)
        .await
        .unwrap();
}

/// A view keeps the definer it was created with, with a warning for it.
#[tokio::test]
async fn a_view_does_not_follow_its_renamed_definer() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER d IDENTIFIED BY 'Passw0rd1', r IDENTIFIED BY 'Passw0rd1'",
            "GRANT SELECT ON t TO d",
            "CREATE DEFINER='d'@'%' VIEW v AS SELECT a FROM t",
            "GRANT SELECT ON v TO r",
        ],
    )
    .await;
    let c = login(&e, "r").await;
    assert_eq!(run(&e, &c, "r", "SELECT * FROM v").await, rows(&["2"]));
    admin(&e, &s, &["RENAME USER d TO d2"]).await;
    assert_eq!(
        run(&e, &s, "admin", "SHOW WARNINGS").await,
        rows(&["Warning | 4005 | User 'd'@'%' is referenced as a definer account in a view."])
    );
    let (code, text) = run(&e, &c, "r", "SELECT * FROM v").await.unwrap_err();
    assert!(code == 1449 || code == 1045, "{code} {text}");
    admin(&e, &s, &["RENAME USER d2 TO d"]).await;
    assert_eq!(run(&e, &c, "r", "SELECT * FROM v").await, rows(&["2"]));
}

/// `'app'@'10.0.0.1'` has no account of its own: the view runs as
/// `'app'@'%'`, and that is who it says it is.
#[tokio::test]
async fn current_user_in_a_view_is_the_account_it_runs_as() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER app IDENTIFIED BY 'Passw0rd1', 'g'@'10.%' IDENTIFIED BY 'Passw0rd1', \
             rd IDENTIFIED BY 'Passw0rd1'",
            "GRANT SELECT ON *.* TO rd",
            "CREATE DEFINER='app'@'10.0.0.1' VIEW v1 AS \
             SELECT CURRENT_USER() c, USER() u, CURRENT_USER d",
            "CREATE DEFINER='g'@'10.0.0.1' VIEW v2 AS SELECT CURRENT_USER() c",
            "CREATE DEFINER='app'@'%' VIEW v3 AS SELECT CURRENT_USER() c",
            "CREATE DEFINER='app'@'10.0.0.1' SQL SECURITY INVOKER VIEW v4 AS \
             SELECT CURRENT_USER() c",
        ],
    )
    .await;
    let c = login(&e, "rd").await;
    for (view, want) in [
        ("v1", "app@% | rd@localhost | app@%"),
        ("v2", "g@10.%"),
        ("v3", "app@%"),
        ("v4", "rd@%"),
    ] {
        assert_eq!(
            run(&e, &c, "rd", &format!("SELECT * FROM {view}")).await,
            rows(&[want]),
            "{view}"
        );
    }
    admin(
        &e,
        &s,
        &["CREATE USER 'app'@'10.0.0.1' IDENTIFIED BY 'Passw0rd1'"],
    )
    .await;
    assert_eq!(
        run(&e, &c, "rd", "SELECT * FROM v1").await,
        rows(&["app@10.0.0.1 | rd@localhost | app@10.0.0.1"])
    );
}

/// What follows the password in `SHOW CREATE USER`.
const REST: &str = "PASSWORD HISTORY DEFAULT PASSWORD REUSE INTERVAL DEFAULT PASSWORD REQUIRE \
                    CURRENT DEFAULT";

/// The hash to an account that reads the accounts and administers the
/// server (MySQL: the first alone), `<secret>` to another's own account,
/// 1044 for one it may not ask for -- whether it exists or not.
#[tokio::test]
async fn show_create_user_shows_the_hash_to_administrators_only() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &[
            "CREATE USER a IDENTIFIED BY 'Passw0rd1'",
            "CREATE USER 'b'@'10.%' IDENTIFIED BY 'Passw0rd2' ACCOUNT LOCK",
            "CREATE USER sel IDENTIFIED BY 'Passw0rd3'",
            "GRANT SELECT ON *.* TO sel",
            "CREATE ROLE r",
            "GRANT r TO a",
            "SET DEFAULT ROLE r TO a",
        ],
    )
    .await;
    let account = |name: &str, password: &str, role: &str, state: &str| {
        rows(&[&format!(
            "CREATE USER {name} IDENTIFIED WITH 'mysql_native_password'{password}{role} \
             REQUIRE NONE PASSWORD EXPIRE{state} {REST}"
        )])
    };
    let (open, locked) = (" DEFAULT ACCOUNT UNLOCK", " DEFAULT ACCOUNT LOCK");
    let default_role = " DEFAULT ROLE `r`@`%`";
    // `SELECT PASSWORD('Passw0rd1')` of the old servers.
    let hash = " AS '*E0EA3FA83967803674C4DC584B0F9666F93D00F7'";
    let hash_b = " AS '*A12FC23E04CB29573BF99BAA7E4FD0A903785D6F'";
    let secret = " AS <secret>";
    let failed = |of: &str| {
        refused::<Vec<String>>(1396, &format!("Operation SHOW CREATE USER failed for {of}"))
    };
    for (sql, want) in [
        (
            "SHOW CREATE USER a",
            account("`a`@`%`", hash, default_role, open),
        ),
        (
            "SHOW CREATE USER 'b'@'10.%'",
            account("`b`@`10.%`", hash_b, "", locked),
        ),
        (
            "SHOW CREATE USER r",
            account("`r`@`%`", "", "", " ACCOUNT LOCK"),
        ),
        ("SHOW CREATE USER b", failed("'b'@'%'")),
        ("SHOW CREATE USER nosuch", failed("'nosuch'@'%'")),
    ] {
        assert_eq!(run(&e, &s, "admin", sql).await, want, "{sql}");
    }
    let c = login(&e, "a").await;
    for sql in [
        "SHOW CREATE USER CURRENT_USER()",
        "SHOW CREATE USER CURRENT_USER",
        "SHOW CREATE USER 'a'@'%'",
        "SHOW CREATE USER a",
    ] {
        let want = account("`a`@`%`", secret, default_role, open);
        assert_eq!(run(&e, &c, "a", sql).await, want, "{sql}");
    }
    for of in ["'b'@'10.%'", "b", "r", "nosuch", "admin"] {
        assert_eq!(
            run(&e, &c, "a", &format!("SHOW CREATE USER {of}")).await,
            refused(1044, "Access denied for user 'a'@'%' to database 'mysql'"),
            "{of}"
        );
    }
    // MySQL shows this one the hash.
    let c = login(&e, "sel").await;
    assert_eq!(
        run(&e, &c, "sel", "SHOW CREATE USER a").await,
        account("`a`@`%`", secret, default_role, open)
    );
    assert_eq!(
        run(&e, &c, "sel", "SHOW CREATE USER nosuch").await,
        failed("'nosuch'@'%'")
    );
}

/// What it shows makes the same account again.
#[tokio::test]
async fn show_create_user_is_a_statement_that_makes_the_account() {
    let (e, s) = engine().await;
    admin(
        &e,
        &s,
        &["CREATE USER a IDENTIFIED BY 'Passw0rd1' ACCOUNT LOCK"],
    )
    .await;
    let create = run(&e, &s, "admin", "SHOW CREATE USER a").await.unwrap();
    admin(&e, &s, &["DROP USER a", &create[0]]).await;
    assert_eq!(run(&e, &s, "admin", "SHOW CREATE USER a").await, Ok(create));
}

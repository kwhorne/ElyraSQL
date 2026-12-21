//! Accounts are `'name'@'host'`, as in MySQL 8.4: `'u'@'localhost'` and
//! `'u'@'%'` are two accounts, each with its own password, privileges and
//! roles, and every statement that names one names it by both. Every
//! expected answer here -- results, error codes and texts, notes -- was
//! measured on MySQL 8.4.3 with the same statements (database `acct_host`
//! there, `elyra` here); the sessions logged in over TCP from 127.0.0.1,
//! which MySQL sees as `localhost`. Where ElyraSQL differs by design, a
//! comment says so and gives MySQL's answer.
//!
//! Which account a login uses is the server's (`elyra-server`'s `Auth`, and
//! `elyra_core::users::pick_login`); here a session is given the account
//! it logged in as.

use super::{Engine, Identity, Privilege, QueryResult, Session};
use elyra_core::users::account_id;

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
        "INSERT INTO t VALUES (1, 10)",
        "CREATE USER 'hx_a'@'localhost' IDENTIFIED BY 'pw_local1'",
        "CREATE USER 'hx_a'@'%' IDENTIFIED BY 'pw_any12'",
    ] {
        ok(&e, &s, sql).await;
    }
    (e, s)
}

async fn ok(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

async fn fails(e: &Engine, s: &Session, sql: &str) -> (u16, String) {
    let error = e
        .execute(sql, Privilege::Admin, s)
        .await
        .err()
        .unwrap_or_else(|| panic!("{sql} answered OK"));
    (error.mysql_code(), error.to_string())
}

/// A session logged in as `name`@`host`: from `localhost`, or, for an
/// account at `%`, from `10.0.0.5` (from `localhost` MySQL would use the
/// `localhost` account of that name).
async fn login(e: &Engine, name: &str, host: &str) -> (Session, String) {
    let s = e.session();
    let id = account_id(name, host);
    s.set_identity(Identity {
        user: id.clone(),
        host: if host == "%" { "10.0.0.5" } else { "localhost" }.into(),
        connection_id: 7,
        configured: false,
        instance: None,
    });
    s.activate_login_roles().await;
    (s, id)
}

async fn rows_of(
    result: elyra_core::Result<Vec<QueryResult>>,
    sql: &str,
) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for result in result? {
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
    let _ = sql;
    Ok(out)
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    rows_of(e.execute(sql, Privilege::Admin, s).await, sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"))
}

/// `sql` as the account `id` on `s`: its rows, or MySQL's code and text.
async fn as_account(
    e: &Engine,
    s: &Session,
    id: &str,
    sql: &str,
) -> Result<Vec<String>, (u16, String)> {
    rows_of(e.execute_as(sql, Privilege::Read, id, s).await, sql)
        .await
        .map_err(|error| (error.mysql_code(), error.to_string()))
}

async fn accounts(e: &Engine, s: &Session, name: &str) -> Vec<String> {
    rows(
        e,
        s,
        &format!("SELECT user, host FROM mysql.user WHERE user = '{name}' ORDER BY host"),
    )
    .await
}

/// One name at two hosts is two accounts; a duplicate is 1396 with the host
/// lower-cased, and `IF NOT EXISTS` notes it (3163). `CREATE USER` naming
/// an existing one creates none of the others.
#[tokio::test]
async fn one_name_at_two_hosts_is_two_accounts() {
    let (e, s) = engine().await;
    assert_eq!(
        accounts(&e, &s, "hx_a").await,
        ["hx_a | %", "hx_a | localhost"]
    );
    for sql in [
        "CREATE USER 'hx_a'@'localhost' IDENTIFIED BY 'xpasswd1'",
        "CREATE USER 'hx_a'@'LocalHost'",
    ] {
        assert_eq!(
            fails(&e, &s, sql).await,
            (
                1396,
                "Operation CREATE USER failed for 'hx_a'@'localhost'".into()
            ),
            "{sql}"
        );
    }
    ok(&e, &s, "CREATE USER IF NOT EXISTS 'hx_a'@'localhost'").await;
    assert_eq!(
        rows(&e, &s, "SHOW WARNINGS").await,
        ["Note | 3163 | Authorization ID 'hx_a'@'localhost' already exists."]
    );
    ok(&e, &s, "CREATE USER hx_b IDENTIFIED BY 'pw_b1234'").await;
    assert_eq!(
        fails(&e, &s, "CREATE USER hx_b@localhost IDENTIFIED BY 'pw_b1234', hx_b@'%' IDENTIFIED BY 'pw_b1234'").await,
        (1396, "Operation CREATE USER failed for 'hx_b'@'%'".into())
    );
    assert_eq!(accounts(&e, &s, "hx_b").await, ["hx_b | %"]);
    ok(
        &e,
        &s,
        "CREATE USER 'hx_c'@'192.168.%' IDENTIFIED BY 'pw_c1234', 'hx_c'@'10.0.0.1' IDENTIFIED BY 'pw_c1234', \
         'hx_c'@'Example.COM' IDENTIFIED BY 'pw_c1234', 'hx_d'@'' IDENTIFIED BY 'pw_d1234'",
    )
    .await;
    assert_eq!(
        accounts(&e, &s, "hx_c").await,
        ["hx_c | 10.0.0.1", "hx_c | 192.168.%", "hx_c | example.com"]
    );
    assert_eq!(accounts(&e, &s, "hx_d").await, ["hx_d | "]);
}

/// `SHOW GRANTS`, `DROP USER`, `GRANT`, `REVOKE`, `ALTER USER` and `SET
/// PASSWORD` name one account by its host, and answer as MySQL does for one
/// that does not exist.
#[tokio::test]
async fn statements_name_an_account_by_its_host() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE USER 'hx_c'@'192.168.%' IDENTIFIED BY 'pw_c1234', 'hx_d'@'' IDENTIFIED BY 'pw_d1234', \
         hx_b IDENTIFIED BY 'pw_b1234'",
    )
    .await;
    for (sql, grant) in [
        (
            "SHOW GRANTS FOR hx_a@localhost",
            "GRANT USAGE ON *.* TO `hx_a`@`localhost`",
        ),
        ("SHOW GRANTS FOR hx_a", "GRANT USAGE ON *.* TO `hx_a`@`%`"),
        (
            "SHOW GRANTS FOR 'hx_a'@'LOCALHOST'",
            "GRANT USAGE ON *.* TO `hx_a`@`localhost`",
        ),
        (
            "SHOW GRANTS FOR 'hx_c'@'192.168.%'",
            "GRANT USAGE ON *.* TO `hx_c`@`192.168.%`",
        ),
        (
            "SHOW GRANTS FOR 'hx_d'@''",
            "GRANT USAGE ON *.* TO `hx_d`@``",
        ),
    ] {
        assert_eq!(rows(&e, &s, sql).await, [grant], "{sql}");
    }
    for (sql, code, text) in [
        (
            "SHOW GRANTS FOR 'hx_a'@'127.0.0.1'",
            1141,
            "There is no such grant defined for user 'hx_a' on host '127.0.0.1'",
        ),
        (
            "DROP USER 'hx_a'@'127.0.0.1'",
            1396,
            "Operation DROP USER failed for 'hx_a'@'127.0.0.1'",
        ),
        (
            "GRANT SELECT ON *.* TO 'hx_a'@'127.0.0.1'",
            1410,
            "You are not allowed to create a user with GRANT",
        ),
        (
            "GRANT SELECT ON *.* TO 'hx_nobody'",
            1410,
            "You are not allowed to create a user with GRANT",
        ),
        (
            "REVOKE SELECT ON *.* FROM 'hx_a'@'127.0.0.1'",
            1141,
            "There is no such grant defined for user 'hx_a' on host '127.0.0.1'",
        ),
        (
            "ALTER USER 'hx_a'@'127.0.0.1' IDENTIFIED BY 'zzpassw1'",
            1396,
            "Operation ALTER USER failed for 'hx_a'@'127.0.0.1'",
        ),
        (
            "SET PASSWORD FOR 'hx_a'@'127.0.0.1' = 'zzpassw1'",
            1133,
            "Can't find any matching row in the user table",
        ),
    ] {
        assert_eq!(fails(&e, &s, sql).await, (code, text.into()), "{sql}");
    }
    for sql in [
        "DROP USER IF EXISTS 'hx_a'@'127.0.0.1', 'hx_b'@'%'",
        "ALTER USER IF EXISTS 'hx_a'@'127.0.0.1' IDENTIFIED BY 'zzpassw1'",
    ] {
        ok(&e, &s, sql).await;
        assert_eq!(
            rows(&e, &s, "SHOW WARNINGS").await,
            ["Note | 3162 | Authorization ID 'hx_a'@'127.0.0.1' does not exist."],
            "{sql}"
        );
    }

    // A grant goes to the account named, and no other.
    ok(&e, &s, "GRANT SELECT ON *.* TO 'hx_a'@'localhost'").await;
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR hx_a@localhost").await,
        ["GRANT SELECT ON *.* TO `hx_a`@`localhost`"]
    );
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR hx_a@'%'").await,
        ["GRANT USAGE ON *.* TO `hx_a`@`%`"]
    );
    ok(&e, &s, "SET PASSWORD FOR 'hx_a'@'%' = 'pw_any22'").await;
    let digest = |id: String| {
        let s = &s;
        async move {
            elyra_core::users::decode_user(
                &s.get(elyra_core::users::user_key(&id))
                    .await
                    .unwrap()
                    .unwrap(),
            )
            .unwrap()
            .digest
        }
    };
    assert_eq!(
        digest(account_id("hx_a", "%")).await,
        elyra_core::users::password_digest(b"pw_any22")
    );
    assert_eq!(
        digest(account_id("hx_a", "localhost")).await,
        elyra_core::users::password_digest(b"pw_local1")
    );

    // Dropping one leaves the other.
    ok(&e, &s, "DROP USER 'hx_a'@'localhost'").await;
    assert_eq!(accounts(&e, &s, "hx_a").await, ["hx_a | %"]);
    assert_eq!(
        fails(&e, &s, "SHOW GRANTS FOR 'hx_a'@'localhost'").await.0,
        1141
    );
}

/// Each account has its own privileges: what one is granted the other of
/// that name does not hold.
#[tokio::test]
async fn each_account_holds_its_own_privileges() {
    let (e, s) = engine().await;
    ok(&e, &s, "GRANT SELECT ON *.* TO 'hx_a'@'%'").await;
    let (local, local_id) = login(&e, "hx_a", "localhost").await;
    assert_eq!(
        as_account(&e, &local, &local_id, "SELECT USER(), CURRENT_USER()").await,
        Ok(vec!["hx_a@localhost | hx_a@localhost".to_string()])
    );
    assert_eq!(
        as_account(&e, &local, &local_id, "SELECT v FROM t").await,
        Err((
            1142,
            "SELECT command denied to user 'hx_a'@'localhost' for table 't'".into()
        ))
    );
    assert_eq!(
        as_account(&e, &local, &local_id, "SHOW GRANTS").await,
        Ok(vec!["GRANT USAGE ON *.* TO `hx_a`@`localhost`".to_string()])
    );
    // The other account of that name is another account: its grants take
    // global SELECT, as anyone's do.
    assert_eq!(
        as_account(&e, &local, &local_id, "SHOW GRANTS FOR 'hx_a'@'%'").await,
        Err((
            1142,
            "SELECT command denied to user 'hx_a'@'localhost' for table 'user'".into()
        ))
    );
    let (any, any_id) = login(&e, "hx_a", "%").await;
    assert_eq!(
        as_account(&e, &any, &any_id, "SELECT v FROM t").await,
        Ok(vec!["10".to_string()])
    );
    assert_eq!(
        as_account(&e, &any, &any_id, "SELECT USER(), CURRENT_USER()").await,
        Ok(vec!["hx_a@10.0.0.5 | hx_a@%".to_string()])
    );
}

/// ElyraSQL differs by design: MySQL 8.4.3 applies database, table and
/// column grants by user name and client host, so `'hx_k4'@'localhost'`,
/// with no grant of its own on `t`, reads it through a table grant made to
/// `'hx_k4'@'%'` (measured: the row, while `SHOW GRANTS` lists `USAGE`
/// only). ElyraSQL gives an account its own privileges and no other's.
/// (Global privileges are the account's own in MySQL too: see
/// `each_account_holds_its_own_privileges`.)
#[tokio::test]
async fn a_table_grant_to_another_host_is_not_held() {
    let (e, s) = engine().await;
    ok(&e, &s, "GRANT SELECT ON t TO 'hx_a'@'%'").await;
    let (local, local_id) = login(&e, "hx_a", "localhost").await;
    assert_eq!(
        as_account(&e, &local, &local_id, "SELECT v FROM t WHERE id = 1").await,
        Err((
            1142,
            "SELECT command denied to user 'hx_a'@'localhost' for table 't'".into()
        ))
    );
}

/// The errors that name an account: 1044 and 1045 its host, as
/// `CURRENT_USER()` does; 1142 the client's, as `USER()` does; 3530 the
/// account. Measured logged in as `'hx_f'@'127.0.0.%'` from `localhost`.
#[tokio::test]
async fn errors_name_the_account_by_its_host() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE USER 'hx_f'@'127.0.0.%' IDENTIFIED BY 'pw1pw1pw'",
    )
    .await;
    ok(&e, &s, "CREATE USER 'hx_n'@'%' IDENTIFIED BY 'pw1pw1pw'").await;
    ok(&e, &s, "CREATE ROLE 'hx_r'").await;
    let (f, id) = login(&e, "hx_f", "127.0.0.%").await;
    assert_eq!(
        as_account(&e, &f, &id, "SELECT USER(), CURRENT_USER()").await,
        Ok(vec!["hx_f@localhost | hx_f@127.0.0.%".to_string()])
    );
    for (sql, code, text) in [
        (
            "GRANT SELECT ON elyra.* TO 'hx_n'@'%'",
            1044,
            "Access denied for user 'hx_f'@'127.0.0.%' to database 'elyra'",
        ),
        (
            "GRANT SELECT ON *.* TO 'hx_n'@'%'",
            1045,
            "Access denied for user 'hx_f'@'127.0.0.%' (using password: YES)",
        ),
        (
            "GRANT SELECT ON t TO 'hx_n'@'%'",
            1142,
            "SELECT, GRANT command denied to user 'hx_f'@'localhost' for table 't'",
        ),
        (
            "SET PASSWORD FOR 'hx_n'@'%' = 'xpasswd1'",
            1044,
            "Access denied for user 'hx_f'@'127.0.0.%' to database 'mysql'",
        ),
        (
            "SELECT * FROM t",
            1142,
            "SELECT command denied to user 'hx_f'@'localhost' for table 't'",
        ),
        (
            "SET ROLE 'hx_r'",
            3530,
            "`hx_r`@`%` is not granted to `hx_f`@`127.0.0.%`",
        ),
        (
            "CREATE USER 'hx_p'@'%'",
            1227,
            "Access denied; you need (at least one of) the CREATE USER privilege(s) for this operation",
        ),
    ] {
        assert_eq!(
            as_account(&e, &f, &id, sql).await,
            Err((code, text.into())),
            "{sql}"
        );
    }
}

/// Roles at two hosts are two roles; each is granted to the account named.
#[tokio::test]
async fn roles_and_their_grantees_have_hosts() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE ROLE 'hx_r'@'localhost'",
        "CREATE ROLE 'hx_r'",
        "GRANT SELECT ON t TO 'hx_r'@'localhost'",
        "GRANT 'hx_r'@'localhost' TO 'hx_a'@'localhost'",
        "GRANT 'hx_r' TO 'hx_a'@'%'",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR hx_a@localhost").await,
        [
            "GRANT USAGE ON *.* TO `hx_a`@`localhost`",
            "GRANT `hx_r`@`localhost` TO `hx_a`@`localhost`"
        ]
    );
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR hx_a@'%'").await,
        [
            "GRANT USAGE ON *.* TO `hx_a`@`%`",
            "GRANT `hx_r`@`%` TO `hx_a`@`%`"
        ]
    );
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT * FROM mysql.role_edges WHERE TO_USER LIKE 'hx%' ORDER BY FROM_HOST"
        )
        .await,
        [
            "% | hx_r | % | hx_a | N",
            "localhost | hx_r | localhost | hx_a | N"
        ]
    );
    // The role's privileges reach the account it was granted to, only.
    let (local, local_id) = login(&e, "hx_a", "localhost").await;
    assert_eq!(
        as_account(&e, &local, &local_id, "SELECT CURRENT_ROLE()").await,
        Ok(vec!["`hx_r`@`localhost`".to_string()])
    );
    assert_eq!(
        as_account(&e, &local, &local_id, "SELECT v FROM t").await,
        Ok(vec!["10".to_string()])
    );
    let (any, any_id) = login(&e, "hx_a", "%").await;
    assert_eq!(
        as_account(&e, &any, &any_id, "SELECT CURRENT_ROLE()").await,
        Ok(vec!["`hx_r`@`%`".to_string()])
    );
    assert!(as_account(&e, &any, &any_id, "SELECT v FROM t")
        .await
        .is_err());
    // Dropping one role leaves the other, and its grant.
    ok(&e, &s, "DROP ROLE 'hx_r'@'localhost'").await;
    assert_eq!(accounts(&e, &s, "hx_r").await, ["hx_r | %"]);
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR hx_a@'%'").await,
        [
            "GRANT USAGE ON *.* TO `hx_a`@`%`",
            "GRANT `hx_r`@`%` TO `hx_a`@`%`"
        ]
    );
}

/// A view's definer is an account with its host: the creator's, or the
/// `DEFINER` clause's, as `SHOW CREATE VIEW`, `information_schema.views`
/// and `CURRENT_USER()` inside it show.
#[tokio::test]
async fn a_view_definer_has_a_host() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE DEFINER='hx_a'@'localhost' VIEW v1 AS SELECT CURRENT_USER() AS cu FROM t",
    )
    .await;
    ok(&e, &s, "GRANT SELECT ON t TO 'hx_a'@'localhost'").await;
    assert_eq!(rows(&e, &s, "SELECT * FROM v1").await, ["hx_a@localhost"]);
    assert!(rows(&e, &s, "SHOW CREATE VIEW v1").await[0]
        .contains("DEFINER=`hx_a`@`localhost` SQL SECURITY DEFINER VIEW"));
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT TABLE_NAME, DEFINER FROM information_schema.views ORDER BY TABLE_NAME"
        )
        .await,
        ["v1 | hx_a@localhost"]
    );
    // Created by an account logged in at a host: that account.
    ok(
        &e,
        &s,
        "GRANT CREATE VIEW, SELECT ON *.* TO 'hx_a'@'localhost'",
    )
    .await;
    let (local, local_id) = login(&e, "hx_a", "localhost").await;
    e.execute_as(
        "CREATE VIEW v2 AS SELECT CURRENT_USER() AS cu FROM t",
        Privilege::Admin,
        &local_id,
        &local,
    )
    .await
    .unwrap();
    assert_eq!(rows(&e, &s, "SELECT * FROM v2").await, ["hx_a@localhost"]);
}

/// A view reads with its definer's privileges -- the account at that host.
#[tokio::test]
async fn a_view_reads_as_its_definer_at_its_host() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER 'hx_e'@'localhost' IDENTIFIED BY 'pw_e1234'",
        "CREATE USER 'hx_e'@'%' IDENTIFIED BY 'pw_e1234'",
        "GRANT SELECT ON t TO 'hx_e'@'%'",
        "CREATE DEFINER='hx_e'@'localhost' VIEW v_local AS SELECT v FROM t",
        "CREATE DEFINER='hx_e'@'%' VIEW v_any AS SELECT v FROM t",
        "CREATE USER 'hx_g'@'10.%' IDENTIFIED BY 'pw_e1234'",
        "CREATE DEFINER='hx_g'@'%' VIEW v_none AS SELECT v FROM t",
        "CREATE USER reader IDENTIFIED BY 'pw_e1234'",
        "GRANT SELECT ON v_local TO reader",
        "GRANT SELECT ON v_any TO reader",
        "GRANT SELECT ON v_none TO reader",
    ] {
        ok(&e, &s, sql).await;
    }
    let reader = e.session();
    assert_eq!(
        as_account(&e, &reader, "reader", "SELECT * FROM v_any").await,
        Ok(vec!["10".to_string()])
    );
    // ElyraSQL differs by design: MySQL reads `v_local` too, through the
    // grant to `'hx_e'@'%'` (see `a_table_grant_to_another_host_is_not_held`).
    let refused = (
        1356,
        "View 'elyra.v_local' references invalid table(s) or column(s) or function(s) \
         or definer/invoker of view lack rights to use them"
            .to_string(),
    );
    assert_eq!(
        as_account(&e, &reader, "reader", "SELECT * FROM v_local").await,
        Err(refused)
    );
    // A definer whose name is stored only at other hosts matches no
    // account: 1449 to an administrator (this session is `root`'s).
    assert_eq!(
        as_account(&e, &reader, "reader", "SELECT * FROM v_none").await,
        Err((
            1449,
            "The user specified as a definer ('hx_g'@'%') does not exist".to_string()
        ))
    );
}

/// A view whose definer was dropped reads nothing; it used to read
/// everything, as if its definer were an account configured at startup.
/// Measured on MySQL 8.4.3: `SELECT` from a view whose definer `'rep'@'%'`
/// was dropped is 1449 for root and, for an account without SUPER, 1045
/// naming that account (`Access denied for user 'hx_bob'@'%' (using
/// password: YES)`). A view whose definer `'app'@'localhost'` was dropped
/// while `'app'@'%'` exists runs as `'app'@'%'`, as a login from
/// `localhost` would pick it.
#[tokio::test]
async fn a_dropped_definer_reads_nothing() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER 'app'@'%' IDENTIFIED BY 'pw_app11'",
        "GRANT SELECT ON t TO 'app'@'%'",
        "CREATE USER 'app'@'localhost' IDENTIFIED BY 'pw_app22'",
        "CREATE DEFINER='app'@'localhost' VIEW vapp AS SELECT v FROM t",
        "CREATE USER 'rep'@'%' IDENTIFIED BY 'pw_rep11'",
        "GRANT SELECT ON t TO 'rep'@'%'",
        "CREATE DEFINER='rep'@'%' VIEW vrep AS SELECT v FROM t",
        "CREATE USER bob IDENTIFIED BY 'pw_bob11'",
        "GRANT SELECT ON vapp TO bob",
        "GRANT SELECT ON vrep TO bob",
    ] {
        ok(&e, &s, sql).await;
    }
    let (bob, bob_id) = login(&e, "bob", "%").await;
    let denied = (
        1356,
        "View 'elyra.vapp' references invalid table(s) or column(s) or function(s) \
         or definer/invoker of view lack rights to use them"
            .to_string(),
    );
    assert_eq!(
        as_account(&e, &bob, &bob_id, "SELECT * FROM vapp").await,
        Err(denied)
    );
    assert_eq!(
        as_account(&e, &bob, &bob_id, "SELECT * FROM vrep").await,
        Ok(vec!["10".to_string()])
    );
    ok(&e, &s, "DROP USER 'app'@'localhost'").await;
    ok(&e, &s, "DROP USER 'rep'@'%'").await;
    assert_eq!(
        as_account(&e, &bob, &bob_id, "SELECT * FROM vapp").await,
        Ok(vec!["10".to_string()])
    );
    assert_eq!(
        as_account(&e, &bob, &bob_id, "SELECT * FROM vrep").await,
        Err((
            1045,
            "Access denied for user 'bob'@'%' (using password: YES)".to_string()
        ))
    );
    // `root`, an account configured at startup (an embedded session's).
    assert_eq!(
        as_account(&e, &e.session(), "root", "SELECT * FROM vrep").await,
        Err((
            1449,
            "The user specified as a definer ('rep'@'%') does not exist".to_string()
        ))
    );
}

/// What an earlier version stored reads as before, with no conversion: an
/// account stored by its bare name is `'name'@'%'`, and a role 1.13.35
/// created at another host keeps that host. Such a role holds its bare
/// name, so `'r'@'%'` cannot be created beside it until it is dropped and
/// created again (ElyraSQL's own limit; MySQL has no such storage).
#[tokio::test]
async fn accounts_stored_without_a_host_are_at_percent() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    ok(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY, v INT)").await;
    ok(&e, &s, "INSERT INTO t VALUES (1, 10)").await;
    // As 1.13.36 and earlier wrote them: a user, and a role at localhost.
    let record = |password: &[u8]| {
        elyra_core::users::encode_user(&elyra_core::users::UserRecord {
            digest: elyra_core::users::password_digest(password),
            privilege: Privilege::Read,
        })
    };
    s.commit_write(
        vec![
            (elyra_core::users::user_key("old"), record(b"old-pass-1")),
            (elyra_core::users::user_key("lr"), record(b"")),
            (
                elyra_core::users::role_flag_key("lr"),
                elyra_core::users::encode_role_host("localhost"),
            ),
            (
                elyra_core::users::ugrant_key("lr"),
                elyra_core::users::encode_privset(0),
            ),
        ],
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(accounts(&e, &s, "old").await, ["old | %"]);
    assert_eq!(accounts(&e, &s, "lr").await, ["lr | localhost"]);
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR old").await,
        ["GRANT SELECT ON *.* TO `old`@`%`"]
    );
    assert_eq!(
        fails(&e, &s, "SHOW GRANTS FOR 'old'@'localhost'").await.0,
        1141
    );
    ok(&e, &s, "GRANT SELECT ON t TO 'lr'@'localhost'").await;
    ok(&e, &s, "GRANT 'lr'@'localhost' TO 'old'@'%'").await;
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR 'old'@'%'").await,
        [
            "GRANT SELECT ON *.* TO `old`@`%`",
            "GRANT `lr`@`localhost` TO `old`@`%`"
        ]
    );
    // A new account at another host is another account.
    ok(
        &e,
        &s,
        "CREATE USER 'old'@'localhost' IDENTIFIED BY 'new-pass-1'",
    )
    .await;
    assert_eq!(
        accounts(&e, &s, "old").await,
        ["old | %", "old | localhost"]
    );
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR 'old'@'localhost'").await,
        ["GRANT USAGE ON *.* TO `old`@`localhost`"]
    );
    // The role from 1.13.35 holds the bare name.
    for sql in ["CREATE ROLE 'lr'@'localhost'", "CREATE ROLE lr"] {
        assert_eq!(fails(&e, &s, sql).await.0, 1396, "{sql}");
    }
    ok(&e, &s, "DROP ROLE 'lr'@'LocalHost'").await;
    assert_eq!(
        rows(&e, &s, "SHOW GRANTS FOR old").await,
        ["GRANT SELECT ON *.* TO `old`@`%`"]
    );
    ok(&e, &s, "CREATE ROLE lr, 'lr'@'localhost'").await;
    assert_eq!(accounts(&e, &s, "lr").await, ["lr | %", "lr | localhost"]);
}

/// A view whose definer names a host no account of that name has -- as
/// mysqldump writes `DEFINER=`app`@`localhost`` for a database whose
/// account was created without a host -- reads as the account at `%`, as it
/// did before accounts had hosts, and as MySQL 8.4.3 does (measured: a
/// definer `'hx_app'@'10.0.0.1'` runs as `'hx_app'@'%'`).
#[tokio::test]
async fn a_view_from_before_keeps_its_definer() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER app IDENTIFIED BY 'app-pass-1'",
        "GRANT SELECT ON t TO app",
        "CREATE DEFINER='app'@'localhost' VIEW v_app AS SELECT v FROM t",
        "CREATE USER reader IDENTIFIED BY 'pw_e1234'",
        "GRANT SELECT ON v_app TO reader",
    ] {
        ok(&e, &s, sql).await;
    }
    let reader = e.session();
    assert_eq!(
        as_account(&e, &reader, "reader", "SELECT * FROM v_app").await,
        Ok(vec!["10".to_string()])
    );
    // Once `'app'@'localhost'` exists, it is the definer.
    ok(
        &e,
        &s,
        "CREATE USER 'app'@'localhost' IDENTIFIED BY 'app-pass-1'",
    )
    .await;
    assert_eq!(
        as_account(&e, &reader, "reader", "SELECT * FROM v_app")
            .await
            .map_err(|(code, _)| code),
        Err(1356)
    );
}

/// `CREATE USER ''`: ElyraSQL has no anonymous accounts (MySQL would create
/// one, and log in any user name it matches as it).
#[tokio::test]
async fn an_anonymous_account_is_refused() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER ''@'localhost' IDENTIFIED BY 'anon-pass-1'",
        "CREATE USER ''",
        "CREATE ROLE ''@'%'",
    ] {
        assert!(e.execute(sql, Privilege::Admin, &s).await.is_err(), "{sql}");
    }
    assert!(accounts(&e, &s, "").await.is_empty());
}

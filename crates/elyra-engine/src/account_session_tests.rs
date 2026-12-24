//! What a session holds once its account is gone, and the accounts that are
//! stored nowhere: those configured at startup and the administrator of a
//! server without accounts.
//!
//! Measured on MySQL 8.4.3, with sessions open as `'hx_g'@'%'` (`GRANT
//! SELECT, INSERT ON *.*`), `'hx_t'@'%'` (`GRANT SELECT ON acct_host.t`),
//! `'hx_n'@'%'` (no grants) and `'hx_r'@'%'` (a role with `SELECT ON
//! acct_host.*`, active), each account then dropped by root: every session
//! stays open, and `CURRENT_USER()` still answers `hx_g@%`. Table and
//! database privileges, a role's included, are gone at once -- `SELECT v
//! FROM acct_host.t` and `INSERT` are 1142 (`SELECT command denied to user
//! 'hx_t'@'localhost' for table 't'`), `SHOW GRANTS` is 1141, `SELECT 1`
//! still runs. Global privileges stay with the session until it ends:
//! `hx_g` still reads and inserts. ElyraSQL does not keep them (see
//! [`a_dropped_account_holds_nothing_in_its_open_session`]): the session's
//! tier used to stay, and with no record the account read every table.
//!
//! A view whose definer matches no account is MySQL's 1045 for an account
//! without SUPER (`Access denied for user 'bob'@'%' (using password:
//! YES)`), measured in `account_host_tests`. MySQL has no accounts
//! configured at startup and no empty-password digest policy: those tests
//! are ElyraSQL's own rules.

use super::{Engine, Identity, Privilege, QueryResult, Session, StartupAccounts};
use elyra_core::users::account_id;

/// The error `sql` ends in, run by an embedded session.
async fn error(e: &Engine, s: &Session, sql: &str) -> elyra_core::Error {
    match e.execute(sql, Privilege::Admin, s).await {
        Err(error) => error,
        Ok(_) => panic!("{sql} answered OK"),
    }
}

async fn ok(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

/// The server's accounts as the server tells the engine: `admin`
/// configured at startup, so `root` is a name like any other.
fn with_admin(e: &Engine) {
    e.set_startup_accounts(StartupAccounts {
        tier: std::sync::Arc::new(|_| Some(Privilege::Admin)),
        configured: std::sync::Arc::new(|name: &str| name == "admin"),
        list: StartupAccounts::listing(&["admin"]),
        open: std::sync::Arc::new(|| false),
        root_is_admin: false,
    });
}

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    with_admin(&e);
    let s = e.session();
    s.set_identity(Identity {
        user: "admin".into(),
        host: "localhost".into(),
        connection_id: 1,
        configured: true,
        instance: None,
    });
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v TEXT)",
        "INSERT INTO t VALUES (1, 'top')",
    ] {
        run(&e, &s, Privilege::Admin, "admin", sql).await.unwrap();
    }
    (e, s)
}

/// A session logged in as `id`, as the server logs one in: from 10.0.0.5,
/// as an account configured at startup or, if not `configured`, as the
/// instance of the stored account now.
async fn login(e: &Engine, id: &str, configured: bool) -> Session {
    let s = e.session();
    let instance = if configured {
        None
    } else {
        crate::users::stored_instance(&s, id).await.unwrap()
    };
    s.set_identity(Identity {
        user: id.into(),
        host: "10.0.0.5".into(),
        connection_id: 7,
        configured,
        instance,
    });
    s
}

async fn run(
    e: &Engine,
    s: &Session,
    tier: Privilege,
    id: &str,
    sql: &str,
) -> Result<Vec<String>, (u16, String)> {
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

fn code<T: std::fmt::Debug>(result: Result<T, (u16, String)>) -> u16 {
    match result {
        Err((code, _)) => code,
        Ok(rows) => panic!("expected an error, got {rows:?}"),
    }
}

/// Every session of a dropped account holds nothing from the next
/// statement on: no table read or written, through a global grant, a table
/// grant or a role, nor any account statement. `SELECT 1` and
/// `CURRENT_USER()` still run, as in MySQL. MySQL keeps the global
/// privileges (`hx_g` still reads and inserts there); ElyraSQL drops them
/// too. Before, a dropped account read every table (a missing record was
/// the `Read` tier's global SELECT), and one dropped with a write tier
/// wrote every table.
#[tokio::test]
async fn a_dropped_account_holds_nothing_in_its_open_session() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER hx_g IDENTIFIED BY 'pw_g1234'",
        "GRANT SELECT, INSERT ON *.* TO hx_g",
        "CREATE USER hx_t IDENTIFIED BY 'pw_t1234'",
        "GRANT SELECT ON t TO hx_t",
        "CREATE USER hx_n IDENTIFIED BY 'pw_n1234'",
        "CREATE ROLE hx_role",
        "GRANT SELECT ON t TO hx_role",
        "CREATE USER hx_r IDENTIFIED BY 'pw_r1234'",
        "GRANT hx_role TO hx_r",
    ] {
        run(&e, &s, Privilege::Admin, "admin", sql).await.unwrap();
    }
    // The tier each logs in with: its record's, as the server gives it.
    let accounts = [
        ("hx_g", Privilege::Write),
        ("hx_t", Privilege::Read),
        ("hx_n", Privilege::Read),
        ("hx_r", Privilege::Read),
    ];
    let mut sessions = Vec::new();
    for (name, tier) in accounts {
        let id = account_id(name, "%");
        let session = login(&e, &id, false).await;
        session.activate_login_roles().await;
        let expected = if name == "hx_n" {
            Err(1142)
        } else {
            Ok(vec!["top".to_string()])
        };
        assert_eq!(
            run(&e, &session, tier, &id, "SELECT v FROM t")
                .await
                .map_err(|(code, _)| code),
            expected,
            "{name}"
        );
        sessions.push((name, tier, id, session));
    }
    for (name, _) in accounts {
        run(
            &e,
            &s,
            Privilege::Admin,
            "admin",
            &format!("DROP USER {name}"),
        )
        .await
        .unwrap();
    }
    for (name, tier, id, session) in &sessions {
        assert_eq!(
            run(&e, session, *tier, id, "SELECT CURRENT_USER(), 1").await,
            Ok(vec![format!("{name}@% | 1")]),
            "{name}"
        );
        assert_eq!(
            code(run(&e, session, *tier, id, "SELECT v FROM t").await),
            1142,
            "{name}"
        );
        assert_ne!(
            code(run(&e, session, *tier, id, "INSERT INTO t VALUES (9, 'w')").await),
            0,
            "{name}"
        );
        assert_ne!(
            code(
                run(
                    &e,
                    session,
                    *tier,
                    id,
                    "CREATE USER hx_z IDENTIFIED BY 'pw_z1234'"
                )
                .await
            ),
            0,
            "{name}"
        );
    }
    assert_eq!(
        run(&e, &s, Privilege::Admin, "admin", "SELECT COUNT(*) FROM t").await,
        Ok(vec!["1".to_string()])
    );
}

/// A session that is no stored account keeps what it was given: one
/// configured at startup (any tier) reads every table, and so does the
/// administrator of a server without accounts once the first account has
/// been created, who also still creates and grants.
#[tokio::test]
async fn accounts_stored_nowhere_keep_their_tier() {
    let (e, s) = engine().await;
    let reader = login(&e, "admin", true).await;
    assert_eq!(
        run(&e, &reader, Privilege::Read, "admin", "SELECT v FROM t").await,
        Ok(vec!["top".to_string()])
    );
    // A server that had no accounts: `x` logged in then, by any name.
    let first = login(&e, "x", true).await;
    for sql in [
        "CREATE USER hx_new IDENTIFIED BY 'pw_n1234'",
        "GRANT SELECT ON t TO hx_new",
    ] {
        run(&e, &first, Privilege::Admin, "x", sql).await.unwrap();
    }
    assert_eq!(
        run(&e, &first, Privilege::Admin, "x", "SELECT v FROM t").await,
        Ok(vec!["top".to_string()])
    );
    // The same name, but no such login: nothing.
    let other = login(&e, "x", false).await;
    assert_eq!(
        code(run(&e, &other, Privilege::Admin, "x", "SELECT v FROM t").await),
        1142
    );
    run(&e, &s, Privilege::Admin, "admin", "DROP USER hx_new")
        .await
        .unwrap();
}

/// `root` as a definer is ElyraSQL's own administrator only on a server
/// started without accounts, and then only when no stored account matches
/// it. On one with accounts configured it is a name like any other: a view
/// whose definer `'root'@'10.9.9.9'` matches no account is 1045 to an
/// account without SUPER (measured on MySQL 8.4.3), and so is one whose
/// definer `'root'@'localhost'` was dropped. It used to read everything.
#[tokio::test]
async fn root_as_a_definer_is_the_administrator_only_without_accounts() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER bob IDENTIFIED BY 'pw_bob11'",
        "CREATE USER 'root'@'localhost' IDENTIFIED BY 'pw_root11'",
        "CREATE DEFINER='root'@'localhost' VIEW v1 AS SELECT v FROM t",
        "CREATE DEFINER='root'@'10.9.9.9' VIEW v2 AS SELECT v FROM t",
        "GRANT SELECT ON v1 TO bob",
        "GRANT SELECT ON v2 TO bob",
    ] {
        run(&e, &s, Privilege::Admin, "admin", sql).await.unwrap();
    }
    let bob = login(&e, "bob", false).await;
    let denied = Err((
        1045,
        "Access denied for user 'bob'@'%' (using password: YES)".to_string(),
    ));
    // `'root'@'localhost'` exists and has no SELECT on `t`: MySQL's 1356.
    assert_eq!(
        code(run(&e, &bob, Privilege::Read, "bob", "SELECT * FROM v1").await),
        1356
    );
    assert_eq!(
        run(&e, &bob, Privilege::Read, "bob", "SELECT * FROM v2").await,
        denied
    );
    run(
        &e,
        &s,
        Privilege::Admin,
        "admin",
        "DROP USER 'root'@'localhost'",
    )
    .await
    .unwrap();
    assert_eq!(
        run(&e, &bob, Privilege::Read, "bob", "SELECT * FROM v1").await,
        denied
    );
    // A server started without accounts: `root` with no stored account to
    // match is its administrator, as before.
    e.set_startup_accounts(StartupAccounts {
        tier: std::sync::Arc::new(|_| Some(Privilege::Admin)),
        configured: std::sync::Arc::new(|_: &str| false),
        list: StartupAccounts::listing(&[]),
        open: std::sync::Arc::new(|| false),
        root_is_admin: true,
    });
    for view in ["v1", "v2"] {
        assert_eq!(
            run(
                &e,
                &bob,
                Privilege::Read,
                "bob",
                &format!("SELECT * FROM {view}")
            )
            .await,
            Ok(vec!["top".to_string()]),
            "{view}"
        );
    }
}

/// `IDENTIFIED WITH mysql_native_password AS ''` is no password, which the
/// password policy refuses as it refuses `IDENTIFIED BY ''` -- with the
/// same error. MySQL accepts it (it has no such policy by default). A hash
/// of a weak password cannot be checked, and is accepted.
#[tokio::test]
async fn an_empty_native_hash_is_held_to_the_password_policy() {
    let (e, s) = engine().await;
    let policy = error(&e, &s, "CREATE USER hx_e IDENTIFIED BY ''")
        .await
        .to_string();
    for sql in [
        "CREATE USER hx_e IDENTIFIED WITH mysql_native_password AS ''",
        "CREATE USER hx_e IDENTIFIED WITH mysql_native_password AS \
         '*BE1BDEC0AA74B4DCB079943E70528096CCA985F8'",
    ] {
        assert_eq!(error(&e, &s, sql).await.to_string(), policy, "{sql}");
    }
    ok(&e, &s, "CREATE USER hx_w IDENTIFIED BY 'pw_w1234'").await;
    assert_eq!(
        error(
            &e,
            &s,
            "ALTER USER hx_w IDENTIFIED WITH mysql_native_password AS ''"
        )
        .await
        .to_string(),
        policy
    );
    // SHA1(SHA1('a')): weak, but a hash.
    ok(
        &e,
        &s,
        "CREATE USER hx_h IDENTIFIED WITH mysql_native_password AS \
         '*667F407DE7C6AD07358FA38DAED7828A72014B4E'",
    )
    .await;
}

/// A stored user or role cannot take the name of an account configured at
/// startup, at any host: every login by that name uses the startup account,
/// which would take the stored one's grants (a role's too) and ignore its
/// lock. Another name is created as before.
#[tokio::test]
async fn a_startup_account_name_cannot_be_a_stored_user() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER admin IDENTIFIED BY 'pw_adm1234'",
        "CREATE USER 'admin'@'localhost' IDENTIFIED BY 'pw_adm1234'",
        "CREATE USER hx_ok IDENTIFIED BY 'pw_ok1234', admin IDENTIFIED BY 'pw_adm1234'",
        // A role by its name is granted to it: `GRANT ALL ON *.* TO admin`
        // would raise a startup account, an empty role narrow one.
        "CREATE ROLE admin",
        "CREATE ROLE 'admin'@'localhost'",
        "CREATE ROLE hx_ok, admin",
    ] {
        let error = error(&e, &s, sql).await;
        assert_eq!(error.mysql_code(), 1235, "{sql}");
        assert!(
            error.to_string().contains("configured at startup"),
            "{sql}: {error}"
        );
    }
    // Nothing of the statement was created.
    assert_eq!(
        run(
            &e,
            &s,
            Privilege::Admin,
            "admin",
            "SELECT COUNT(*) FROM mysql.user WHERE user = 'hx_ok' OR host <> '%'"
        )
        .await,
        Ok(vec!["0".to_string()])
    );
    ok(&e, &s, "CREATE USER hx_ok IDENTIFIED BY 'pw_ok1234'").await;
}

/// A session belongs to the account instance it logged in to. An account
/// dropped and created again under the same name and host is another: the
/// old session holds nothing of it -- not the tier its login gave it, nor
/// the new account's grants -- whatever its tier. MySQL gives the old
/// session the new account's privileges (and keeps the global ones it had);
/// ElyraSQL does not. An account stored before instances were recorded is
/// bound to having none, and so is another once dropped and created again.
#[tokio::test]
async fn a_session_holds_nothing_of_an_account_created_again() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER hx_ra IDENTIFIED BY 'pw_ra1234'",
        "GRANT ALL ON *.* TO hx_ra",
        "CREATE USER hx_rt IDENTIFIED BY 'pw_rt1234'",
        "GRANT SELECT ON t TO hx_rt",
    ] {
        run(&e, &s, Privilege::Admin, "admin", sql).await.unwrap();
    }
    // An account from before instances: its record and grant alone.
    s.commit_write(
        vec![
            (
                elyra_core::users::user_key("hx_old"),
                elyra_core::users::encode_user(&elyra_core::users::UserRecord {
                    digest: elyra_core::users::password_digest(b"pw_old1234"),
                    privilege: Privilege::Read,
                }),
            ),
            (
                elyra_core::users::table_grant_key("hx_old", "t"),
                elyra_core::users::encode_privset(elyra_core::users::priv_bits::SELECT),
            ),
        ],
        vec![],
    )
    .await
    .unwrap();
    let ra = login(&e, "hx_ra", false).await;
    let rt = login(&e, "hx_rt", false).await;
    let old = login(&e, "hx_old", false).await;
    assert_eq!(
        old.identity().instance,
        Some(elyra_core::users::LEGACY_INSTANCE)
    );
    for (session, id, tier) in [
        (&ra, "hx_ra", Privilege::Admin),
        (&rt, "hx_rt", Privilege::Read),
        (&old, "hx_old", Privilege::Read),
    ] {
        assert_eq!(
            run(&e, session, tier, id, "SELECT v FROM t").await,
            Ok(vec!["top".to_string()]),
            "{id}"
        );
    }
    run(
        &e,
        &ra,
        Privilege::Admin,
        "hx_ra",
        "CREATE USER hx_x1 IDENTIFIED BY 'pw_x1234'",
    )
    .await
    .unwrap();
    for sql in [
        "DROP USER hx_ra, hx_rt, hx_old",
        "CREATE USER hx_ra IDENTIFIED BY 'pw_new1234'",
        "CREATE USER hx_rt IDENTIFIED BY 'pw_new1234'",
        "GRANT SELECT ON t TO hx_rt",
        "CREATE USER hx_old IDENTIFIED BY 'pw_new1234'",
        "GRANT SELECT ON t TO hx_old",
    ] {
        run(&e, &s, Privilege::Admin, "admin", sql).await.unwrap();
    }
    for (session, id, tier) in [
        (&ra, "hx_ra", Privilege::Admin),
        (&rt, "hx_rt", Privilege::Read),
        (&old, "hx_old", Privilege::Read),
    ] {
        assert_eq!(
            code(run(&e, session, tier, id, "SELECT v FROM t").await),
            1142,
            "{id}"
        );
        assert_ne!(
            code(
                run(
                    &e,
                    session,
                    tier,
                    id,
                    "CREATE USER hx_x2 IDENTIFIED BY 'pw_x1234'"
                )
                .await
            ),
            0,
            "{id}"
        );
    }
    // Its own grants are none: MySQL's 1141, as for a dropped account.
    assert_eq!(
        code(run(&e, &rt, Privilege::Read, "hx_rt", "SHOW GRANTS").await),
        1141
    );
    // A login to the new account holds its grants.
    let rt2 = login(&e, "hx_rt", false).await;
    assert_eq!(
        run(&e, &rt2, Privilege::Read, "hx_rt", "SELECT v FROM t").await,
        Ok(vec!["top".to_string()])
    );
}

/// An account both stored and configured at startup (`--user` with a name
/// `CREATE USER` made earlier) is held to its stored grants, which `SHOW
/// GRANTS` lists; an administrator does all but read tables without them.
#[tokio::test]
async fn a_stored_account_configured_at_startup_shows_what_it_may_do() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    ok(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    ok(&e, &s, "CREATE USER hx_b IDENTIFIED BY 'pw_both12'").await;
    for tier in [Privilege::Admin, Privilege::Write] {
        e.set_startup_accounts(StartupAccounts {
            configured: std::sync::Arc::new(|name| name == "hx_b"),
            list: StartupAccounts::listing(&["hx_b"]),
            open: std::sync::Arc::new(|| false),
            root_is_admin: false,
            tier: std::sync::Arc::new(move |_| Some(tier)),
        });
        let own = login(&e, "hx_b", true).await;
        let grants = run(&e, &own, tier, "hx_b", "SHOW GRANTS").await.unwrap();
        assert_eq!(grants.len(), 1, "{grants:?}");
        let has = |privilege: &str| {
            let list = grants[0].trim_start_matches("GRANT ");
            let (list, _) = list.split_once(" ON ").unwrap();
            list.split(", ").any(|p| p == privilege)
        };
        for (privilege, sql) in [
            ("SELECT", "SELECT id FROM t"),
            ("INSERT", "INSERT INTO t VALUES (1)"),
            ("CREATE", "CREATE TABLE made (id INT)"),
        ] {
            let allowed = run(&e, &own, tier, "hx_b", sql).await.is_ok();
            assert_eq!(has(privilege), allowed, "{tier:?}: {sql}: {grants:?}");
        }
        assert_eq!(has("USAGE"), tier == Privilege::Write, "{grants:?}");
    }
}

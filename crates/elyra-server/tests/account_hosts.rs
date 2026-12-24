//! Logins pick an account by name and host, as MySQL 8.4 does: of the
//! accounts named as the client logged in, the one with the most specific
//! host that matches the client, and only its password. Every expected
//! answer was measured on MySQL 8.4.3 with the same accounts, logging in
//! over TCP to 127.0.0.1, which MySQL sees as `localhost` (`USER()` and
//! `CURRENT_USER()` there, and the 1045 text).

#[allow(dead_code)]
mod common;

use common::TestServer;
use mysql_async::prelude::Queryable;

async fn server() -> TestServer {
    TestServer::start_with_tiers(&[("root", "rootpw", elyra_core::Privilege::Admin)]).await
}

async fn admin(srv: &TestServer, statements: &[&str]) {
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in statements {
        root.query_drop(*sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    root.disconnect().await.unwrap();
}

async fn connect(
    srv: &TestServer,
    user: &str,
    password: &str,
) -> Result<mysql_async::Conn, (u16, String)> {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(srv.port)
        .user(Some(user))
        .pass((!password.is_empty()).then_some(password))
        .prefer_socket(false);
    mysql_async::Conn::new(opts).await.map_err(|e| match e {
        mysql_async::Error::Server(e) => (e.code, e.message),
        other => (0, other.to_string()),
    })
}

/// `USER()` and `CURRENT_USER()` after logging in, or the refusal.
async fn login(srv: &TestServer, user: &str, password: &str) -> Result<String, (u16, String)> {
    let mut conn = connect(srv, user, password).await?;
    let (who, account): (String, String) = conn
        .query_first("SELECT USER(), CURRENT_USER()")
        .await
        .unwrap()
        .unwrap();
    conn.disconnect().await.unwrap();
    Ok(format!("{who} {account}"))
}

fn denied(user: &str) -> Result<String, (u16, String)> {
    Err((
        1045,
        format!("Access denied for user '{user}'@'localhost' (using password: YES)"),
    ))
}

/// `'u'@'localhost'` and `'u'@'%'` are two accounts. From 127.0.0.1 the
/// first is used, and only its password opens it.
#[tokio::test]
async fn a_login_uses_the_most_specific_account_and_only_its_password() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE USER 'hx_a'@'localhost' IDENTIFIED BY 'pw_local1'",
            "CREATE USER 'hx_a'@'%' IDENTIFIED BY 'pw_any12'",
        ],
    )
    .await;
    assert_eq!(
        login(&srv, "hx_a", "pw_local1").await,
        Ok("hx_a@localhost hx_a@localhost".into())
    );
    assert_eq!(login(&srv, "hx_a", "pw_any12").await, denied("hx_a"));
    // User names are case-sensitive.
    assert_eq!(login(&srv, "HX_A", "pw_local1").await, denied("HX_A"));
}

/// The most specific matching host wins: an address before a pattern, a
/// pattern whose wildcard comes later before one whose comes earlier, `%`
/// last of them, the empty host after it; an account whose host does not
/// match the client is none.
#[tokio::test]
async fn the_most_specific_matching_host_wins() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE USER 'hx_f'@'%' IDENTIFIED BY 'pw1pw1pw', 'hx_f'@'127.0.0.%' \
             IDENTIFIED BY 'pw1pw1pw', 'hx_f'@'127.%' IDENTIFIED BY 'pw1pw1pw'",
            "CREATE USER 'hx_g'@'%' IDENTIFIED BY 'pw1pw1pw', 'hx_g'@'127.0.0.1' \
             IDENTIFIED BY 'pw1pw1pw', 'hx_g'@'localhost' IDENTIFIED BY 'pw1pw1pw'",
            "CREATE USER 'hx_h'@'%' IDENTIFIED BY 'pw1pw1pw', 'hx_h'@'' IDENTIFIED BY 'pw1pw1pw'",
            "CREATE USER 'hx_j'@'127.0.0.%' IDENTIFIED BY 'pw1pw1pw', 'hx_j'@'local%' \
             IDENTIFIED BY 'pw1pw1pw'",
            "CREATE USER 'hx_s'@'127.0.0.0/24' IDENTIFIED BY 'pw1pw1pw', 'hx_s'@'%' \
             IDENTIFIED BY 'pw1pw1pw'",
            "CREATE USER 'hx_m'@'LOCALHOST' IDENTIFIED BY 'pw1pw1pw'",
            "CREATE USER 'hx_c'@'192.168.%' IDENTIFIED BY 'pw1pw1pw', 'hx_c'@'10.0.0.1' \
             IDENTIFIED BY 'pw1pw1pw', 'hx_c'@'Example.COM' IDENTIFIED BY 'pw1pw1pw'",
        ],
    )
    .await;
    for (user, expected) in [
        ("hx_f", Ok("hx_f@localhost hx_f@127.0.0.%".to_string())),
        ("hx_g", Ok("hx_g@localhost hx_g@127.0.0.1".into())),
        ("hx_h", Ok("hx_h@localhost hx_h@%".into())),
        ("hx_j", Ok("hx_j@localhost hx_j@127.0.0.%".into())),
        ("hx_s", Ok("hx_s@localhost hx_s@127.0.0.0/24".into())),
        ("hx_m", Ok("hx_m@localhost hx_m@localhost".into())),
        ("hx_c", denied("hx_c")),
    ] {
        assert_eq!(login(&srv, user, "pw1pw1pw").await, expected, "{user}");
    }
}

/// A session holds its own account's privileges, not those of the other
/// account of its name; dropping the more specific account lets the other
/// in.
#[tokio::test]
async fn a_session_holds_its_accounts_privileges() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE TABLE t (id INT PRIMARY KEY, v INT)",
            "INSERT INTO t VALUES (1, 10)",
            "CREATE USER 'hx_k3'@'localhost' IDENTIFIED BY 'pw_local1'",
            "CREATE USER 'hx_k3'@'%' IDENTIFIED BY 'pw_any12'",
            "GRANT SELECT ON *.* TO 'hx_k3'@'%'",
        ],
    )
    .await;
    let mut local = connect(&srv, "hx_k3", "pw_local1").await.unwrap();
    let refused = local
        .query_drop("SELECT v FROM t WHERE id = 1")
        .await
        .unwrap_err();
    assert!(
        matches!(refused, mysql_async::Error::Server(ref e) if e.code == 1142
            && e.message == "SELECT command denied to user 'hx_k3'@'localhost' for table 't'"),
        "{refused:?}"
    );
    let grants: Vec<String> = local.query("SHOW GRANTS").await.unwrap();
    assert_eq!(grants, ["GRANT USAGE ON *.* TO `hx_k3`@`localhost`"]);
    local.disconnect().await.unwrap();

    admin(&srv, &["DROP USER 'hx_k3'@'localhost'"]).await;
    let mut any = connect(&srv, "hx_k3", "pw_any12").await.unwrap();
    let (account, v): (String, i64) = any
        .query_first("SELECT CURRENT_USER(), v FROM t WHERE id = 1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((account.as_str(), v), ("hx_k3@%", 10));
}

/// When the most specific matching account is a role, the login is refused
/// -- never let in as a less specific account of that name. MySQL refuses
/// it too, with 3118 (`Account is locked`); ElyraSQL answers 1045.
#[tokio::test]
async fn a_role_at_a_more_specific_host_refuses_the_login() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE ROLE 'hx_r'@'localhost'",
            "CREATE USER 'hx_r'@'%' IDENTIFIED BY 'pw1pw1pw'",
        ],
    )
    .await;
    assert_eq!(login(&srv, "hx_r", "pw1pw1pw").await, denied("hx_r"));
    admin(&srv, &["DROP ROLE 'hx_r'@'localhost'"]).await;
    assert_eq!(
        login(&srv, "hx_r", "pw1pw1pw").await,
        Ok("hx_r@localhost hx_r@%".into())
    );
}

/// `SHOW PROCESSLIST` lists an account at a host by its user name, as
/// MySQL's `User` column does.
#[tokio::test]
async fn the_process_list_shows_the_user_name() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE USER 'hx_p'@'localhost' IDENTIFIED BY 'pw_local1'",
            "CREATE USER 'hx_p'@'127.0.0.%' IDENTIFIED BY 'pw_local1'",
        ],
    )
    .await;
    // From 127.0.0.1 both logins use `'hx_p'@'127.0.0.%'`: one account.
    let mut first = connect(&srv, "hx_p", "pw_local1").await.unwrap();
    let second = connect(&srv, "hx_p", "pw_local1").await.unwrap();
    let rows: Vec<mysql_async::Row> = first.query("SHOW PROCESSLIST").await.unwrap();
    assert_eq!(rows.len(), 2);
    let user: String = rows[0].get(1).unwrap();
    assert_eq!(user, "hx_p");
    second.disconnect().await.unwrap();
    first.disconnect().await.unwrap();
}

/// A locked account checks its password, as MySQL 8.4.3 does (measured):
/// the right one is 3118 `Access denied for user 'hx_lk'@'localhost'.
/// Account is locked.`, a wrong one 1045; a role logged in as with its
/// password (none) is 3118 too. A locked `'u'@'localhost'` is not passed
/// over for `'u'@'%'`. `ACCOUNT LOCK` used to be ignored.
#[tokio::test]
async fn a_locked_account_is_refused_with_3118() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE USER hx_lk IDENTIFIED BY 'pw_lk111' ACCOUNT LOCK",
            "CREATE USER 'hx_lk3'@'localhost' IDENTIFIED BY 'pw_lk444' ACCOUNT LOCK",
            "CREATE USER 'hx_lk3'@'%' IDENTIFIED BY 'pw_lk444'",
            "CREATE ROLE hx_rl",
        ],
    )
    .await;
    let locked = |user: &str| {
        Err((
            3118,
            format!("Access denied for user '{user}'@'localhost'. Account is locked."),
        ))
    };
    assert_eq!(login(&srv, "hx_lk", "pw_lk111").await, locked("hx_lk"));
    assert_eq!(login(&srv, "hx_lk", "wrong-pw").await, denied("hx_lk"));
    assert_eq!(login(&srv, "hx_lk3", "pw_lk444").await, locked("hx_lk3"));
    assert_eq!(login(&srv, "hx_rl", "").await, locked("hx_rl"));
    admin(&srv, &["ALTER USER hx_lk ACCOUNT UNLOCK"]).await;
    assert_eq!(
        login(&srv, "hx_lk", "pw_lk111").await,
        Ok("hx_lk@localhost hx_lk@%".into())
    );
}

/// An account restored from mysqldump's `IDENTIFIED WITH
/// mysql_native_password AS '*hash'` logs in with its password: the hash
/// was ignored and the password set to `''`.
#[tokio::test]
async fn a_native_password_hash_logs_in() {
    let srv = server().await;
    admin(
        &srv,
        &["CREATE USER hx_n1 IDENTIFIED WITH mysql_native_password AS '*2470C0C06DEE42FD1618BB99005ADCA2EC9D1E19'"],
    )
    .await;
    assert_eq!(
        login(&srv, "hx_n1", "password").await,
        Ok("hx_n1@localhost hx_n1@%".into())
    );
    assert_eq!(
        connect(&srv, "hx_n1", "").await.err().map(|(code, _)| code),
        Some(1045)
    );
}

/// The error `sql` ends in on `conn`, as `(code, text)`.
async fn refused(conn: &mut mysql_async::Conn, sql: &str) -> (u16, String) {
    match conn.query_drop(sql).await {
        Err(mysql_async::Error::Server(e)) => (e.code, e.message),
        other => panic!("{sql}: expected an error, got {other:?}"),
    }
}

/// A session whose account is dropped holds nothing from its next
/// statement: it reads and writes no table. Measured on MySQL 8.4.3, such
/// a session stays open, `SELECT 1` runs, and table privileges are gone at
/// once (1142); MySQL keeps the global ones until the session ends,
/// ElyraSQL does not. The session of an account without grants used to
/// read every table once the account was dropped, and one with a global
/// INSERT kept writing.
#[tokio::test]
async fn a_dropped_account_holds_nothing_in_its_open_session() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE TABLE hx_secret (id INT PRIMARY KEY, v TEXT)",
            "INSERT INTO hx_secret VALUES (1, 'top')",
            "CREATE USER 'hx_d1'@'%' IDENTIFIED BY 'pw_d1111'",
            "CREATE USER 'hx_d2'@'localhost' IDENTIFIED BY 'pw_d2222'",
            "GRANT SELECT, INSERT ON *.* TO 'hx_d2'@'localhost'",
        ],
    )
    .await;
    let mut d1 = connect(&srv, "hx_d1", "pw_d1111").await.unwrap();
    let mut d2 = connect(&srv, "hx_d2", "pw_d2222").await.unwrap();
    assert_eq!(
        refused(&mut d1, "SELECT v FROM hx_secret").await,
        (
            1142,
            "SELECT command denied to user 'hx_d1'@'localhost' for table 'hx_secret'".into()
        )
    );
    let v: Option<String> = d2.query_first("SELECT v FROM hx_secret").await.unwrap();
    assert_eq!(v.as_deref(), Some("top"));
    admin(
        &srv,
        &["DROP USER 'hx_d1'@'%'", "DROP USER 'hx_d2'@'localhost'"],
    )
    .await;
    let one: Option<i64> = d1.query_first("SELECT 1").await.unwrap();
    assert_eq!(one, Some(1));
    for conn in [&mut d1, &mut d2] {
        assert_eq!(refused(conn, "SELECT v FROM hx_secret").await.0, 1142);
        refused(conn, "INSERT INTO hx_secret VALUES (9, 'w')").await;
        refused(conn, "CREATE USER hx_z IDENTIFIED BY 'pw_z1234'").await;
    }
    let mut root = srv.conn_as("root", "rootpw").await;
    let n: Option<i64> = root
        .query_first("SELECT COUNT(*) FROM hx_secret")
        .await
        .unwrap();
    assert_eq!(n, Some(1));
}

/// On a server with accounts configured, `root` is a name like any other:
/// a view whose definer `'root'@'10.9.9.9'` matches no account is 1045 to
/// an account without SUPER, as in MySQL 8.4.3 (measured), and so is one
/// whose definer `'root'@'localhost'` was dropped. Both used to read
/// everything, whatever accounts the server had.
#[tokio::test]
async fn root_as_a_definer_is_no_administrator_on_a_server_with_accounts() {
    let srv =
        TestServer::start_with_tiers(&[("admin", "adminpw", elyra_core::Privilege::Admin)]).await;
    let mut admin = srv.conn_as("admin", "adminpw").await;
    for sql in [
        "CREATE TABLE hx_secret (id INT PRIMARY KEY, v TEXT)",
        "INSERT INTO hx_secret VALUES (1, 'top')",
        "CREATE USER hx_bob IDENTIFIED BY 'pw_bob11'",
        "CREATE USER 'root'@'localhost' IDENTIFIED BY 'pw_root11'",
        "CREATE DEFINER='root'@'localhost' VIEW hx_v1 AS SELECT v FROM hx_secret",
        "CREATE DEFINER='root'@'10.9.9.9' VIEW hx_v2 AS SELECT v FROM hx_secret",
        "GRANT SELECT ON hx_v1 TO hx_bob",
        "GRANT SELECT ON hx_v2 TO hx_bob",
        "DROP USER 'root'@'localhost'",
    ] {
        admin
            .query_drop(sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    let mut bob = connect(&srv, "hx_bob", "pw_bob11").await.unwrap();
    for view in ["hx_v1", "hx_v2"] {
        assert_eq!(
            refused(&mut bob, &format!("SELECT * FROM {view}")).await,
            (
                1045,
                "Access denied for user 'hx_bob'@'%' (using password: YES)".into()
            ),
            "{view}"
        );
    }
}

/// A stored user cannot take the name of an account configured at startup,
/// which every login by that name uses: its grants and lock would be the
/// startup account's. ElyraSQL's own rule; MySQL has no such accounts.
#[tokio::test]
async fn a_startup_account_name_cannot_be_a_stored_user() {
    let srv = server().await;
    let mut root = srv.conn_as("root", "rootpw").await;
    let (code, text) = refused(
        &mut root,
        "CREATE USER 'root'@'localhost' IDENTIFIED BY 'pw_root11'",
    )
    .await;
    assert_eq!(code, 1235, "{text}");
    assert!(text.contains("configured at startup"), "{text}");
    // Nor a role: a role `root` would be granted to every `root` login.
    let (code, text) = refused(&mut root, "CREATE ROLE 'root'@'%'").await;
    assert_eq!(code, 1235, "{text}");
    assert!(text.contains("configured at startup"), "{text}");
}

/// A role by the name of a read-only startup account would be granted to
/// it: `CREATE ROLE 'boot'; GRANT ALL ON *.* TO 'boot'` let `boot` create
/// tables. It is refused, and `boot` stays read-only.
#[tokio::test]
async fn a_startup_account_name_cannot_be_a_role() {
    let srv = TestServer::start_with_tiers(&[
        ("root", "rootpw", elyra_core::Privilege::Admin),
        ("boot", "bootpw1", elyra_core::Privilege::Read),
    ])
    .await;
    let mut root = srv.conn_as("root", "rootpw").await;
    let (code, text) = refused(&mut root, "CREATE ROLE 'boot'").await;
    assert_eq!(code, 1235, "{text}");
    let mut boot = srv.conn_as("boot", "bootpw1").await;
    assert_ne!(
        refused(&mut boot, "CREATE TABLE hx_bootmade (id INT)")
            .await
            .0,
        0
    );
}

/// A session belongs to the account it logged in to: once that account is
/// dropped and created again under the same name and host -- another
/// account -- the session holds nothing, neither the tier it logged in with
/// nor the new account's grants. MySQL gives the session the new account's
/// privileges, and keeps the global ones it had; ElyraSQL does not. A
/// dropped administrator created again as a plain user used to get its
/// administrator's tier back in its old session.
#[tokio::test]
async fn a_session_holds_nothing_of_an_account_created_again() {
    let srv = server().await;
    admin(
        &srv,
        &[
            "CREATE TABLE hx_secret (id INT PRIMARY KEY, v TEXT)",
            "INSERT INTO hx_secret VALUES (1, 'top')",
            "CREATE USER 'hx_ra'@'%' IDENTIFIED BY 'pw_ra1234'",
            "GRANT ALL ON *.* TO 'hx_ra'@'%'",
        ],
    )
    .await;
    let mut ra = connect(&srv, "hx_ra", "pw_ra1234").await.unwrap();
    ra.query_drop("CREATE USER hx_x1 IDENTIFIED BY 'pw_x1234'")
        .await
        .unwrap();
    admin(
        &srv,
        &[
            "DROP USER 'hx_ra'@'%'",
            "CREATE USER 'hx_ra'@'%' IDENTIFIED BY 'pw_new1234'",
            "GRANT SELECT ON hx_secret TO 'hx_ra'@'%'",
        ],
    )
    .await;
    refused(&mut ra, "CREATE USER hx_x2 IDENTIFIED BY 'pw_x1234'").await;
    assert_eq!(refused(&mut ra, "SELECT v FROM hx_secret").await.0, 1142);
    // A login to the new account holds its grants, and only them.
    let mut ra2 = connect(&srv, "hx_ra", "pw_new1234").await.unwrap();
    let v: Option<String> = ra2.query_first("SELECT v FROM hx_secret").await.unwrap();
    assert_eq!(v.as_deref(), Some("top"));
    refused(&mut ra2, "CREATE USER hx_x3 IDENTIFIED BY 'pw_x1234'").await;
}

/// An account configured at startup is stored nowhere, and `SHOW GRANTS` had
/// no rows for it, `SHOW GRANTS FOR` it 1141. It has what its tier gives:
/// each privilege shown is one its statements are not refused for. Without
/// FOR, an account's own grants only, as in MySQL.
#[tokio::test]
async fn an_account_configured_at_startup_shows_its_grants() {
    use elyra_core::Privilege::{Admin, Read, Write};
    let srv = TestServer::start_with_tiers(&[
        ("root", "rootpw", Admin),
        ("hx_w", "writepw", Write),
        ("hx_r", "readpw", Read),
    ])
    .await;
    admin(
        &srv,
        &[
            "CREATE USER hx_s IDENTIFIED BY 'pw_stored1'",
            "GRANT ALL ON *.* TO hx_s",
        ],
    )
    .await;
    let all = "GRANT ALL PRIVILEGES ON *.* TO";
    let shown = [
        ("root", "rootpw", format!("{all} `root`@`%`")),
        (
            "hx_w",
            "writepw",
            "GRANT SELECT, INSERT, UPDATE, DELETE ON *.* TO `hx_w`@`%`".into(),
        ),
        ("hx_r", "readpw", "GRANT SELECT ON *.* TO `hx_r`@`%`".into()),
        ("hx_s", "pw_stored1", format!("{all} `hx_s`@`%`")),
    ];
    for (user, password, own) in &shown {
        let mut conn = connect(&srv, user, password).await.unwrap();
        for sql in ["SHOW GRANTS", "SHOW GRANTS FOR CURRENT_USER()"] {
            let grants: Vec<String> = conn.query(sql).await.unwrap();
            assert_eq!(grants, std::slice::from_ref(own), "{user}: {sql}");
        }
        for (other, _, theirs) in &shown {
            let sql = format!("SHOW GRANTS FOR {other}");
            let grants: Vec<String> = conn.query(&sql).await.unwrap();
            assert_eq!(grants, std::slice::from_ref(theirs), "{user}: {sql}");
        }
        for sql in [
            "SHOW GRANTS FOR nosuch",
            "SHOW GRANTS FOR 'root'@'10.0.0.1'",
        ] {
            match conn.query_drop(sql).await {
                Err(mysql_async::Error::Server(e)) => assert_eq!(e.code, 1141, "{user}: {sql}"),
                other => panic!("{user}: {sql}: {other:?}"),
            }
        }
        conn.disconnect().await.unwrap();
    }
}

/// On a server without accounts, whoever logs in is its administrator.
#[tokio::test]
async fn a_login_to_an_open_server_shows_its_grants() {
    let srv = TestServer::start().await;
    let mut conn = connect(&srv, "anyone", "").await.unwrap();
    let grants: Vec<String> = conn.query("SHOW GRANTS").await.unwrap();
    assert_eq!(grants, ["GRANT ALL PRIVILEGES ON *.* TO `anyone`@`%`"]);
    conn.disconnect().await.unwrap();
}

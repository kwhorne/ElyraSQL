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

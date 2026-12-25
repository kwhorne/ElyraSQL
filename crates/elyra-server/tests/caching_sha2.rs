//! Logins with `caching_sha2_password` (`ELYRASQL_AUTH_PLUGIN`). The plugin is
//! read once per process, so these tests have a binary of their own.

#[allow(dead_code)]
mod common;

use common::TestServer;

fn use_caching_sha2() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::env::set_var("ELYRASQL_AUTH_PLUGIN", "caching_sha2_password"));
}

async fn login(srv: &TestServer, user: &str, password: &str) -> Result<String, mysql_async::Error> {
    use mysql_async::prelude::Queryable;
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(srv.port)
        .user(Some(user))
        .pass((!password.is_empty()).then_some(password))
        .prefer_socket(false);
    let mut conn = mysql_async::Conn::new(opts).await?;
    let who: String = conn.query_first("SELECT CURRENT_USER()").await?.unwrap();
    conn.disconnect().await?;
    Ok(who)
}

/// A password sent for an account that has none is refused with 1045, as
/// in MySQL. Any password used to open such an account.
#[tokio::test]
async fn a_password_for_an_account_without_one_is_refused() {
    use_caching_sha2();
    let srv = TestServer::start_with_tiers(&[("e", "", elyra_core::Privilege::Admin)]).await;
    assert!(login(&srv, "e", "").await.unwrap().starts_with("e@"));
    let refused = login(&srv, "e", "wrong").await.unwrap_err();
    assert!(
        matches!(refused, mysql_async::Error::Server(ref e) if e.code == 1045),
        "{refused:?}"
    );
}

/// A wrong password, or none, for an account with one is 1045 (it was 1698,
/// MySQL's error for logins without a password).
#[tokio::test]
async fn a_wrong_password_is_1045() {
    use_caching_sha2();
    let srv = TestServer::start_with_tiers(&[("p", "secret", elyra_core::Privilege::Admin)]).await;
    for password in ["", "wrong"] {
        let refused = login(&srv, "p", password).await.unwrap_err();
        assert!(
            matches!(refused, mysql_async::Error::Server(ref e) if e.code == 1045
                && e.message.starts_with("Access denied for user 'p'")),
            "{password:?}: {refused:?}"
        );
    }
}

/// A server without accounts takes any password, as before.
#[tokio::test]
async fn an_open_server_takes_any_password() {
    use_caching_sha2();
    let srv = TestServer::start().await;
    login(&srv, "anyone", "").await.unwrap();
    login(&srv, "anyone", "anything").await.unwrap();
}

/// `caching_sha2_password` picks the account as `mysql_native_password`
/// does: from 127.0.0.1 `'u'@'localhost'` before `'u'@'%'`, and only its
/// password (measured on MySQL 8.4.3: the other's password is 1045).
#[tokio::test]
async fn the_most_specific_account_is_used() {
    use mysql_async::prelude::Queryable;
    use_caching_sha2();
    let srv =
        TestServer::start_with_tiers(&[("root", "rootpw", elyra_core::Privilege::Admin)]).await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE USER 'hx_a'@'localhost' IDENTIFIED BY 'pw_local1'",
        "CREATE USER 'hx_a'@'%' IDENTIFIED BY 'pw_any12'",
    ] {
        root.query_drop(sql).await.unwrap();
    }
    assert_eq!(
        login(&srv, "hx_a", "pw_local1").await.unwrap(),
        "hx_a@localhost"
    );
    let refused = login(&srv, "hx_a", "pw_any12").await.unwrap_err();
    assert!(
        matches!(refused, mysql_async::Error::Server(ref e) if e.code == 1045
            && e.message == "Access denied for user 'hx_a'@'localhost' (using password: YES)"),
        "{refused:?}"
    );
}

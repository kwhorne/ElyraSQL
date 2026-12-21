//! The clauses of `CREATE USER`, `ALTER USER` and `SET PASSWORD` beyond
//! `IDENTIFIED BY 'pw'`: each is carried out as MySQL does, or refused --
//! never accepted with another effect. Several used to be: `ACCOUNT LOCK`
//! and `PASSWORD EXPIRE` were ignored (the account still logged in), and
//! `IDENTIFIED BY RANDOM PASSWORD`, `BY PASSWORD '*hash'`, `IDENTIFIED
//! WITH mysql_native_password AS '*hash'`, `SET PASSWORD ... TO RANDOM` and
//! `= PASSWORD(...)` set the password to `RANDOM`, `PASSWORD`, `''` or the
//! first string after `=`; `ALTER USER a ..., b ...` changed only `a`.
//!
//! Every MySQL answer here was measured on MySQL 8.4.3: `ACCOUNT LOCK` on
//! `CREATE USER` and with `IDENTIFIED BY` on `ALTER USER` locks the account
//! (`mysql.user.account_locked` `Y`), `ACCOUNT UNLOCK` unlocks it; `ALTER
//! USER u IDENTIFIED BY` (nothing after), `ALTER USER u IDENTIFIED BY
//! PASSWORD '*...'` and `SET PASSWORD FOR u = PASSWORD('ab')` are 1064;
//! `IDENTIFIED WITH caching_sha2_password AS 'zz'` is 1827; `ALTER USER a
//! IDENTIFIED BY ..., b IDENTIFIED BY ...` changes both, and with `b`
//! missing is 1396 for `b`; `CREATE USER` with `REQUIRE NONE PASSWORD
//! EXPIRE DEFAULT ACCOUNT UNLOCK PASSWORD HISTORY DEFAULT PASSWORD REUSE
//! INTERVAL DEFAULT PASSWORD REQUIRE CURRENT DEFAULT` (what `SHOW CREATE
//! USER` writes) is accepted. Where ElyraSQL refuses what MySQL carries out
//! (1235), a comment says so. The login side -- 3118 for a locked account --
//! is `elyra-server`'s (`Auth`, and `tests/account_hosts.rs`).

use super::{Engine, Privilege, Session};
use elyra_core::users::{decode_user, password_digest, user_key};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    (e, s)
}

async fn ok(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

async fn code(e: &Engine, s: &Session, sql: &str) -> u16 {
    e.execute(sql, Privilege::Admin, s)
        .await
        .err()
        .unwrap_or_else(|| panic!("{sql} answered OK"))
        .mysql_code()
}

/// The stored digest of `name`@`%`.
async fn digest(s: &Session, name: &str) -> [u8; 20] {
    decode_user(&s.get(user_key(name)).await.unwrap().unwrap())
        .unwrap()
        .digest
}

async fn locked(e: &Engine, s: &Session, name: &str) -> String {
    let mut stream = match e
        .execute(
            &format!("SELECT account_locked FROM mysql.user WHERE user = '{name}'"),
            Privilege::Admin,
            s,
        )
        .await
        .unwrap()
        .pop()
        .unwrap()
    {
        super::QueryResult::Rows(stream) => stream,
        _ => panic!("no rows"),
    };
    let rows = stream.next_batch(8).await.unwrap();
    rows[0][0].to_wire_string().unwrap()
}

#[tokio::test]
async fn account_lock_is_stored_and_unlock_removes_it() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE USER hx_lk IDENTIFIED BY 'pw_lk111' ACCOUNT LOCK",
    )
    .await;
    assert_eq!(locked(&e, &s, "hx_lk").await, "Y");
    ok(&e, &s, "ALTER USER hx_lk ACCOUNT UNLOCK").await;
    assert_eq!(locked(&e, &s, "hx_lk").await, "N");
    ok(&e, &s, "CREATE USER hx_lk2 IDENTIFIED BY 'pw_lk222'").await;
    ok(
        &e,
        &s,
        "ALTER USER hx_lk2 IDENTIFIED BY 'pw_lk333' ACCOUNT LOCK",
    )
    .await;
    assert_eq!(locked(&e, &s, "hx_lk2").await, "Y");
    assert_eq!(digest(&s, "hx_lk2").await, password_digest(b"pw_lk333"));
    // Dropping the account drops its lock: one created later is unlocked.
    ok(&e, &s, "DROP USER hx_lk2").await;
    ok(&e, &s, "CREATE USER hx_lk2 IDENTIFIED BY 'pw_lk222'").await;
    assert_eq!(locked(&e, &s, "hx_lk2").await, "N");
}

#[tokio::test]
async fn a_clause_without_its_effect_is_refused() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE USER hx_x IDENTIFIED BY 'pw_x1111'").await;
    let before = digest(&s, "hx_x").await;
    for (sql, expected) in [
        ("ALTER USER hx_x IDENTIFIED BY", 1064),
        (
            "ALTER USER hx_x IDENTIFIED BY PASSWORD '*2470C0C06DEE42FD1618BB99005ADCA2EC9D1E19'",
            1064,
        ),
        ("SET PASSWORD FOR hx_x = PASSWORD('ab')", 1064),
        (
            "CREATE USER hx_n3 IDENTIFIED WITH caching_sha2_password AS 'zz'",
            1235,
        ),
        (
            "CREATE USER hx_n4 IDENTIFIED WITH mysql_native_password AS 'zz'",
            1827,
        ),
        // ElyraSQL refuses (1235) what MySQL carries out: a random
        // password, password expiry, TLS requirements, limits, comments.
        ("ALTER USER hx_x IDENTIFIED BY RANDOM PASSWORD", 1235),
        ("CREATE USER hx_n2 IDENTIFIED BY RANDOM PASSWORD", 1235),
        ("SET PASSWORD FOR hx_x TO RANDOM", 1235),
        (
            "SET PASSWORD FOR hx_x = 'pw_x2222' REPLACE 'pw_x1111'",
            1235,
        ),
        ("ALTER USER hx_x PASSWORD EXPIRE", 1235),
        (
            "ALTER USER hx_x IDENTIFIED BY 'pw_x3333' PASSWORD EXPIRE",
            1235,
        ),
        (
            "CREATE USER hx_y IDENTIFIED BY 'pw_y1111' PASSWORD EXPIRE",
            1235,
        ),
        ("ALTER USER hx_x REQUIRE SSL", 1235),
        ("ALTER USER hx_x WITH MAX_QUERIES_PER_HOUR 5", 1235),
        ("ALTER USER hx_x COMMENT 'rotated'", 1235),
        ("ALTER USER hx_x PASSWORD EXPIRE INTERVAL 90 DAY", 1235),
        ("ALTER USER hx_x FAILED_LOGIN_ATTEMPTS 3", 1235),
        ("ALTER USER hx_x DEFAULT ROLE r", 1235),
        ("CREATE USER hx_z IDENTIFIED WITH auth_socket", 1235),
    ] {
        assert_eq!(code(&e, &s, sql).await, expected, "{sql}");
    }
    // Nothing changed, and no account was created.
    assert_eq!(digest(&s, "hx_x").await, before);
    assert_eq!(locked(&e, &s, "hx_x").await, "N");
    for name in ["hx_n2", "hx_n3", "hx_n4", "hx_y", "hx_z"] {
        assert!(s.get(user_key(name)).await.unwrap().is_none(), "{name}");
    }
}

/// `IDENTIFIED WITH mysql_native_password AS '*hash'`, as mysqldump writes
/// an account, keeps the hash: ElyraSQL stores the same digest. (MySQL 8.4.3
/// answers 1524, its `mysql_native_password` plugin not loaded by default;
/// 8.0 and 5.7 take it.)
#[tokio::test]
async fn a_native_password_hash_is_kept() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE USER hx_n1 IDENTIFIED WITH mysql_native_password AS '*2470C0C06DEE42FD1618BB99005ADCA2EC9D1E19'",
    )
    .await;
    assert_eq!(digest(&s, "hx_n1").await, password_digest(b"password"));
    ok(
        &e,
        &s,
        "ALTER USER hx_n1 IDENTIFIED WITH caching_sha2_password BY 'pw_n1111'",
    )
    .await;
    assert_eq!(digest(&s, "hx_n1").await, password_digest(b"pw_n1111"));
    ok(&e, &s, "SET PASSWORD FOR hx_n1 = 'pw_n2222'").await;
    assert_eq!(digest(&s, "hx_n1").await, password_digest(b"pw_n2222"));
}

#[tokio::test]
async fn alter_user_changes_every_account_or_none() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE USER hx_m1 IDENTIFIED BY 'pw_m1111', hx_m2 IDENTIFIED BY 'pw_m2222'",
    )
    .await;
    ok(
        &e,
        &s,
        "ALTER USER hx_m1 IDENTIFIED BY 'pw_m1bbb', hx_m2 IDENTIFIED BY 'pw_m2bbb'",
    )
    .await;
    assert_eq!(digest(&s, "hx_m1").await, password_digest(b"pw_m1bbb"));
    assert_eq!(digest(&s, "hx_m2").await, password_digest(b"pw_m2bbb"));
    let error = e
        .execute(
            "ALTER USER hx_m1 IDENTIFIED BY 'pw_m1ccc', hx_nope IDENTIFIED BY 'pw_m2ccc'",
            Privilege::Admin,
            &s,
        )
        .await
        .err()
        .unwrap();
    assert_eq!(
        (error.mysql_code(), error.to_string()),
        (
            1396,
            "Operation ALTER USER failed for 'hx_nope'@'%'".to_string()
        )
    );
    assert_eq!(digest(&s, "hx_m1").await, password_digest(b"pw_m1bbb"));
    // What `SHOW CREATE USER` writes is what ElyraSQL does anyway.
    ok(
        &e,
        &s,
        "CREATE USER hx_m3 IDENTIFIED BY 'pw_m3333' REQUIRE NONE PASSWORD EXPIRE DEFAULT \
         ACCOUNT UNLOCK PASSWORD HISTORY DEFAULT PASSWORD REUSE INTERVAL DEFAULT \
         PASSWORD REQUIRE CURRENT DEFAULT",
    )
    .await;
    ok(
        &e,
        &s,
        "ALTER USER hx_m1 IDENTIFIED BY 'pw_m1ddd' PASSWORD EXPIRE NEVER ACCOUNT UNLOCK",
    )
    .await;
    assert_eq!(digest(&s, "hx_m1").await, password_digest(b"pw_m1ddd"));
}

/// A name with `::` in it, or ending in `:`, would share its grants' keys
/// with another account (`'k::b'`'s grant on `secret` is `'k'`'s on
/// `b::secret`): ElyraSQL refuses to create one (1235), where MySQL 8.4.3
/// creates `'hx_k::b'@'%'`. A single `:` inside a name is fine.
#[tokio::test]
async fn a_name_that_shares_keys_is_refused() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER 'k::b'@'%' IDENTIFIED BY 'pw_kb111'",
        "CREATE USER 'k:'@'%' IDENTIFIED BY 'pw_kb111'",
        "CREATE ROLE 'r::x'",
    ] {
        assert_eq!(code(&e, &s, sql).await, 1235, "{sql}");
    }
    ok(&e, &s, "CREATE USER 'a:b'@'%' IDENTIFIED BY 'pw_ab111'").await;
}

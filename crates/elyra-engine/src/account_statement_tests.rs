//! Account statements that name an account twice, name several, or carry
//! comments: answered as MySQL 8.4.3 answers them. Every expected error,
//! note and outcome was measured on MySQL 8.4.3 with the same statements,
//! except where a comment says ElyraSQL differs by design (one account per
//! name).

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT)",
        "CREATE USER v IDENTIFIED BY 'v-secret-1'",
        "GRANT SELECT ON t TO v",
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

async fn rows_as(e: &Engine, s: &Session, user: &str, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let results = if user.is_empty() {
        e.execute(sql, Privilege::Admin, s).await
    } else {
        e.execute_as(sql, Privilege::Read, user, s).await
    };
    for result in results.unwrap_or_else(|error| panic!("{sql}\n  -> {error}")) {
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
    out
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    rows_as(e, s, "", sql).await
}

async fn accounts_named(e: &Engine, s: &Session, prefix: &str) -> Vec<String> {
    let prefix = prefix.replace('_', "\\_");
    rows(
        e,
        s,
        &format!("SELECT user FROM mysql.user WHERE user LIKE '{prefix}%' ORDER BY user"),
    )
    .await
}

async fn password_is(s: &Session, name: &str, password: &str) -> bool {
    let record = s
        .get(elyra_core::users::user_key(name))
        .await
        .unwrap()
        .and_then(|bytes| elyra_core::users::decode_user(&bytes))
        .unwrap_or_else(|| panic!("no account {name}"));
    record.digest == elyra_core::users::password_digest(password.as_bytes())
}

/// MySQL: `CREATE ROLE r, r` and `DROP ROLE r, r` are 1396 for the repeat,
/// and write nothing; with IF [NOT] EXISTS, a note 3163 / 3162 for it.
/// ElyraSQL used to create one role for the first and answer OK, and drop
/// it for the second.
#[tokio::test]
async fn a_role_named_twice_is_refused_or_noted() {
    let (e, s) = engine().await;
    assert_eq!(
        fails(&e, &s, "CREATE ROLE ro_r, ro_r").await,
        (1396, "Operation CREATE ROLE failed for 'ro_r'@'%'".into())
    );
    assert!(accounts_named(&e, &s, "ro_r").await.is_empty());

    ok(&e, &s, "CREATE ROLE IF NOT EXISTS ro_q, ro_q").await;
    assert_eq!(
        rows(&e, &s, "SHOW WARNINGS").await,
        ["Note | 3163 | Authorization ID 'ro_q'@'%' already exists."]
    );
    assert_eq!(accounts_named(&e, &s, "ro_q").await, ["ro_q"]);

    assert_eq!(
        fails(&e, &s, "DROP ROLE ro_q, ro_q").await,
        (1396, "Operation DROP ROLE failed for 'ro_q'@'%'".into())
    );
    assert_eq!(accounts_named(&e, &s, "ro_q").await, ["ro_q"]);

    ok(&e, &s, "DROP ROLE IF EXISTS ro_q, ro_q").await;
    assert_eq!(
        rows(&e, &s, "SHOW WARNINGS").await,
        ["Note | 3162 | Authorization ID 'ro_q'@'%' does not exist."]
    );
    assert!(accounts_named(&e, &s, "ro_q").await.is_empty());

    // An existing role: MySQL's note for IF NOT EXISTS.
    ok(&e, &s, "CREATE ROLE ro_b").await;
    ok(&e, &s, "CREATE ROLE IF NOT EXISTS ro_b").await;
    assert_eq!(
        rows(&e, &s, "SHOW WARNINGS").await,
        ["Note | 3163 | Authorization ID 'ro_b'@'%' already exists."]
    );
}

/// `CREATE ROLE 'r'@'localhost', 'r'@'%'` answered OK and kept only
/// `'r'@'%'`, so `GRANT 'r'@'localhost' TO u` then said 3523. MySQL creates
/// both; ElyraSQL holds one account per name, so the second is refused with
/// the 1396 MySQL gives for an account that exists -- and neither is
/// created.
#[tokio::test]
async fn one_name_at_two_hosts_is_refused_not_half_created() {
    let (e, s) = engine().await;
    assert_eq!(
        fails(&e, &s, "CREATE ROLE 'ro_r'@'localhost', 'ro_r'@'%'").await,
        (1396, "Operation CREATE ROLE failed for 'ro_r'@'%'".into())
    );
    assert!(accounts_named(&e, &s, "ro_r").await.is_empty());
    // One of them alone is created, with its host.
    ok(&e, &s, "CREATE ROLE 'ro_r'@'localhost'").await;
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT user, host FROM mysql.user WHERE user = 'ro_r'"
        )
        .await,
        ["ro_r | localhost"]
    );
    ok(&e, &s, "GRANT 'ro_r'@'localhost' TO v").await;
}

/// MySQL creates every account of `CREATE USER a ..., b ...`, each with its
/// own password; ElyraSQL created the first and answered OK for the rest.
/// An existing account, or one named twice, is 1396 and creates none;
/// IF NOT EXISTS notes it (3163) and creates the others.
#[tokio::test]
async fn create_user_creates_every_account_it_names() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE USER ro_a IDENTIFIED BY 'passw0rd1', ro_b IDENTIFIED BY 'passw0rd2'",
    )
    .await;
    assert_eq!(accounts_named(&e, &s, "ro_").await, ["ro_a", "ro_b"]);
    assert!(password_is(&s, "ro_a", "passw0rd1").await);
    assert!(password_is(&s, "ro_b", "passw0rd2").await);

    assert_eq!(
        fails(
            &e,
            &s,
            "CREATE USER ro_c IDENTIFIED BY 'passw0rd3', ro_a IDENTIFIED BY 'passw0rd9'"
        )
        .await,
        (1396, "Operation CREATE USER failed for 'ro_a'@'%'".into())
    );
    assert_eq!(accounts_named(&e, &s, "ro_").await, ["ro_a", "ro_b"]);
    assert!(password_is(&s, "ro_a", "passw0rd1").await);

    assert_eq!(
        fails(
            &e,
            &s,
            "CREATE USER ro_x IDENTIFIED BY 'passw0rd1', ro_x IDENTIFIED BY 'passw0rd1'"
        )
        .await,
        (1396, "Operation CREATE USER failed for 'ro_x'@'%'".into())
    );
    assert_eq!(accounts_named(&e, &s, "ro_").await, ["ro_a", "ro_b"]);

    ok(
        &e,
        &s,
        "CREATE USER IF NOT EXISTS ro_a IDENTIFIED BY 'passw0rd9', ro_c IDENTIFIED BY 'passw0rd3'",
    )
    .await;
    assert_eq!(
        rows(&e, &s, "SHOW WARNINGS").await,
        ["Note | 3163 | Authorization ID 'ro_a'@'%' already exists."]
    );
    assert_eq!(
        accounts_named(&e, &s, "ro_").await,
        ["ro_a", "ro_b", "ro_c"]
    );
    // The existing account keeps its password.
    assert!(password_is(&s, "ro_a", "passw0rd1").await);
    assert!(password_is(&s, "ro_c", "passw0rd3").await);

    // A plugin without a password does not take the next account's.
    ok(
        &e,
        &s,
        "CREATE USER ro_d IDENTIFIED WITH caching_sha2_password BY 'passw0rd4', \
         ro_e IDENTIFIED BY 'passw0rd5'",
    )
    .await;
    assert!(password_is(&s, "ro_d", "passw0rd4").await);
    assert!(password_is(&s, "ro_e", "passw0rd5").await);
}

/// MySQL: `DROP USER u, u` and `DROP USER u, missing` are 1396 and drop
/// nothing; `DROP USER IF EXISTS` notes the missing one (3162).
#[tokio::test]
async fn drop_user_with_a_repeat_or_a_missing_name_drops_nothing() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE USER ro_x IDENTIFIED BY 'passw0rd1'").await;
    assert_eq!(
        fails(&e, &s, "DROP USER ro_x, ro_x").await,
        (1396, "Operation DROP USER failed for 'ro_x'@'%'".into())
    );
    assert_eq!(accounts_named(&e, &s, "ro_").await, ["ro_x"]);
    assert_eq!(
        fails(&e, &s, "DROP USER ro_x, ro_zz").await,
        (1396, "Operation DROP USER failed for 'ro_zz'@'%'".into())
    );
    assert_eq!(accounts_named(&e, &s, "ro_").await, ["ro_x"]);
    ok(&e, &s, "DROP USER IF EXISTS ro_x, ro_zz").await;
    assert_eq!(
        rows(&e, &s, "SHOW WARNINGS").await,
        ["Note | 3162 | Authorization ID 'ro_zz'@'%' does not exist."]
    );
    assert!(accounts_named(&e, &s, "ro_").await.is_empty());
}

/// Comments before or inside an account statement, a tab or newline between
/// its words, and a trailing `;`: MySQL runs them as the plain statement.
/// ElyraSQL answered `/* c */ CREATE USER` with a syntax error and
/// `SHOW /* c */ GRANTS` with 1235.
#[tokio::test]
async fn comments_and_semicolons_leave_account_statements_as_they_are() {
    let (e, s) = engine().await;
    ok(&e, &s, "/* c */ CREATE USER ro_h IDENTIFIED BY 'passw0rd1'").await;
    ok(&e, &s, "/* c */ GRANT INSERT ON t TO ro_h;").await;
    ok(&e, &s, "GRANT\nSELECT ON t -- c\n TO ro_h").await;
    let grants = [
        "GRANT USAGE ON *.* TO `ro_h`@`%`",
        "GRANT SELECT, INSERT ON `t` TO `ro_h`@`%`",
    ];
    assert_eq!(rows(&e, &s, "SHOW GRANTS FOR ro_h").await, grants);
    for sql in [
        "SHOW GRANTS;",
        "SHOW GRANTS ;",
        "/* c */ SHOW GRANTS",
        "SHOW /* c */ GRANTS",
        "SHOW GRANTS -- c",
        "SHOW GRANTS # c",
        "SHOW\tGRANTS",
        "show grants for current_user;",
        "SHOW GRANTS FOR CURRENT_USER();",
        "SHOW GRANTS FOR ro_h;",
    ] {
        assert_eq!(rows_as(&e, &s, "ro_h", sql).await, grants, "{sql}");
    }
    // Not SHOW GRANTS: MySQL's is a syntax error (1064).
    assert!(e
        .execute_as("SHOW GRANTSX", Privilege::Read, "ro_h", &s)
        .await
        .is_err());

    // A commented statement is refused as the plain one is (1227, as MySQL).
    for sql in [
        "/* c */ CREATE USER ro_z IDENTIFIED BY 'passw0rd1'",
        "/* c */ DROP USER ro_h",
    ] {
        let error = e
            .execute_as(sql, Privilege::Read, "ro_h", &s)
            .await
            .err()
            .unwrap_or_else(|| panic!("{sql} was let through"));
        assert_eq!(
            (error.mysql_code(), error.to_string()),
            (
                1227,
                "Access denied; you need (at least one of) the CREATE USER privilege(s) \
                 for this operation"
                    .into()
            ),
            "{sql}"
        );
    }
    ok(&e, &s, "/* c */ DROP USER ro_h").await;
    assert!(accounts_named(&e, &s, "ro_").await.is_empty());
}

/// A read-only node answers SHOW GRANTS for any account, however it is
/// written; `SHOW GRANTS;` was refused there with "user management requires
/// ADMIN privilege". Account changes stay refused, commented or not.
#[tokio::test]
async fn a_read_only_node_answers_show_grants_written_any_way() {
    let (e, s) = engine().await;
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let e = e.with_node_read_only(flag);
    let grants = [
        "GRANT USAGE ON *.* TO `v`@`%`",
        "GRANT SELECT ON `t` TO `v`@`%`",
    ];
    for sql in [
        "SHOW GRANTS",
        "SHOW GRANTS;",
        "SHOW GRANTS FOR v;",
        "SHOW GRANTS FOR CURRENT_USER;",
        "/* c */ SHOW GRANTS",
        "SHOW GRANTS -- c",
    ] {
        assert_eq!(rows_as(&e, &s, "v", sql).await, grants, "{sql}");
    }
    for sql in [
        "CREATE USER ro_z IDENTIFIED BY 'passw0rd1'",
        "/* c */ CREATE USER ro_z IDENTIFIED BY 'passw0rd1'",
        "GRANT\nSELECT ON t TO v;",
    ] {
        let error = e
            .execute_as(sql, Privilege::Read, "v", &s)
            .await
            .err()
            .unwrap_or_else(|| panic!("{sql} was let through"));
        assert!(
            error.to_string().contains("access denied"),
            "{sql}: {error}"
        );
    }
}

/// In a read-only transaction an account statement written with a comment
/// or a newline does what the plain one does: the text checks (implicit
/// commit, read-only transaction) see its plain form.
#[tokio::test]
async fn a_read_only_transaction_sees_through_comments() {
    async fn outcome(e: &Engine, s: &Session, sql: &str) -> (u16, Vec<String>) {
        ok(e, s, "START TRANSACTION READ ONLY").await;
        let code = match e.execute(sql, Privilege::Admin, s).await {
            Ok(_) => 0,
            Err(error) => error.mysql_code(),
        };
        let _ = e.execute("ROLLBACK", Privilege::Admin, s).await;
        let made = accounts_named(e, s, "ro_").await;
        let _ = e
            .execute("DROP USER IF EXISTS ro_z", Privilege::Admin, s)
            .await;
        (code, made)
    }
    let (e, s) = engine().await;
    let plain = outcome(&e, &s, "CREATE USER ro_z IDENTIFIED BY 'passw0rd1'").await;
    for sql in [
        "/* c */ CREATE USER ro_z IDENTIFIED BY 'passw0rd1'",
        "CREATE\nUSER ro_z IDENTIFIED BY 'passw0rd1';",
    ] {
        assert_eq!(outcome(&e, &s, sql).await, plain, "{sql}");
    }
}

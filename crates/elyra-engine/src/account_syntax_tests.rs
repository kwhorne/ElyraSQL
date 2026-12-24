//! Account statements that are not complete, or go on after their end, and
//! names that are none. Every error is the one MySQL 8.4.3 gave the same
//! statement, but where a comment says that ElyraSQL differs.

use super::routine_privilege_tests::Server;

const SETUP: &[&str] = &[
    "CREATE USER a IDENTIFIED BY 'longpassword1', b IDENTIFIED BY 'longpassword1'",
    "CREATE ROLE r",
    "CREATE TABLE t (id INT, v INT)",
];

/// The accounts there are, and what `a` and `b` hold.
async fn state(s: &mut Server) -> String {
    let mut out = String::new();
    for sql in [
        "SELECT User, Host, account_locked FROM mysql.user",
        "SHOW GRANTS FOR a",
        "SHOW GRANTS FOR b",
        "SHOW CREATE USER a",
    ] {
        out.push_str(&s.run("root", sql).await);
        out.push('\n');
    }
    out
}

/// Each is 1064 and changes nothing: before, most were carried out, what they
/// went on with ignored.
#[tokio::test(flavor = "multi_thread")]
async fn what_follows_a_statement_is_a_syntax_error() {
    let mut s = Server::new(SETUP).await;
    let before = state(&mut s).await;
    for sql in [
        "SHOW GRANTS FOR 1x y",
        "SHOW GRANTS FOR",
        "SHOW GRANTS FOR a b",
        "SHOW GRANTS FOR a, b",
        "SHOW GRANTS FOR a!",
        "SHOW GRANTS FOR a + 1",
        "SHOW GRANTS FOR *",
        "SHOW GRANTS FOR ()",
        "SHOW GRANTS y",
        "SHOW GRANTS LIKE 'a%'",
        "SHOW GRANTS USING r",
        "SHOW GRANTS FOR a USING",
        "SHOW GRANTS FOR CURRENT_USER x",
        "SHOW GRANTS FOR CURRENT_USER() x",
        "SHOW GRANTS FOR CURRENT_USER( x",
        "SHOW CREATE USER",
        "SHOW CREATE USER a x",
        "SHOW CREATE USER a, b",
        "SHOW CREATE USER a!",
        "DROP USER",
        "DROP USER a x",
        "DROP USER a b",
        "DROP USER a,",
        "DROP USER a!",
        "DROP USER a IDENTIFIED BY 'x'",
        "DROP USER IF a",
        "DROP USER IF EXISTS",
        "DROP USER IF EXISTS a CASCADE",
        "DROP ROLE r x",
        "DROP ROLE r,",
        "CREATE ROLE",
        "CREATE ROLE n x",
        "CREATE ROLE n,",
        "CREATE ROLE n IDENTIFIED BY 'longpassword1'",
        "CREATE USER n x",
        "CREATE USER n,",
        "CREATE USER n IDENTIFIED BY 'longpassword1' x",
        "CREATE USER n IDENTIFIED BY 'longpassword1' ACCOUNT",
        "CREATE USER n IDENTIFIED BY 'longpassword1' REQUIRE",
        "CREATE USER IF EXISTS n",
        "ALTER USER a x",
        "ALTER USER a,",
        "ALTER USER a!",
        "ALTER USER a ACCOUNT LOCK y",
        "ALTER USER a IDENTIFIED BY 'otherpassword1' x",
        "SET PASSWORD",
        "SET PASSWORD FOR a",
        "SET PASSWORD FOR a = 'otherpassword1' x",
        "SET PASSWORD FOR a b = 'otherpassword1'",
        "GRANT SELECT ON *.* TO",
        "GRANT SELECT ON *.* TO a x",
        "GRANT SELECT ON *.* TO a,",
        "GRANT SELECT ON *.* TO a b",
        "GRANT SELECT ON *.* TO a WITH",
        "GRANT SELECT ON *.* TO a WITH GRANT",
        "GRANT SELECT ON *.* TO a WITH GRANT OPTION x",
        "GRANT SELECT ON *.* TO a IDENTIFIED BY 'x'",
        "GRANT ON *.* TO a",
        "GRANT , ON *.* TO a",
        "GRANT SELECT, ON *.* TO a",
        "GRANT SELECT INSERT ON *.* TO a",
        "GRANT ALL PRIVILEGES x ON *.* TO a",
        "GRANT ALL, SELECT ON *.* TO a",
        "GRANT CREATE FOO ON *.* TO a",
        "GRANT SELECT ON TO a",
        "GRANT SELECT () ON t TO a",
        "GRANT SELECT (id v) ON t TO a",
        "GRANT SELECT (id,) ON t TO a",
        "GRANT SELECT (id ON t TO a",
        "GRANT DELETE (id) ON t TO a",
        "GRANT r TO a x",
        "GRANT r TO a,",
        "GRANT r TO",
        "GRANT r x TO a",
        "GRANT r TO a WITH ADMIN",
        "GRANT r TO a WITH GRANT OPTION",
        "REVOKE SELECT ON *.* FROM a x",
        "REVOKE SELECT ON *.* FROM a WITH GRANT OPTION",
        "REVOKE SELECT ON *.* FROM a IGNORE UNKNOWN",
        "REVOKE r FROM a x",
        "REVOKE r FROM a,",
        "RENAME USER a TO n x",
    ] {
        let answer = s.run("root", sql).await;
        assert!(answer.starts_with("ERR 1064 "), "{sql}\n  -> {answer}");
    }
    assert_eq!(state(&mut s).await, before);
    // Before rights are looked at, as in MySQL.
    for sql in [
        "DROP USER b x",
        "GRANT SELECT ON t TO b x",
        "SHOW GRANTS FOR b x",
    ] {
        let answer = s.run("a", sql).await;
        assert!(answer.starts_with("ERR 1064 "), "{sql}\n  -> {answer}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn names_that_are_none() {
    let mut s = Server::new(SETUP).await;
    for name in [
        "1",
        "12",
        "1.5",
        "1e5",
        "0x41",
        "%",
        "x.y",
        "x-y",
        "x@%",
        "x@y-z",
        "'x' @ 'y'",
        "'x'@/**/'y'",
        "'x' 'y'",
        "N'x'",
        "select",
        "system",
        "trigger",
        "@",
        "@x",
        "'x",
        "\"x",
        "x\\y",
        "user()",
        "current_user@x",
    ] {
        for sql in [
            format!("SHOW GRANTS FOR {name}"),
            format!("SHOW CREATE USER {name}"),
            format!("DROP USER {name}"),
            format!("SET PASSWORD FOR {name} = 'longpassword1'"),
            format!("GRANT USAGE ON *.* TO {name}"),
            format!("REVOKE INSERT ON *.* FROM {name}"),
            format!("ALTER USER {name} ACCOUNT LOCK"),
        ] {
            // `ALTER USER USER()` is the caller in MySQL.
            let answer = s.run("root", &sql).await;
            assert!(answer.starts_with("ERR 1064 "), "{sql}\n  -> {answer}");
        }
    }
    // And names that are, of no account: MySQL's 1141, for the host written.
    for (name, user, host) in [
        ("1x", "1x", "%"),
        ("1$", "1$", "%"),
        ("_x", "_x", "%"),
        ("æ", "æ", "%"),
        ("role", "role", "%"),
        ("`select`", "select", "%"),
        ("'x'@", "x", ""),
        ("x@", "x", ""),
        ("'x'@''", "x", ""),
        ("x@select", "x", "select"),
        ("x@10.0.0.1", "x", "10.0.0.1"),
        ("'x' @'y'", "x", "y"),
        ("x/* c */@y -- z", "x", "y"),
        ("'x\\'y'", "x'y", "%"),
        ("'x''y'", "x'y", "%"),
        ("''", "", "%"),
        ("x;", "x", "%"),
    ] {
        s.check(&[(
            "root",
            &format!("SHOW GRANTS FOR {name}"),
            &format!("ERR 1141 There is no such grant defined for user '{user}' on host '{host}'"),
        )])
        .await;
    }
}

/// `'a'@` names the account at the empty host. It was read as `'a'@'%'`.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_host_is_not_any_host() {
    let mut s = Server::new(SETUP).await;
    s.check(&[
        (
            "root",
            "DROP USER 'a'@",
            "ERR 1396 Operation DROP USER failed for 'a'@''",
        ),
        (
            "root",
            "ALTER USER a@ ACCOUNT LOCK",
            "ERR 1396 Operation ALTER USER failed for 'a'@''",
        ),
        (
            "root",
            "SHOW CREATE USER a@",
            "ERR 1396 Operation SHOW CREATE USER failed for 'a'@''",
        ),
        ("root", "CREATE USER a@ IDENTIFIED BY 'longpassword1'", ""),
        ("root", "GRANT SELECT ON *.* TO a@", ""),
        ("root", "SHOW GRANTS FOR a", "GRANT USAGE ON *.* TO `a`@`%`"),
        (
            "root",
            "SHOW GRANTS FOR a@",
            "GRANT SELECT ON *.* TO `a`@``",
        ),
        (
            "root",
            "SELECT User, Host FROM mysql.user WHERE User = 'a'",
            "a | ; a | %",
        ),
    ])
    .await;
}

/// A password's escapes are read, as in any literal: `'a\\b'` is `a\b`, whose
/// hash this is. The backslashes used to be kept as written.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_is_a_literal() {
    let mut s = Server::new(&[
        r"CREATE USER p IDENTIFIED BY 'pass\\word\'1'",
        r#"CREATE USER q IDENTIFIED BY "pass\\word'1""#,
    ])
    .await;
    let hash: String = elyra_core::users::password_digest(br"pass\word'1")
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    for user in ["p", "q"] {
        let shown = s.run("root", &format!("SHOW CREATE USER {user}")).await;
        assert!(shown.contains(&format!("AS '*{hash}'")), "{shown}");
    }
}

/// What is not carried out is refused, where it was ignored: `INSERT (id)`
/// gave SELECT on the column. (All but the two on `INSERT` and `UPDATE` columns
/// that name no table's privilege are carried out by MySQL.)
#[tokio::test(flavor = "multi_thread")]
async fn grants_say_what_they_do() {
    let mut s = Server::new(SETUP).await;
    let refused = "ERR 1235 unsupported: ";
    for (sql, what) in [
        ("GRANT INSERT (id) ON t TO a", "INSERT on single columns"),
        (
            "GRANT SELECT (id), UPDATE (v) ON t TO a",
            "UPDATE on single columns",
        ),
        (
            "GRANT SELECT ON t TO a WITH GRANT OPTION",
            "WITH GRANT OPTION for less than ALL PRIVILEGES",
        ),
        (
            "GRANT SELECT ON *.* TO a WITH GRANT OPTION",
            "WITH GRANT OPTION for less than ALL PRIVILEGES",
        ),
        ("GRANT r TO a WITH ADMIN OPTION", "WITH ADMIN OPTION"),
        ("GRANT SELECT ON *.* TO a AS b", "GRANT ... AS user"),
        ("SHOW GRANTS FOR a USING r", "SHOW GRANTS ... USING role"),
    ] {
        assert_eq!(
            s.run("root", sql).await,
            format!("{refused}{what}"),
            "{sql}"
        );
    }
    let usage = "GRANT USAGE ON *.* TO `a`@`%`";
    let unknown = "ERR 1149 You have an error in your SQL syntax; check the manual that \
                   corresponds to your MySQL server version for the right syntax to use: there is \
                   no privilege FOO";
    s.check(&[
        ("root", "SHOW GRANTS FOR a", usage),
        ("root", "GRANT SELECT, FOO ON *.* TO a", unknown),
        // Every account or none.
        (
            "root",
            "GRANT SELECT ON *.* TO a, nobody",
            "ERR 1410 You are not allowed to create a user with GRANT",
        ),
        ("root", "SHOW GRANTS FOR a", usage),
        (
            "root",
            "GRANT ALL PRIVILEGES ON *.* TO a WITH GRANT OPTION",
            "",
        ),
        (
            "root",
            "SHOW GRANTS FOR a",
            "GRANT ALL PRIVILEGES ON *.* TO `a`@`%`",
        ),
        ("root", "REVOKE ALL ON *.* FROM a", ""),
        ("root", "GRANT SELECT (v, id), DELETE ON TABLE t TO a", ""),
        (
            "root",
            "SHOW GRANTS FOR a",
            "GRANT USAGE ON *.* TO `a`@`%`; GRANT DELETE, SELECT (`id`, `v`) ON `t` TO `a`@`%`",
        ),
        ("a", "SELECT id, v FROM t", ""),
        ("root", "REVOKE SELECT (v) ON t FROM a", ""),
        (
            "root",
            "SHOW GRANTS FOR a",
            "GRANT USAGE ON *.* TO `a`@`%`; GRANT DELETE, SELECT (`id`) ON `t` TO `a`@`%`",
        ),
        // SELECT on the table goes with that on its columns, which used to
        // stay.
        ("root", "REVOKE SELECT, DELETE ON t FROM a", ""),
        ("root", "SHOW GRANTS FOR a", usage),
        (
            "root",
            "REVOKE SELECT ON t FROM nobody IGNORE UNKNOWN USER",
            "",
        ),
        (
            "root",
            "REVOKE SELECT ON *.* FROM nobody",
            "ERR 1141 There is no such grant defined for user 'nobody' on host '%'",
        ),
        ("root", "REVOKE IF EXISTS norole FROM a", ""),
        ("root", "REVOKE r FROM nobody IGNORE UNKNOWN USER", ""),
        // The caller, by any of its names.
        ("root", "GRANT ALL ON *.* TO b", ""),
        ("b", "GRANT r TO CURRENT_USER()", ""),
        (
            "root",
            "SHOW GRANTS FOR b",
            "GRANT ALL PRIVILEGES ON *.* TO `b`@`%`; GRANT `r`@`%` TO `b`@`%`",
        ),
    ])
    .await;
}

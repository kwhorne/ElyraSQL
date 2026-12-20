//! `SET ROLE`, `SET DEFAULT ROLE`, `CURRENT_ROLE()` and
//! `@@activate_all_roles_on_login`, and who may create and refresh a
//! materialized view. The expected answers are MySQL 8.4's, measured with
//! `activate_all_roles_on_login=ON`.

use super::{Engine, Privilege, QueryResult, Session};

async fn admin(e: &Engine, s: &Session, sql: &str) {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

/// Run `sql` as `user` (a stored account: its own tier is `Read`).
async fn run(e: &Engine, s: &Session, user: &str, sql: &str) -> elyra_core::Result<()> {
    e.execute_as(sql, Privilege::Read, user, s).await.map(drop)
}

async fn ok(e: &Engine, s: &Session, user: &str, sql: &str) {
    run(e, s, user, sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
}

/// The error `sql` gets, as `(code, text)`.
async fn refused(e: &Engine, s: &Session, user: &str, sql: &str) -> (u16, String) {
    let error = run(e, s, user, sql).await.expect_err(sql);
    (error.mysql_code(), error.to_string())
}

/// The first column of every row, as text.
async fn column(e: &Engine, s: &Session, user: &str, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    for result in e
        .execute_as(sql, Privilege::Read, user, s)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"))
    {
        if let QueryResult::Rows(mut rows) = result {
            loop {
                let batch = rows.next_batch(64).await.unwrap();
                if batch.is_empty() {
                    break;
                }
                out.extend(
                    batch
                        .iter()
                        .map(|row| row[0].to_wire_string().unwrap_or_default()),
                );
            }
        }
    }
    out
}

async fn current_role(e: &Engine, s: &Session, user: &str) -> String {
    column(e, s, user, "SELECT CURRENT_ROLE()").await.remove(0)
}

/// `u` holds nothing of its own; `rb` gives SELECT, `ra` INSERT and `rc`
/// UPDATE. `rx` gives DELETE and is not granted to `u`.
async fn accounts() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT)",
        "INSERT INTO t VALUES (1)",
        "CREATE ROLE rb, ra, rc, rx",
        "GRANT SELECT ON *.* TO rb",
        "GRANT INSERT ON *.* TO ra",
        "GRANT UPDATE ON t TO rc",
        "GRANT DELETE ON *.* TO rx",
        "CREATE USER u IDENTIFIED BY 'u-secret-1'",
        "CREATE USER v IDENTIFIED BY 'v-secret-1'",
        "GRANT rb TO u",
        "GRANT ra TO u",
        "GRANT rc TO u",
    ] {
        admin(&e, &s, sql).await;
    }
    (e, s)
}

/// What `u` may do on `s`: SELECT, INSERT, UPDATE, DELETE.
async fn can(e: &Engine, s: &Session) -> [bool; 4] {
    [
        run(e, s, "u", "SELECT COUNT(*) FROM t").await.is_ok(),
        run(e, s, "u", "INSERT INTO t VALUES (2)").await.is_ok(),
        run(e, s, "u", "UPDATE t SET a = a WHERE a = 99")
            .await
            .is_ok(),
        run(e, s, "u", "DELETE FROM t WHERE a = 2").await.is_ok(),
    ]
}

#[tokio::test]
async fn every_granted_role_is_active_at_login() {
    let (e, _) = accounts().await;
    let s = e.session();
    assert_eq!(
        column(&e, &s, "u", "SELECT @@activate_all_roles_on_login").await,
        ["1"]
    );
    assert_eq!(
        column(
            &e,
            &s,
            "u",
            "SHOW VARIABLES LIKE 'activate_all_roles_on_login'"
        )
        .await,
        ["activate_all_roles_on_login"]
    );
    // Sorted by name, in MySQL's format.
    assert_eq!(
        current_role(&e, &s, "u").await,
        "`ra`@`%`,`rb`@`%`,`rc`@`%`"
    );
    assert_eq!(can(&e, &s).await, [true, true, true, false]);
    // No roles: NONE.
    assert_eq!(current_role(&e, &s, "v").await, "NONE");
    assert_eq!(current_role(&e, &s, "").await, "NONE");
}

#[tokio::test]
async fn set_role_changes_the_privileges_that_count() {
    let (e, _) = accounts().await;
    let s = e.session();
    for (sql, roles, privileges) in [
        ("SET ROLE NONE", "NONE", [false, false, false, false]),
        ("SET ROLE rb", "`rb`@`%`", [true, false, false, false]),
        (
            "SET ROLE rb, ra",
            "`ra`@`%`,`rb`@`%`",
            [true, true, false, false],
        ),
        (
            "SET ROLE ALL",
            "`ra`@`%`,`rb`@`%`,`rc`@`%`",
            [true, true, true, false],
        ),
        (
            "SET ROLE ALL EXCEPT ra",
            "`rb`@`%`,`rc`@`%`",
            [true, false, true, false],
        ),
        (
            "SET ROLE ALL EXCEPT ra, rc",
            "`rb`@`%`",
            [true, false, false, false],
        ),
        // A role not granted is left out of EXCEPT without an error.
        (
            "SET ROLE ALL EXCEPT rx, nope",
            "`ra`@`%`,`rb`@`%`,`rc`@`%`",
            [true, true, true, false],
        ),
        // No default roles set: DEFAULT is none, as in MySQL.
        ("SET ROLE DEFAULT", "NONE", [false, false, false, false]),
        ("SET ROLE 'rb'@'%'", "`rb`@`%`", [true, false, false, false]),
        (
            "SET ROLE `ra`@`%`, 'rb'",
            "`ra`@`%`,`rb`@`%`",
            [true, true, false, false],
        ),
        ("SET ROLE rb, rb", "`rb`@`%`", [true, false, false, false]),
    ] {
        ok(&e, &s, "u", sql).await;
        assert_eq!(current_role(&e, &s, "u").await, roles, "{sql}");
        assert_eq!(can(&e, &s).await, privileges, "{sql}");
    }
    // Another session of the same account is not affected.
    let other = e.session();
    assert_eq!(can(&e, &other).await, [true, true, true, false]);
}

#[tokio::test]
async fn set_role_refuses_a_role_not_granted_and_changes_nothing() {
    let (e, _) = accounts().await;
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE rb").await;
    for (sql, text) in [
        ("SET ROLE rx", "`rx`@`%` is not granted to `u`@`%`"),
        ("SET ROLE nope", "`nope`@`%` is not granted to `u`@`%`"),
        ("SET ROLE ra, rx", "`rx`@`%` is not granted to `u`@`%`"),
        (
            "SET ROLE rb@localhost",
            "`rb`@`localhost` is not granted to `u`@`%`",
        ),
        // Names are case-sensitive, as account names are in MySQL.
        ("SET ROLE RB", "`RB`@`%` is not granted to `u`@`%`"),
        // A user is no role granted to anyone.
        ("SET ROLE v", "`v`@`%` is not granted to `u`@`%`"),
    ] {
        assert_eq!(
            refused(&e, &s, "u", sql).await,
            (3530, text.into()),
            "{sql}"
        );
        assert_eq!(current_role(&e, &s, "u").await, "`rb`@`%`", "{sql}");
    }
    for sql in [
        "SET ROLE",
        "SET ROLE ALL EXCEPT",
        "SET ROLE NONE, rb",
        "SET ROLE DEFAULT rb",
    ] {
        assert_eq!(refused(&e, &s, "u", sql).await.0, 1064, "{sql}");
    }
    // An account without roles may still say NONE, DEFAULT and ALL.
    for sql in ["SET ROLE NONE", "SET ROLE DEFAULT", "SET ROLE ALL"] {
        ok(&e, &s, "v", sql).await;
    }
}

/// `SET role = 1` is an assignment to a variable, not SET ROLE.
#[test]
fn set_role_is_told_from_an_assignment() {
    use crate::roles::{role_statement, RoleStatement};
    assert_eq!(role_statement("SET ROLE ALL"), Some(RoleStatement::SetRole));
    assert_eq!(
        role_statement("set  role\tr1"),
        Some(RoleStatement::SetRole)
    );
    assert_eq!(role_statement("SET ROLE `r`"), Some(RoleStatement::SetRole));
    assert_eq!(
        role_statement("SET DEFAULT ROLE ALL TO u"),
        Some(RoleStatement::SetDefaultRole)
    );
    for sql in [
        "SET role = 1",
        "SET role=1",
        "SET roles = 1",
        "SET @role = 1",
    ] {
        assert_eq!(role_statement(sql), None, "{sql}");
    }
}

/// A role revoked while active gives nothing from the next statement on,
/// whether it was activated by login or by SET ROLE. A change to an active
/// role's own privileges applies at once too, as in MySQL.
#[tokio::test]
async fn a_change_to_an_active_role_applies_to_the_next_statement() {
    let (e, root) = accounts().await;
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE rb, ra").await;
    admin(&e, &root, "GRANT DELETE ON *.* TO ra").await;
    assert!(run(&e, &s, "u", "DELETE FROM t WHERE a = 2").await.is_ok());
    admin(&e, &root, "REVOKE rb FROM u").await;
    assert!(run(&e, &s, "u", "SELECT COUNT(*) FROM t").await.is_err());
    // Named by SET ROLE: listed still, as MySQL lists it.
    assert_eq!(current_role(&e, &s, "u").await, "`ra`@`%`,`rb`@`%`");
    // Granted again, it is active again: it is among the roles SET ROLE named.
    admin(&e, &root, "GRANT rb TO u").await;
    assert!(run(&e, &s, "u", "SELECT COUNT(*) FROM t").await.is_ok());
    admin(&e, &root, "DROP ROLE rb").await;
    assert!(run(&e, &s, "u", "SELECT COUNT(*) FROM t").await.is_err());
}

#[tokio::test]
async fn set_default_role_is_what_set_role_default_activates() {
    let (e, root) = accounts().await;
    let s = e.session();
    for (sql, roles) in [
        ("SET DEFAULT ROLE rb TO u", "`rb`@`%`"),
        ("SET DEFAULT ROLE rb, ra TO u", "`ra`@`%`,`rb`@`%`"),
        ("SET DEFAULT ROLE ALL TO u", "`ra`@`%`,`rb`@`%`,`rc`@`%`"),
        ("SET DEFAULT ROLE NONE TO u", "NONE"),
        ("SET DEFAULT ROLE rb TO 'u'@'%'", "`rb`@`%`"),
    ] {
        admin(&e, &root, sql).await;
        ok(&e, &s, "u", "SET ROLE DEFAULT").await;
        assert_eq!(current_role(&e, &s, "u").await, roles, "{sql}");
    }
    // Every granted role is still active at login, default or not.
    let fresh = e.session();
    assert_eq!(
        current_role(&e, &fresh, "u").await,
        "`ra`@`%`,`rb`@`%`,`rc`@`%`"
    );

    // An account sets its own; another's takes CREATE USER (ADMIN here).
    ok(&e, &s, "u", "SET DEFAULT ROLE ra TO u").await;
    ok(&e, &s, "u", "SET ROLE DEFAULT").await;
    assert_eq!(current_role(&e, &s, "u").await, "`ra`@`%`");
    assert_eq!(
        refused(&e, &s, "u", "SET DEFAULT ROLE NONE TO v").await,
        (
            1227,
            "Access denied; you need (at least one of) the CREATE USER privilege(s) for this operation"
                .into()
        )
    );

    // A revoked role is no default role any more, granted again or not.
    admin(&e, &root, "REVOKE ra FROM u").await;
    admin(&e, &root, "GRANT ra TO u").await;
    ok(&e, &s, "u", "SET ROLE DEFAULT").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
}

#[tokio::test]
async fn set_default_role_refuses_as_mysql_does_and_changes_nothing() {
    let (e, root) = accounts().await;
    admin(&e, &root, "GRANT rb TO v").await;
    admin(&e, &root, "SET DEFAULT ROLE rb TO u").await;
    for (sql, code, text) in [
        (
            "SET DEFAULT ROLE rx TO u",
            3530,
            "`rx`@`%` is not granted to `u`@`%`",
        ),
        (
            "SET DEFAULT ROLE nope TO u",
            3530,
            "`nope`@`%` is not granted to `u`@`%`",
        ),
        (
            "SET DEFAULT ROLE rb TO nouser",
            3530,
            "`rb`@`%` is not granted to `nouser`@`%`",
        ),
        // All or nothing: `u` keeps its default roles.
        (
            "SET DEFAULT ROLE ra TO u, v",
            3530,
            "`ra`@`%` is not granted to `v`@`%`",
        ),
        (
            "SET DEFAULT ROLE ALL TO nouser",
            3523,
            "Unknown authorization ID `nouser`@`%`",
        ),
    ] {
        let error = e
            .execute(sql, Privilege::Admin, &root)
            .await
            .err()
            .expect(sql);
        assert_eq!((error.mysql_code(), error.to_string()), (code, text.into()));
    }
    for sql in [
        "SET DEFAULT ROLE ra",
        "SET DEFAULT ROLE ALL EXCEPT ra TO u",
        "SET DEFAULT ROLE DEFAULT TO u",
        "SET DEFAULT ROLE ra TO CURRENT_USER",
        "SET DEFAULT ROLE ra TO CURRENT_USER()",
    ] {
        let error = e
            .execute(sql, Privilege::Admin, &root)
            .await
            .err()
            .expect(sql);
        assert_eq!(error.mysql_code(), 1064, "{sql}: {error}");
    }
    // NONE for an account that does not exist is no error, as in MySQL.
    admin(&e, &root, "SET DEFAULT ROLE NONE TO nouser").await;

    let s = e.session();
    ok(&e, &s, "u", "SET ROLE DEFAULT").await;
    assert_eq!(current_role(&e, &s, "u").await, "`rb`@`%`");
}

/// SET DEFAULT ROLE commits the open transaction, as the other account
/// statements do; SET ROLE does not.
#[tokio::test]
async fn set_default_role_commits_and_set_role_does_not() {
    let (e, root) = accounts().await;
    for (sql, kept) in [("SET DEFAULT ROLE NONE TO u", "1"), ("SET ROLE NONE", "0")] {
        admin(&e, &root, "DELETE FROM t WHERE a = 7").await;
        admin(&e, &root, "BEGIN").await;
        admin(&e, &root, "INSERT INTO t VALUES (7)").await;
        admin(&e, &root, sql).await;
        admin(&e, &root, "ROLLBACK").await;
        assert_eq!(
            column(&e, &root, "", "SELECT COUNT(*) FROM t WHERE a = 7").await,
            [kept],
            "{sql}"
        );
    }
}

#[tokio::test]
async fn dropping_an_account_takes_its_default_roles_with_it() {
    let (e, root) = accounts().await;
    admin(&e, &root, "SET DEFAULT ROLE ALL TO u").await;
    admin(&e, &root, "DROP ROLE ra").await;
    admin(&e, &root, "DROP USER u").await;
    admin(&e, &root, "CREATE ROLE ra").await;
    admin(&e, &root, "CREATE USER u IDENTIFIED BY 'u-secret-1'").await;
    admin(&e, &root, "GRANT ra, rb TO u").await;
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE DEFAULT").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
}

/// A new login (the server sets the identity) starts with every role.
#[tokio::test]
async fn a_new_login_starts_with_every_role_active() {
    let (e, _) = accounts().await;
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE NONE").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
    s.set_identity(crate::Identity {
        user: "u".into(),
        host: "localhost".into(),
        connection_id: 2,
    });
    assert_eq!(
        current_role(&e, &s, "u").await,
        "`ra`@`%`,`rb`@`%`,`rc`@`%`"
    );
}

/// The administrator through a role is one no longer after SET ROLE NONE,
/// for the statements handled as text and for the server's own checks.
#[tokio::test]
async fn set_role_none_takes_an_administrator_role_away() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let root = e.session();
    for sql in [
        "CREATE ROLE adm",
        "GRANT ALL PRIVILEGES ON *.* TO adm",
        "CREATE USER bob IDENTIFIED BY 'bob-secret1'",
        "GRANT adm TO bob",
    ] {
        admin(&e, &root, sql).await;
    }
    let s = e.session();
    ok(&e, &s, "bob", "CREATE TABLE b1 (id INT)").await;
    assert_eq!(
        e.account_privilege(Privilege::Read, "bob", &s)
            .await
            .unwrap(),
        Privilege::Admin
    );
    ok(&e, &s, "bob", "SET ROLE NONE").await;
    assert!(run(&e, &s, "bob", "CREATE TABLE b2 (id INT)")
        .await
        .is_err());
    assert!(
        run(&e, &s, "bob", "CREATE USER x2 IDENTIFIED BY 'x2-secret1'")
            .await
            .is_err()
    );
    assert_eq!(
        e.account_privilege(Privilege::Read, "bob", &s)
            .await
            .unwrap(),
        Privilege::Read
    );
    ok(&e, &s, "bob", "SET ROLE ALL").await;
    ok(&e, &s, "bob", "CREATE TABLE b2 (id INT)").await;
}

/// CURRENT_ROLE() wherever a statement evaluates it.
#[tokio::test]
async fn current_role_is_resolved_in_every_position() {
    let (e, _) = accounts().await;
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE rb").await;
    assert_eq!(
        column(&e, &s, "u", "SELECT CONCAT('x', CURRENT_ROLE()) FROM t").await,
        ["x`rb`@`%`"]
    );
    assert_eq!(
        column(
            &e,
            &s,
            "u",
            "SELECT COUNT(*) FROM t WHERE CURRENT_ROLE() = '`rb`@`%`'"
        )
        .await,
        ["1"]
    );
    ok(&e, &s, "u", "SET ROLE ALL").await;
    ok(&e, &s, "u", "SET @r = CURRENT_ROLE()").await;
    assert_eq!(
        column(&e, &s, "u", "SELECT @r").await,
        ["`ra`@`%`,`rb`@`%`,`rc`@`%`"]
    );
    // PREPARE / EXECUTE runs SET ROLE as text does.
    ok(&e, &s, "u", "PREPARE p FROM 'SET ROLE NONE'").await;
    ok(&e, &s, "u", "EXECUTE p").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
}

/// CURRENT_ROLE() is resolved before every statement, so a view and a column
/// DEFAULT answer the session's roles, as in MySQL (a view: the querying
/// session's, DEFINER or INVOKER). It answered NONE there.
#[tokio::test]
async fn current_role_in_a_view_and_a_default_is_the_sessions() {
    let (e, root) = accounts().await;
    for sql in [
        "CREATE VIEW vr AS SELECT CURRENT_ROLE() AS r",
        "CREATE TABLE td (a INT, r VARCHAR(200) DEFAULT (CURRENT_ROLE()))",
        "GRANT SELECT, INSERT ON td TO u",
    ] {
        admin(&e, &root, sql).await;
    }
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE rb").await;
    assert_eq!(column(&e, &s, "u", "SELECT r FROM vr").await, ["`rb`@`%`"]);
    ok(&e, &s, "u", "INSERT INTO td (a) VALUES (1)").await;
    ok(&e, &s, "u", "SET ROLE ALL").await;
    assert_eq!(
        column(&e, &s, "u", "SELECT r FROM vr").await,
        ["`ra`@`%`,`rb`@`%`,`rc`@`%`"]
    );
    ok(&e, &s, "u", "INSERT INTO td (a) VALUES (2)").await;
    assert_eq!(
        column(&e, &root, "", "SELECT r FROM td ORDER BY a").await,
        ["`rb`@`%`", "`ra`@`%`,`rb`@`%`,`rc`@`%`"]
    );
    // A grant by another session is seen by the next statement.
    admin(&e, &root, "GRANT rx TO u").await;
    assert_eq!(
        current_role(&e, &s, "u").await,
        "`ra`@`%`,`rb`@`%`,`rc`@`%`,`rx`@`%`"
    );
}

/// A procedure or trigger runs as its definer, `root@%`, who has no roles:
/// CURRENT_ROLE() is NONE there, in a SELECT, a DECLARE ... DEFAULT, an IF
/// and a trigger's SET, as MySQL answers the definer's default roles.
#[tokio::test]
async fn current_role_in_a_procedure_or_trigger_is_the_definers() {
    let (e, root) = accounts().await;
    for sql in [
        "CREATE PROCEDURE p_sel() BEGIN SELECT CURRENT_ROLE() AS r; END",
        "CREATE PROCEDURE p_decl() BEGIN DECLARE x VARCHAR(200) DEFAULT CURRENT_ROLE(); \
         SELECT x; END",
        "CREATE PROCEDURE p_if() BEGIN IF CURRENT_ROLE() = 'NONE' THEN SELECT 'none'; \
         ELSE SELECT 'some'; END IF; END",
        "CREATE TABLE tt (a INT, r VARCHAR(200))",
        "CREATE TRIGGER tr BEFORE INSERT ON tt FOR EACH ROW SET NEW.r = CURRENT_ROLE()",
        "GRANT INSERT ON tt TO u",
    ] {
        admin(&e, &root, sql).await;
    }
    let s = e.session();
    for (call, answer) in [
        ("CALL p_sel()", "NONE"),
        ("CALL p_decl()", "NONE"),
        ("CALL p_if()", "none"),
    ] {
        assert_eq!(column(&e, &s, "u", call).await, [answer], "{call}");
    }
    ok(&e, &s, "u", "INSERT INTO tt (a) VALUES (1)").await;
    assert_eq!(column(&e, &root, "", "SELECT r FROM tt").await, ["NONE"]);
    // Outside them, the session's again.
    assert_eq!(
        current_role(&e, &s, "u").await,
        "`ra`@`%`,`rb`@`%`,`rc`@`%`"
    );
}

/// SET ROLE in a trigger or procedure body is its definer's and ends with
/// the body, as in MySQL. A trigger's `SET ROLE ALL` replaced the caller's
/// selection: after one INSERT, a caller's own `SET ROLE NONE` was gone and
/// every role active again.
#[tokio::test]
async fn set_role_in_a_trigger_or_procedure_leaves_the_callers_roles() {
    let (e, root) = accounts().await;
    for sql in [
        "CREATE TABLE ta (a INT)",
        "CREATE TABLE tb (a INT)",
        "CREATE TRIGGER t_all AFTER INSERT ON ta FOR EACH ROW SET ROLE ALL",
        "CREATE TRIGGER t_rb AFTER INSERT ON tb FOR EACH ROW SET ROLE rb",
        "GRANT INSERT ON ta TO u",
        "GRANT INSERT ON tb TO u",
        "CREATE PROCEDURE p_all() BEGIN PREPARE st FROM 'SET ROLE ALL'; EXECUTE st; END",
    ] {
        admin(&e, &root, sql).await;
    }
    let s = e.session();
    ok(&e, &s, "u", "SET ROLE NONE").await;
    ok(&e, &s, "u", "INSERT INTO ta VALUES (1)").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
    assert_eq!(can(&e, &s).await, [false, false, false, false]);
    ok(&e, &s, "u", "CALL p_all()").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
    assert_eq!(can(&e, &s).await, [false, false, false, false]);
    // A role is the definer's to set there, and root has none.
    assert_eq!(
        refused(&e, &s, "u", "INSERT INTO tb VALUES (1)").await,
        (3530, "`rb`@`%` is not granted to `root`@`%`".into())
    );
    ok(&e, &s, "u", "SET ROLE ALL").await;
    assert_eq!(can(&e, &s).await, [true, true, true, false]);
}

/// SET DEFAULT ROLE writes accounts: a read-only session refuses it with
/// 1792, as it does GRANT. (MySQL 8.4.3 itself crashes on it there.)
#[tokio::test]
async fn a_read_only_session_refuses_set_default_role() {
    let (e, root) = accounts().await;
    let s = e.session();
    ok(&e, &s, "u", "SET SESSION TRANSACTION READ ONLY").await;
    for sql in ["SET DEFAULT ROLE rb TO u", "SET  DEFAULT   ROLE NONE TO u"] {
        assert_eq!(refused(&e, &s, "u", sql).await.0, 1792, "{sql}");
    }
    // SET ROLE writes nothing and is allowed.
    ok(&e, &s, "u", "SET ROLE rb").await;
    ok(&e, &s, "u", "SET SESSION TRANSACTION READ WRITE").await;
    ok(&e, &s, "u", "SET ROLE DEFAULT").await;
    assert_eq!(current_role(&e, &s, "u").await, "NONE");
    let _ = root;
}

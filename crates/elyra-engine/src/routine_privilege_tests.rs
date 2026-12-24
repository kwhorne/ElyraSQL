//! Who may create, alter, drop and run stored procedures and functions, and
//! whose rights they run with. Every expected result is what MySQL 8.4.3 did
//! with the same statements (its administrator `root@localhost`, `root@%`
//! here), but where a comment says that ElyraSQL differs.

use super::{Engine, Identity, Privilege, QueryResult, Session, StartupAccounts};
use std::collections::HashMap;
use std::sync::Arc;

/// `root`, `ro` and `rw` are configured at startup, with a tier each; any
/// other name is a stored account, with a session of its own.
pub(super) struct Server {
    pub(super) e: Engine,
    sessions: HashMap<String, Session>,
}

fn startup_tier(name: &str) -> Option<Privilege> {
    match name {
        "root" => Some(Privilege::Admin),
        "rw" => Some(Privilege::Write),
        "ro" => Some(Privilege::Read),
        _ => None,
    }
}

impl Server {
    pub(super) async fn new(setup: &[&str]) -> Server {
        let mut server = Server::on(elyra_storage::Db::in_memory().unwrap());
        server.root(setup).await;
        server
    }

    pub(super) fn on(db: elyra_storage::Db) -> Server {
        let e = Engine::new(db);
        e.set_startup_accounts(StartupAccounts {
            configured: Arc::new(|name: &str| startup_tier(name).is_some()),
            list: StartupAccounts::listing(&["root", "ro", "rw"]),
            open: Arc::new(|| false),
            root_is_admin: false,
            tier: Arc::new(startup_tier),
        });
        Server {
            e,
            sessions: HashMap::new(),
        }
    }

    pub(super) async fn root(&mut self, statements: &[&str]) {
        for sql in statements {
            let answer = self.run("root", sql).await;
            assert!(!answer.starts_with("ERR"), "{sql}\n  -> {answer}");
        }
    }

    /// The rows of `sql`, run as `user`, or its error.
    pub(super) async fn run(&mut self, user: &str, sql: &str) -> String {
        if !self.sessions.contains_key(user) {
            let s = self.e.session();
            let instance = match startup_tier(user) {
                None => crate::users::stored_instance(&s, user).await.unwrap(),
                Some(_) => None,
            };
            s.set_identity(Identity {
                user: user.into(),
                host: "localhost".into(),
                connection_id: 1,
                configured: startup_tier(user).is_some(),
                instance,
            });
            self.sessions.insert(user.into(), s);
        }
        let s = &self.sessions[user];
        let tier = startup_tier(user).unwrap_or(Privilege::Read);
        let results = match self.e.execute_as(sql, tier, user, s).await {
            Ok(results) => results,
            Err(e) => return format!("ERR {} {e}", e.mysql_code()),
        };
        let mut out = Vec::new();
        for result in results {
            let QueryResult::Rows(mut stream) = result else {
                continue;
            };
            loop {
                let batch = match stream.next_batch(64).await {
                    Ok(batch) => batch,
                    Err(e) => return format!("ERR {} {e}", e.mysql_code()),
                };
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
        out.join("; ")
    }

    pub(super) async fn check(&mut self, cases: &[(&str, &str, &str)]) {
        for (user, sql, expected) in cases {
            let answer = self.run(user, sql).await;
            assert_eq!(answer, *expected, "{user}> {sql}");
        }
    }
}

const ACCOUNTS: &[&str] = &[
    "CREATE USER a IDENTIFIED BY 'longpassword1'",
    "CREATE USER b IDENTIFIED BY 'longpassword1'",
    "CREATE TABLE sec (id INT)",
    "INSERT INTO sec VALUES (42)",
    "CREATE TABLE own (id INT)",
    "INSERT INTO own VALUES (7)",
    "GRANT SELECT ON own TO a",
];

#[tokio::test(flavor = "multi_thread")]
async fn sql_security_decides_whose_rights_a_body_has() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE PROCEDURE p1() SELECT id, CURRENT_USER(), USER() FROM sec",
        "CREATE PROCEDURE p2() SQL SECURITY INVOKER SELECT id, CURRENT_USER() FROM sec",
        "CREATE PROCEDURE p3() SQL SECURITY INVOKER SELECT id, CURRENT_USER() FROM own",
        "CREATE FUNCTION f1() RETURNS INT READS SQL DATA RETURN (SELECT id FROM sec)",
        "CREATE FUNCTION f2() RETURNS INT READS SQL DATA SQL SECURITY INVOKER \
         RETURN (SELECT id FROM sec)",
        "GRANT EXECUTE ON *.* TO a",
    ])
    .await;
    s.check(&[
        ("a", "CALL p1()", "42 | root@% | a@localhost"),
        (
            "a",
            "CALL p2()",
            "ERR 1142 SELECT command denied to user 'a'@'localhost' for table 'sec'",
        ),
        ("a", "CALL p3()", "7 | a@%"),
        ("a", "SELECT f1()", "42"),
        (
            "a",
            "SELECT f2()",
            "ERR 1142 SELECT command denied to user 'a'@'localhost' for table 'sec'",
        ),
        ("root", "ALTER PROCEDURE p1 SQL SECURITY INVOKER", ""),
        (
            "a",
            "CALL p1()",
            "ERR 1142 SELECT command denied to user 'a'@'localhost' for table 'sec'",
        ),
        ("root", "ALTER FUNCTION f2 SQL SECURITY DEFINER", ""),
        ("a", "SELECT f2()", "42"),
        // The definer's rights end with the call.
        (
            "a",
            "SELECT id FROM sec",
            "ERR 1142 SELECT command denied to user 'a'@'localhost' for table 'sec'",
        ),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definer_needs_execute_and_has_to_exist() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE DEFINER=a PROCEDURE p() SELECT id FROM own",
        "CREATE DEFINER=nobody PROCEDURE q() SELECT 1",
        "GRANT EXECUTE ON PROCEDURE p TO b",
    ])
    .await;
    s.check(&[
        (
            "b",
            "CALL p()",
            "ERR 1370 execute command denied to user 'a'@'%' for routine 'elyra.p'",
        ),
        ("root", "GRANT EXECUTE ON PROCEDURE p TO a", ""),
        ("b", "CALL p()", "7"),
        (
            "root",
            "CALL q()",
            "ERR 1449 The user specified as a definer ('nobody'@'%') does not exist",
        ),
        (
            "b",
            "CALL q()",
            "ERR 1370 execute command denied to user 'b'@'%' for routine 'elyra.q'",
        ),
        ("root", "DROP USER a", ""),
        (
            "root",
            "SHOW WARNINGS",
            "Warning | 4005 | User 'a'@'%' is referenced as a definer account in a stored routine.",
        ),
        (
            "b",
            "CALL p()",
            "ERR 1449 The user specified as a definer ('a'@'%') does not exist",
        ),
    ])
    .await;
}

/// 1370, whether the routine is there or not, wherever it is called.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_takes_execute() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE FUNCTION f(x INT) RETURNS INT DETERMINISTIC RETURN x + 1",
        "CREATE PROCEDURE p(IN x INT) SELECT x",
        "GRANT SELECT, INSERT, UPDATE, DELETE ON own TO a",
        // Its body calls what its caller may not.
        "CREATE PROCEDURE pif() SQL SECURITY INVOKER BEGIN IF f(1) = 2 THEN SELECT 'y'; END IF; END",
        "CREATE PROCEDURE pset() SQL SECURITY INVOKER BEGIN DECLARE v INT; SET v = f(1); END",
        "CREATE PROCEDURE pcur() SQL SECURITY INVOKER BEGIN DECLARE v INT; \
         DECLARE c CURSOR FOR SELECT f(1); OPEN c; FETCH c INTO v; END",
        "CREATE PROCEDURE pprep() SQL SECURITY INVOKER BEGIN PREPARE s FROM 'SELECT f(1)'; \
         EXECUTE s; END",
        "GRANT EXECUTE ON PROCEDURE pif TO a",
        "GRANT EXECUTE ON PROCEDURE pset TO a",
        "GRANT EXECUTE ON PROCEDURE pcur TO a",
        "GRANT EXECUTE ON PROCEDURE pprep TO a",
    ])
    .await;
    let denied = |name: &str| {
        format!("ERR 1370 execute command denied to user 'a'@'%' for routine 'elyra.{name}'")
    };
    for sql in [
        "SELECT f(1)",
        "SELECT f(1, 2)",
        "SELECT elyra.f(1)",
        "SELECT (SELECT f(1))",
        "SELECT * FROM own WHERE f(id) = 2",
        "SELECT * FROM own x JOIN own y ON f(x.id) = y.id",
        "SELECT COUNT(*) FROM own GROUP BY f(id)",
        "SELECT id FROM own ORDER BY f(id)",
        "SELECT id FROM own HAVING f(id) > 0",
        "SELECT CASE WHEN id = 7 THEN 1 ELSE f(id) END FROM own",
        "SELECT * FROM (SELECT f(1) x) d",
        "SELECT 1 UNION SELECT f(1)",
        "SELECT f(1) INTO @x",
        "INSERT INTO own VALUES (f(5))",
        "INSERT INTO own SELECT f(9)",
        "REPLACE INTO own VALUES (f(1))",
        "UPDATE own SET id = f(id)",
        "DELETE FROM own WHERE f(id) = 100",
        "SET @x = f(1)",
        "DO f(1)",
        "EXPLAIN SELECT f(1)",
        "PREPARE s FROM 'SELECT f(1)'",
        "CALL pif()",
        "CALL pset()",
        "CALL pcur()",
        "CALL pprep()",
    ] {
        assert_eq!(s.run("a", sql).await, denied("f"), "{sql}");
    }
    s.check(&[
        ("a", "CALL p(1)", &denied("p")),
        ("a", "CALL p(1, 2)", &denied("p")),
        ("a", "CALL nosuch()", &denied("nosuch")),
        ("a", "SELECT nosuch(1)", &denied("nosuch")),
        ("a", "PREPARE s FROM 'CALL p(1)'", &denied("p")),
        ("a", "SET @q = 'SELECT f(1)'", ""),
        ("a", "PREPARE s FROM @q", &denied("f")),
        ("root", "GRANT EXECUTE ON FUNCTION f TO a", ""),
        ("a", "PREPARE s FROM @q", ""),
        ("a", "EXECUTE s", "2"),
        ("a", "CALL pif()", "y"),
        ("a", "CALL pcur()", ""),
        // An argument is checked too, and only then whether p may be called.
        ("root", "GRANT EXECUTE ON PROCEDURE p TO a", ""),
        ("root", "REVOKE EXECUTE ON FUNCTION f FROM a", ""),
        ("a", "EXECUTE s", &denied("f")),
        ("a", "CALL p(1)", "1"),
        ("a", "CALL p(f(1))", &denied("f")),
        (
            "root",
            "SELECT nosuch(1)",
            "ERR 1305 FUNCTION elyra.nosuch does not exist",
        ),
        (
            "root",
            "CALL nosuch()",
            "ERR 1305 PROCEDURE elyra.nosuch does not exist",
        ),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn create_alter_and_drop_take_their_privileges() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&["CREATE PROCEDURE p() SELECT 1"]).await;
    let system_user =
        "ERR 1227 Access denied; you need (at least one of) the SYSTEM_USER privilege(s) for this \
         operation";
    s.check(&[
        (
            "a",
            "CREATE PROCEDURE q() SELECT 1",
            "ERR 1044 Access denied for user 'a'@'%' to database 'elyra'",
        ),
        (
            "a",
            "CREATE FUNCTION q() RETURNS INT DETERMINISTIC RETURN 1",
            "ERR 1044 Access denied for user 'a'@'%' to database 'elyra'",
        ),
        (
            "a",
            "ALTER PROCEDURE p COMMENT 'x'",
            "ERR 1370 alter routine command denied to user 'a'@'%' for routine 'elyra.p'",
        ),
        (
            "a",
            "DROP PROCEDURE p",
            "ERR 1370 alter routine command denied to user 'a'@'%' for routine 'elyra.p'",
        ),
        (
            "a",
            "DROP PROCEDURE IF EXISTS nosuch",
            "ERR 1370 alter routine command denied to user 'a'@'%' for routine 'elyra.nosuch'",
        ),
        ("root", "GRANT ALTER ROUTINE ON PROCEDURE p TO a", ""),
        // What an administrator defined takes one.
        ("a", "ALTER PROCEDURE p COMMENT 'x'", system_user),
        ("a", "DROP PROCEDURE p", system_user),
        ("root", "GRANT CREATE ROUTINE ON *.* TO a", ""),
        ("a", "CREATE PROCEDURE q() SELECT CURRENT_USER()", ""),
        (
            "a",
            "CREATE PROCEDURE Q() SELECT 2",
            "ERR 1304 PROCEDURE Q already exists",
        ),
        (
            "a",
            "CREATE DEFINER=b PROCEDURE r() SELECT 1",
            "ERR 1227 Access denied; you need (at least one of) the SUPER or SET_ANY_DEFINER \
             privilege(s) for this operation",
        ),
        (
            "a",
            "CREATE DEFINER=a FUNCTION r() RETURNS INT DETERMINISTIC RETURN 1",
            "",
        ),
        // automatic_sp_privileges: who creates one may run and change it.
        ("a", "CALL q()", "a@%"),
        ("a", "SELECT r()", "1"),
        ("a", "ALTER PROCEDURE q COMMENT 'mine'", ""),
        (
            "root",
            "SHOW GRANTS FOR a",
            "GRANT CREATE ROUTINE ON *.* TO `a`@`%`; GRANT SELECT ON `own` TO `a`@`%`; \
             GRANT ALTER ROUTINE ON PROCEDURE `elyra`.`p` TO `a`@`%`; \
             GRANT EXECUTE, ALTER ROUTINE ON PROCEDURE `elyra`.`q` TO `a`@`%`; \
             GRANT EXECUTE, ALTER ROUTINE ON FUNCTION `elyra`.`r` TO `a`@`%`",
        ),
        ("root", "GRANT EXECUTE ON PROCEDURE q TO b", ""),
        ("a", "DROP PROCEDURE q", ""),
        ("root", "SHOW GRANTS FOR b", "GRANT USAGE ON *.* TO `b`@`%`"),
        // One of the same name is another.
        ("root", "CREATE PROCEDURE q() SELECT 1", ""),
        (
            "a",
            "CALL q()",
            "ERR 1370 execute command denied to user 'a'@'%' for routine 'elyra.q'",
        ),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn routine_privileges_are_granted_and_shown() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE PROCEDURE Pmix() SELECT 1",
        "CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 1",
        "CREATE ROLE r",
    ])
    .await;
    let illegal = "ERR 1144 Illegal GRANT/REVOKE command; please consult the manual to see which \
                   privileges can be used";
    s.check(&[
        ("root", "GRANT EXECUTE, ALTER ROUTINE, CREATE ROUTINE ON *.* TO a", ""),
        (
            "root",
            "SHOW GRANTS FOR a",
            "GRANT EXECUTE, CREATE ROUTINE, ALTER ROUTINE ON *.* TO `a`@`%`; \
             GRANT SELECT ON `own` TO `a`@`%`",
        ),
        ("root", "REVOKE EXECUTE, CREATE ROUTINE, ALTER ROUTINE ON *.* FROM a", ""),
        ("root", "GRANT ALL ON PROCEDURE `elyra`.`Pmix` TO b WITH GRANT OPTION", ""),
        ("root", "GRANT USAGE ON FUNCTION elyra.f TO b WITH GRANT OPTION", ""),
        (
            "root",
            "SHOW GRANTS FOR b",
            "GRANT USAGE ON *.* TO `b`@`%`; \
             GRANT EXECUTE, ALTER ROUTINE ON PROCEDURE `elyra`.`pmix` TO `b`@`%` WITH GRANT OPTION; \
             GRANT USAGE ON FUNCTION `elyra`.`f` TO `b`@`%` WITH GRANT OPTION",
        ),
        // Who holds it with GRANT OPTION may pass on what it holds.
        ("b", "GRANT EXECUTE ON PROCEDURE pmix TO a", ""),
        ("a", "CALL pmix()", "1"),
        (
            "a",
            "GRANT EXECUTE ON PROCEDURE pmix TO b",
            "ERR 1370 grant command denied to user 'a'@'%' for routine 'elyra.pmix'",
        ),
        (
            "b",
            "GRANT EXECUTE ON FUNCTION f TO a",
            "ERR 1370 execute command denied to user 'b'@'%' for routine 'elyra.f'",
        ),
        ("root", "RENAME USER a TO c", ""),
        ("c", "CALL pmix()", "1"),
        ("root", "RENAME USER c TO a", ""),
        ("root", "REVOKE EXECUTE ON PROCEDURE pmix FROM a", ""),
        (
            "root",
            "REVOKE EXECUTE ON PROCEDURE pmix FROM a",
            "ERR 1403 There is no such grant defined for user 'a' on host '%' on routine 'pmix'",
        ),
        ("root", "GRANT SELECT ON PROCEDURE pmix TO a", illegal),
        ("root", "GRANT CREATE ROUTINE ON PROCEDURE pmix TO a", illegal),
        ("root", "GRANT EXECUTE ON own TO a", illegal),
        ("root", "GRANT EXECUTE ON FUNCTION elyra.* TO a", illegal),
        (
            "root",
            "GRANT EXECUTE ON FUNCTION pmix TO a",
            "ERR 1305 FUNCTION pmix does not exist",
        ),
        (
            "root",
            "GRANT EXECUTE ON PROCEDURE other.pmix TO a",
            "ERR 1305 PROCEDURE pmix does not exist",
        ),
        (
            "root",
            "GRANT EXECUTE ON PROCEDURE pmix TO nosuch",
            "ERR 1410 You are not allowed to create a user with GRANT",
        ),
    ])
    .await;
    // Through a role, once the renamed account has logged in again.
    s.sessions.remove("a");
    s.check(&[
        ("root", "GRANT EXECUTE ON FUNCTION f TO r", ""),
        ("root", "GRANT r TO a", ""),
        ("a", "SET ROLE r", ""),
        ("a", "SELECT f()", "1"),
        ("a", "SET ROLE NONE", ""),
        (
            "a",
            "SELECT f()",
            "ERR 1370 execute command denied to user 'a'@'%' for routine 'elyra.f'",
        ),
        // The grants go with the account.
        ("root", "DROP USER b", ""),
        ("root", "CREATE USER b IDENTIFIED BY 'longpassword1'", ""),
        ("root", "SHOW GRANTS FOR b", "GRANT USAGE ON *.* TO `b`@`%`"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_routine_is_shown_to_who_has_a_privilege_on_it() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&["CREATE PROCEDURE p() SELECT 'secret'"]).await;
    const LISTED: &str =
        "SELECT ROUTINE_NAME, ROUTINE_DEFINITION, DEFINER FROM information_schema.routines";
    const MODE: &str = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,\
                        ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";
    let shown = |text: &str| {
        format!("p | {MODE} | {text} | utf8mb4 | utf8mb4_0900_ai_ci | utf8mb4_0900_ai_ci")
    };
    s.check(&[
        ("a", LISTED, ""),
        ("a", "SHOW PROCEDURE STATUS", ""),
        (
            "a",
            "SHOW CREATE PROCEDURE p",
            "ERR 1305 PROCEDURE p does not exist",
        ),
        ("root", "GRANT EXECUTE ON PROCEDURE p TO a", ""),
        ("a", LISTED, "p | NULL | root@%"),
        ("a", "SHOW CREATE PROCEDURE p", &shown("NULL")),
        (
            "root",
            "SHOW CREATE PROCEDURE p",
            &shown("CREATE DEFINER=`root`@`%` PROCEDURE `p`()\nSELECT 'secret'"),
        ),
        // Its definer sees all of it.
        ("root", "DROP PROCEDURE p", ""),
        ("root", "CREATE DEFINER=a PROCEDURE p() SELECT 'secret'", ""),
        ("a", LISTED, "p | SELECT 'secret' | a@%"),
        ("b", LISTED, ""),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn alter_changes_the_characteristics_it_names() {
    let mut s = Server::new(&[
        "CREATE PROCEDURE p() DETERMINISTIC READS SQL DATA COMMENT 'one' SELECT 1",
        "CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 1",
    ])
    .await;
    const P: &str = "SELECT SQL_DATA_ACCESS, SECURITY_TYPE, ROUTINE_COMMENT, IS_DETERMINISTIC \
                     FROM information_schema.routines WHERE ROUTINE_NAME = 'p'";
    let syntax = |near: &str| {
        format!(
            "ERR 1064 You have an error in your SQL syntax; check the manual that corresponds to \
             your MySQL server version for the right syntax to use near '{near}' at line 1"
        )
    };
    s.check(&[
        ("root", P, "READS SQL DATA | DEFINER | one | YES"),
        ("root", "ALTER PROCEDURE p", ""),
        (
            "root",
            "ALTER PROCEDURE p COMMENT 'it''s' COMMENT 'two' NO SQL",
            "",
        ),
        ("root", P, "NO SQL | DEFINER | two | YES"),
        (
            "root",
            "ALTER  PROCEDURE elyra.`P` SQL SECURITY INVOKER LANGUAGE SQL",
            "",
        ),
        ("root", P, "NO SQL | INVOKER | two | YES"),
        // MySQL leaves the comment as it is.
        ("root", "ALTER PROCEDURE p COMMENT '' CONTAINS SQL", ""),
        ("root", P, "CONTAINS SQL | INVOKER | two | YES"),
        (
            "root",
            "ALTER PROCEDURE p DETERMINISTIC",
            &syntax("DETERMINISTIC"),
        ),
        (
            "root",
            "ALTER PROCEDURE IF EXISTS p",
            &syntax("IF EXISTS p"),
        ),
        ("root", "ALTER PROCEDURE p SQL SECURITY", &syntax("")),
        ("root", "ALTER PROCEDURE p FOO", &syntax("FOO")),
        (
            "root",
            "ALTER PROCEDURE p LANGUAGE foo",
            "ERR 6004 Altering the language of an existing routine is not possible.",
        ),
        ("root", P, "CONTAINS SQL | INVOKER | two | YES"),
        ("root", "CALL p()", "1"),
        ("root", "ALTER FUNCTION f MODIFIES SQL DATA COMMENT 'f'", ""),
        (
            "root",
            "SELECT SQL_DATA_ACCESS, ROUTINE_COMMENT FROM information_schema.routines \
             WHERE ROUTINE_NAME = 'f'",
            "MODIFIES SQL DATA | f",
        ),
        ("root", "SELECT f()", "1"),
    ])
    .await;
}

/// The database is the current one, whatever it is called.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_routine_is_named_with_the_current_database() {
    let mut s = Server::new(&[
        "CREATE PROCEDURE p(x INT) SELECT x",
        "CREATE FUNCTION f(x INT) RETURNS INT DETERMINISTIC RETURN x",
    ])
    .await;
    s.run("root", "SELECT 1").await;
    s.sessions["root"].set_database("shop");
    s.check(&[
        ("root", "SELECT shop.f(1), f(2)", "1 | 2"),
        (
            "root",
            "ALTER FUNCTION n COMMENT 'x'",
            "ERR 1305 FUNCTION shop.n does not exist",
        ),
        (
            "root",
            "ALTER PROCEDURE n",
            "ERR 1305 PROCEDURE shop.n does not exist",
        ),
        (
            "root",
            "DROP FUNCTION n",
            "ERR 1305 FUNCTION shop.n does not exist",
        ),
        (
            "root",
            "DROP PROCEDURE n",
            "ERR 1305 PROCEDURE shop.n does not exist",
        ),
        (
            "root",
            "CALL n()",
            "ERR 1305 PROCEDURE shop.n does not exist",
        ),
        (
            "root",
            "SELECT n()",
            "ERR 1305 FUNCTION shop.n does not exist",
        ),
        (
            "root",
            "ALTER FUNCTION nodb.f",
            "ERR 1305 FUNCTION nodb.f does not exist",
        ),
        (
            "root",
            "SELECT nodb.f(1)",
            "ERR 1305 FUNCTION nodb.f does not exist",
        ),
        (
            "root",
            "SHOW CREATE FUNCTION nodb.f",
            "ERR 1305 FUNCTION f does not exist",
        ),
        (
            "root",
            "SELECT f()",
            "ERR 1318 Incorrect number of arguments for FUNCTION shop.f; expected 1, got 0",
        ),
        (
            "root",
            "CALL p()",
            "ERR 1318 Incorrect number of arguments for PROCEDURE shop.p; expected 1, got 0",
        ),
    ])
    .await;
}

/// A view calls its functions as whoever it runs as; an INVOKER function in
/// it runs as that account too.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_calls_functions_as_whom_it_runs_as() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE FUNCTION fi() RETURNS VARCHAR(80) DETERMINISTIC SQL SECURITY INVOKER \
         RETURN CURRENT_USER()",
        "CREATE SQL SECURITY INVOKER VIEW vi AS SELECT fi() f, CURRENT_USER() c FROM own",
        "CREATE DEFINER=b VIEW vd AS SELECT * FROM vi",
        "CREATE DEFINER=b VIEW ve AS SELECT fi() f, CURRENT_USER() c FROM own",
        "GRANT SELECT ON vi TO a",
        "GRANT SELECT ON vd TO a",
        "GRANT SELECT ON ve TO a",
        "GRANT SELECT ON vi TO b",
        "GRANT SELECT ON own TO b",
    ])
    .await;
    let lacks = |view: &str| {
        format!(
            "ERR 1356 View 'elyra.{view}' references invalid table(s) or column(s) or function(s) \
             or definer/invoker of view lack rights to use them"
        )
    };
    s.check(&[
        ("a", "SELECT * FROM vi", &lacks("vi")),
        ("a", "SELECT * FROM ve", &lacks("ve")),
        ("root", "GRANT EXECUTE ON FUNCTION fi TO b", ""),
        ("a", "SELECT * FROM vi", &lacks("vi")),
        ("a", "SELECT * FROM ve", "b@% | b@%"),
        ("a", "SELECT * FROM vd", "b@% | b@%"),
        ("root", "SELECT * FROM vi", "root@% | root@%"),
        ("root", "SELECT fi(), f, c FROM vd", "root@% | b@% | b@%"),
        ("root", "SELECT COUNT(*) FROM ve WHERE f = 'b@%'", "1"),
        (
            "a",
            "WITH q AS (SELECT * FROM vd) SELECT f FROM q UNION SELECT c FROM ve",
            "b@%",
        ),
    ])
    .await;
}

/// An account configured at startup with a tier needs no EXECUTE, which
/// nobody could grant it, and does no more through a definer's rights than
/// its tier allows. (MySQL has no such accounts.)
#[tokio::test(flavor = "multi_thread")]
async fn a_startup_account_keeps_to_its_tier() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE PROCEDURE rd() SELECT id, CURRENT_USER() FROM sec",
        "CREATE PROCEDURE wr() INSERT INTO own VALUES (1)",
        "CREATE PROCEDURE ddl() CREATE TABLE made (a INT)",
        "CREATE PROCEDURE usr() CREATE USER evil IDENTIFIED BY 'longpassword1'",
        "CREATE PROCEDURE dflt() SET DEFAULT ROLE NONE TO a",
        "CREATE PROCEDURE prep() BEGIN PREPARE s FROM 'INSERT INTO own VALUES (3)'; EXECUTE s; END",
        "CREATE FUNCTION fw() RETURNS INT BEGIN INSERT INTO own VALUES (4); RETURN 1; END",
        "CREATE DEFINER=ro PROCEDURE byro() INSERT INTO own VALUES (9)",
    ])
    .await;
    for (user, sql, allowed) in [
        ("ro", "CALL rd()", true),
        ("ro", "CALL wr()", false),
        ("ro", "CALL ddl()", false),
        ("ro", "CALL usr()", false),
        ("ro", "CALL dflt()", false),
        ("ro", "CALL prep()", false),
        ("ro", "SELECT fw()", false),
        ("ro", "CREATE PROCEDURE x() SELECT 1", false),
        ("ro", "DROP PROCEDURE rd", false),
        ("ro", "ALTER PROCEDURE rd COMMENT 'x'", false),
        ("rw", "CALL ddl()", false),
        ("rw", "CALL usr()", false),
        ("rw", "ALTER PROCEDURE rd SQL SECURITY INVOKER", false),
        // The definer's tier holds for whoever calls it.
        ("root", "CALL byro()", false),
        ("root", "SELECT id FROM own", true),
    ] {
        let answer = s.run(user, sql).await;
        assert_eq!(
            !answer.starts_with("ERR"),
            allowed,
            "{user}> {sql}: {answer}"
        );
        if sql == "SELECT id FROM own" {
            assert_eq!(answer, "7");
        }
    }
    s.check(&[
        ("rw", "CALL wr()", ""),
        ("rw", "SELECT fw()", "1"),
        ("root", "SELECT id FROM own", "7; 1; 4"),
    ])
    .await;

    // An embedded session, or the MCP server's, given a tier alone.
    let session = s.e.session();
    for (sql, allowed) in [
        ("CALL rd()", true),
        ("CALL wr()", false),
        ("SELECT fw()", false),
        ("CALL ddl()", false),
    ] {
        let ran = s.e.execute(sql, Privilege::Read, &session).await;
        let ran = match ran.map(|mut results| results.pop()) {
            Ok(Some(QueryResult::Rows(mut rows))) => rows.next_batch(8).await.is_ok(),
            other => other.is_ok(),
        };
        assert_eq!(ran, allowed, "{sql}");
    }
}

/// A materialized view is refreshed with the server's rights, for whoever
/// reads it: a function it calls does not get them.
#[tokio::test(flavor = "multi_thread")]
async fn a_materialized_view_gives_a_function_no_rights() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE DEFINER=b FUNCTION f() RETURNS INT DETERMINISTIC SQL SECURITY INVOKER \
         RETURN (SELECT MAX(id) FROM sec)",
        "GRANT EXECUTE ON *.* TO b",
    ])
    .await;
    let answer = s
        .run(
            "root",
            "CREATE MATERIALIZED VIEW m AS SELECT id, f() x FROM own",
        )
        .await;
    assert!(answer.starts_with("ERR"), "{answer}");
}

/// A routine from before definers were recorded: every account may call it,
/// it runs with its caller's rights, and it says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_routine_from_before_keeps_running_as_its_caller() {
    let mut s = Server::new(ACCOUNTS).await;
    s.root(&[
        "CREATE PROCEDURE p() SELECT id, CURRENT_USER() FROM own",
        "CREATE PROCEDURE q() SELECT id FROM sec",
        "CREATE PROCEDURE bare() SELECT 5",
        "CREATE FUNCTION f() RETURNS INT DETERMINISTIC RETURN (SELECT MAX(id) FROM own)",
    ])
    .await;
    // As 1.13.41 stored them: name, definition, time and sql_mode. `bare` is
    // older still, and has none of it.
    let root = &s.sessions["root"];
    for key in [
        crate::catalog::procsrc_key("p"),
        crate::catalog::procsrc_key("q"),
        crate::catalog::func_key("f"),
    ] {
        let now =
            crate::catalog::ProcSource::decode(&root.get(key.clone()).await.unwrap().unwrap())
                .unwrap();
        let then = bincode::serialize(&(now.name, now.definition, now.created, now.sql_mode));
        root.commit_write(vec![(key, then.unwrap())], vec![])
            .await
            .unwrap();
    }
    root.commit_write(vec![], vec![crate::catalog::procsrc_key("bare")])
        .await
        .unwrap();
    const LISTED: &str = "SELECT ROUTINE_NAME, SECURITY_TYPE, DEFINER, ROUTINE_COMMENT \
                          FROM information_schema.routines WHERE ROUTINE_NAME IN ('p', 'f')";
    s.check(&[
        ("a", "CALL p()", "7 | root@%"),
        ("a", "CALL bare()", "5"),
        ("a", "SELECT f()", "7"),
        (
            "a",
            "CALL q()",
            "ERR 1142 SELECT command denied to user 'a'@'localhost' for table 'sec'",
        ),
        ("ro", "CALL q()", "42"),
        (
            "a",
            LISTED,
            "f | INVOKER | root@% | ; p | INVOKER | root@% | ",
        ),
        // A comment leaves it so.
        ("root", "ALTER PROCEDURE p COMMENT 'c'", ""),
        ("root", "ALTER PROCEDURE bare COMMENT 'c'", ""),
        (
            "a",
            LISTED,
            "f | INVOKER | root@% | ; p | INVOKER | root@% | c",
        ),
        ("a", "CALL p()", "7 | root@%"),
        ("a", "CALL bare()", "5"),
        // Saying how it runs makes it one like any other.
        ("root", "ALTER PROCEDURE p SQL SECURITY INVOKER", ""),
        (
            "a",
            "CALL p()",
            "ERR 1370 execute command denied to user 'a'@'%' for routine 'elyra.p'",
        ),
        ("root", "GRANT EXECUTE ON PROCEDURE p TO a", ""),
        ("a", "CALL p()", "7 | a@%"),
    ])
    .await;
}

/// MySQL has no `CREATE OR REPLACE` of a routine or a trigger.
#[tokio::test]
async fn create_or_replace_is_refused() {
    let mut server =
        Server::new(&["CREATE TABLE t (a INT)", "CREATE PROCEDURE p() SELECT 1"]).await;
    for sql in [
        "CREATE OR REPLACE PROCEDURE p() SELECT 2",
        "CREATE  OR  REPLACE  PROCEDURE q() SELECT 2",
        "CREATE OR REPLACE FUNCTION f() RETURNS INT DETERMINISTIC RETURN 1",
        "CREATE OR REPLACE TRIGGER g BEFORE INSERT ON t FOR EACH ROW SET NEW.a = 1",
    ] {
        let answer = server.run("root", sql).await;
        assert!(answer.starts_with("ERR 1064 "), "{sql}\n  -> {answer}");
    }
    server.check(&[("root", "CALL p()", "1")]).await;
}

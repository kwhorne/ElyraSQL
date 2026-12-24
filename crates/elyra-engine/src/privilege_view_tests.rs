//! `information_schema.USER_PRIVILEGES`, `SCHEMA_PRIVILEGES`,
//! `TABLE_PRIVILEGES` and `COLUMN_PRIVILEGES`, and what `mysql.user` and `SHOW
//! CREATE USER` say of accounts configured at startup. What each account sees
//! is what MySQL 8.4.3 showed an account with the same grants (its database
//! `elyra`), but where a comment says that ElyraSQL differs.

use super::routine_privilege_tests::Server;
use super::{Engine, Identity, Privilege, QueryResult, Session, StartupAccounts};

const SETUP: &[&str] = &[
    "CREATE TABLE p1 (id INT PRIMARY KEY, secret INT)",
    "CREATE TABLE p2 (id INT PRIMARY KEY, v INT)",
    "CREATE USER a IDENTIFIED BY 'longpassword1', b IDENTIFIED BY 'longpassword1', \
     'b'@'localhost' IDENTIFIED BY 'longpassword1', c IDENTIFIED BY 'longpassword1', \
     reader IDENTIFIED BY 'longpassword1', member IDENTIFIED BY 'longpassword1', \
     granter IDENTIFIED BY 'longpassword1', 'o''q'@'10.0.0.0/8' IDENTIFIED BY 'longpassword1'",
    "CREATE ROLE rr, rt",
    "GRANT SELECT, INSERT ON p1 TO a",
    "GRANT SELECT (id, v), SELECT ON p2 TO a",
    "GRANT SELECT (id) ON p1 TO 'b'@'localhost'",
    "GRANT INSERT, DELETE, CREATE ROUTINE ON *.* TO c",
    "GRANT SELECT ON *.* TO reader, rr",
    "GRANT rr TO member",
    "GRANT GRANT OPTION ON *.* TO granter",
    "GRANT GRANT OPTION ON p2 TO rt",
];

const USERS: &str = "SELECT grantee, privilege_type, is_grantable FROM \
                     information_schema.user_privileges ORDER BY 1, 2";
const TABLES: &str = "SELECT * FROM information_schema.table_privileges ORDER BY 1, 4, 5";
const COLUMNS: &str = "SELECT * FROM information_schema.column_privileges ORDER BY 1, 4, 5";
const GRANTEES: &str = "SELECT COUNT(DISTINCT grantee) FROM information_schema.user_privileges";

#[tokio::test(flavor = "multi_thread")]
async fn one_row_for_each_privilege() {
    let mut s = Server::new(SETUP).await;
    s.check(&[
        (
            "root",
            "SELECT * FROM information_schema.user_privileges WHERE grantee NOT LIKE '\\'r%' \
             ORDER BY grantee, privilege_type",
            "'a'@'%' | def | USAGE | NO; 'b'@'%' | def | USAGE | NO; \
             'b'@'localhost' | def | USAGE | NO; 'c'@'%' | def | CREATE ROUTINE | NO; \
             'c'@'%' | def | DELETE | NO; 'c'@'%' | def | INSERT | NO; \
             'granter'@'%' | def | USAGE | YES; 'member'@'%' | def | USAGE | NO; \
             'o'q'@'10.0.0.0/8' | def | USAGE | NO",
        ),
        // A role is an account here too.
        (
            "root",
            "SELECT * FROM information_schema.user_privileges WHERE grantee LIKE '\\'rr%'",
            "'rr'@'%' | def | SELECT | NO",
        ),
        (
            "root",
            TABLES,
            "'a'@'%' | def | elyra | p1 | INSERT | NO; 'a'@'%' | def | elyra | p1 | SELECT | NO; \
             'a'@'%' | def | elyra | p2 | SELECT | NO; 'rt'@'%' | def | elyra | p2 | USAGE | YES",
        ),
        (
            "root",
            COLUMNS,
            "'a'@'%' | def | elyra | p2 | id | SELECT | NO; \
             'a'@'%' | def | elyra | p2 | v | SELECT | NO; \
             'b'@'localhost' | def | elyra | p1 | id | SELECT | NO",
        ),
        // ElyraSQL has no grants on a database alone: `ON elyra.*` is one on
        // everything, and listed there.
        ("root", "GRANT UPDATE ON elyra.* TO b", ""),
        (
            "root",
            "SELECT * FROM information_schema.schema_privileges",
            "",
        ),
        (
            "root",
            "SELECT privilege_type FROM information_schema.user_privileges WHERE grantee = \
             '\\'b\\'@\\'%\\''",
            "UPDATE",
        ),
    ])
    .await;
}

/// The rule that matters: an account that may not read the `mysql` schema sees
/// its own rows, whichever way it asks.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_sees_its_own_rows() {
    let mut s = Server::new(SETUP).await;
    s.root(&[
        "CREATE VIEW everyone AS SELECT * FROM information_schema.user_privileges",
        "CREATE SQL SECURITY INVOKER VIEW everyone_i AS SELECT * FROM everyone",
        "CREATE TABLE sink (g VARCHAR(300))",
        "GRANT SELECT ON everyone TO a",
        "GRANT SELECT ON everyone_i TO a",
        "GRANT SELECT, INSERT ON sink TO a",
        "CREATE PROCEDURE pd() SELECT COUNT(DISTINCT grantee) FROM information_schema.user_privileges",
        "CREATE PROCEDURE pi() SQL SECURITY INVOKER SELECT DISTINCT grantee FROM \
         information_schema.user_privileges",
        "GRANT EXECUTE ON PROCEDURE pd TO a",
        "GRANT EXECUTE ON PROCEDURE pi TO a",
    ])
    .await;
    s.check(&[
        ("a", USERS, "'a'@'%' | USAGE | NO"),
        (
            "a",
            "SELECT DISTINCT grantee FROM information_schema.table_privileges",
            "'a'@'%'",
        ),
        (
            "a",
            "SELECT DISTINCT grantee FROM information_schema.column_privileges",
            "'a'@'%'",
        ),
        // Its host counts: not `'b'@'localhost'`'s column.
        ("b", USERS, "'b'@'%' | USAGE | NO"),
        ("b", COLUMNS, ""),
        (
            "a",
            "SELECT COUNT(*) FROM information_schema.user_privileges WHERE grantee LIKE '%root%'",
            "0",
        ),
        (
            "a",
            "SELECT grantee FROM information_schema.user_privileges UNION SELECT grantee FROM \
             information_schema.table_privileges",
            "'a'@'%'",
        ),
        (
            "a",
            "SELECT DISTINCT x.grantee, y.grantee FROM information_schema.user_privileges x JOIN \
             information_schema.user_privileges y",
            "'a'@'%' | 'a'@'%'",
        ),
        (
            "a",
            "SELECT EXISTS (SELECT 1 FROM information_schema.user_privileges WHERE grantee \
             LIKE '%root%')",
            "0",
        ),
        (
            "a",
            "INSERT INTO sink SELECT grantee FROM information_schema.user_privileges",
            "",
        ),
        ("a", "SELECT * FROM sink", "'a'@'%'"),
        // A view shows its reader's, whoever defined it, and a procedure its
        // definer's.
        ("a", "SELECT COUNT(DISTINCT grantee) FROM everyone", "1"),
        ("a", "SELECT COUNT(DISTINCT grantee) FROM everyone_i", "1"),
        ("a", "CALL pd()", "13"),
        ("a", "CALL pi()", "'a'@'%'"),
        // What does not read the `mysql` schema: other global privileges, and
        // GRANT OPTION.
        ("c", GRANTEES, "1"),
        ("granter", GRANTEES, "1"),
        // What does: a global SELECT, a role's while it is active, and an
        // account configured at startup.
        ("reader", GRANTEES, "13"),
        ("ro", GRANTEES, "13"),
        ("member", GRANTEES, "13"),
        ("member", "SET ROLE NONE", ""),
        ("member", USERS, "'member'@'%' | USAGE | NO"),
        // At once.
        ("root", "REVOKE SELECT ON *.* FROM reader", ""),
        ("reader", USERS, "'reader'@'%' | USAGE | NO"),
        // One dropped sees nothing, nor the one created again by its name.
        ("root", "DROP USER reader", ""),
        (
            "root",
            "CREATE USER reader IDENTIFIED BY 'longpassword1'",
            "",
        ),
        ("reader", USERS, ""),
        // What it stored would be read by others.
        (
            "root",
            "CREATE MATERIALIZED VIEW m AS SELECT * FROM information_schema.user_privileges",
            "ERR 1235 unsupported: information_schema.USER_PRIVILEGES in a materialized view",
        ),
    ])
    .await;
}

/// The views and SHOW GRANTS list the same privileges, for every account.
#[tokio::test(flavor = "multi_thread")]
async fn the_views_agree_with_show_grants() {
    let mut s = Server::new(SETUP).await;
    s.root(&[
        "CREATE USER most IDENTIFIED BY 'longpassword1', all_of_it IDENTIFIED BY 'longpassword1'",
        "GRANT ALL ON *.* TO most, all_of_it",
        "REVOKE DROP, GRANT OPTION ON *.* FROM most",
    ])
    .await;
    let all = "SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, ALTER, INDEX, TRUNCATE, REFERENCES, \
               EXECUTE, CREATE ROUTINE, ALTER ROUTINE, GRANT OPTION";
    for account in [
        "a",
        "b",
        "b@localhost",
        "c",
        "reader",
        "member",
        "granter",
        "rr",
        "rt",
        "most",
        "all_of_it",
        "root",
        "ro",
        "rw",
    ] {
        let shown = s.run("root", &format!("SHOW GRANTS FOR {account}")).await;
        let global = shown.split("; ").next().unwrap_or_default().to_string();
        let (privileges, _) = global["GRANT ".len()..].split_once(" ON *.* TO ").unwrap();
        let mut from_grants: Vec<&str> = match privileges {
            "ALL PRIVILEGES" => all,
            listed => listed,
        }
        .split(", ")
        .collect();
        let grantable = from_grants.contains(&"GRANT OPTION");
        from_grants.retain(|privilege| *privilege != "GRANT OPTION");
        if from_grants.is_empty() {
            from_grants.push("USAGE");
        }
        from_grants.sort_unstable();
        let (name, host) = account.split_once('@').unwrap_or((account, "%"));
        let of = |view: &str, columns: &str| {
            format!(
                "SELECT {columns} FROM information_schema.{view} WHERE grantee = \
                 '\\'{name}\\'@\\'{host}\\'' ORDER BY 1"
            )
        };
        let rows = s
            .run(
                "root",
                &of("user_privileges", "privilege_type, is_grantable"),
            )
            .await;
        let expected: Vec<String> = from_grants
            .iter()
            .map(|p| format!("{p} | {}", if grantable { "YES" } else { "NO" }))
            .collect();
        assert_eq!(rows, expected.join("; "), "{account}: {shown}");
        // And mysql.user.
        let user = s
            .run(
                "root",
                &format!(
                    "SELECT Select_priv, Insert_priv, Update_priv, Delete_priv, Create_priv, \
                     Drop_priv, Super_priv FROM mysql.user WHERE User = '{name}' AND Host = '{host}'"
                ),
            )
            .await;
        let flags: Vec<&str> = ["SELECT", "INSERT", "UPDATE", "DELETE", "CREATE", "DROP"]
            .iter()
            .map(|p| from_grants.contains(p))
            .chain([grantable])
            .map(|on| if on { "Y" } else { "N" })
            .collect();
        assert_eq!(user, flags.join(" | "), "{account}: {shown}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_views_are_described_as_in_mysql() {
    let mut s = Server::new(SETUP).await;
    let about = "SELECT table_name, column_name, column_type, is_nullable, column_default, \
                 character_maximum_length, character_octet_length FROM information_schema.columns \
                 WHERE table_schema = 'information_schema' AND table_name = ";
    s.check(&[
        (
            "a",
            &format!("{about}'COLUMN_PRIVILEGES' ORDER BY ordinal_position"),
            "COLUMN_PRIVILEGES | GRANTEE | varchar(292) | NO |  | 97 | 292; \
             COLUMN_PRIVILEGES | TABLE_CATALOG | varchar(512) | NO |  | 170 | 512; \
             COLUMN_PRIVILEGES | TABLE_SCHEMA | varchar(64) | NO |  | 21 | 64; \
             COLUMN_PRIVILEGES | TABLE_NAME | varchar(64) | NO |  | 21 | 64; \
             COLUMN_PRIVILEGES | COLUMN_NAME | varchar(64) | NO |  | 21 | 64; \
             COLUMN_PRIVILEGES | PRIVILEGE_TYPE | varchar(64) | NO |  | 21 | 64; \
             COLUMN_PRIVILEGES | IS_GRANTABLE | varchar(3) | NO |  | 1 | 3",
        ),
        (
            "a",
            "SELECT GROUP_CONCAT(column_name ORDER BY ordinal_position) FROM \
             information_schema.columns WHERE table_schema = 'information_schema' AND table_name \
             IN ('USER_PRIVILEGES', 'SCHEMA_PRIVILEGES', 'TABLE_PRIVILEGES') GROUP BY table_name \
             ORDER BY table_name",
            "GRANTEE,TABLE_CATALOG,TABLE_SCHEMA,PRIVILEGE_TYPE,IS_GRANTABLE; \
             GRANTEE,TABLE_CATALOG,TABLE_SCHEMA,TABLE_NAME,PRIVILEGE_TYPE,IS_GRANTABLE; \
             GRANTEE,TABLE_CATALOG,PRIVILEGE_TYPE,IS_GRANTABLE",
        ),
        (
            "a",
            "SELECT table_name, table_type, engine, table_collation FROM information_schema.tables \
             WHERE table_schema = 'information_schema' AND table_name LIKE '%PRIVILEGES' ORDER BY 1",
            "COLUMN_PRIVILEGES | SYSTEM VIEW | NULL | NULL; \
             SCHEMA_PRIVILEGES | SYSTEM VIEW | NULL | NULL; \
             TABLE_PRIVILEGES | SYSTEM VIEW | NULL | NULL; \
             USER_PRIVILEGES | SYSTEM VIEW | NULL | NULL",
        ),
    ])
    .await;
}

/// `mysql.user` lists the accounts there are: it always listed `root`, and no
/// other account configured at startup.
#[tokio::test(flavor = "multi_thread")]
async fn startup_accounts_are_listed_and_shown() {
    let mut s = Server::new(&["CREATE USER a IDENTIFIED BY 'longpassword1'"]).await;
    let secret = |name: &str| {
        format!(
            "CREATE USER `{name}`@`%` IDENTIFIED WITH 'mysql_native_password' AS <secret> \
             REQUIRE NONE PASSWORD EXPIRE DEFAULT ACCOUNT UNLOCK PASSWORD HISTORY DEFAULT \
             PASSWORD REUSE INTERVAL DEFAULT PASSWORD REQUIRE CURRENT DEFAULT"
        )
    };
    s.check(&[
        (
            "root",
            "SELECT User, Host, Select_priv, Insert_priv, Create_priv, Super_priv, \
             authentication_string FROM mysql.user",
            "a | % | N | N | N | N | ; ro | % | Y | N | N | N | ; root | % | Y | Y | Y | Y | ; \
             rw | % | Y | Y | N | N | ",
        ),
        ("root", "SHOW CREATE USER CURRENT_USER()", &secret("root")),
        ("root", "SHOW CREATE USER rw", &secret("rw")),
        ("ro", "SHOW CREATE USER CURRENT_USER", &secret("ro")),
        (
            "root",
            "SHOW CREATE USER 'root'@'localhost'",
            "ERR 1396 Operation SHOW CREATE USER failed for 'root'@'localhost'",
        ),
        (
            "root",
            "SHOW GRANTS FOR 'root'@'localhost'",
            "ERR 1141 There is no such grant defined for user 'root' on host 'localhost'",
        ),
        (
            "a",
            "SHOW CREATE USER root",
            "ERR 1044 Access denied for user 'a'@'%' to database 'mysql'",
        ),
    ])
    .await;
}

/// The first column of the rows of `sql`.
async fn names(e: &Engine, s: &Session, user: &str, sql: &str) -> elyra_core::Result<String> {
    let result = e.execute_as(sql, Privilege::Admin, user, s).await?.pop();
    let mut out = Vec::new();
    if let Some(QueryResult::Rows(mut stream)) = result {
        loop {
            let batch = stream.next_batch(64).await?;
            if batch.is_empty() {
                break;
            }
            out.extend(batch.iter().filter_map(|row| row[0].to_wire_string()));
        }
    }
    Ok(out.join(" "))
}

/// A server without accounts takes a login by any name. It lists `root`, its
/// own administrator, and the name that asks, until it has an account.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_accounts() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let open = std::sync::Arc::new(AtomicBool::new(true));
    let now = open.clone();
    e.set_startup_accounts(StartupAccounts {
        configured: std::sync::Arc::new(|_: &str| false),
        list: StartupAccounts::listing(&[]),
        open: std::sync::Arc::new(move || now.load(Ordering::Relaxed)),
        root_is_admin: true,
        tier: std::sync::Arc::new(|_| None),
    });
    let s = e.session();
    s.set_identity(Identity {
        user: "joe".into(),
        host: "localhost".into(),
        connection_id: 1,
        configured: true,
        instance: None,
    });
    let users = "SELECT User FROM mysql.user";
    let grantees = "SELECT DISTINCT grantee FROM information_schema.user_privileges";
    assert_eq!(names(&e, &s, "joe", users).await.unwrap(), "joe root");
    assert_eq!(
        names(&e, &s, "joe", grantees).await.unwrap(),
        "'joe'@'%' 'root'@'%'"
    );
    for sql in ["SHOW CREATE USER CURRENT_USER()", "SHOW CREATE USER root"] {
        let shown = names(&e, &s, "joe", sql).await.unwrap();
        assert!(!shown.contains(" AS "), "{sql}: {shown}");
    }
    for (name, sql) in [("root", "SHOW GRANTS FOR root"), ("joe", "SHOW GRANTS")] {
        assert_eq!(
            names(&e, &s, "joe", sql).await.unwrap(),
            format!("GRANT ALL PRIVILEGES ON *.* TO `{name}`@`%`")
        );
    }
    assert!(names(&e, &s, "joe", "SHOW GRANTS FOR other").await.is_err());

    let create = "CREATE USER first IDENTIFIED BY 'longpassword1'";
    names(&e, &s, "joe", create).await.unwrap();
    open.store(false, Ordering::Relaxed);
    // Neither can log in now; the open session is still what it was.
    assert_eq!(names(&e, &s, "joe", users).await.unwrap(), "first");
    let error = names(&e, &s, "joe", "SHOW CREATE USER CURRENT_USER()").await;
    assert_eq!(error.err().map(|error| error.mysql_code()), Some(1396));
    assert_eq!(
        names(&e, &s, "joe", grantees).await.unwrap(),
        "'first'@'%' 'joe'@'%'"
    );
}

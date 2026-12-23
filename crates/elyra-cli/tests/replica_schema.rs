//! A replica applies its primary's writes below the SQL session, so any cache
//! the engine keeps of the schema must be invalidated by the storage layer, not
//! only by statements. Before that, a replica kept serving a table's old
//! definition after the primary's `ALTER TABLE`, and did not enforce a column
//! grant created after it had looked for one -- until it was restarted.

mod ports;

use mysql_async::prelude::*;
use ports::free_port;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_elyrasql");
const SECRET: &str = "replica-schema-test-secret";

struct Proc(Child, std::path::PathBuf);

impl Drop for Proc {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
        let _ = std::fs::remove_file(&self.1);
    }
}

fn spawn(args: &[&str], data: std::path::PathBuf) -> Proc {
    let _ = std::fs::remove_file(&data);
    let child = Command::new(BIN)
        .args(args)
        .arg("--data")
        .arg(&data)
        .args(["--user", "root", "--password", "rootpw"])
        .env("ELYRASQL_CLUSTER_SECRET", SECRET)
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn elyrasql");
    Proc(child, data)
}

async fn connect(port: u16, user: &str, password: &str) -> mysql_async::Conn {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(port)
        .user(Some(user))
        .pass(Some(password))
        .prefer_socket(false);
    for _ in 0..200 {
        if let Ok(c) = mysql_async::Conn::new(opts.clone()).await {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("could not connect to 127.0.0.1:{port} as {user}");
}

/// Poll until `$check` holds (replication is asynchronous).
macro_rules! eventually {
    ($what:literal, $check:expr) => {{
        let mut held = false;
        for _ in 0..100 {
            if $check {
                held = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(held, concat!("replica never ", $what));
    }};
}

#[tokio::test]
async fn a_replica_follows_ddl_and_grants_made_after_it_looked() {
    let (mysql_p, repl_p, mysql_r) = (free_port(), free_port(), free_port());
    let tmp = std::env::temp_dir();
    let pid = std::process::id();
    let _primary = spawn(
        &[
            "serve",
            "--listen",
            &format!("127.0.0.1:{mysql_p}"),
            "--replication-listen",
            &format!("127.0.0.1:{repl_p}"),
        ],
        tmp.join(format!("elyrasql-replschema-p-{pid}.edb")),
    );
    let mut p = connect(mysql_p, "root", "rootpw").await;
    for sql in [
        "CREATE TABLE rt (id INT PRIMARY KEY, public TEXT, secret TEXT)",
        "INSERT INTO rt VALUES (1, 'hello', 'classified')",
        "CREATE USER lim IDENTIFIED BY 'passw0rd'",
        // Everything readable, until the column grant below restricts `rt`.
        "GRANT SELECT ON *.* TO lim",
    ] {
        p.query_drop(sql).await.unwrap();
    }
    let _replica = spawn(
        &[
            "replica",
            "--primary",
            &format!("127.0.0.1:{repl_p}"),
            "--listen",
            &format!("127.0.0.1:{mysql_r}"),
        ],
        tmp.join(format!("elyrasql-replschema-r-{pid}.edb")),
    );
    let mut r = connect(mysql_r, "root", "rootpw").await;
    eventually!(
        "received the table",
        r.query_drop("SELECT * FROM rt").await.is_ok()
    );
    // The replica has now cached the definition, and found no column grants.
    let mut lim = connect(mysql_r, "lim", "passw0rd").await;
    let secret: Option<String> = lim.query_first("SELECT secret FROM rt").await.unwrap();
    assert_eq!(secret.as_deref(), Some("classified"));

    // DDL on the primary.
    p.query_drop("ALTER TABLE rt ADD COLUMN extra INT DEFAULT 7")
        .await
        .unwrap();
    eventually!(
        "showed the added column",
        r.query_first::<i64, _>("SELECT extra FROM rt WHERE id = 1")
            .await
            .ok()
            .flatten()
            == Some(7)
    );

    // Stored functions, one replacing another, and a view that calls one.
    for sql in [
        "CREATE FUNCTION rf(a INT) RETURNS INT DETERMINISTIC RETURN a + 1",
        "CREATE FUNCTION rn() RETURNS INT READS SQL DATA RETURN (SELECT COUNT(*) FROM rt)",
        "CREATE FUNCTION rw() RETURNS INT BEGIN INSERT INTO rt VALUES (9, 'x', 'y', 1); RETURN 1; END",
        "CREATE VIEW rv AS SELECT id, rf(id) AS f FROM rt",
    ] {
        p.query_drop(sql).await.unwrap();
    }
    eventually!(
        "called the stored functions",
        r.query_first::<(i64, i64, i64), _>("SELECT f, rf(10), rn() FROM rv")
            .await
            .ok()
            .flatten()
            == Some((2, 11, 1))
    );
    assert!(
        r.query_drop("SELECT rw()").await.is_err(),
        "a replica wrote"
    );
    p.query_drop("DROP FUNCTION rf").await.unwrap();
    p.query_drop("CREATE FUNCTION rf(a INT) RETURNS INT DETERMINISTIC RETURN a + 2")
        .await
        .unwrap();
    eventually!(
        "called the replaced function",
        r.query_first::<i64, _>("SELECT rf(10)")
            .await
            .ok()
            .flatten()
            == Some(12)
    );

    // Procedures: EXECUTE and SQL SECURITY hold on the replica as they are
    // set on the primary, and a definer's rights do not write there.
    for sql in [
        "CREATE PROCEDURE rp() SELECT COUNT(secret) FROM rt",
        "CREATE PROCEDURE rwp() INSERT INTO rt VALUES (10, 'x', 'y', 1)",
        "CREATE USER plain IDENTIFIED BY 'passw0rd'",
        "GRANT EXECUTE, CREATE ROUTINE ON *.* TO plain",
    ] {
        p.query_drop(sql).await.unwrap();
    }
    let code = |r: Result<(), mysql_async::Error>| match r {
        Err(mysql_async::Error::Server(e)) => e.code,
        _ => 0,
    };
    eventually!(
        "refused the procedure to one without EXECUTE",
        code(lim.query_drop("CALL rp()").await) == 1370
    );
    let mut plain = connect(mysql_r, "plain", "passw0rd").await;
    eventually!(
        "ran the procedure with its definer's rights",
        plain
            .query_first::<i64, _>("CALL rp()")
            .await
            .ok()
            .flatten()
            == Some(1)
    );
    assert_ne!(code(plain.query_drop("CALL rwp()").await), 0);
    assert_ne!(
        code(plain.query_drop("CREATE PROCEDURE own() SELECT 1").await),
        0
    );
    p.query_drop("GRANT EXECUTE ON PROCEDURE rp TO lim")
        .await
        .unwrap();
    eventually!(
        "let the granted account call it",
        lim.query_first::<i64, _>("CALL rp()").await.ok().flatten() == Some(1)
    );
    p.query_drop("ALTER PROCEDURE rp SQL SECURITY INVOKER")
        .await
        .unwrap();
    eventually!(
        "ran it with its caller's rights",
        code(plain.query_drop("CALL rp()").await) == 1142
    );
    assert_eq!(
        r.query_first::<i64, _>("SELECT COUNT(*) FROM rt")
            .await
            .unwrap(),
        Some(1)
    );

    // A column restriction on the primary.
    p.query_drop("GRANT SELECT(public) ON rt TO lim")
        .await
        .unwrap();
    eventually!(
        "enforced the column grant",
        lim.query_drop("SELECT secret FROM rt").await.is_err()
    );
    let public: Option<String> = lim.query_first("SELECT public FROM rt").await.unwrap();
    assert_eq!(public.as_deref(), Some("hello"));
}

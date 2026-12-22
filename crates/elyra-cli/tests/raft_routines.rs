//! Rights of stored routines on the followers of a Raft cluster of real
//! `elyrasql cluster` processes.

mod common;

use std::time::Duration;

use common::Cluster;
use mysql_async::prelude::*;

async fn login(c: &Cluster, node: u64, user: &str, password: &str) -> mysql_async::Conn {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(c.node(node).mysql)
        .user(Some(user))
        .pass(Some(password))
        .prefer_socket(false);
    mysql_async::Conn::new(opts).await.unwrap()
}

async fn code(conn: &mut mysql_async::Conn, sql: &str) -> u16 {
    match conn.query_drop(sql).await {
        Ok(()) => 0,
        Err(mysql_async::Error::Server(e)) => e.code,
        Err(e) => panic!("{sql}: {e}"),
    }
}

/// `EXECUTE` and `SQL SECURITY` hold on every node, and nothing is written
/// through a definer's rights on a follower.
#[tokio::test(flavor = "multi_thread")]
async fn a_follower_checks_the_rights_of_routines() {
    let mut c = Cluster::new("routines", 3).with_env("ELYRASQL_USER", "root");
    c.start_all();
    let mut leader = 0;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY)",
        "INSERT INTO t VALUES (7)",
        "CREATE USER plain IDENTIFIED BY 'plain-secret1'",
        "CREATE USER granted IDENTIFIED BY 'granted-secret1'",
        "CREATE PROCEDURE reads() SELECT id FROM t",
        "CREATE PROCEDURE asks() SQL SECURITY INVOKER SELECT id FROM t",
        "CREATE PROCEDURE writes() INSERT INTO t VALUES (8)",
        "CREATE FUNCTION f() RETURNS INT READS SQL DATA RETURN (SELECT MAX(id) FROM t)",
        "GRANT EXECUTE ON PROCEDURE reads TO granted",
        "GRANT EXECUTE ON PROCEDURE asks TO granted",
        "GRANT EXECUTE ON PROCEDURE writes TO granted",
        "GRANT EXECUTE ON FUNCTION f TO granted",
        "CREATE TABLE done (id INT PRIMARY KEY)",
        "INSERT INTO done VALUES (1)",
    ] {
        leader = c
            .write(sql, Duration::from_secs(30))
            .await
            .unwrap_or_else(|| panic!("{sql}\n{}", c.logs()));
    }
    for node in 1..=3 {
        c.until_count(node, "done", 1).await;
        let mut plain = login(&c, node, "plain", "plain-secret1").await;
        for sql in ["CALL reads()", "CALL asks()", "CALL writes()", "SELECT f()"] {
            assert_eq!(code(&mut plain, sql).await, 1370, "{sql} on {node}");
        }
        let mut granted = login(&c, node, "granted", "granted-secret1").await;
        for sql in ["CALL reads()", "SELECT f()"] {
            let id: Option<i64> = granted.query_first(sql).await.unwrap();
            assert_eq!(id, Some(7), "{sql} on {node}");
        }
        // With the caller's rights, who may not read `t`.
        assert_eq!(code(&mut granted, "CALL asks()").await, 1142, "{node}");
        if node != leader {
            assert_ne!(code(&mut granted, "CALL writes()").await, 0, "{node}");
            assert_ne!(code(&mut granted, "DROP PROCEDURE reads").await, 0);
        }
    }
    for node in 1..=3 {
        c.until_count(node, "t", 1).await;
    }
    let mut granted = login(&c, leader, "granted", "granted-secret1").await;
    assert_eq!(code(&mut granted, "CALL writes()").await, 0);
    for node in 1..=3 {
        c.until_count(node, "t", 2).await;
    }
}

//! `KILL` in a Raft cluster of real `elyrasql cluster` processes.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::Cluster;
use mysql_async::prelude::*;

/// A follower runs `KILL`, and a write on the leader that was killed is stored
/// on every node or on none, as it was answered: a commit in flight is waited
/// for, not reported as interrupted.
#[tokio::test(flavor = "multi_thread")]
async fn kill_on_a_follower_and_during_commits() {
    let mut c = Cluster::new("kill", 3);
    c.start_all();
    let leader = c
        .write(
            "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, batch INT)",
            Duration::from_secs(30),
        )
        .await
        .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    let follower = (1..=3).find(|&id| id != leader).unwrap();

    let mut admin = c.conn(follower).await.expect("a follower");
    let mut victim = c.conn(follower).await.expect("a follower");
    let id = victim.id();
    let running = tokio::spawn(async move {
        let outcome = victim
            .query_drop(
                "WITH RECURSIVE c (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c \
                 WHERE i < 900) SELECT COUNT(*) FROM c a, c b, c d, c e WHERE a.i + b.i + d.i < 0",
            )
            .await;
        (victim, outcome)
    });
    let until = Instant::now() + Duration::from_secs(30);
    while !running.is_finished() {
        assert!(Instant::now() < until, "KILL on a follower did nothing");
        tokio::time::sleep(Duration::from_millis(100)).await;
        admin.query_drop(format!("KILL QUERY {id}")).await.unwrap();
    }
    match running.await.unwrap().1 {
        Err(mysql_async::Error::Server(e)) => assert_eq!((e.code, &*e.state), (1317, "70100")),
        other => panic!("{other:?}"),
    }

    let mut writer = c.conn(leader).await.expect("the leader");
    let mut killer = c.conn(leader).await.expect("the leader");
    let kill = format!("KILL QUERY {}", writer.id());
    let stop = Arc::new(AtomicBool::new(false));
    let killing = tokio::spawn({
        let stop = stop.clone();
        async move {
            while !stop.load(Ordering::Relaxed) {
                killer.query_drop(&kill).await.unwrap();
            }
        }
    });
    let (mut stored, mut interrupted) = (Vec::new(), 0);
    let until = Instant::now() + Duration::from_secs(4);
    let mut batch = 0;
    while Instant::now() < until {
        batch += 1;
        let rows = vec![format!("({batch})"); 3].join(", ");
        let sql = format!("INSERT INTO t (batch) VALUES {rows}");
        match writer.query_drop(sql).await {
            Ok(()) => stored.push(batch),
            Err(mysql_async::Error::Server(e)) if e.code == 1317 => interrupted += 1,
            Err(e) => panic!("{e}\n{}", c.logs()),
        }
    }
    stop.store(true, Ordering::Relaxed);
    killing.await.unwrap();
    assert!(!stored.is_empty(), "{interrupted} killed, none stored");
    for id in 1..=3 {
        c.until_count(id, "t", stored.len() as i64 * 3).await;
        let mut conn = c.conn(id).await.expect("a node");
        let held: Vec<i32> = conn
            .query("SELECT DISTINCT batch FROM t ORDER BY batch")
            .await
            .unwrap();
        assert_eq!(held, stored, "node {id}");
    }
}

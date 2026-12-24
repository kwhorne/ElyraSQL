//! `KILL` in a Raft cluster of real `elyrasql cluster` processes.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::Cluster;
use mysql_async::prelude::*;

/// What the client knows about its writes, each of three rows with the same
/// `batch`.
#[derive(Default)]
struct Writes {
    /// Acknowledged: on every node, whoever leads later.
    stored: BTreeSet<i32>,
    /// Answered as interrupted (1317): on no node.
    interrupted: BTreeSet<i32>,
    /// The leader was deposed before it could confirm the commit. The next one
    /// may have stored it or not, but all nodes the same.
    unknown: BTreeSet<i32>,
}

/// The node that took a write as the leader, and how many elections there had
/// been by then: it is deposed only if there is another.
#[derive(Clone, Copy)]
struct Leader {
    id: u64,
    elections: usize,
}

async fn leader_taking(c: &Cluster, sql: &str) -> Leader {
    let id = c
        .write(sql, Duration::from_secs(30))
        .await
        .unwrap_or_else(|| panic!("no leader accepted {sql:?}\n{}", c.logs()));
    let elections = c.elections();
    Leader { id, elections }
}

const CREATE: &str = "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, batch INT)";

/// INSERT on the leader for `time`, while another connection kills whatever
/// the writing one runs. When the leader is deposed, both move to the next.
/// The time without a leader does not count, and it goes on until `leaders`
/// have led and the last of them stored a write.
async fn write_while_killed(
    c: &Cluster,
    mut leader: Leader,
    time: Duration,
    leaders: usize,
) -> Writes {
    let mut w = Writes::default();
    let mut led = 0;
    let mut batch = 0;
    let mut left = time;
    let give_up = Instant::now() + time + Duration::from_secs(90);
    loop {
        led += 1;
        let mut writer = c.conn(leader.id).await.expect("the leader");
        let mut killer = c.conn(leader.id).await.expect("the leader");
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
        let from = Instant::now();
        let (mut deposed, mut stored) = (None, false);
        while deposed.is_none() && (from.elapsed() < left || !stored || led < leaders) {
            assert!(
                Instant::now() < give_up,
                "{} stored, {} killed, {led} leaders\n{}",
                w.stored.len(),
                w.interrupted.len(),
                c.logs()
            );
            batch += 1;
            let rows = vec![format!("({batch})"); 3].join(", ");
            let sql = format!("INSERT INTO t (batch) VALUES {rows}");
            let answer = tokio::time::timeout(Duration::from_secs(30), writer.query_drop(sql))
                .await
                .unwrap_or_else(|_| panic!("batch {batch} was never answered\n{}", c.logs()));
            match answer {
                Ok(()) => {
                    w.stored.insert(batch);
                    stored = true;
                }
                Err(mysql_async::Error::Server(e)) if e.code == 1317 => {
                    w.interrupted.insert(batch);
                }
                Err(mysql_async::Error::Server(e))
                    if e.message.contains("commit not confirmed") =>
                {
                    w.unknown.insert(batch);
                    deposed = Some(e.message);
                }
                // Refused before anything was logged: on no node.
                Err(mysql_async::Error::Server(e))
                    if e.message.contains("not the leader")
                        || e.message.contains("access denied") =>
                {
                    deposed = Some(e.message);
                }
                Err(e) => panic!("batch {batch}: {e}\n{}", c.logs()),
            }
        }
        stop.store(true, Ordering::Relaxed);
        killing.await.unwrap();
        left = left.saturating_sub(from.elapsed());
        let Some(why) = deposed else {
            return w;
        };
        let next = leader_taking(c, "DELETE FROM t WHERE id < 0").await;
        // Only a leader that was deposed may answer that.
        assert!(
            next.elections > leader.elections,
            "{why:?} without an election\n{}",
            c.logs()
        );
        leader = next;
    }
}

/// Every node holds the same batches, whole: all that were acknowledged, and
/// no others but those whose outcome the client was told is unknown.
async fn assert_stored_as_answered(c: &Cluster, w: &Writes) {
    eprintln!(
        "{} stored, {} killed, unknown: {:?}",
        w.stored.len(),
        w.interrupted.len(),
        w.unknown
    );
    // Batch 0 is logged after every other. Once a node has applied it, what
    // the node holds of the others is final, the unknown ones too.
    c.write("INSERT INTO t (batch) VALUES (0)", Duration::from_secs(30))
        .await
        .unwrap_or_else(|| panic!("no leader took the last write\n{}", c.logs()));
    let mut first: Option<BTreeSet<i32>> = None;
    for id in 1..=3 {
        let until = Instant::now() + Duration::from_secs(20);
        let mut rows: BTreeMap<i32, i64> = loop {
            if let Some(mut conn) = c.conn(id).await {
                let rows: Result<Vec<(i32, i64)>, _> = conn
                    .query("SELECT batch, COUNT(*) FROM t GROUP BY batch")
                    .await;
                let rows: BTreeMap<_, _> = rows.unwrap_or_default().into_iter().collect();
                if rows.contains_key(&0) {
                    break rows;
                }
            }
            assert!(
                Instant::now() < until,
                "node {id} never held the last write\n{}",
                c.logs()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        rows.remove(&0);
        let torn: Vec<_> = rows.iter().filter(|(_, &n)| n != 3).collect();
        assert!(torn.is_empty(), "node {id}: (batch, rows) {torn:?}");
        let held: BTreeSet<i32> = rows.into_keys().collect();
        let lost: Vec<_> = w.stored.difference(&held).collect();
        assert!(lost.is_empty(), "node {id} lost {lost:?}\n{}", c.logs());
        let killed: Vec<_> = w.interrupted.intersection(&held).collect();
        assert!(
            killed.is_empty(),
            "node {id} holds {killed:?}, answered as interrupted\n{}",
            c.logs()
        );
        let invented: Vec<_> = held
            .iter()
            .filter(|b| !w.stored.contains(b) && !w.unknown.contains(b))
            .collect();
        assert!(invented.is_empty(), "node {id} holds {invented:?}");
        let first = first.get_or_insert_with(|| held.clone());
        assert_eq!(held, *first, "node {id} and node 1 differ");
    }
}

/// A follower runs `KILL`, and a write on the leader that was killed is stored
/// on every node or on none, as it was answered: a commit in flight is waited
/// for, not reported as interrupted.
///
/// On a loaded machine the leader can lose its lease meanwhile. The writes
/// then go on at the next one, see [`Writes`].
#[tokio::test(flavor = "multi_thread")]
async fn kill_on_a_follower_and_during_commits() {
    let mut c = Cluster::new("kill", 3);
    c.start_all();
    let leader = leader_taking(&c, CREATE).await;
    let follower = (1..=3).find(|&id| id != leader.id).unwrap();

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

    let w = write_while_killed(&c, leader, Duration::from_secs(4), 1).await;
    assert_stored_as_answered(&c, &w).await;
}

/// The same while the leader is deposed: its followers stand still for longer
/// than its lease, with a write waiting for them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn kill_during_commits_while_the_leader_is_deposed() {
    let mut c = Cluster::new("kill-deposed", 3);
    c.start_all();
    let leader = leader_taking(&c, CREATE).await;
    let (w, ()) = tokio::join!(
        write_while_killed(&c, leader, Duration::from_secs(4), 2),
        async {
            while c.count(leader.id, "t").await.unwrap_or(0) == 0 {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let followers: Vec<u64> = (1..=3).filter(|&id| id != leader.id).collect();
            for &id in &followers {
                c.pause(id);
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
            for &id in &followers {
                c.resume(id);
            }
        }
    );
    assert_stored_as_answered(&c, &w).await;
}

//! Raft clusters of real `elyrasql cluster` processes: replication, failover,
//! disk failures and snapshots, end to end. The harness is in `common`.

mod common;

use common::Cluster;
use mysql_async::prelude::*;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_replicates_writes_and_survives_losing_its_leader() {
    let mut c = Cluster::new("basic", 3);
    c.start_all();
    let leader = c
        .write(
            "CREATE TABLE t (id INT PRIMARY KEY)",
            Duration::from_secs(30),
        )
        .await
        .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    for i in 1..=20 {
        c.write(
            &format!("INSERT INTO t VALUES ({i})"),
            Duration::from_secs(10),
        )
        .await
        .unwrap_or_else(|| panic!("insert {i} was not accepted\n{}", c.logs()));
    }
    for id in 1..=3 {
        c.until_count(id, "t", 20).await;
    }
    // A majority remains: a new leader takes the writes and both survivors have
    // everything.
    c.kill(leader);
    for i in 21..=30 {
        c.write(
            &format!("INSERT INTO t VALUES ({i})"),
            Duration::from_secs(20),
        )
        .await
        .unwrap_or_else(|| panic!("no new leader after killing {leader}\n{}", c.logs()));
    }
    for id in c.running() {
        c.until_count(id, "t", 30).await;
    }
    // The old leader comes back as a follower and catches up.
    c.start(leader);
    c.until_count(leader, "t", 30).await;
}

/// Keep only a few entries in each log, so a node that is behind needs a
/// snapshot; send it in small parts, so it takes several.
fn compacting(c: Cluster) -> Cluster {
    c.with_env("ELYRASQL_RAFT_LOG_KEEP_ENTRIES", "3")
        .with_env("ELYRASQL_RAFT_SNAPSHOT_CHUNK_BYTES", "64")
}

async fn insert(c: &Cluster, ids: impl IntoIterator<Item = i64>) {
    for i in ids {
        c.write(
            &format!("INSERT INTO t VALUES ({i})"),
            Duration::from_secs(10),
        )
        .await
        .unwrap_or_else(|| panic!("insert {i} was not accepted\n{}", c.logs()));
    }
}

async fn sum(c: &Cluster, id: u64) -> Option<i64> {
    let mut conn = c.conn(id).await?;
    conn.query_first("SELECT COALESCE(SUM(id), 0) FROM t")
        .await
        .ok()
        .flatten()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_added_after_compaction_catches_up_from_a_snapshot() {
    // A node added later needs entries no node keeps. It used to accept the
    // log's tail and report it matched with an empty database, and once that
    // was refused it could not catch up at all. Now it is sent a snapshot,
    // holds what the others do, and counts toward the quorum.
    let mut c = compacting(Cluster::new("joiner", 3));
    c.start_all();
    c.write(
        "CREATE TABLE t (id INT PRIMARY KEY)",
        Duration::from_secs(30),
    )
    .await
    .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    insert(&c, 1..=20).await;
    for id in 1..=3 {
        c.until_count(id, "t", 20).await;
    }

    let new = c.add_node();
    c.start(new);
    let leader = c.join(new);
    c.until_count(new, "t", 20).await;
    assert!(
        c.log(new).contains("installed a snapshot from the leader"),
        "the new node did not install a snapshot\n{}",
        c.logs()
    );
    // Four members need three: with a follower down, the new node is one.
    let follower = (1..=3).find(|&id| id != leader).unwrap();
    c.kill(follower);
    insert(&c, 21..=25).await;
    c.until_count(new, "t", 25).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_down_past_compaction_catches_up_deletes_included() {
    let mut c = compacting(Cluster::new("behind", 3));
    c.start_all();
    let leader = c
        .write(
            "CREATE TABLE t (id INT PRIMARY KEY)",
            Duration::from_secs(30),
        )
        .await
        .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    insert(&c, 1..=20).await;
    for id in 1..=3 {
        c.until_count(id, "t", 20).await;
    }
    let down = (1..=3).find(|&id| id != leader).unwrap();
    c.kill(down);
    // What it misses: rows it holds are deleted, others added, more than the
    // logs keep.
    c.write("DELETE FROM t WHERE id <= 10", Duration::from_secs(10))
        .await
        .unwrap_or_else(|| panic!("the delete was not accepted\n{}", c.logs()));
    insert(&c, 21..=40).await;
    c.start(down);
    c.until_count(down, "t", 30).await;
    assert_eq!(sum(&c, down).await, Some((11..=40).sum::<i64>()));
    assert!(
        c.log(down).contains("installed a snapshot from the leader"),
        "the follower did not install a snapshot\n{}",
        c.logs()
    );
    // And it goes on from there with entries.
    insert(&c, 41..=45).await;
    c.until_count(down, "t", 35).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_leader_that_cannot_write_its_log_acknowledges_nothing() {
    // The Raft log used to be written best effort: a failed write was dropped
    // without a word, and the leader counted itself toward the quorum of
    // entries it did not have. With one follower down, a write was then
    // acknowledged with a single node holding it on disk.
    let mut c = Cluster::new("nodisk", 3);
    c.start_all();
    let leader = c
        .write(
            "CREATE TABLE t (id INT PRIMARY KEY)",
            Duration::from_secs(30),
        )
        .await
        .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    for i in 1..=5 {
        c.write(
            &format!("INSERT INTO t VALUES ({i})"),
            Duration::from_secs(10),
        )
        .await
        .unwrap_or_else(|| panic!("insert {i} was not accepted\n{}", c.logs()));
    }
    for id in 1..=3 {
        c.until_count(id, "t", 5).await;
    }
    // The leader's write must land on it: only the leader and one follower
    // are up, and both are needed.
    let down = (1..=3).find(|&id| id != leader).unwrap();
    c.kill(down);
    let leader = c
        .write("INSERT INTO t VALUES (6)", Duration::from_secs(20))
        .await
        .unwrap_or_else(|| panic!("the remaining two nodes took no write\n{}", c.logs()));
    if !c.deny_disk(leader) {
        eprintln!("skipped: file permissions do not stop this user from writing");
        return;
    }
    let accepted = c
        .write("INSERT INTO t VALUES (7)", Duration::from_secs(8))
        .await;
    assert_eq!(
        accepted,
        None,
        "a write was acknowledged while only one of three nodes could store it\n{}",
        c.logs()
    );
    assert!(
        c.log(leader).contains("cannot write the Raft log"),
        "the leader did not report its disk\n{}",
        c.logs()
    );
    // With its disk back and the third node up, the cluster takes writes again
    // and every node ends up with the same rows. The refused write may have been
    // committed since (its outcome was unknown, not failed): 7 rows or 8.
    c.allow_disk(leader);
    c.start(down);
    c.write("INSERT INTO t VALUES (8)", Duration::from_secs(30))
        .await
        .unwrap_or_else(|| panic!("the cluster did not recover\n{}", c.logs()));
    let deadline = Instant::now() + Duration::from_secs(20);
    let rows = loop {
        let mut counts = Vec::new();
        for id in 1..=3 {
            counts.push(c.count(id, "t").await);
        }
        if counts.iter().all(|n| *n == counts[0]) && counts[0].is_some() {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if c.count(leader, "t").await == counts[0] {
                break counts[0].unwrap();
            }
        }
        assert!(
            Instant::now() < deadline,
            "the nodes never agreed: {counts:?}\n{}",
            c.logs()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(rows == 7 || rows == 8, "{rows} rows\n{}", c.logs());
}

#[tokio::test(flavor = "multi_thread")]
async fn every_node_runs_a_recursive_cte() {
    // A recursive CTE wrote its working table as replicated data: on a
    // follower, which may not propose, it failed with "not the leader".
    let mut c = Cluster::new("rcte", 3);
    c.start_all();
    c.write(
        "CREATE TABLE t (id INT PRIMARY KEY)",
        Duration::from_secs(30),
    )
    .await
    .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    for id in 1..=3 {
        c.until_count(id, "t", 0).await;
    }
    for id in 1..=3 {
        let mut conn = c.conn(id).await.expect("connect");
        let n: Option<i64> = conn
            .query_first(
                "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 50) \
                 SELECT SUM(n) FROM seq",
            )
            .await
            .unwrap_or_else(|e| panic!("node {id}: {e}\n{}", c.logs()));
        assert_eq!(n, Some(1275), "node {id}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follower_caught_up_by_snapshot_applies_a_later_alter_table() {
    // A snapshot left a table's write counter at the follower's own value
    // plus one instead of the leader's. ALTER TABLE ... ADD PRIMARY KEY (a
    // table rebuilt in the background) validates against that counter:
    // committed and applied on the leader, it was refused on the follower,
    // which went on without the key.
    let mut c = compacting(Cluster::new("alter", 3));
    c.start_all();
    // `v` is unique, so that an INSERT tried again after a change of leader
    // finds its row instead of writing it twice.
    let leader = c
        .write(
            "CREATE TABLE t (id INT, v INT, UNIQUE (v))",
            Duration::from_secs(30),
        )
        .await
        .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    let rows = |ids: std::ops::RangeInclusive<i64>| {
        ids.map(|i| format!("({i}, {i})"))
            .collect::<Vec<_>>()
            .join(",")
    };
    for chunk in [1..=10, 11..=20] {
        c.write(
            &format!("INSERT INTO t VALUES {}", rows(chunk)),
            Duration::from_secs(10),
        )
        .await
        .unwrap_or_else(|| panic!("insert not accepted\n{}", c.logs()));
    }
    for id in 1..=3 {
        c.until_count(id, "t", 20).await;
    }
    let down = (1..=3).find(|&id| id != leader).unwrap();
    c.kill(down);
    // More writes than the logs keep: the follower needs a snapshot.
    for i in 21..=40 {
        c.write(
            &format!("INSERT INTO t VALUES ({i}, {i})"),
            Duration::from_secs(10),
        )
        .await
        .unwrap_or_else(|| panic!("insert {i} not accepted\n{}", c.logs()));
    }
    c.start(down);
    c.until_count(down, "t", 40).await;
    c.write(
        "ALTER TABLE t ADD PRIMARY KEY (id)",
        Duration::from_secs(20),
    )
    .await
    .unwrap_or_else(|| panic!("the ALTER was not accepted\n{}", c.logs()));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let mut keyed = Vec::new();
        for id in 1..=3 {
            let ddl: Option<(String, String)> = match c.conn(id).await {
                Some(mut conn) => conn.query_first("SHOW CREATE TABLE t").await.ok().flatten(),
                None => None,
            };
            keyed.push(ddl.is_some_and(|(_, ddl)| ddl.contains("PRIMARY KEY")));
        }
        if keyed.iter().all(|k| *k) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "nodes with the primary key after ALTER TABLE: {keyed:?}\n{}",
            c.logs()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_node_runs_a_recursive_cte_in_a_transaction() {
    // The working table was written through the transaction: COMMIT made a
    // read-only statement a write, and a follower refused it ("not the
    // leader"), READ ONLY transactions included.
    let mut c = Cluster::new("rcte-txn", 3);
    c.start_all();
    c.write(
        "CREATE TABLE t (id INT PRIMARY KEY)",
        Duration::from_secs(30),
    )
    .await
    .unwrap_or_else(|| panic!("no leader accepted a write\n{}", c.logs()));
    for id in 1..=3 {
        c.until_count(id, "t", 0).await;
    }
    for id in 1..=3 {
        for begin in ["START TRANSACTION READ ONLY", "START TRANSACTION"] {
            let mut conn = c.conn(id).await.expect("connect");
            conn.query_drop(begin).await.unwrap();
            let n: Option<i64> = conn
                .query_first(
                    "WITH RECURSIVE s(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM s WHERE n < 50) \
                     SELECT SUM(n) FROM s",
                )
                .await
                .unwrap_or_else(|e| panic!("node {id}, {begin}: {e}\n{}", c.logs()));
            assert_eq!(n, Some(1275), "node {id}, {begin}");
            conn.query_drop("COMMIT")
                .await
                .unwrap_or_else(|e| panic!("node {id}, {begin}: COMMIT: {e}\n{}", c.logs()));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_node_commits_a_transaction_that_only_read_and_checked() {
    // A transaction that wrote nothing but has reads to check -- SERIALIZABLE,
    // or rows it locked with FOR SHARE / FOR UPDATE -- was proposed to the
    // Raft log at COMMIT, and a follower refused it ("not the leader").
    let mut c = Cluster::new("check-only", 3);
    c.start_all();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY)",
        "INSERT INTO t VALUES (1)",
    ] {
        c.write(sql, Duration::from_secs(30))
            .await
            .unwrap_or_else(|| panic!("no leader accepted {sql}\n{}", c.logs()));
    }
    for id in 1..=3 {
        c.until_count(id, "t", 1).await;
    }
    let ways = [
        (
            "SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "SELECT COUNT(*) FROM t",
        ),
        (
            "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "SELECT COUNT(*) FROM t WHERE id = 1 FOR SHARE",
        ),
    ];
    for id in 1..=3 {
        for (level, read) in ways {
            let mut conn = c.conn(id).await.expect("connect");
            conn.query_drop(level).await.unwrap();
            conn.query_drop("START TRANSACTION").await.unwrap();
            let n: Option<i64> = conn
                .query_first(read)
                .await
                .unwrap_or_else(|e| panic!("node {id}, {read}: {e}\n{}", c.logs()));
            assert_eq!(n, Some(1), "node {id}, {read}");
            conn.query_drop("COMMIT")
                .await
                .unwrap_or_else(|e| panic!("node {id}, {read}: COMMIT: {e}\n{}", c.logs()));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_node_takes_accounts() {
    // `cluster` took no `--user`/`--password`/`--auth`, as `serve` does: it
    // accepted any login as Admin.
    let mut c = Cluster::new("accounts", 1)
        .with_env("ELYRASQL_USER", "admin")
        .with_env("ELYRASQL_PASSWORD", "s3cret");
    c.start_all();
    let login = |password: &str| {
        mysql_async::OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(c.node(1).mysql)
            .user(Some("admin"))
            .pass(Some(password))
            .prefer_socket(false)
    };
    let mut conn = mysql_async::Conn::new(login("s3cret"))
        .await
        .unwrap_or_else(|e| panic!("the account was refused: {e}\n{}", c.logs()));
    let one: Option<i64> = conn.query_first("SELECT 1").await.unwrap();
    assert_eq!(one, Some(1));
    drop(conn);
    assert!(
        mysql_async::Conn::new(login("wrong")).await.is_err(),
        "a wrong password was let in"
    );
    assert!(c.conn(1).await.is_none(), "any login was let in");
}

/// `RENAME USER` is one replicated write, as the other account statements
/// are: every node has the account under its new name, with its grants, and
/// nothing under the old one -- also a node that was down meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_replicates_a_renamed_account() {
    let mut c = Cluster::new("rename_user", 3)
        .with_env("ELYRASQL_USER", "root")
        .with_env("ELYRASQL_PASSWORD", "");
    c.start_all();
    let write = async |c: &Cluster, sql: &str| {
        c.write(sql, Duration::from_secs(30))
            .await
            .unwrap_or_else(|| panic!("{sql} was not accepted\n{}", c.logs()))
    };
    write(&c, "CREATE TABLE t (id INT PRIMARY KEY)").await;
    write(&c, "CREATE USER a IDENTIFIED BY 'Passw0rd1'").await;
    let leader = write(&c, "GRANT SELECT ON t TO a").await;
    let down = (1..=3).find(|&id| id != leader).unwrap();
    c.kill(down);
    write(&c, "RENAME USER a TO 'b'@'localhost'").await;
    c.start(down);
    for id in 1..=3 {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let mut grants: Vec<String> = Vec::new();
            let mut old = None;
            if let Some(mut conn) = c.conn(id).await {
                grants = conn
                    .query("SHOW GRANTS FOR 'b'@'localhost'")
                    .await
                    .unwrap_or_default();
                old = match conn.query_drop("SHOW GRANTS FOR a").await {
                    Err(mysql_async::Error::Server(e)) => Some(e.code),
                    _ => None,
                };
            }
            let select = grants
                .iter()
                .any(|g| g.contains("SELECT") && g.contains("`b`@`localhost`"));
            if select && old == Some(1141) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "node {id}: {grants:?}, the old name {old:?}\n{}",
                c.logs()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

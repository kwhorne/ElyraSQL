//! `KILL [CONNECTION | QUERY]` between real connections. Every expected error
//! and outcome was measured on MySQL 8.4.3 with the same statements.

#[allow(dead_code)]
mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::TestServer;
use mysql_async::prelude::Queryable;
use mysql_async::Conn;

const INTERRUPTED: &str = "1317 70100 Query execution was interrupted";

/// `Ok`, or the server's error; `None` for a connection that is gone.
type Outcome = Result<(), Option<String>>;

fn outcome<T>(result: Result<T, mysql_async::Error>) -> Outcome {
    match result {
        Ok(_) => Ok(()),
        Err(mysql_async::Error::Server(e)) => {
            Err(Some(format!("{} {} {}", e.code, e.state, e.message)))
        }
        Err(_) => Err(None),
    }
}

async fn run(conn: &mut Conn, sql: &str) -> Outcome {
    within(async { outcome(conn.query::<mysql_async::Row, _>(sql).await) }).await
}

async fn error(conn: &mut Conn, sql: &str) -> String {
    match run(conn, sql).await {
        Err(Some(error)) => error,
        other => panic!("{sql}: {other:?}"),
    }
}

async fn all(conn: &mut Conn, statements: &[&str]) {
    for sql in statements {
        assert_eq!(run(conn, sql).await, Ok(()), "{sql}");
    }
}

async fn number(conn: &mut Conn, sql: &str) -> i64 {
    within(conn.query_first(sql)).await.unwrap().unwrap()
}

/// What nothing here takes, however busy the machine is.
async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), future)
        .await
        .expect("it hangs")
}

/// `(command, statement)` of connection `id` in the process list.
async fn listed(conn: &mut Conn, id: u32) -> Option<(String, String)> {
    let rows: Vec<mysql_async::Row> = conn.query("SHOW PROCESSLIST").await.unwrap();
    rows.into_iter()
        .find(|row| row.get::<String, _>(0).unwrap() == id.to_string())
        .map(|row| {
            let info: Option<String> = row.get(7).unwrap();
            (row.get(4).unwrap(), info.unwrap_or_default())
        })
}

/// Wait until connection `id` runs `sql`.
async fn wait_until_running(conn: &mut Conn, id: u32, sql: &str) {
    within(async {
        while listed(conn, id).await != Some(("Query".into(), sql.into())) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    // Into its work, past being read.
    tokio::time::sleep(Duration::from_millis(50)).await;
}

/// Wait until connection `id` is gone from the process list.
async fn wait_until_gone(conn: &mut Conn, id: u32) {
    within(async {
        while listed(conn, id).await.is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Run `sql` on `victim` and `kill` it (its id put after) while it runs.
async fn kill_running(
    killer: &mut Conn,
    mut victim: Conn,
    sql: &str,
    kill: &str,
) -> (Conn, Outcome) {
    let id = victim.id();
    let statement = sql.to_string();
    let task = tokio::spawn(async move {
        let outcome = run(&mut victim, &statement).await;
        (victim, outcome)
    });
    wait_until_running(killer, id, sql).await;
    all(killer, &[&format!("{kill} {id}")]).await;
    within(task).await.unwrap()
}

/// A server with `n` (3000 rows), `t` (one row) and a procedure and a function
/// that never end.
async fn server() -> (TestServer, Conn) {
    let srv = TestServer::start().await;
    let mut admin = srv.conn().await;
    all(
        &mut admin,
        &[
            "SET SESSION cte_max_recursion_depth = 10000",
            "CREATE TABLE n (id INT PRIMARY KEY, a INT, s VARCHAR(100))",
            "INSERT INTO n WITH RECURSIVE c (i) AS \
             (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < 3000) \
             SELECT i, i, REPEAT('x', 100) FROM c",
            "CREATE TABLE t (id INT PRIMARY KEY, a INT)",
            "INSERT INTO t VALUES (1, 1)",
            "CREATE TABLE copy (id INT, a INT)",
            "CREATE PROCEDURE forever() BEGIN \
               DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET @handled = 1; \
               WHILE 1 DO SET @i = 1; END WHILE; END",
            "CREATE FUNCTION endless() RETURNS INT BEGIN \
               WHILE 1 DO SET @i = 1; END WHILE; RETURN 1; END",
        ],
    )
    .await;
    (srv, admin)
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_query_stops_the_running_statement_and_nothing_else() {
    let (srv, mut admin) = server().await;
    for sql in [
        // A join, a sort of one, a correlated subquery, a recursive CTE.
        "SELECT COUNT(*) FROM n a, n b, n c WHERE a.a + b.a + c.a < 0",
        "SELECT a.s FROM n a, n b, n c ORDER BY CONCAT(a.s, b.id, c.id) LIMIT 1",
        "SELECT COUNT(*) FROM n a WHERE EXISTS \
         (SELECT 1 FROM n b, n c WHERE b.a + c.a + a.a < 0)",
        "WITH RECURSIVE c (i) AS (SELECT 1 UNION ALL SELECT 1 FROM c) SELECT COUNT(*) FROM c",
        // Writes, by what they read.
        "INSERT INTO copy SELECT a.id, b.id FROM n a, n b, n c",
        "UPDATE t SET a = (SELECT COUNT(*) FROM n a, n b, n c WHERE a.a + b.a + c.a > 0)",
        "DELETE FROM t WHERE id < (SELECT COUNT(*) FROM n a, n b, n c WHERE a.a + b.a + c.a > 0)",
        "CREATE TABLE made AS SELECT a.id FROM n a, n b, n c",
        // Stored programs; the handler does not take it.
        "CALL forever()",
        "SELECT endless()",
    ] {
        let mut victim = srv.conn().await;
        let ddl = sql.starts_with("CREATE");
        all(
            &mut victim,
            &[
                "SET SESSION cte_max_recursion_depth = 4000000000",
                "SET @handled = 0",
                "BEGIN",
                "INSERT INTO t VALUES (2, 2)",
            ],
        )
        .await;
        let (mut victim, outcome) = kill_running(&mut admin, victim, sql, "KILL QUERY").await;
        assert_eq!(outcome, Err(Some(INTERRUPTED.into())), "{sql}");
        // SHOW WARNINGS lists it, and the connection goes on.
        let warnings: Vec<(String, u16, String)> = victim.query("SHOW WARNINGS").await.unwrap();
        assert_eq!(
            warnings,
            [(
                "Error".into(),
                1317,
                "Query execution was interrupted".into()
            )],
            "{sql}"
        );
        assert_eq!(number(&mut victim, "SELECT @handled").await, 0, "{sql}");
        // The statement is undone, the transaction is as it was before it.
        assert_eq!(number(&mut victim, "SELECT SUM(a) FROM t").await, 3);
        assert_eq!(number(&mut victim, "SELECT COUNT(*) FROM copy").await, 0);
        assert!(error(&mut victim, "SELECT * FROM made")
            .await
            .starts_with("1146"));
        all(&mut victim, &["ROLLBACK"]).await;
        // (DDL commits it first.)
        assert_eq!(
            number(&mut admin, "SELECT SUM(a) FROM t").await,
            if ddl { 3 } else { 1 }
        );
        all(&mut admin, &["DELETE FROM t WHERE id = 2"]).await;
        assert_eq!(
            listed(&mut admin, victim.id()).await,
            Some(("Sleep".into(), "".into()))
        );
    }
}

/// A statement that computes leaves the runtime to the others: with a single
/// worker the server reads and answers a `KILL` all the same. It used to hear
/// nothing until the statement ended, now and then with many workers too. The
/// recursion ends by itself in some seconds, to fail here and not hang.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_recursive_cte_does_not_keep_the_server_from_a_kill() {
    let sql = "WITH RECURSIVE c (i) AS (SELECT 1 UNION ALL SELECT 1 FROM c) SELECT COUNT(*) FROM c";
    // It was down to chance, some seven times in eight on a server that has
    // done nothing yet, and hardly ever on one that has.
    for _ in 0..5 {
        let srv = TestServer::start().await;
        let mut admin = srv.conn().await;
        let mut victim = srv.conn().await;
        all(
            &mut victim,
            &[
                "SET SESSION cte_max_recursion_depth = 100000",
                "WITH RECURSIVE c (i) AS \
                 (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < 50) SELECT COUNT(*) FROM c",
            ],
        )
        .await;
        let (mut victim, outcome) = kill_running(&mut admin, victim, sql, "KILL QUERY").await;
        assert_eq!(outcome, Err(Some(INTERRUPTED.into())));
        assert_eq!(number(&mut victim, "SELECT 1").await, 1);
    }
}

/// So does a join, however many rows one row of its first table makes.
/// (Outside a transaction, where joins are streamed.)
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_join_does_not_keep_the_server_from_a_kill() {
    let (srv, mut admin) = server().await;
    for sql in [
        "SELECT COUNT(*) FROM t a, n b, n c WHERE a.a + b.a + c.a < 0",
        "SELECT b.s FROM t a, n b, n c ORDER BY CONCAT(b.s, a.id, c.id) LIMIT 1",
    ] {
        let victim = srv.conn().await;
        let (mut victim, outcome) = kill_running(&mut admin, victim, sql, "KILL QUERY").await;
        assert_eq!(outcome, Err(Some(INTERRUPTED.into())), "{sql}");
        assert_eq!(number(&mut victim, "SELECT 1").await, 1);
    }
}

/// What a statement computes once it has read its rows keeps no other session
/// waiting: it merges groups, sorts, compares the halves of a UNION. The single
/// worker was kept for up to nearly all of that, longer the more rows there are.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_statement_over_many_rows_leaves_the_worker_to_the_others() {
    let srv = TestServer::start().await;
    let mut conn = srv.conn().await;
    all(
        &mut conn,
        &["CREATE TABLE big (id INT PRIMARY KEY, a INT, s VARCHAR(20))"],
    )
    .await;
    for from in (0..40_000).step_by(4000) {
        let rows: Vec<String> = (from..from + 4000)
            .map(|i| format!("({i}, {}, 'str{}')", i * 7919 % 40_000, i * 31 % 40_000))
            .collect();
        all(
            &mut conn,
            &[&format!("INSERT INTO big VALUES {}", rows.join(","))],
        )
        .await;
    }
    for sql in [
        "SELECT s, COUNT(*), MAX(a) FROM big GROUP BY s ORDER BY 2 DESC, 1 LIMIT 5",
        "SELECT a + 1, COUNT(*) FROM big GROUP BY a + 1 LIMIT 1",
        "SELECT id FROM big ORDER BY a * 3, s LIMIT 39999, 1",
        "SELECT COUNT(*) FROM (SELECT s FROM big UNION SELECT s FROM big) u",
        "SELECT COUNT(*) FROM big WHERE a IN (SELECT id + 1 FROM big WHERE a < 30000)",
        "UPDATE big SET a = a + 1",
    ] {
        // The shortest of a few: a busy machine makes a pause of its own.
        let mut shortest = Duration::MAX;
        for _ in 0..4 {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let other = tokio::spawn(async move {
                let (mut longest, mut last) = (Duration::ZERO, Instant::now());
                while !stopped.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    longest = longest.max(last.elapsed());
                    last = Instant::now();
                }
                longest
            });
            tokio::task::yield_now().await;
            all(&mut conn, &[sql]).await;
            stop.store(true, Ordering::Relaxed);
            shortest = shortest.min(within(other).await.unwrap());
        }
        assert!(shortest < Duration::from_millis(30), "{shortest:?}: {sql}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_reaches_a_statement_that_waits_for_a_lock() {
    let (srv, mut admin) = server().await;
    let mut holder = srv.conn().await;
    all(&mut holder, &["LOCK TABLES t WRITE"]).await;
    for sql in [
        "SELECT * FROM t",
        "INSERT INTO t VALUES (3, 3)",
        "LOCK TABLES t READ",
    ] {
        let victim = srv.conn().await;
        let (mut victim, outcome) = kill_running(&mut admin, victim, sql, "KILL QUERY").await;
        assert_eq!(outcome, Err(Some(INTERRUPTED.into())), "{sql}");
        assert_eq!(number(&mut victim, "SELECT 1").await, 1);
        let (_, outcome) = kill_running(&mut admin, victim, sql, "KILL").await;
        assert_eq!(outcome, Err(None), "{sql}");
    }
    // A waiter that was killed holds nothing.
    all(&mut holder, &["UNLOCK TABLES"]).await;
    all(&mut admin, &["INSERT INTO t VALUES (3, 3)"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_connection_ends_it_and_gives_up_what_it_held() {
    let (srv, mut admin) = server().await;
    // Idle: the transaction is rolled back, the locks are released.
    let mut victim = srv.conn().await;
    let id = victim.id();
    all(
        &mut victim,
        &["BEGIN", "UPDATE t SET a = 9", "INSERT INTO t VALUES (2, 2)"],
    )
    .await;
    all(&mut admin, &[&format!("KILL {id}")]).await;
    assert_eq!(number(&mut admin, "SELECT ROW_COUNT()").await, 0);
    wait_until_gone(&mut admin, id).await;
    assert_eq!(run(&mut victim, "SELECT 1").await, Err(None));
    all(&mut admin, &["UPDATE t SET a = a + 1"]).await;
    assert_eq!(number(&mut admin, "SELECT SUM(a) FROM t").await, 2);
    assert_eq!(
        error(&mut admin, &format!("KILL {id}")).await,
        format!("1094 HY000 Unknown thread id: {id}")
    );

    let mut victim = srv.conn().await;
    all(
        &mut victim,
        &["CREATE TEMPORARY TABLE tt (a INT)", "LOCK TABLES t WRITE"],
    )
    .await;
    all(&mut admin, &[&format!("KILL CONNECTION {}", victim.id())]).await;
    all(&mut admin, &["UPDATE t SET a = a - 1"]).await;

    // Running: no answer, the connection is closed.
    let mut victim = srv.conn().await;
    let id = victim.id();
    all(&mut victim, &["BEGIN", "UPDATE t SET a = 9"]).await;
    let (_, outcome) = kill_running(&mut admin, victim, "CALL forever()", "KILL").await;
    assert_eq!(outcome, Err(None));
    wait_until_gone(&mut admin, id).await;
    assert_eq!(number(&mut admin, "SELECT SUM(a) FROM t").await, 1);
    // Every connection but this one is gone from the list.
    let rows: Vec<mysql_async::Row> = admin.query("SHOW PROCESSLIST").await.unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_reaches_a_statement_whose_client_does_not_read() {
    let (srv, mut admin) = server().await;
    let sql = "SELECT REPEAT(s, 1000) FROM n";
    for kill in ["KILL QUERY", "KILL"] {
        let mut victim = srv.conn().await;
        let id = victim.id();
        // The rest of the rows fill the socket, and the server waits for it.
        let mut rows = victim.query_iter(sql).await.unwrap();
        let _: Option<mysql_async::Row> = rows.next().await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            listed(&mut admin, id).await,
            Some(("Query".into(), sql.into()))
        );
        all(&mut admin, &[&format!("{kill} {id}")]).await;
        if kill == "KILL" {
            wait_until_gone(&mut admin, id).await;
        }
        // The client then finds the error, or the end, among the rows.
        let end = within(async {
            loop {
                match rows.next().await {
                    Ok(Some(_)) => {}
                    Ok(None) => return Ok(()),
                    Err(e) => return outcome::<()>(Err(e)),
                }
            }
        })
        .await;
        let expected = (kill == "KILL QUERY").then(|| INTERRUPTED.to_string());
        assert_eq!(end, Err(expected), "{kill}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_query_of_an_idle_connection_does_nothing() {
    let (srv, mut admin) = server().await;
    let mut victim = srv.conn().await;
    let kill = format!("KILL QUERY {}", victim.id());
    all(&mut victim, &["BEGIN", "INSERT INTO t VALUES (2, 2)"]).await;
    for _ in 0..300 {
        all(&mut admin, &[&kill]).await;
        assert_eq!(number(&mut victim, "SELECT SUM(a) FROM t").await, 3);
    }
    all(&mut victim, &["COMMIT"]).await;
    assert_eq!(number(&mut admin, "SELECT SUM(a) FROM t").await, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_kills_itself() {
    let (srv, mut admin) = server().await;
    let mut conn = srv.conn().await;
    all(&mut conn, &["BEGIN", "INSERT INTO t VALUES (2, 2)"]).await;
    assert_eq!(
        error(&mut conn, "KILL QUERY CONNECTION_ID()").await,
        INTERRUPTED
    );
    // The transaction goes on after that one, and not after this one.
    assert_eq!(number(&mut conn, "SELECT SUM(a) FROM t").await, 3);
    assert_eq!(error(&mut conn, "KILL CONNECTION_ID()").await, INTERRUPTED);
    assert_eq!(run(&mut conn, "SELECT 1").await, Err(None));
    assert_eq!(number(&mut admin, "SELECT SUM(a) FROM t").await, 1);

    // In a procedure it ends the call; what committed before it stays.
    all(
        &mut admin,
        &["CREATE PROCEDURE p() BEGIN \
             DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET @x = 1; \
             INSERT INTO t VALUES (10, 0); \
             KILL QUERY CONNECTION_ID(); \
             INSERT INTO t VALUES (11, 0); END"],
    )
    .await;
    assert_eq!(error(&mut admin, "CALL p()").await, INTERRUPTED);
    assert_eq!(number(&mut admin, "SELECT MAX(id) FROM t").await, 10);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_id_is_any_expression() {
    let (srv, mut admin) = server().await;
    for (id, unknown) in [
        ("0", "0"),
        ("'x'", "0"),
        ("''", "0"),
        ("NULL", "0"),
        ("@nope", "0"),
        ("-1", "18446744073709551615"),
        ("1.5 + 9999998", "10000000"),
        ("99999999999999999999", "9223372036854775807"),
        ("4294967297", "4294967297"),
        ("1e8", "100000000"),
        ("(99999999)", "99999999"),
        ("(SELECT 1 + 99999999)", "100000000"),
    ] {
        let expected = format!("1094 HY000 Unknown thread id: {unknown}");
        for kill in ["KILL", "KILL QUERY", "kill connection", "/* c */ KILL"] {
            let sql = format!("{kill} {id}");
            assert_eq!(error(&mut admin, &sql).await, expected, "{sql}");
        }
    }
    for (sql, expected) in [
        ("KILL", "1064 42000"),
        ("KILL QUERY", "1064 42000"),
        ("KILL 1, 2", "1064 42000"),
        ("KILL 5 6", "1064 42000"),
        ("KILL HARD 5", "1064 42000"),
        ("KILL abc", "1054 42S22"),
        ("KILL (SELECT id FROM t)", "1235 42000"),
        ("KILL (SELECT 1, 2)", "1241 21000"),
        ("KILL (SELECT 1 UNION SELECT 2)", "1242 21000"),
        ("KILL endless()", "1235 42000"),
    ] {
        let error = error(&mut admin, sql).await;
        assert!(error.starts_with(expected), "{sql}: {error}");
    }
    // One that names a connection, however it is given.
    let mut other = srv.conn().await;
    let id = other.id();
    all(&mut admin, &[&format!("SET @id = {id}")]).await;
    for sql in [
        format!("KILL QUERY '{id}'"),
        format!("KILL QUERY '{id}abc'"),
        "KILL QUERY @id".into(),
        "KILL QUERY @id + 0".into(),
        "KILL QUERY (SELECT @id)".into(),
        "PREPARE s FROM 'KILL QUERY ?'".into(),
        "EXECUTE s USING @id".into(),
        "CREATE PROCEDURE k(id BIGINT) KILL QUERY id".into(),
        "CALL k(@id)".into(),
    ] {
        all(&mut admin, &[&sql]).await;
    }
    assert_eq!(number(&mut other, "SELECT 1").await, 1);
    // In the binary protocol.
    assert_eq!(
        outcome(admin.exec_drop("KILL ?", (99_999_999,)).await),
        Err(Some("1094 HY000 Unknown thread id: 99999999".into()))
    );
    assert_eq!(outcome(admin.exec_drop("KILL ?", (id,)).await), Ok(()));
    assert_eq!(run(&mut other, "SELECT 1").await, Err(None));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_and_an_administrator_may_kill() {
    let srv =
        TestServer::start_with_tiers(&[("root", "rootpw", elyra_core::Privilege::Admin)]).await;
    let mut root = srv.conn_as("root", "rootpw").await;
    for sql in [
        "CREATE USER a IDENTIFIED BY 'password-a1'",
        "CREATE USER b IDENTIFIED BY 'password-b1'",
        "CREATE ROLE boss",
        "GRANT ALL ON *.* TO boss",
        "GRANT PROCESS ON *.* TO b",
        "GRANT EXECUTE ON elyra.* TO b",
        "GRANT boss TO b",
        "CREATE PROCEDURE k(id BIGINT) KILL QUERY id",
    ] {
        all(&mut root, &[sql]).await;
    }
    let mut a = srv.conn_as("a", "password-a1").await;
    let mut other_a = srv.conn_as("a", "password-a1").await;
    let mut b = srv.conn_as("b", "password-b1").await;
    all(&mut b, &["SET ROLE NONE"]).await;
    for (kill, victim) in [
        ("KILL", a.id()),
        ("KILL QUERY", a.id()),
        ("KILL", root.id()),
        ("KILL QUERY", root.id()),
    ] {
        // Not with PROCESS either, which shows the connection.
        assert_eq!(
            error(&mut b, &format!("{kill} {victim}")).await,
            format!("1095 HY000 You are not owner of thread {victim}")
        );
    }
    // Whoever asks, no such thread is no such thread.
    assert_eq!(
        error(&mut b, "KILL 99999999").await,
        "1094 HY000 Unknown thread id: 99999999"
    );
    assert_eq!(number(&mut a, "SELECT 1").await, 1);

    // One's own.
    all(&mut a, &[&format!("KILL {}", other_a.id())]).await;
    assert_eq!(run(&mut other_a, "SELECT 1").await, Err(None));
    // As an administrator by an active role, on a read-only server too.
    all(
        &mut b,
        &["SET ROLE boss", &format!("KILL QUERY {}", a.id())],
    )
    .await;
    srv.read_only.store(true, Ordering::Relaxed);
    all(&mut b, &[&format!("KILL QUERY {}", a.id())]).await;
    all(&mut root, &[&format!("KILL QUERY {}", a.id())]).await;
    assert_eq!(
        error(&mut a, &format!("KILL {}", b.id())).await,
        format!("1095 HY000 You are not owner of thread {}", b.id())
    );
    all(&mut root, &[&format!("KILL {}", a.id())]).await;
    assert_eq!(run(&mut a, "SELECT 1").await, Err(None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_has_not_logged_in_is_the_administrators_to_kill() {
    use tokio::io::AsyncReadExt;
    let srv =
        TestServer::start_with_tiers(&[("root", "rootpw", elyra_core::Privilege::Admin)]).await;
    let mut root = srv.conn_as("root", "rootpw").await;
    all(&mut root, &["CREATE USER a IDENTIFIED BY 'password-a1'"]).await;
    let mut a = srv.conn_as("a", "password-a1").await;
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", srv.port))
        .await
        .unwrap();
    let mut greeting = [0u8; 256];
    let read = stream.read(&mut greeting).await.unwrap();
    // Header, protocol version, server version, then the id.
    let version = greeting[5..read].iter().position(|&b| b == 0).unwrap();
    let at = 5 + version + 1;
    let id = u32::from_le_bytes(greeting[at..at + 4].try_into().unwrap());
    assert_eq!(
        error(&mut a, &format!("KILL {id}")).await,
        format!("1095 HY000 You are not owner of thread {id}")
    );
    all(&mut root, &[&format!("KILL {id}")]).await;
    assert_eq!(within(stream.read(&mut greeting)).await.unwrap(), 0);
    wait_until_gone(&mut root, id).await;
}

/// A statement that was answered with success is stored, and one answered with
/// 1317 is not, whenever the kill comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_committed_write_is_never_reported_as_interrupted() {
    let (srv, mut admin) = server().await;
    let mut victim = srv.conn().await;
    let kill = format!("KILL QUERY {}", victim.id());
    let stop = Arc::new(AtomicBool::new(false));
    let mut killers = Vec::new();
    for _ in 0..2 {
        let (stop, kill, mut killer) = (stop.clone(), kill.clone(), srv.conn().await);
        killers.push(tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                all(&mut killer, &[&kill]).await;
            }
        }));
    }
    all(
        &mut admin,
        &["CREATE FUNCTION add_rows(batch INT) RETURNS INT BEGIN \
             INSERT INTO copy SELECT id, batch FROM n; RETURN 1; END"],
    )
    .await;
    let (mut stored, mut interrupted) = (0i64, 0i64);
    let until = Instant::now() + Duration::from_secs(3);
    let mut batch = 0i64;
    while Instant::now() < until {
        batch += 1;
        let insert = format!("INSERT INTO copy SELECT id, {batch} FROM n");
        let call = format!("SELECT add_rows({batch})");
        // By itself, by a function, or in a transaction: then its COMMIT
        // decides.
        let statements: &[&str] = match batch % 3 {
            0 => &[&insert],
            1 => &[&call],
            _ => &["BEGIN", &insert, "COMMIT"],
        };
        let mut outcome = Ok(());
        for sql in statements {
            outcome = run(&mut victim, sql).await;
            if outcome.is_err() {
                break;
            }
        }
        match outcome {
            Ok(()) => stored += batch,
            Err(Some(e)) if e == INTERRUPTED => {
                interrupted += 1;
                while run(&mut victim, "ROLLBACK").await.is_err() {}
            }
            other => panic!("{other:?}"),
        }
    }
    stop.store(true, Ordering::Relaxed);
    for killer in killers {
        within(killer).await.unwrap();
    }
    assert!(interrupted > 0, "no kill came in time");
    let held: Option<i64> = admin
        .query_first("SELECT SUM(a) FROM copy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.unwrap_or(0), stored * 3000);
}

/// Many sessions kill each other at random. None hangs, none that nobody named
/// is hit, no session is interrupted more often than it was named, and at the
/// end no lock, transaction or list entry is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_killing_each_other_at_random() {
    const SESSIONS: usize = 12;
    let (srv, mut admin) = server().await;
    let srv = Arc::new(srv);
    all(
        &mut admin,
        &["CREATE TABLE acc (id INT PRIMARY KEY, a INT)"],
    )
    .await;
    all(
        &mut admin,
        &["INSERT INTO acc VALUES (0, 100), (1, 100), (2, 100), (3, 100)"],
    )
    .await;
    // Each session's id and how often it was named, by a KILL sent.
    let ids: Arc<Vec<AtomicU64>> = Arc::new((0..SESSIONS).map(|_| AtomicU64::new(0)).collect());
    let named: Arc<Vec<AtomicU64>> = Arc::new((0..SESSIONS).map(|_| AtomicU64::new(0)).collect());
    let until = Instant::now() + Duration::from_secs(6);
    let mut tasks = Vec::new();
    for me in 0..SESSIONS {
        let (srv, ids, named) = (srv.clone(), ids.clone(), named.clone());
        tasks.push(tokio::spawn(async move {
            let mut random = 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(me as u64 + 1);
            let mut next = move |below: u64| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                random % below
            };
            let mut conn = srv.conn().await;
            ids[me].store(conn.id().into(), Ordering::SeqCst);
            let (mut hits, mut lost) = (0u64, 0u64);
            while Instant::now() < until {
                let (from, to) = (next(4), next(4));
                let statements = match next(6) {
                    // Money moved within a transaction: none is made or lost.
                    0 | 1 => vec![
                        "BEGIN".to_string(),
                        format!("UPDATE acc SET a = a - 1 WHERE id = {from}"),
                        format!("UPDATE acc SET a = a + 1 WHERE id = {to}"),
                        "COMMIT".into(),
                    ],
                    2 => vec![
                        "SELECT COUNT(*) FROM (SELECT a FROM n WHERE id < 60) a, n b WHERE a.a + b.a < 0".into(),
                    ],
                    3 => vec!["LOCK TABLES t WRITE".into(), "UNLOCK TABLES".into()],
                    _ => {
                        // Session 0 is never named, and is never hit.
                        let victim = 1 + next(SESSIONS as u64 - 1) as usize;
                        let id = ids[victim].load(Ordering::SeqCst);
                        named[victim].fetch_add(1, Ordering::SeqCst);
                        let query = if next(3) > 0 { "QUERY" } else { "CONNECTION" };
                        vec![format!("KILL {query} {id}")]
                    }
                };
                let mut statements = VecDeque::from(statements);
                // After an error. It can be killed as well: then it runs again.
                let clean_up = || VecDeque::from(["ROLLBACK", "UNLOCK TABLES"].map(String::from));
                while let Some(sql) = statements.pop_front() {
                    match run(&mut conn, &sql).await {
                        Ok(()) => {}
                        Err(Some(e)) if e == INTERRUPTED => {
                            // One that closes its own connection is told so
                            // first: one kill, counted when it is closed.
                            if sql != format!("KILL CONNECTION {}", conn.id()) {
                                hits += 1;
                            }
                            statements = clean_up();
                        }
                        // A kill of one gone already; a write conflict.
                        Err(Some(e)) if e.starts_with("1094") => {}
                        Err(Some(e)) if e.starts_with("1213") || e.starts_with("1205") => {
                            statements = clean_up();
                        }
                        Err(None) => {
                            lost += 1;
                            conn = srv.conn().await;
                            ids[me].store(conn.id().into(), Ordering::SeqCst);
                            break;
                        }
                        Err(Some(e)) => panic!("{sql}: {e}"),
                    }
                }
            }
            (me, hits, lost)
        }));
    }
    let (mut hits, mut lost) = (0, 0);
    for task in tasks {
        let (me, hit, gone) = within(task).await.unwrap();
        let named = named[me].load(Ordering::SeqCst);
        assert!(
            hit + gone <= named,
            "session {me}: named {named} times, hit {hit} and closed {gone} times"
        );
        hits += hit;
        lost += gone;
    }
    assert!(hits > 0 && lost > 0, "hit {hits}, closed {lost}");
    // Every row and table is free, and the sum is what it was.
    all(&mut admin, &["LOCK TABLES t WRITE, acc WRITE"]).await;
    all(&mut admin, &["UNLOCK TABLES", "UPDATE acc SET a = a + 1"]).await;
    assert_eq!(number(&mut admin, "SELECT SUM(a) FROM acc").await, 404);
    within(async {
        loop {
            let rows: Vec<mysql_async::Row> = admin.query("SHOW PROCESSLIST").await.unwrap();
            if rows.len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn kill_ends_an_idle_tls_connection() {
    let srv = TestServer::start_with_tls().await;
    let mut admin = srv.conn().await;
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(srv.port)
        .user(Some("root"))
        .prefer_socket(false)
        .ssl_opts(Some(
            mysql_async::SslOpts::default().with_danger_accept_invalid_certs(true),
        ));
    let mut victim = Conn::new(opts).await.unwrap();
    assert_eq!(number(&mut victim, "SELECT 1").await, 1);
    all(&mut admin, &[&format!("KILL {}", victim.id())]).await;
    wait_until_gone(&mut admin, victim.id()).await;
    assert_eq!(run(&mut victim, "SELECT 1").await, Err(None));
}

/// A sleep that is killed answers 1 where no row is read, and the statement
/// goes on; one in the rows of a table ends the statement.
#[tokio::test(flavor = "multi_thread")]
async fn kill_query_wakes_a_sleep() {
    let (srv, mut admin) = server().await;
    let mut victim = srv.conn().await;
    for (sql, then, answer) in [
        ("SELECT SLEEP(50)", "SELECT 7", 7),
        ("DO SLEEP(50)", "SELECT 7", 7),
        ("SET @slept = SLEEP(50)", "SELECT @slept", 1),
    ] {
        let outcome;
        (victim, outcome) = kill_running(&mut admin, victim, sql, "KILL QUERY").await;
        assert_eq!(outcome, Ok(()), "{sql}");
        assert_eq!(number(&mut victim, then).await, answer, "{sql}");
    }
    for sql in [
        "SELECT SLEEP(50) FROM t",
        "SELECT id FROM t WHERE SLEEP(50) = 0",
        "UPDATE t SET a = SLEEP(50)",
        "INSERT INTO copy SELECT id, SLEEP(50) FROM t",
        "DELETE FROM t WHERE SLEEP(50) = 0",
        "SELECT BENCHMARK(1000000000000, MD5('a')) FROM t",
    ] {
        let outcome;
        (victim, outcome) = kill_running(&mut admin, victim, sql, "KILL QUERY").await;
        assert_eq!(outcome, Err(Some(INTERRUPTED.into())), "{sql}");
    }
    assert_eq!(number(&mut admin, "SELECT SUM(a) FROM t").await, 1);
    assert_eq!(number(&mut admin, "SELECT COUNT(*) FROM copy").await, 0);
    let (_, outcome) = kill_running(&mut admin, victim, "SELECT SLEEP(50)", "KILL").await;
    assert!(outcome.is_err());

    // What a killed sleep answers.
    let mut victim = srv.conn().await;
    let id = victim.id();
    let task = tokio::spawn(async move { number(&mut victim, "SELECT SLEEP(50)").await });
    wait_until_running(&mut admin, id, "SELECT SLEEP(50)").await;
    all(&mut admin, &[&format!("KILL QUERY {id}")]).await;
    assert_eq!(within(task).await.unwrap(), 1);
}

/// More sleeps than there are workers leave the others theirs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sleeps_hold_no_worker() {
    let (srv, mut admin) = server().await;
    for sql in ["SELECT SLEEP(2)", "SELECT SLEEP(2) FROM t"] {
        let mut sleepers = Vec::new();
        for _ in 0..40 {
            let mut conn = srv.conn().await;
            sleepers.push(tokio::spawn(async move { number(&mut conn, sql).await }));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(number(&mut admin, "SELECT SUM(a) FROM t").await, 1);
        assert!(sleepers.iter().all(|s| !s.is_finished()), "{sql}");
        for sleeper in sleepers {
            assert_eq!(within(sleeper).await.unwrap(), 0);
        }
    }
}

/// Run `sql` on a connection of its own and leave while it runs.
async fn leave(server: &TestServer, watcher: &mut Conn, sql: &str) -> u32 {
    let mut conn = server.conn().await;
    let id = conn.id();
    let statement = sql.to_string();
    let task = tokio::spawn(async move { run(&mut conn, &statement).await });
    wait_until_running(watcher, id, sql).await;
    task.abort();
    let _ = task.await;
    id
}

/// A query stops when its client is gone; what writes runs to its end, as in
/// MySQL, and so do the statements after it in the same text.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_stops_when_its_client_is_gone() {
    let server = TestServer::start().await;
    let mut conn = server.conn().await;
    all(
        &mut conn,
        &[
            "CREATE TABLE w (n INT)",
            "CREATE FUNCTION fw(a INT) RETURNS INT MODIFIES SQL DATA BEGIN INSERT INTO w VALUES (a); RETURN SLEEP(2); END",
        ],
    )
    .await;

    let started = Instant::now();
    let id = leave(&server, &mut conn, "SELECT SLEEP(50)").await;
    wait_until_gone(&mut conn, id).await;
    assert!(started.elapsed() < Duration::from_secs(40), "it ran on");

    let writes = ["INSERT INTO w SELECT SLEEP(2)", "SELECT fw(7)"];
    for (i, sql) in writes.into_iter().enumerate() {
        let id = leave(&server, &mut conn, sql).await;
        wait_until_gone(&mut conn, id).await;
        let rows = number(&mut conn, "SELECT COUNT(*) FROM w").await;
        assert_eq!(rows, i as i64 + 1, "{sql}");
    }

    // One that waits for its answer gets it.
    assert_eq!(number(&mut conn, "SELECT SLEEP(2.5)").await, 0);
}

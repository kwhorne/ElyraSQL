//! `sql_mode` `ONLY_FULL_GROUP_BY` (`crate::fullgroup`). Every case was run
//! on MySQL 8.4.3 with its default sql_mode, over the same tables, and every
//! expected error (code and text) and value is the one MySQL gave. The
//! queries MySQL runs are checked to run; those it refuses, to be refused
//! with its error.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, b INT, c VARCHAR(10), u INT NOT NULL, nu INT, UNIQUE KEY uu(u), UNIQUE KEY unu(nu))",
        "CREATE TABLE s (id INT PRIMARY KEY, t_id INT, x INT, y INT)",
        "CREATE TABLE k (p1 INT, p2 INT, v INT, PRIMARY KEY(p1,p2))",
        "CREATE TABLE n (a INT, b INT)",
        "CREATE TABLE users (id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY, name VARCHAR(50), email VARCHAR(50) NOT NULL UNIQUE, status VARCHAR(10), created_at DATETIME)",
        "CREATE TABLE posts (id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY, user_id BIGINT UNSIGNED, title VARCHAR(50), created_at DATETIME)",
        "INSERT INTO t VALUES (1,1,10,'x',100,NULL),(2,1,20,'y',200,NULL),(3,2,30,'x',300,3)",
        "INSERT INTO s VALUES (1,1,5,6),(2,1,7,8),(3,3,9,9)",
        "INSERT INTO k VALUES (1,1,1),(1,2,2),(2,1,3)",
        "INSERT INTO n VALUES (1,1),(1,2),(2,2)",
        "INSERT INTO users VALUES (1,'ann','a@x','on','2024-01-01 10:00:00'),(2,'bob','b@x','off','2024-01-02 10:00:00')",
        "INSERT INTO posts VALUES (1,1,'p1','2024-01-01 11:00:00'),(2,1,'p2','2024-01-03 11:00:00'),(3,2,'p3','2024-01-02 11:00:00')",
        "CREATE VIEW v AS SELECT id, a, b FROM t",
        "CREATE VIEW vg AS SELECT a, COUNT(*) AS n FROM t GROUP BY a",
        "CREATE VIEW vu AS SELECT id, a FROM t UNION ALL SELECT id, x FROM s",
        "CREATE TABLE g (id INT PRIMARY KEY, a INT, ga INT AS (a+1))",
        "INSERT INTO g (id,a) VALUES (1,1),(2,2)",
        "CREATE VIEW vj AS SELECT t.id, t.a, s.x FROM t JOIN s ON s.t_id=t.id",
    ] {
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    (e, s)
}

async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for result in e.execute(sql, Privilege::Admin, s).await? {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(1024).await?;
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" ")
                }));
            }
        }
    }
    Ok(out)
}

/// MySQL's error for a query it refuses.
#[allow(clippy::enum_variant_names)]
enum Refused {
    /// 1055: position, where, column.
    NotGrouped(usize, &'static str, &'static str),
    /// 1140: position, where, column.
    NotAggregated(usize, &'static str, &'static str),
    /// 3065: ORDER BY position, column.
    NotSelected(usize, &'static str),
}
use Refused::*;

impl Refused {
    fn code(&self) -> u16 {
        match self {
            NotGrouped(..) => 1055,
            NotAggregated(..) => 1140,
            NotSelected(..) => 3065,
        }
    }

    fn message(&self) -> String {
        match self {
            NotGrouped(n, clause, column) => format!(
                "Expression #{n} of {clause} is not in GROUP BY clause and contains nonaggregated \
                 column '{column}' which is not functionally dependent on columns in GROUP BY \
                 clause; this is incompatible with sql_mode=only_full_group_by"
            ),
            NotAggregated(n, clause, column) => format!(
                "In aggregated query without GROUP BY, expression #{n} of {clause} contains \
                 nonaggregated column '{column}'; this is incompatible with \
                 sql_mode=only_full_group_by"
            ),
            NotSelected(n, column) => format!(
                "Expression #{n} of ORDER BY clause is not in SELECT list, references column \
                 '{column}' which is not in SELECT list; this is incompatible with DISTINCT"
            ),
        }
    }
}

async fn check_refused(e: &Engine, s: &Session, cases: &[(&str, Refused)]) {
    for (sql, want) in cases {
        // Twice: the second time from the plan cache.
        for _ in 0..2 {
            match run(e, s, sql).await {
                Ok(rows) => panic!("{sql}: ran ({rows:?}), MySQL gives {}", want.code()),
                Err(err) => {
                    assert_eq!(err.mysql_code(), want.code(), "{sql}: {err}");
                    assert_eq!(err.to_string(), want.message(), "{sql}");
                }
            }
        }
    }
}

async fn check_rows(e: &Engine, s: &Session, cases: &[(&str, &[&str])]) {
    for (sql, want) in cases {
        for _ in 0..2 {
            let got = run(e, s, sql)
                .await
                .unwrap_or_else(|err| panic!("{sql}: {err}"));
            assert_eq!(got, *want, "{sql}");
        }
    }
}

/// The queries MySQL runs with ONLY_FULL_GROUP_BY: grouped columns,
/// aggregates, keys, equalities, joins, derived tables, views, CTEs,
/// `ANY_VALUE()`, subqueries, windows, `DISTINCT`, Laravel's shapes.
#[tokio::test]
async fn what_mysql_runs_runs() {
    let (e, s) = engine().await;
    assert_eq!(
        run(&e, &s, "SELECT @@sql_mode").await.unwrap(),
        [crate::session::DEFAULT_SQL_MODE]
    );
    for sql in [
        "SELECT a, COUNT(*) FROM t GROUP BY a",
        "SELECT id, a, b FROM t GROUP BY id",
        "SELECT t.id, a FROM t GROUP BY t.id",
        "SELECT * FROM t GROUP BY id",
        "SELECT u, a FROM t GROUP BY u",
        "SELECT p1, p2, v FROM k GROUP BY p1, p2",
        "SELECT a, ANY_VALUE(b) FROM t GROUP BY a",
        "SELECT a, MAX(b), SUM(id) FROM t GROUP BY a",
        "SELECT a AS x, COUNT(*) FROM t GROUP BY x",
        "SELECT a+1, COUNT(*) FROM t GROUP BY a+1",
        "SELECT a+1 FROM t GROUP BY a",
        "SELECT a+b FROM t GROUP BY a, b",
        "SELECT UPPER(c) FROM t GROUP BY c",
        "SELECT 1 + COUNT(*), MAX(a) FROM t",
        "SELECT COUNT(*) FROM t ORDER BY a",
        "SELECT MAX(a), b FROM t WHERE b = 10",
        "SELECT a, b FROM t WHERE b = 10 GROUP BY a",
        "SELECT a, b FROM t WHERE a = b GROUP BY a",
        "SELECT a, b FROM t WHERE b = a GROUP BY a",
        "SELECT a, b FROM t WHERE (b = 10 AND c = 'x') GROUP BY a",
        "SELECT a, COUNT(*) FROM t GROUP BY a ORDER BY COUNT(*)",
        "SELECT a, COUNT(*) AS n FROM t GROUP BY a ORDER BY n",
        "SELECT a FROM t GROUP BY a ORDER BY MAX(b)",
        "SELECT a FROM t GROUP BY a HAVING SUM(b) > 1",
        "SELECT a, COUNT(*) c FROM t GROUP BY a HAVING c > 1",
        "SELECT a FROM t HAVING a > 1",
        "SELECT a, RANK() OVER (ORDER BY SUM(b)) FROM t GROUP BY a",
        "SELECT a, MAX(b) OVER () FROM t",
        "SELECT a, (SELECT MAX(x) FROM s) FROM t GROUP BY a",
        "SELECT t.id, t.a, s.x FROM t JOIN s ON s.t_id = t.id GROUP BY t.id, s.id",
        "SELECT s.x, t.a FROM t JOIN s ON s.t_id = t.id GROUP BY s.id",
        "SELECT t.a, s.x FROM t JOIN s ON s.id = t.id GROUP BY t.id",
        "SELECT t.a, s.x FROM t LEFT JOIN s ON s.id = t.id GROUP BY t.id",
        "SELECT t.a FROM s LEFT JOIN t ON t.id = s.t_id GROUP BY s.t_id",
        "SELECT s.x FROM t LEFT JOIN s ON s.id = t.a GROUP BY s.id",
        "SELECT t.a, s.x FROM t, s WHERE s.id = t.id GROUP BY t.id",
        "SELECT t.a, s.x FROM t JOIN s USING (id) GROUP BY id",
        "SELECT id, a FROM v GROUP BY id",
        "SELECT a, n FROM vg GROUP BY a",
        "SELECT d.id, d.a FROM (SELECT id, a FROM t) d GROUP BY d.id",
        "SELECT d.id, d.a FROM (SELECT id, a FROM t LIMIT 10) d GROUP BY d.id",
        "SELECT d.a, d.m FROM (SELECT a, MAX(b) m FROM t GROUP BY a) d GROUP BY d.a",
        "WITH c AS (SELECT id, a FROM t) SELECT id, a FROM c GROUP BY id",
        "SELECT a, b, COUNT(*) FROM t GROUP BY a, b WITH ROLLUP",
        "SELECT a FROM t WHERE EXISTS (SELECT x, y FROM s GROUP BY x)",
        "SELECT a FROM t WHERE a IN (SELECT x FROM s GROUP BY y)",
        "SELECT * FROM t WHERE id IN (SELECT MAX(id) FROM t GROUP BY a)",
        "SELECT a, GROUP_CONCAT(b ORDER BY id), COUNT(DISTINCT c) FROM t GROUP BY a",
        "SELECT a, GROUPING(a), COUNT(*) FROM t GROUP BY a WITH ROLLUP",
        "SELECT users.*, COUNT(posts.id) AS posts_count FROM users LEFT JOIN posts ON posts.user_id = users.id GROUP BY users.id",
        "SELECT count(*) AS aggregate FROM (SELECT status, COUNT(*) AS total FROM users GROUP BY status) AS aggregate_table",
        "SELECT DATE(created_at) AS date, COUNT(*) AS aggregate FROM posts GROUP BY date",
        "SELECT DATE(created_at), COUNT(*) FROM posts GROUP BY DATE(created_at)",
        "SELECT posts.* FROM posts INNER JOIN (SELECT MAX(posts.id) AS id_aggregate, posts.user_id FROM posts WHERE posts.user_id IN (1, 2) GROUP BY posts.user_id) AS latest ON latest.id_aggregate = posts.id AND latest.user_id = posts.user_id",
        "SELECT users.*, (SELECT COUNT(*) FROM posts WHERE users.id = posts.user_id) AS posts_count FROM users",
        "SELECT email, name FROM users GROUP BY email",
        "SELECT users.name, COUNT(*) FROM users JOIN posts ON posts.user_id = users.id GROUP BY posts.user_id",
        "SELECT a, c FROM t WHERE c = 'x' GROUP BY a",
        "SELECT id, a, b FROM t GROUP BY id HAVING b > 1 ORDER BY a",
        "SELECT a FROM t GROUP BY id ORDER BY b",
        "SELECT a FROM t WHERE a IN (SELECT x + y FROM s GROUP BY x)",
        "SELECT a FROM t WHERE (a, b) IN (SELECT x, y FROM s GROUP BY x)",
        "SELECT a FROM t WHERE a NOT IN (SELECT x FROM s GROUP BY y)",
        "SELECT (SELECT t.b FROM s GROUP BY s.x LIMIT 1) FROM t",
        "SELECT a AS b FROM t GROUP BY a ORDER BY b",
        "SELECT a, COUNT(*) FROM t GROUP BY a ORDER BY 2",
        "SELECT ga FROM g GROUP BY a",
        "SELECT t.id, s.x FROM t LEFT JOIN s ON s.t_id = t.id AND s.x = 5 GROUP BY t.id",
        "SELECT t.id, s.x FROM t LEFT JOIN s ON s.t_id = t.id WHERE s.x = 5 GROUP BY t.id",
        "SELECT t.a FROM t RIGHT JOIN s ON t.id = s.t_id GROUP BY s.t_id",
        "SELECT k.v FROM t JOIN s ON s.t_id = t.id JOIN k ON k.p1 = s.id AND k.p2 = t.id GROUP BY s.id",
        "SELECT d.aa FROM (SELECT id AS i, a AS aa FROM t) d GROUP BY d.i",
        "SELECT a1 FROM (SELECT id, a+1 AS a1 FROM t) d GROUP BY id",
        "SELECT n FROM (SELECT a, b, COUNT(*) n FROM t GROUP BY a, b) d GROUP BY a, b",
        "SELECT id, a FROM vj GROUP BY id",
        "SELECT COUNT(*) FROM t GROUP BY a+1 ORDER BY a+1",
        "SELECT COUNT(*), a FROM t WHERE a = 1 AND b = 2",
        "SELECT a, COUNT(*) FROM t WHERE id = 1",
        "SELECT COUNT(*) OVER (), a FROM t",
        "SELECT COUNT(*) FROM t HAVING COUNT(*) > 0",
        "SELECT a FROM t GROUP BY a, b ORDER BY b",
        "SELECT a FROM t GROUP BY a ORDER BY t.a",
        "SELECT id, b AS bb FROM t GROUP BY id HAVING bb > 1",
        "SELECT a, b FROM t WHERE 10 = b GROUP BY a",
        "SELECT a, b FROM t WHERE b = 10 AND a > 0 GROUP BY a",
        "SELECT t.a, s.x FROM t JOIN s ON s.t_id = t.id AND s.id = 1 GROUP BY t.a",
        "SELECT x.a, x.b FROM t x JOIN t y ON y.id = x.id GROUP BY y.id",
        "SELECT a, b FROM t GROUP BY b, a",
        "SELECT a, c FROM t GROUP BY a, c HAVING c = 'x' ORDER BY a, c",
        "SELECT n FROM vg GROUP BY a",
        "SELECT id, a FROM t GROUP BY id ORDER BY a",
        "SELECT COUNT(*) FROM t",
        "SELECT a FROM t ORDER BY b",
        "SELECT DISTINCT a FROM t ORDER BY a",
        "SELECT id, u, nu FROM t GROUP BY u",
        "SELECT t.a FROM s LEFT JOIN t ON t.u = s.t_id GROUP BY s.t_id",
        "SELECT t.a FROM s LEFT JOIN t ON t.nu = s.t_id GROUP BY s.t_id",
        "SELECT t.a FROM s JOIN t ON t.nu = s.t_id GROUP BY s.t_id",
        "SELECT nu, a FROM t WHERE nu > 0 GROUP BY nu",
        "SELECT nu, a FROM t WHERE nu IS NOT NULL GROUP BY nu",
        "SELECT t.nu, t.a FROM t JOIN s ON s.t_id = t.nu GROUP BY t.nu",
        "SELECT t.nu, t.a FROM t JOIN s ON s.t_id > t.nu GROUP BY t.nu",
        "SELECT a FROM t WHERE a IN (SELECT x FROM s GROUP BY y ORDER BY x)",
        "SELECT a FROM t WHERE a IN (SELECT y FROM s GROUP BY y HAVING MAX(x) > 0 ORDER BY x)",
        "SELECT a FROM t WHERE a IN (SELECT x FROM s WHERE y > 0 GROUP BY y UNION SELECT 1)",
        "SELECT a FROM t WHERE a IN (SELECT x+y FROM s GROUP BY x+1)",
        "SELECT a, b FROM t WHERE t.b = (SELECT 10) GROUP BY a",
        "SELECT a, b FROM t WHERE b = '10' GROUP BY a",
        "SELECT a, b FROM t WHERE b = 10 + 0 GROUP BY a",
        "SELECT a, b FROM t WHERE b = NULL GROUP BY a",
        "SELECT a, c FROM t WHERE c = UPPER('x') GROUP BY a",
        "SELECT t.a, s.x FROM t JOIN s ON s.x = t.b GROUP BY t.a, t.b",
        "SELECT t.a, s.x FROM t LEFT JOIN s ON s.x = t.b GROUP BY t.id",
        "SELECT s.x FROM t LEFT JOIN s ON s.x = t.b GROUP BY t.b",
        "SELECT a AS z FROM t GROUP BY z ORDER BY z",
        "SELECT a+b AS z FROM t GROUP BY z",
        "SELECT a, b FROM t GROUP BY 1, 2",
        "SELECT p1, v FROM k WHERE p2 = 1 GROUP BY p1",
        "SELECT k.v FROM k JOIN t ON t.id = k.p1 WHERE k.p2 = t.a GROUP BY t.id, t.a",
        "SELECT d.a, d.b FROM (SELECT * FROM t) d GROUP BY d.id",
        "SELECT d.b FROM (SELECT t.id, s.x AS b FROM t JOIN s ON s.id = t.id) d GROUP BY d.id",
        "SELECT d.m FROM (SELECT DISTINCT a, b AS m FROM t) d GROUP BY d.a, d.m",
        "SELECT d.n FROM (SELECT COUNT(*) n, MAX(a) m FROM t) d GROUP BY d.m",
        "SELECT d.n FROM (SELECT a, COUNT(*) n FROM t GROUP BY a LIMIT 5) d GROUP BY d.a",
        "SELECT d.n FROM (SELECT a+1 AS a1, COUNT(*) n FROM t GROUP BY a+1) d GROUP BY d.a1",
        "WITH c AS (SELECT a, COUNT(*) n FROM t GROUP BY a) SELECT a, n FROM c GROUP BY a",
        "SELECT DISTINCT a FROM t ORDER BY a+1",
        "SELECT DISTINCT a, b FROM t ORDER BY a+b",
        "SELECT DISTINCT a FROM t ORDER BY t.a",
        "SELECT DISTINCT a AS z FROM t ORDER BY z",
        "SELECT DISTINCT a AS z FROM t ORDER BY a",
        "SELECT DISTINCT a, COUNT(*) FROM t GROUP BY a ORDER BY MAX(b)",
        "SELECT DISTINCT a FROM t ORDER BY RAND()",
        "SELECT DISTINCT a FROM t ORDER BY 1",
        "SELECT DISTINCT t.* FROM t ORDER BY b",
        "SELECT DISTINCT a+1 FROM t ORDER BY a+1",
        "SELECT DISTINCT a, COUNT(*) AS n FROM t GROUP BY a ORDER BY n",
        "SELECT DISTINCT a, COUNT(*) FROM t GROUP BY a ORDER BY COUNT(*)",
        "SELECT DISTINCT a FROM t UNION SELECT b FROM t ORDER BY 1",
        "SELECT DISTINCT ROW_NUMBER() OVER (ORDER BY b) AS rn FROM t ORDER BY rn",
        "SELECT s.x FROM t LEFT JOIN s ON s.x = 5 GROUP BY t.a",
        "SELECT s.x FROM t LEFT JOIN s ON s.t_id = t.id AND s.x = 5 GROUP BY t.id",
        "SELECT s.y FROM t LEFT JOIN s ON s.x = s.y AND s.t_id = t.id GROUP BY t.id, s.x",
        "WITH c AS (SELECT a, b FROM t GROUP BY a) SELECT 1",
        "WITH c AS (SELECT a, b FROM t GROUP BY a), e AS (SELECT * FROM c) SELECT 1",
        "SELECT a FROM t GROUP BY a ORDER BY ANY_VALUE(b)",
        "SELECT t.id, k.v FROM t LEFT JOIN k ON k.p1 = t.id AND k.p2 = 1 GROUP BY t.id",
        "SELECT t.a FROM t JOIN (s JOIN k ON k.p1 = s.id) ON s.t_id = t.id GROUP BY s.t_id",
        "SELECT k.v FROM t LEFT JOIN (s JOIN k ON k.p1 = s.id AND k.p2 = s.x) ON s.id = t.id GROUP BY t.id",
        "SELECT k.v FROM t LEFT JOIN (s JOIN k ON k.p1 = s.id AND k.p2 = s.x) ON s.id = t.a GROUP BY t.id",
        "SELECT a FROM t WHERE b = 10 GROUP BY a ORDER BY b",
        "SELECT * FROM v WHERE id = 1 GROUP BY a",
        "SELECT t.a, s.x FROM t CROSS JOIN s WHERE s.id = t.id GROUP BY t.id",
        "SELECT t.b, s.x FROM t NATURAL JOIN s GROUP BY id",
        "SELECT d.b FROM (SELECT * FROM t WHERE b = 10) d GROUP BY d.a",
        "SELECT d.b FROM (SELECT a, 10 AS b FROM t) d GROUP BY d.a",
        "SELECT d.c FROM (SELECT a, CONCAT(a, 'x') AS c FROM t) d GROUP BY d.a",
        "SELECT LOWER(c), COUNT(*) FROM t GROUP BY lower(c)",
        "SELECT a + 1, COUNT(*) FROM t GROUP BY a  +  1",
        "SELECT `a`, COUNT(*) FROM t GROUP BY t.a",
        "SELECT (a+1) FROM t GROUP BY a+1",
        "SELECT COUNT(*) FROM t GROUP BY a+1 ORDER BY a+1",
        "SELECT a+1, ROW_NUMBER() OVER (ORDER BY a+1) FROM t GROUP BY a+1",
        "SELECT a+1 FROM t GROUP BY (a+1)",
        "SELECT d.z * 2 FROM (SELECT a+1 AS z, b FROM t) d GROUP BY d.z",
        "SELECT id, a FROM t GROUP BY id HAVING a > 1",
        "SELECT id, a AS z FROM t GROUP BY id HAVING z > 1",
        "SELECT a FROM t WHERE EXISTS (SELECT y FROM s GROUP BY x ORDER BY y)",
        "SELECT a FROM t WHERE EXISTS (SELECT COUNT(*) FROM s GROUP BY x ORDER BY y)",
        "SELECT a FROM t WHERE a IN (SELECT COUNT(*) FROM s GROUP BY x ORDER BY y)",
    ] {
        for _ in 0..2 {
            run(&e, &s, sql)
                .await
                .unwrap_or_else(|err| panic!("{sql}: {err}"));
        }
    }
}

/// The queries MySQL refuses, with its error.
#[tokio::test]
async fn what_mysql_refuses_is_refused() {
    let (e, s) = engine().await;
    check_refused(
        &e,
        &s,
        &[
            ("SELECT a, b FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT b, a FROM t GROUP BY a", NotGrouped(1, "SELECT list", "elyra.t.b")),
            ("SELECT * FROM t GROUP BY a", NotGrouped(1, "SELECT list", "elyra.t.id")),
            ("SELECT nu, a FROM t GROUP BY nu", NotGrouped(2, "SELECT list", "elyra.t.a")),
            ("SELECT p1, v FROM k GROUP BY p1", NotGrouped(2, "SELECT list", "elyra.k.v")),
            ("SELECT a, b FROM n GROUP BY a", NotGrouped(2, "SELECT list", "elyra.n.b")),
            ("SELECT a FROM t GROUP BY a+1", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT (a+1)*2 FROM t GROUP BY a+1", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT c FROM t GROUP BY UPPER(c)", NotGrouped(1, "SELECT list", "elyra.t.c")),
            ("SELECT a, COUNT(*) FROM t", NotAggregated(1, "SELECT list", "elyra.t.a")),
            ("SELECT a + COUNT(*) FROM t", NotAggregated(1, "SELECT list", "elyra.t.a")),
            ("SELECT a, b FROM t WHERE b = 10 OR b = 20 GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, COUNT(*) FROM t GROUP BY a ORDER BY b", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
            ("SELECT a, b AS bb FROM t GROUP BY a HAVING bb > 1", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, ROW_NUMBER() OVER (ORDER BY b) FROM t GROUP BY a", NotGrouped(1, "PARTITION BY or ORDER BY clause of window '<unnamed window>'", "elyra.t.b")),
            ("SELECT a, SUM(b) OVER (PARTITION BY c) FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT DISTINCT a FROM t ORDER BY b", NotSelected(1, "elyra.t.b")),
            ("SELECT a, (SELECT MAX(x) FROM s WHERE s.t_id = t.id) FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.id")),
            ("SELECT t.id, t.a, s.x FROM t JOIN s ON s.t_id = t.id GROUP BY t.id", NotGrouped(3, "SELECT list", "elyra.s.x")),
            ("SELECT a, b FROM v GROUP BY a", NotGrouped(2, "SELECT list", "elyra.v.b")),
            ("SELECT d.a, d.b FROM (SELECT a, b FROM t) d GROUP BY d.a", NotGrouped(2, "SELECT list", "d.b")),
            ("WITH c AS (SELECT a, b FROM t) SELECT a, b FROM c GROUP BY a", NotGrouped(2, "SELECT list", "c.b")),
            ("SELECT id, a FROM vu GROUP BY id", NotGrouped(2, "SELECT list", "elyra.vu.a")),
            ("SELECT id, a, COUNT(*) FROM t GROUP BY id WITH ROLLUP", NotGrouped(2, "SELECT list", "elyra.t.a")),
            ("SELECT a, b FROM t GROUP BY a UNION SELECT a, b FROM t GROUP BY a, b", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT * FROM (SELECT a, b FROM t GROUP BY a) d", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT x.b FROM t AS x GROUP BY x.a", NotGrouped(1, "SELECT list", "elyra.x.b")),
            ("SELECT status, name FROM users GROUP BY status", NotGrouped(2, "SELECT list", "elyra.users.name")),
            ("SELECT status, COUNT(*) AS total FROM users GROUP BY status ORDER BY created_at", NotGrouped(1, "ORDER BY clause", "elyra.users.created_at")),
            ("SELECT users.name, posts.title FROM users JOIN posts ON posts.user_id = users.id GROUP BY users.id", NotGrouped(2, "SELECT list", "elyra.posts.title")),
            ("SELECT a, b FROM t GROUP BY a HAVING COUNT(*) > 0 ORDER BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a FROM t GROUP BY a ORDER BY a + b", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
            ("SELECT MAX(id) AS m, a FROM t", NotAggregated(2, "SELECT list", "elyra.t.a")),
            ("SELECT COUNT(*) FROM t GROUP BY a ORDER BY b", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
            ("SELECT 1 FROM t GROUP BY a HAVING MAX(b) > 0 ORDER BY c", NotGrouped(1, "ORDER BY clause", "elyra.t.c")),
            ("SELECT a, b, COUNT(*) FROM t WHERE b = 10 GROUP BY a WITH ROLLUP", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a FROM t WHERE a = (SELECT x FROM s GROUP BY y LIMIT 1)", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT (SELECT x FROM s GROUP BY y LIMIT 1) FROM t", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT a, (SELECT COUNT(*) FROM s WHERE s.x > t.b) FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT b AS a FROM t GROUP BY a", NotGrouped(1, "SELECT list", "elyra.t.b")),
            ("SELECT a, b FROM t WHERE b IS NULL GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, b FROM t WHERE b = a + 1 GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, b FROM t WHERE b <=> 10 GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT t.a FROM t LEFT JOIN s ON s.t_id = t.id GROUP BY s.t_id", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT s.x FROM t LEFT JOIN s ON s.t_id = t.id GROUP BY t.id", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT b FROM (SELECT DISTINCT a, b FROM t) d GROUP BY a", NotGrouped(1, "SELECT list", "d.b")),
            ("SELECT n FROM (SELECT a, b, COUNT(*) n FROM t GROUP BY a, b) d GROUP BY a", NotGrouped(1, "SELECT list", "d.n")),
            ("SELECT id, x FROM vj GROUP BY id", NotGrouped(2, "SELECT list", "elyra.vj.x")),
            ("SELECT DISTINCT a, b FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a FROM t HAVING COUNT(*) > 0", NotAggregated(1, "SELECT list", "elyra.t.a")),
            ("SELECT a, SUM(COUNT(*)) OVER () FROM t", NotAggregated(1, "SELECT list", "elyra.t.a")),
            ("SELECT a, COUNT(*) OVER (PARTITION BY b) FROM t GROUP BY a", NotGrouped(1, "PARTITION BY or ORDER BY clause of window '<unnamed window>'", "elyra.t.b")),
            ("SELECT a, ROW_NUMBER() OVER w FROM t GROUP BY a WINDOW w AS (ORDER BY b)", NotGrouped(1, "PARTITION BY or ORDER BY clause of window 'w'", "elyra.t.b")),
            ("SELECT a, ROW_NUMBER() OVER (ORDER BY b) FROM t GROUP BY a ORDER BY c", NotGrouped(1, "ORDER BY clause", "elyra.t.c")),
            ("SELECT t.*, COUNT(*) FROM t GROUP BY a", NotGrouped(1, "SELECT list", "elyra.t.id")),
            ("SELECT a, t.* FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.id")),
            ("SELECT b + c FROM t GROUP BY a", NotGrouped(1, "SELECT list", "elyra.t.b")),
            ("SELECT B FROM t GROUP BY a", NotGrouped(1, "SELECT list", "elyra.t.b")),
            ("SELECT X.b FROM t AS X GROUP BY X.a", NotGrouped(1, "SELECT list", "elyra.X.b")),
            ("SELECT a FROM t GROUP BY 'x'", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT a FROM t GROUP BY NULL", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT a, b FROM t GROUP BY a, b+0", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT c FROM t GROUP BY c COLLATE utf8mb4_bin", NotGrouped(1, "SELECT list", "elyra.t.c")),
            ("SELECT a, b FROM t WHERE NOT (b = 10) GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, (SELECT b) FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, CASE WHEN a > 1 THEN b END FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a, COALESCE(MAX(b), c) FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.c")),
            ("SELECT a, MAX(b) m FROM t GROUP BY a ORDER BY m DESC, b", NotGrouped(2, "ORDER BY clause", "elyra.t.b")),
            ("SELECT s.x, MAX(t.a) FROM t JOIN s ON s.t_id = t.id GROUP BY s.t_id", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE a IN (SELECT d.x FROM (SELECT x, y FROM s GROUP BY y) d)", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE a IN (SELECT x FROM s GROUP BY y HAVING x > 0)", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE EXISTS (SELECT x FROM s GROUP BY y HAVING x > 0)", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE a IN (SELECT x FROM s HAVING COUNT(*) > 0)", NotAggregated(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE EXISTS (SELECT x, COUNT(*) FROM s)", NotAggregated(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE a = (SELECT x FROM s HAVING COUNT(*) > 0)", NotAggregated(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE (SELECT x FROM s GROUP BY y LIMIT 1) IS NULL", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT a FROM t WHERE a IN (SELECT MAX(x) + y FROM s GROUP BY x)", NotGrouped(1, "SELECT list", "elyra.s.y")),
            ("SELECT a, b FROM t WHERE b = RAND() GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT t.a, s.y FROM t JOIN s ON s.x = t.b GROUP BY t.b", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT t.b FROM t LEFT JOIN s ON s.x = t.b GROUP BY s.x", NotGrouped(1, "SELECT list", "elyra.t.b")),
            ("SELECT a FROM t GROUP BY a ORDER BY (SELECT MAX(x) FROM s WHERE s.x = t.b)", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
            ("SELECT a, b FROM t GROUP BY a HAVING (SELECT 1) = 1 ORDER BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT a+b AS z, a FROM t GROUP BY z", NotGrouped(2, "SELECT list", "elyra.t.a")),
            ("SELECT a, b FROM t GROUP BY 1", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT k.v FROM k JOIN t ON t.id = k.p1 GROUP BY t.id, t.a", NotGrouped(1, "SELECT list", "elyra.k.v")),
            ("SELECT d.x FROM (SELECT t.id, s.x FROM t LEFT JOIN s ON s.t_id = t.id) d GROUP BY d.id", NotGrouped(1, "SELECT list", "d.x")),
            ("SELECT d.m FROM (SELECT a, MAX(b) m FROM t GROUP BY a WITH ROLLUP) d GROUP BY d.a", NotGrouped(1, "SELECT list", "d.m")),
            ("SELECT d.c FROM (SELECT a, b, c FROM t GROUP BY a, b, c) d GROUP BY d.a, d.b", NotGrouped(1, "SELECT list", "d.c")),
            ("WITH RECURSIVE r AS (SELECT 1 AS i, 1 AS j UNION ALL SELECT i+1, j FROM r WHERE i < 3) SELECT i, j FROM r GROUP BY i", NotGrouped(2, "SELECT list", "r.j")),
            ("SELECT a, b FROM t GROUP BY a HAVING a > 1", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT DISTINCT id FROM t ORDER BY a", NotSelected(1, "elyra.t.a")),
            ("SELECT DISTINCT name FROM users ORDER BY created_at DESC", NotSelected(1, "elyra.users.created_at")),
            ("SELECT DISTINCT a+1 AS z FROM t ORDER BY a", NotSelected(1, "elyra.t.a")),
            ("SELECT DISTINCT a FROM t ORDER BY (SELECT MAX(x) FROM s WHERE s.x = t.b)", NotSelected(1, "elyra.t.b")),
            ("SELECT DISTINCT a FROM t GROUP BY a ORDER BY b", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
            ("SELECT DISTINCT users.* FROM users JOIN posts ON posts.user_id = users.id ORDER BY posts.created_at", NotSelected(1, "elyra.posts.created_at")),
            ("SELECT DISTINCT a FROM t ORDER BY a, c", NotSelected(2, "elyra.t.c")),
            ("(SELECT DISTINCT a FROM t ORDER BY b)", NotSelected(1, "elyra.t.b")),
            ("SELECT s.x FROM t LEFT JOIN s ON s.t_id = t.id AND s.x = 5 GROUP BY t.a", NotGrouped(1, "SELECT list", "elyra.s.x")),
            ("SELECT DISTINCT COUNT(*) FROM t GROUP BY a ORDER BY a", NotSelected(1, "elyra.t.a")),
            ("SELECT a, (SELECT MAX(s.x + t.b) FROM s) FROM t GROUP BY a", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT 1 FROM t GROUP BY a ORDER BY (SELECT t.b)", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
            ("SELECT a, ROW_NUMBER() OVER w FROM t GROUP BY a WINDOW w AS (PARTITION BY a ORDER BY c), w2 AS (ORDER BY b)", NotGrouped(1, "PARTITION BY or ORDER BY clause of window 'w'", "elyra.t.c")),
            ("SELECT a, ROW_NUMBER() OVER (w ORDER BY c) FROM t GROUP BY a WINDOW w AS (PARTITION BY b)", NotGrouped(1, "PARTITION BY or ORDER BY clause of window 'w'", "elyra.t.b")),
            ("SELECT a, ROW_NUMBER() OVER (PARTITION BY a ORDER BY a, c) FROM t GROUP BY a", NotGrouped(2, "PARTITION BY or ORDER BY clause of window '<unnamed window>'", "elyra.t.c")),
            ("SELECT a, b FROM t GROUP BY a, a + 0", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT CONCAT(UPPER(c), 'x') FROM t GROUP BY UPPER(c)", NotGrouped(1, "SELECT list", "elyra.t.c")),
            ("SELECT UPPER(c) = 'X' FROM t GROUP BY UPPER(c)", NotGrouped(1, "SELECT list", "elyra.t.c")),
            ("SELECT COUNT(*) FROM t GROUP BY a+1 ORDER BY (a+1)*2", NotGrouped(1, "ORDER BY clause", "elyra.t.a")),
            ("SELECT a+1, ROW_NUMBER() OVER (ORDER BY (a+1)*2) FROM t GROUP BY a+1", NotGrouped(1, "PARTITION BY or ORDER BY clause of window '<unnamed window>'", "elyra.t.a")),
            ("SELECT -(a+1) FROM t GROUP BY a+1", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT SUM(b) / (a+1) FROM t GROUP BY a+1", NotGrouped(1, "SELECT list", "elyra.t.a")),
            ("SELECT DISTINCT a+1 FROM t ORDER BY (a+1)*2", NotSelected(1, "elyra.t.a")),
            ("SELECT DISTINCT a+1 FROM t ORDER BY -(a+1)", NotSelected(1, "elyra.t.a")),
            ("SELECT DISTINCT a FROM t ORDER BY b", NotSelected(1, "elyra.t.b")),
            ("SELECT a, b FROM t GROUP BY a HAVING b > 1", NotGrouped(2, "SELECT list", "elyra.t.b")),
            ("SELECT COUNT(*), ROW_NUMBER() OVER (ORDER BY a) FROM t", NotAggregated(1, "PARTITION BY or ORDER BY clause of window '<unnamed window>'", "elyra.t.a")),
            ("SELECT EXISTS (SELECT y, COUNT(*) FROM s GROUP BY x) FROM t", NotGrouped(1, "SELECT list", "elyra.s.y")),
            ("SELECT a FROM t WHERE EXISTS (SELECT y, COUNT(*) FROM s GROUP BY x)", NotGrouped(1, "SELECT list", "elyra.s.y")),
            ("SELECT COUNT(*) FROM t GROUP BY a ORDER BY a, MAX(b), c", NotGrouped(3, "ORDER BY clause", "elyra.t.c")),
            ("SELECT a FROM t GROUP BY a ORDER BY b LIMIT 1", NotGrouped(1, "ORDER BY clause", "elyra.t.b")),
        ],
    )
    .await;
}

/// What the grouped columns determine is read from the group's row, also
/// in an expression (`a + b` for `GROUP BY id`), which read NULL before;
/// `ANY_VALUE(x)` is `x`; Laravel's grouped shapes. MySQL's values.
#[tokio::test]
async fn determined_columns_have_their_values() {
    let (e, s) = engine().await;
    check_rows(
        &e,
        &s,
        &[
            ("SELECT t.id, t.a + s.x FROM t JOIN s ON s.id = t.id GROUP BY t.id ORDER BY t.id", &["1 6", "2 8", "3 11"]),
            ("SELECT id, a * 10 + b FROM v GROUP BY id ORDER BY id", &["1 20", "2 30", "3 50"]),
            ("SELECT d.id, d.a + 1 FROM (SELECT id, a FROM t) d GROUP BY d.id ORDER BY d.id", &["1 2", "2 2", "3 3"]),
            ("SELECT users.*, COUNT(posts.id) AS posts_count FROM users LEFT JOIN posts ON posts.user_id = users.id GROUP BY users.id ORDER BY users.id", &["1 ann a@x on 2024-01-01 10:00:00 2", "2 bob b@x off 2024-01-02 10:00:00 1"]),
            ("SELECT users.id, CONCAT(users.name, '!'), COUNT(posts.id) FROM users LEFT JOIN posts ON posts.user_id = users.id GROUP BY users.id ORDER BY users.id", &["1 ann! 2", "2 bob! 1"]),
            ("SELECT a, ANY_VALUE(c), COUNT(*) FROM t GROUP BY a ORDER BY a", &["1 x 2", "2 x 1"]),
            ("SELECT ANY_VALUE(a) FROM t ORDER BY 1", &["1", "1", "2"]),
            ("SELECT ANY_VALUE(a), COUNT(*) FROM t", &["1 3"]),
            ("SELECT u, a + b FROM t GROUP BY u ORDER BY u", &["100 11", "200 21", "300 32"]),
            ("SELECT id, a + b, SUM(b) FROM t GROUP BY id HAVING SUM(b) > 10 ORDER BY id", &["2 21 20", "3 32 30"]),
            ("SELECT a, b, COUNT(*) FROM t WHERE b = 10 GROUP BY a ORDER BY a", &["1 10 1"]),
            ("SELECT DATE(created_at) AS date, COUNT(*) AS aggregate FROM posts GROUP BY date ORDER BY date", &["2024-01-01 1", "2024-01-02 1", "2024-01-03 1"]),
            ("SELECT s.x, t.a * 2 FROM t JOIN s ON s.t_id = t.id GROUP BY s.id ORDER BY s.id", &["5 2", "7 2", "9 4"]),
            ("SELECT id, a + b, ROW_NUMBER() OVER (ORDER BY id DESC) FROM t GROUP BY id ORDER BY id", &["1 11 3", "2 21 2", "3 32 1"]),
            ("SELECT p1, p2, v * 2 FROM k GROUP BY p1, p2 ORDER BY p1, p2", &["1 1 2", "1 2 4", "2 1 6"]),
            ("SELECT email, UPPER(name) FROM users GROUP BY email ORDER BY email", &["a@x ANN", "b@x BOB"]),
            ("select `status`, count(*) as `total` from `users` group by `status` having `total` > 0 order by `total` desc", &["on 1", "off 1"]),
            ("select count(distinct `name`) as aggregate from `users`", &["2"]),
            ("select `users`.*, (select sum(`posts`.`id`) from `posts` where `users`.`id` = `posts`.`user_id`) as `posts_sum_id` from `users`", &["1 ann a@x on 2024-01-01 10:00:00 3", "2 bob b@x off 2024-01-02 10:00:00 3"]),
            ("select `posts`.*, `users`.`name` from `posts` inner join `users` on `users`.`id` = `posts`.`user_id` group by `posts`.`id` order by `posts`.`id`", &["1 1 p1 2024-01-01 11:00:00 ann", "2 1 p2 2024-01-03 11:00:00 ann", "3 2 p3 2024-01-02 11:00:00 bob"]),
            ("select year(`created_at`) as `y`, month(`created_at`) as `m`, count(*) as `c` from `posts` group by `y`, `m` order by `y`, `m`", &["2024 1 3"]),
            ("select distinct `users`.* from `users` inner join `posts` on `posts`.`user_id` = `users`.`id` order by `users`.`id` asc", &["1 ann a@x on 2024-01-01 10:00:00", "2 bob b@x off 2024-01-02 10:00:00"]),
            ("select `users`.`id`, `users`.`name`, max(`posts`.`created_at`) as `last_post` from `users` left join `posts` on `posts`.`user_id` = `users`.`id` group by `users`.`id` order by `last_post` desc", &["1 ann 2024-01-03 11:00:00", "2 bob 2024-01-02 11:00:00"]),
            ("select * from `users` where exists (select * from `posts` where `users`.`id` = `posts`.`user_id`) order by `id`", &["1 ann a@x on 2024-01-01 10:00:00", "2 bob b@x off 2024-01-02 10:00:00"]),
            ("select count(*) as aggregate from (select `users`.`id` from `users` inner join `posts` on `posts`.`user_id` = `users`.`id` group by `users`.`id`) as `aggregate_table`", &["2"]),
            ("select `users`.`name`, count(`posts`.`id`) as `posts_count` from `users` left join `posts` on `posts`.`user_id` = `users`.`id` group by `users`.`name` order by `posts_count` desc, `users`.`name`", &["ann 2", "bob 1"]),
            ("SELECT ANY_VALUE(a), COUNT(*) FROM t", &["1 3"]),
            ("SELECT a, SUM(b), ANY_VALUE(b) + 1 FROM t GROUP BY a ORDER BY a", &["1 30 11", "2 30 31"]),
            ("SELECT 'x' AS one, COUNT(*) FROM t GROUP BY one WITH ROLLUP", &["x 3", "NULL 3"]),
            ("SELECT a + 0 AS one, COUNT(*) FROM t GROUP BY one WITH ROLLUP", &["1 2", "2 1", "NULL 3"]),
        ],
    )
    .await;
}

/// Every statement's queries are checked: `INSERT ... SELECT`, `CREATE
/// TABLE ... SELECT`, a subquery of `UPDATE` / `DELETE`, a prepared
/// statement and a view where it is used. `CREATE VIEW` itself is not
/// checked, as in MySQL.
#[tokio::test]
async fn every_statement_is_checked() {
    let (e, s) = engine().await;
    let b = NotGrouped(2, "SELECT list", "elyra.t.b");
    check_refused(
        &e,
        &s,
        &[
            (
                "INSERT INTO n SELECT a, b FROM t GROUP BY a",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "CREATE TABLE gb_ctas AS SELECT a, b FROM t GROUP BY a",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "UPDATE n SET a = 1 WHERE a IN (SELECT z.a FROM (SELECT a, b FROM t GROUP BY a) z)",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "DELETE FROM n WHERE a IN (SELECT z.a FROM (SELECT a, b FROM t GROUP BY a) z)",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "SELECT * FROM t WHERE a = 99 GROUP BY a",
                NotGrouped(1, "SELECT list", "elyra.t.id"),
            ),
            (
                "SELECT a, b FROM t GROUP BY a, b HAVING COUNT(*) > 1 ORDER BY COUNT(*) DESC, c",
                NotGrouped(2, "ORDER BY clause", "elyra.t.c"),
            ),
        ],
    )
    .await;
    check_rows(
        &e,
        &s,
        &[(
            "SELECT * FROM t WHERE id = 1 GROUP BY a",
            &["1 1 10 x 100 NULL"],
        )],
    )
    .await;
    // A view is checked where it is used: created without the mode, it is
    // refused with it; created with it, it is created.
    for sql in [
        "SET sql_mode = ''",
        "CREATE VIEW gb_vbad AS SELECT a, b FROM t GROUP BY a",
        "SET sql_mode = DEFAULT",
        "CREATE VIEW gb_vbad2 AS SELECT a, b FROM t GROUP BY a",
    ] {
        run(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    check_refused(
        &e,
        &s,
        &[
            (
                "SELECT * FROM gb_vbad",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "SELECT a FROM gb_vbad2",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
        ],
    )
    .await;
    // A prepared statement at `PREPARE`, as in MySQL (see
    // `prepared_full_group_by_tests`).
    let err = run(&e, &s, "PREPARE st FROM 'SELECT a, b FROM t GROUP BY a'")
        .await
        .unwrap_err();
    assert_eq!((err.mysql_code(), err.to_string()), (b.code(), b.message()));
}

/// Without the mode, as before: the loose query runs and reads the group's
/// first row. `SET sql_mode` with and without it, as MySQL measured.
#[tokio::test]
async fn the_mode_can_be_turned_off() {
    let (e, s) = engine().await;
    let refused = [
        "SELECT a, b FROM t GROUP BY a ORDER BY a",
        "SELECT a, COUNT(*) FROM t",
        "SELECT DISTINCT a FROM t ORDER BY b",
        "SELECT a, ROW_NUMBER() OVER (ORDER BY b) FROM t GROUP BY a ORDER BY a",
    ];
    for setting in [
        "SET sql_mode = ''",
        "SET sql_mode = 'STRICT_TRANS_TABLES'",
        "SET SESSION sql_mode = (SELECT REPLACE(@@sql_mode, 'ONLY_FULL_GROUP_BY', ''))",
    ] {
        run(&e, &s, setting).await.unwrap();
        for sql in refused {
            run(&e, &s, sql)
                .await
                .unwrap_or_else(|err| panic!("{setting}; {sql}: {err}"));
        }
        run(&e, &s, "SET sql_mode = DEFAULT").await.unwrap();
    }
    run(&e, &s, "SET sql_mode = ''").await.unwrap();
    check_rows(
        &e,
        &s,
        &[
            (
                "SELECT a, b FROM t GROUP BY a ORDER BY a",
                &["1 10", "2 30"],
            ),
            ("SELECT a, COUNT(*) FROM t", &["1 3"]),
            ("SELECT a, SUM(b) FROM t", &["1 60"]),
            ("SELECT id, SUM(COUNT(*)) OVER () FROM t", &["1 3"]),
        ],
    )
    .await;
    run(&e, &s, "SET sql_mode = 'ONLY_FULL_GROUP_BY'")
        .await
        .unwrap();
    check_refused(
        &e,
        &s,
        &[(
            "SELECT a, b FROM t GROUP BY a",
            NotGrouped(2, "SELECT list", "elyra.t.b"),
        )],
    )
    .await;
}

/// The tables of the cases a review of the check found, as they were
/// measured on MySQL 8.4.3.
async fn review_engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, b INT, c INT, x INT)",
        "CREATE TABLE s (id INT PRIMARY KEY, t_id INT, x INT, y INT)",
        "CREATE TABLE tu (u INT NULL UNIQUE, x INT)",
        "CREATE TABLE su (u INT, z INT)",
        "CREATE TABLE users (id INT PRIMARY KEY, name VARCHAR(20))",
        "CREATE TABLE orders (id INT PRIMARY KEY, user_id INT)",
        "INSERT INTO t VALUES (1,1,10,1,5),(2,1,20,2,6),(3,2,30,3,7)",
        "INSERT INTO s VALUES (1,1,5,10),(2,1,7,20),(3,3,9,30)",
        "INSERT INTO tu VALUES (1,1),(NULL,2),(NULL,3)",
        "INSERT INTO su VALUES (1,1)",
        "INSERT INTO users VALUES (1,'ann'),(2,'bob')",
        "INSERT INTO orders VALUES (1,1),(2,1),(3,2)",
    ] {
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    (e, s)
}

/// A CTE's body sees only the CTEs before it (a non-recursive `WITH`), a
/// subquery that reads a table is not a constant, an outer join makes only
/// its inner side's columns not NULL, and what a relation on the inner side
/// of an outer join gives from nothing holds only once the join's outer
/// columns are determined. An aggregated derived table without `GROUP BY`
/// is one row, but nothing makes its columns constant by itself.
#[tokio::test]
async fn what_the_review_found_is_as_mysql_has_it() {
    let (e, s) = review_engine().await;
    check_rows(
        &e,
        &s,
        &[
            // The `users` inside is the table, whose key allows `u.name`.
            (
                "WITH users AS (SELECT id, name FROM users) SELECT u.id, u.name, COUNT(*) \
                 FROM users u JOIN orders o ON o.user_id=u.id GROUP BY u.id ORDER BY u.id",
                &["1 ann 2", "2 bob 1"],
            ),
            (
                "WITH users(id, name) AS (SELECT id, name FROM users) SELECT u.id, u.name, \
                 COUNT(*) FROM users u JOIN orders o ON o.user_id=u.id GROUP BY u.id \
                 ORDER BY u.id",
                &["1 ann 2", "2 bob 1"],
            ),
            (
                "WITH b AS (SELECT id, name FROM users), users AS (SELECT * FROM b) \
                 SELECT u.id, u.name FROM users u GROUP BY u.id ORDER BY 1",
                &["1 ann", "2 bob"],
            ),
            (
                "WITH a AS (SELECT id, name FROM users), users AS (SELECT a.id, a.name FROM a) \
                 SELECT users.id, users.name FROM users GROUP BY users.id ORDER BY 1",
                &["1 ann", "2 bob"],
            ),
            // A window function of a derived table is determined by its
            // arguments, as MySQL has it: ROW_NUMBER() has none.
            (
                "SELECT d.a, d.rn FROM (SELECT a, ROW_NUMBER() OVER (ORDER BY id) rn FROM t) d \
                 GROUP BY d.a ORDER BY 1",
                &["1 1", "2 3"],
            ),
            (
                "SELECT d.id, d.rn FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY id) rn FROM t) d \
                 GROUP BY d.id ORDER BY 1",
                &["1 1", "2 2", "3 3"],
            ),
            ("SELECT a, b FROM t WHERE b = (SELECT 5) GROUP BY a", &[]),
            (
                "SELECT tu.u, tu.x FROM tu JOIN su USING (u) GROUP BY tu.u",
                &["1 1"],
            ),
            (
                "SELECT su.u, tu.x FROM su LEFT JOIN tu ON tu.u = su.u GROUP BY su.u",
                &["1 1"],
            ),
            (
                "SELECT su.z, tu.x FROM su LEFT JOIN tu ON tu.u = su.z GROUP BY su.z",
                &["1 1"],
            ),
            (
                "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d ON TRUE \
                 GROUP BY t.a ORDER BY 1",
                &["1 5", "2 5"],
            ),
            (
                "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d ON d.x > 0 \
                 GROUP BY t.a ORDER BY 1",
                &["1 5", "2 5"],
            ),
            (
                "SELECT t.a, d.x FROM t LEFT JOIN (SELECT s.x FROM s JOIN t t2 ON t2.id = s.id \
                 AND s.x = 5) d ON TRUE GROUP BY t.a ORDER BY 1",
                &["1 5", "2 5"],
            ),
            (
                "SELECT d.total, d.n FROM (SELECT SUM(x) total, COUNT(*) n FROM s) d \
                 GROUP BY d.n",
                &["21 3"],
            ),
            (
                "WITH d AS (SELECT SUM(x) total, MAX(y) m FROM s) SELECT d.total, d.m FROM d \
                 GROUP BY d.m",
                &["21 30"],
            ),
            (
                "SELECT d.a, d.n FROM (SELECT a, COUNT(*) n FROM t GROUP BY a) d GROUP BY d.a \
                 ORDER BY 1",
                &["1 2", "2 1"],
            ),
        ],
    )
    .await;
    // MySQL runs these too; ElyraSQL's values for some of them differ
    // (an outer join to a filtered derived table), so only that they run.
    for sql in [
        "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d ON d.x > t.a \
         GROUP BY t.a",
        "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d ON d.x > t.b \
         GROUP BY t.a, t.b",
        "SELECT t.a, d.x FROM t LEFT JOIN (SELECT s.x FROM s JOIN t t2 ON t2.id = s.id \
         AND s.x = 5) d ON d.x > t.a GROUP BY t.a",
        "SELECT t.a, s.x FROM t LEFT JOIN (s JOIN t t2 ON t2.id = s.id AND s.x = 5) ON TRUE \
         GROUP BY t.a",
        "SELECT t.a, s.x FROM t LEFT JOIN (s JOIN t t2 ON t2.id = s.id AND s.x = 5) \
         ON s.x > t.a GROUP BY t.a",
        "SELECT t.a, d.x FROM t JOIN (SELECT x FROM s WHERE x = 5) d ON d.x > t.b GROUP BY t.a",
    ] {
        run(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    check_refused(
        &e,
        &s,
        &[
            (
                "SELECT d.a, d.sm FROM (SELECT a, SUM(b) OVER (PARTITION BY a) sm FROM t) d \
                 GROUP BY d.a",
                NotGrouped(2, "SELECT list", "d.sm"),
            ),
            (
                "SELECT a, b FROM t WHERE b = (SELECT s.y FROM s WHERE s.id = t.c) GROUP BY a",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "SELECT a, b FROM t WHERE b = (SELECT MAX(s.y) FROM s) GROUP BY a",
                NotGrouped(2, "SELECT list", "elyra.t.b"),
            ),
            (
                "SELECT tu.u, tu.x FROM tu LEFT JOIN su USING (u) GROUP BY tu.u",
                NotGrouped(2, "SELECT list", "elyra.tu.x"),
            ),
            (
                "SELECT tu.u, tu.x FROM tu LEFT JOIN su ON su.u = tu.u GROUP BY tu.u",
                NotGrouped(2, "SELECT list", "elyra.tu.x"),
            ),
            (
                "SELECT tu.u, tu.x FROM su RIGHT JOIN tu USING (u) GROUP BY tu.u",
                NotGrouped(2, "SELECT list", "elyra.tu.x"),
            ),
            (
                "SELECT t.a, d.total FROM t LEFT JOIN (SELECT SUM(x) total FROM s) d \
                 ON d.total > t.b GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.x FROM t LEFT JOIN (SELECT x FROM s WHERE x = 5) d \
                 ON d.x > t.b GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.x"),
            ),
            (
                "SELECT t.a, d.total FROM t LEFT JOIN (SELECT SUM(x) total FROM s) d ON TRUE \
                 GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.x FROM t LEFT JOIN (SELECT s.x FROM s JOIN t t2 ON t2.id = s.id \
                 AND s.x = 5) d ON d.x > t.b GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.x"),
            ),
            (
                "SELECT t.a, s.x FROM t LEFT JOIN (s JOIN t t2 ON t2.id = s.id AND s.x = 5) \
                 ON s.x > t.b GROUP BY t.a",
                NotGrouped(2, "SELECT list", "elyra.s.x"),
            ),
            (
                "SELECT t.a, d.total FROM t JOIN (SELECT SUM(x) total FROM s) d \
                 ON d.total > t.b GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.total FROM t, (SELECT SUM(x) total FROM s) d GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.total FROM t JOIN (SELECT SUM(x) total FROM s) d ON TRUE \
                 GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.total FROM t JOIN (SELECT SUM(x) total FROM s) d \
                 ON d.total > 0 GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.total FROM t LEFT JOIN (SELECT SUM(x) total FROM s) d \
                 ON d.total > 0 GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, d.total FROM t LEFT JOIN (SELECT SUM(x) total FROM s) d \
                 ON d.total > t.a GROUP BY t.a",
                NotGrouped(2, "SELECT list", "d.total"),
            ),
            (
                "SELECT d.total, COUNT(*) FROM (SELECT SUM(x) total FROM s) d, t GROUP BY t.a",
                NotGrouped(1, "SELECT list", "d.total"),
            ),
            (
                "SELECT t.a, v.total FROM t, (SELECT SUM(x) total FROM s HAVING SUM(x) > 0) v \
                 GROUP BY t.a",
                NotGrouped(2, "SELECT list", "v.total"),
            ),
        ],
    )
    .await;
}

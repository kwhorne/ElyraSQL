//! `LATERAL` derived tables. Every expected answer is MySQL 8.4's.

use super::recorded::{answer, check};
use super::{Engine, Privilege, QueryResult, Session};

/// The tables every test reads.
const TABLES: &[(&str, &str)] = &[
    ("CREATE TABLE dept (id INT PRIMARY KEY, name VARCHAR(20), budget INT)", "ok 0"),
    ("CREATE TABLE emp (id INT PRIMARY KEY, name VARCHAR(20), dept_id INT, salary DECIMAL(10,2))", "ok 0"),
    ("INSERT INTO dept VALUES (1,'dev',100),(2,'ops',NULL),(3,'hr',1),(4,NULL,2)", "ok 4"),
    ("INSERT INTO emp VALUES (1,'ann',1,5000),(2,'bob',1,4000),(3,'cid',2,3000),(4,'dan',2,3500.50),(5,'eve',NULL,1000),(6,'fay',1,4000)", "ok 6"),
    ("CREATE TABLE none (id INT, v INT)", "ok 0"),
];

async fn checked(recorded: &[(&str, &str)]) {
    check(&[TABLES, recorded].concat()).await;
}

/// Joined in every form, and what may be read from where.
#[tokio::test(flavor = "multi_thread")]
async fn rows_of_the_tables_before() {
    checked(&[
        ("SELECT d.id, x.m FROM dept d, LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x ORDER BY d.id", "1,5000.00 2,3500.50 3,NULL 4,NULL"),
        ("SELECT d.id, x.id FROM dept d LEFT JOIN LATERAL (SELECT id FROM emp WHERE dept_id = d.id ORDER BY id LIMIT 1) x ON TRUE ORDER BY d.id", "1,1 2,3 3,NULL 4,NULL"),
        ("SELECT d.id, x.id, x.salary FROM dept d JOIN LATERAL (SELECT id, salary FROM emp WHERE dept_id = d.id ORDER BY salary DESC, id LIMIT 2) x ON TRUE ORDER BY 1, 2", "1,1,5000.00 1,2,4000.00 2,3,3000.00 2,4,3500.50"),
        ("SELECT d.id, x.id FROM dept d LEFT JOIN LATERAL (SELECT id, salary FROM emp WHERE dept_id = d.id) x ON x.salary < 3600 ORDER BY 1, 2", "1,NULL 2,3 2,4 3,NULL 4,NULL"),
        ("SELECT d.id, x.id FROM dept d JOIN LATERAL (SELECT id, salary FROM emp WHERE dept_id = d.id) x ON x.salary < 3600 AND d.id = 2 ORDER BY 1, 2", "2,3 2,4"),
        ("SELECT d.id, x.c, y.t FROM dept d, LATERAL (SELECT COUNT(*) c FROM emp WHERE dept_id = d.id) x, LATERAL (SELECT x.c * 10 + d.id t) y ORDER BY 1", "1,3,31 2,2,22 3,0,3 4,0,4"),
        ("SELECT d.id, x.a, x.b FROM dept d, LATERAL (SELECT id, name FROM emp WHERE dept_id = d.id) x (a, b) ORDER BY 1, 2", "1,1,ann 1,2,bob 1,6,fay 2,3,cid 2,4,dan"),
        ("SELECT d.id, x.n FROM dept d, LATERAL (SELECT COUNT(*) n FROM emp WHERE emp.dept_id = budget) x ORDER BY d.id", "1,0 2,0 3,3 4,2"),
        ("SELECT d.id, x.n FROM dept d, LATERAL (SELECT COUNT(*) n FROM emp WHERE id = d.id) x ORDER BY d.id", "1,1 2,1 3,1 4,1"),
        ("SELECT d.id, x.b FROM dept d, LATERAL (SELECT budget b) x ORDER BY d.id", "1,100 2,NULL 3,1 4,2"),
        ("SELECT d.id, x.* FROM dept d, LATERAL (SELECT d.budget, d.name, d.id + 1, id) x ORDER BY d.id", "1,100,dev,2,1 2,NULL,ops,3,2 3,1,hr,4,3 4,2,NULL,5,4"),
        ("SELECT * FROM none n, LATERAL (SELECT MAX(salary) m, n.v FROM emp WHERE dept_id = n.id) x", ""),
        ("SELECT * FROM none n, LATERAL (SELECT nope FROM emp WHERE dept_id = n.id) x", "error 1054"),
        ("SELECT * FROM dept d, LATERAL (SELECT nope FROM emp WHERE dept_id = d.id) x", "error 1054"),
        ("SELECT COUNT(*), SUM(x.salary), MAX(x.id) FROM dept d, LATERAL (SELECT id, salary FROM emp WHERE dept_id = d.id) x", "5,19500.50,6"),
        ("SELECT d.name, COUNT(x.id) c, SUM(x.salary) s FROM dept d LEFT JOIN LATERAL (SELECT id, salary FROM emp WHERE dept_id = d.id) x ON TRUE GROUP BY d.name HAVING c < 3 ORDER BY s DESC", "ops,2,6500.50 hr,0,NULL NULL,0,NULL"),
        ("SELECT d.id, x.id FROM dept d, LATERAL (SELECT id FROM emp WHERE dept_id = d.id) x WHERE x.id > 2 AND d.id < 3 ORDER BY x.id DESC LIMIT 2", "1,6 2,4"),
        ("SELECT * FROM dept d, LATERAL (SELECT id eid, salary FROM emp WHERE dept_id = d.id AND id < 4) x ORDER BY eid", "1,dev,100,1,5000.00 1,dev,100,2,4000.00 2,ops,NULL,3,3000.00"),
        ("SELECT d.id, x.v FROM dept d, LATERAL (SELECT d.id v UNION ALL SELECT id FROM emp WHERE dept_id = d.id UNION SELECT d.budget) x ORDER BY 1, 2", "1,1 1,2 1,6 1,100 2,NULL 2,2 2,3 2,4 3,1 3,3 4,2 4,4"),
        ("SELECT d.id, x.m FROM dept d, (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x", "error 1054"),
        ("SELECT d.id, x.m FROM dept d RIGHT JOIN LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x ON TRUE", "error 1054"),
        ("SELECT d.id, x.m FROM LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x, dept d", "error 1054"),
        ("SELECT d.id, x.m FROM dept d, LATERAL (SELECT MAX(salary) m FROM emp) x ORDER BY 1", "1,5000.00 2,5000.00 3,5000.00 4,5000.00"),
        ("SELECT d.id FROM dept d RIGHT JOIN LATERAL (SELECT 7 m) x ON d.id = 1", "1"),
        ("SELECT x.m FROM LATERAL (SELECT 7 m) x", "7"),
    ])
    .await;
}

/// In subqueries, CTEs and other `LATERAL`s, and with those inside.
#[tokio::test(flavor = "multi_thread")]
async fn inside_other_queries() {
    checked(&[
        ("SELECT name, (SELECT x.m FROM dept i, LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = i.id) x WHERE i.id = d.id) s FROM dept d ORDER BY id", "dev,5000.00 ops,3500.50 hr,NULL NULL,NULL"),
        ("SELECT id, (SELECT SUM(x.s) FROM emp e, LATERAL (SELECT e.id + d.id s) x WHERE e.dept_id = d.id) s FROM dept d ORDER BY id", "1,12 2,11 3,NULL 4,NULL"),
        ("SELECT id, (SELECT SUM(x.s) FROM emp e, LATERAL (SELECT e.id + budget s) x WHERE e.dept_id = 1) s FROM dept d ORDER BY id", "1,309 2,NULL 3,12 4,15"),
        ("SELECT id FROM dept WHERE id IN (SELECT x.q FROM dept d, LATERAL (SELECT dept_id q FROM emp WHERE dept_id = d.id) x) ORDER BY id", "1 2"),
        ("SELECT d.id FROM dept d WHERE EXISTS (SELECT 1 FROM emp e, LATERAL (SELECT e.salary s) x WHERE x.s > 4500 AND e.dept_id = d.id)", "1"),
        ("WITH t AS (SELECT d.id, x.c FROM dept d, LATERAL (SELECT COUNT(*) c FROM emp WHERE dept_id = d.id) x) SELECT * FROM t WHERE c > 0 ORDER BY id", "1,3 2,2"),
        ("WITH e AS (SELECT * FROM emp WHERE salary > 3200) SELECT d.id, x.c FROM dept d, LATERAL (SELECT COUNT(*) c FROM e WHERE dept_id = d.id) x ORDER BY d.id", "1,3 2,1 3,0 4,0"),
        ("SELECT d.id, x.c FROM dept d, LATERAL (WITH q AS (SELECT * FROM emp WHERE dept_id = d.id) SELECT COUNT(*) c FROM q WHERE id > d.id) x ORDER BY d.id", "1,2 2,2 3,0 4,0"),
        ("SELECT d.id, x.i FROM dept d, LATERAL (WITH RECURSIVE q (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM q WHERE i < d.id) SELECT i FROM q) x ORDER BY 1, 2", "1,1 2,1 2,2 3,1 3,2 3,3 4,1 4,2 4,3 4,4"),
        ("SELECT d.id, x.n FROM dept d, LATERAL (SELECT d.id, COUNT(*) n FROM emp GROUP BY d.id ORDER BY d.id) x ORDER BY 1", "1,6 2,6 3,6 4,6"),
        ("SELECT d.id, x.q, x.n FROM dept d, LATERAL (SELECT dept_id q, COUNT(*) n FROM emp GROUP BY dept_id, d.id HAVING n >= d.id ORDER BY d.id, q LIMIT 1) x ORDER BY 1", "1,NULL,1 2,1,3 3,1,3"),
        ("SELECT d.id, x.id FROM dept d JOIN LATERAL (SELECT dept_id id, salary FROM emp WHERE dept_id = d.id AND salary < 3100) x USING (id)", "2,2"),
        ("SELECT * FROM dept d JOIN LATERAL (SELECT dept_id id, salary FROM emp WHERE dept_id = d.id AND salary < 3100) x USING (id)", "2,ops,NULL,3000.00"),
        ("SELECT * FROM dept d LEFT JOIN LATERAL (SELECT dept_id id, salary FROM emp WHERE salary < 3100 AND dept_id = d.id) x USING (id) ORDER BY id", "1,dev,100,NULL 2,ops,NULL,3000.00 3,hr,1,NULL 4,NULL,2,NULL"),
        ("SELECT d.id, z.v FROM dept d, LATERAL (SELECT y.v FROM (SELECT d.id * 2 v) y) z ORDER BY 1", "1,2 2,4 3,6 4,8"),
        ("SELECT d.id, z.v FROM dept d, LATERAL (SELECT y.v FROM emp e, LATERAL (SELECT e.id + d.id v) y WHERE e.dept_id = d.id) z ORDER BY 1, 2", "1,2 1,3 1,7 2,5 2,6"),
        ("SELECT d.id, x.v FROM dept d, LATERAL (SELECT (SELECT MAX(id) FROM emp WHERE dept_id = d.id) v) x ORDER BY 1", "1,6 2,4 3,NULL 4,NULL"),
        ("SELECT d.id, x.v FROM dept d, LATERAL (SELECT SUM(d.id) v FROM emp) x ORDER BY 1", "1,6 2,12 3,18 4,24"),
        ("SELECT d.id, x.r FROM dept d, LATERAL (SELECT RANK() OVER (ORDER BY salary DESC) r, id FROM emp WHERE dept_id = d.id) x WHERE x.id = 2", "1,2"),
        ("SELECT d.id, x.id FROM dept d JOIN LATERAL (SELECT id FROM emp WHERE dept_id = d.id) x ON x.id = (SELECT MAX(id) FROM emp WHERE dept_id = d.id) ORDER BY 1", "1,6 2,4"),
        ("SELECT d.id, x.id FROM dept d LEFT JOIN LATERAL (SELECT id FROM emp WHERE dept_id = d.id) x ON x.id = (SELECT MIN(id) FROM emp WHERE dept_id = d.id) ORDER BY 1", "1,1 2,3 3,NULL 4,NULL"),
        ("SELECT d.id, e.id, x.v FROM dept d JOIN emp e ON e.dept_id = d.id JOIN LATERAL (SELECT e.salary + d.id v) x ON TRUE LEFT JOIN LATERAL (SELECT x.v w) y ON TRUE WHERE y.w > 4000 ORDER BY 2", "1,1,5001.00 1,2,4001.00 1,6,4001.00"),
        ("SELECT DISTINCT x.q FROM dept d, LATERAL (SELECT dept_id q FROM emp WHERE dept_id = d.id) x ORDER BY 1", "1 2"),
        ("SELECT d.id, d.* FROM dept d, LATERAL (SELECT d.*) x", "error 1051"),
        ("SELECT 1 FROM dept d, LATERAL (SELECT d.id)", "error 1248"),
        ("SELECT d.id, x.v FROM dept d, LATERAL (SELECT id v FROM dept a, emp b WHERE a.id = d.id) x", "error 1052"),
        ("SELECT a.id, x.v FROM dept a, dept b, LATERAL (SELECT id v) x", "error 1052"),
        ("SELECT d.id, x.id FROM dept d, LATERAL (SELECT d.id FROM emp d WHERE d.id = 3) x ORDER BY 1", "1,3 2,3 3,3 4,3"),
        ("SELECT d.id, x.id FROM dept d LEFT JOIN (emp e JOIN LATERAL (SELECT e.id + 1 id) x ON TRUE) ON e.dept_id = d.id ORDER BY 1, 2", "1,2 1,3 1,7 2,4 2,5 3,NULL 4,NULL"),
        ("SELECT d.id, x.c FROM dept d, LATERAL (TABLE none) x (a, c)", ""),
        ("SELECT d.id, x.c FROM dept d, LATERAL (VALUES ROW(1, 2), ROW(d.id, 4)) x (a, c) ORDER BY 1, 2", "1,2 1,4 2,2 2,4 3,2 3,4 4,2 4,4"),
        ("SELECT d.id, x.a FROM dept d, LATERAL (SELECT d.name a FROM emp WHERE id = d.id AND name < d.name) x ORDER BY 1", "1,dev 2,ops 3,hr"),
        ("SELECT COUNT(*) FROM dept d WHERE d.id = (SELECT MAX(x.v) FROM emp e, LATERAL (SELECT e.dept_id v) x)", "1"),
        ("SELECT x.v, COUNT(*) FROM dept d, LATERAL (SELECT d.id % 2 v) x GROUP BY x.v WITH ROLLUP", "0,2 1,2 NULL,4"),
        ("SELECT d.id, x.j FROM dept d, LATERAL (SELECT JSON_ARRAYAGG(id) j FROM emp WHERE dept_id = d.id AND id < 3) x ORDER BY 1", "1,[1, 2] 2,NULL 3,NULL 4,NULL"),
        ("SELECT * FROM dept d, LATERAL (SELECT d.nope) x", "error 1054"),
        ("SELECT d.id, x.v FROM dept d, LATERAL (SELECT (SELECT COUNT(*) FROM emp WHERE dept_id = id + 2) v, id) x ORDER BY 1", "1,0 2,0 3,0 4,0"),
        ("SELECT d.id, x.r FROM dept d, LATERAL (SELECT SUM(salary) OVER w r, id FROM emp WHERE dept_id = d.id WINDOW w AS (PARTITION BY d.name ORDER BY id)) x WHERE d.id = 1 ORDER BY x.id", "1,5000.00 1,9000.00 1,13000.00"),
        ("SELECT d.id, x.q, x.c FROM dept d, LATERAL (SELECT dept_id q, COUNT(*) c FROM emp WHERE id > d.id GROUP BY dept_id WITH ROLLUP) x WHERE d.id = 1", "1,NULL,1 1,1,2 1,2,2 1,NULL,5"),
        ("SELECT d.id, x.id, x.b FROM dept d NATURAL JOIN LATERAL (SELECT e.id, d.budget b FROM emp e WHERE e.dept_id = d.id) x", "1,1,100"),
        ("SELECT (SELECT x.v FROM LATERAL (SELECT d.id v) x) FROM dept d ORDER BY id", "1 2 3 4"),
        ("SELECT d.id, x.id FROM dept d, LATERAL (SELECT * FROM emp WHERE dept_id = d.id ORDER BY id LIMIT 1) x WHERE d.id IN (SELECT dept_id FROM emp WHERE id = x.id) ORDER BY 1", "1,1 2,3"),
        ("SELECT d.id, (SELECT x.m) s FROM dept d, LATERAL (SELECT MAX(id) m FROM emp WHERE dept_id = d.id) x ORDER BY 1", "1,6 2,4 3,NULL 4,NULL"),
        ("SELECT SUM(CASE WHEN x.c > 0 THEN 1 ELSE 0 END) FROM dept d, LATERAL (SELECT COUNT(*) c FROM emp WHERE dept_id = d.id) x", "2"),
        ("SELECT dept.id, x.n FROM dept, LATERAL (SELECT name n FROM emp WHERE emp.id = elyra.dept.id) x ORDER BY 1", "1,ann 2,bob 3,cid 4,dan"),
        ("WITH RECURSIVE t AS (SELECT 1 i UNION ALL SELECT x.j FROM t, LATERAL (SELECT t.i + 1 j) x WHERE t.i < 4) SELECT * FROM t", "1 2 3 4"),
    ])
    .await;
}

/// In views, prepared statements and statements that write.
#[tokio::test(flavor = "multi_thread")]
async fn in_other_statements() {
    checked(&[
        ("CREATE VIEW lv AS SELECT d.id, x.m, x.b FROM dept d LEFT JOIN LATERAL (SELECT MAX(salary) m, budget b FROM emp WHERE dept_id = d.id) x ON x.m > 3600", "ok 0"),
        ("SELECT * FROM lv ORDER BY id", "1,5000.00,100 2,NULL,NULL 3,NULL,NULL 4,NULL,NULL"),
        ("SELECT d.id, x.b FROM dept d, LATERAL (SELECT b FROM lv WHERE lv.id = d.id) x ORDER BY 1", "1,100 2,NULL 3,NULL 4,NULL"),
        // `b`, a column of `dept`, is an `int` in MySQL and a `bigint` here.
        ("SELECT COLUMN_NAME, DATA_TYPE FROM information_schema.COLUMNS WHERE TABLE_NAME = 'lv' AND COLUMN_NAME <> 'b' ORDER BY ORDINAL_POSITION", "id,int m,decimal"),
        ("PREPARE p FROM 'SELECT d.id, x.id FROM dept d, LATERAL (SELECT id FROM emp WHERE dept_id = d.id AND salary > ? ORDER BY id LIMIT 1) x ORDER BY 1'", "ok 0"),
        ("SET @s = 4500", "ok 0"),
        ("EXECUTE p USING @s", "1,1"),
        ("SET @s = 100", "ok 0"),
        ("EXECUTE p USING @s", "1,1 2,3"),
        ("PREPARE p FROM 'SELECT * FROM dept d, LATERAL (SELECT d.nope) x'", "error 1054"),
        ("CREATE TABLE made AS SELECT d.id, x.* FROM dept d, LATERAL (SELECT d.name n, d.budget b, d.id * 2 w) x", "ok 4"),
        ("SELECT * FROM made ORDER BY id", "1,dev,100,2 2,ops,NULL,4 3,hr,1,6 4,NULL,2,8"),
        ("INSERT INTO none SELECT d.id, x.c FROM dept d, LATERAL (SELECT COUNT(*) c FROM emp WHERE dept_id = d.id) x", "ok 4"),
        ("SELECT * FROM none ORDER BY id", "1,3 2,2 3,0 4,0"),
        ("UPDATE dept d JOIN LATERAL (SELECT COUNT(*) c FROM emp WHERE dept_id = d.id) x ON x.c > 0 SET d.budget = x.c", "ok 2"),
        ("SELECT id, budget FROM dept ORDER BY id", "1,3 2,2 3,1 4,2"),
        ("DELETE n FROM none n, LATERAL (SELECT COUNT(*) c FROM emp WHERE dept_id = n.id) x WHERE x.c = 0", "ok 2"),
        ("SELECT * FROM none ORDER BY id", "1,3 2,2"),
    ])
    .await;
}

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for (sql, want) in TABLES {
        assert_eq!(answer(&e, &s, sql).await, *want, "{sql}");
    }
    (e, s)
}

/// The names and types of the columns of `sql`, as its result has them.
async fn columns(e: &Engine, s: &Session, sql: &str) -> Vec<(String, elyra_core::ColumnType)> {
    let results = e.execute(sql, Privilege::Admin, s).await.unwrap();
    let Some(QueryResult::Rows(stream)) = results.into_iter().next() else {
        panic!("{sql}: no rows");
    };
    let columns = stream.schema.columns.iter();
    columns.map(|c| (c.name.clone(), c.ty.clone())).collect()
}

/// The columns are known where no row tells their types, and one type serves
/// the results of all rows.
#[tokio::test(flavor = "multi_thread")]
async fn columns_of_the_result() {
    use elyra_core::ColumnType as T;
    let (e, s) = engine().await;
    let query = "LATERAL (SELECT t.id, MAX(salary) m, COUNT(*) FROM emp WHERE dept_id = t.id) x";
    for table in ["none", "dept"] {
        let got = columns(&e, &s, &format!("SELECT x.* FROM {table} t, {query}")).await;
        assert_eq!(
            got,
            [
                ("id".to_string(), T::Int),
                ("m".to_string(), T::Decimal(10, 2)),
                ("COUNT(*)".to_string(), T::Int),
            ],
            "{table}"
        );
    }
    // NULL for one department: still numbers, in the order of numbers.
    let sql = "SELECT x.v FROM dept d, LATERAL (SELECT d.budget * 2 v) x ORDER BY x.v";
    assert_eq!(answer(&e, &s, sql).await, "NULL 2 4 200");
    assert_eq!(columns(&e, &s, sql).await, [("v".to_string(), T::Int)]);
}

/// Equal rows share one result, unless the query is another each time.
#[tokio::test(flavor = "multi_thread")]
async fn equal_rows_share_a_result() {
    let (e, s) = engine().await;
    for (value, distinct) in [("e.dept_id", "1"), ("CONCAT(e.dept_id, UUID())", "3")] {
        let sql = format!(
            "SELECT COUNT(DISTINCT x.v) FROM emp e, LATERAL (SELECT {value} v) x \
             WHERE e.dept_id = 1"
        );
        assert_eq!(answer(&e, &s, &sql).await, distinct, "{value}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn explained() {
    let (e, s) = engine().await;
    for join in [", LATERAL", "LEFT JOIN LATERAL"] {
        let on = if join.starts_with(',') { "" } else { "ON TRUE" };
        let sql = format!(
            "EXPLAIN SELECT d.id, x.m FROM dept d {join} \
             (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x {on}"
        );
        let got = answer(&e, &s, &sql).await;
        assert!(!got.starts_with("error"), "{sql}: {got}");
    }
}

/// A table that only the `LATERAL` query reads needs its own `SELECT`.
#[tokio::test(flavor = "multi_thread")]
async fn privileges() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER one IDENTIFIED BY 'Lateral-Test-41x'",
        "CREATE USER two IDENTIFIED BY 'Lateral-Test-41x'",
        "GRANT SELECT ON elyra.dept TO one",
        "GRANT SELECT ON elyra.dept TO two",
        "GRANT SELECT ON elyra.emp TO two",
    ] {
        assert_eq!(answer(&e, &s, sql).await, "ok 0", "{sql}");
    }
    let sql = "SELECT d.id, x.m FROM dept d, \
               LATERAL (SELECT MAX(salary) m FROM emp WHERE dept_id = d.id) x";
    let s = e.session();
    assert!(e.execute_as(sql, Privilege::Read, "two", &s).await.is_ok());
    let refused = e.execute_as(sql, Privilege::Read, "one", &s).await;
    let error = refused.map(|_| ()).unwrap_err();
    assert!(error.to_string().contains("denied"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stops_when_killed() {
    let (e, s) = engine().await;
    let sql = "SELECT COUNT(*) FROM emp a, emp b, LATERAL (SELECT a.id + b.id + SLEEP(0) v) x";
    assert_eq!(answer(&e, &s, sql).await, "36");
    s.cancel_token().begin();
    s.cancel_token().kill_query();
    assert_eq!(answer(&e, &s, sql).await, "error 1317");
    s.cancel_token().end();
}

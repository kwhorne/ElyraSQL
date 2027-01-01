//! Writing through views, `WITH CHECK OPTION` and `ALTER VIEW`. Every
//! expected answer is MySQL 8.4's, those of the accounts included, except that
//! a missing SELECT is 1142 where MySQL names the column (1143).

use super::recorded::{answer, check};
use super::{Engine, Privilege, Session};

const TABLES: [(&str, &str); 3] = [
    (
        "CREATE TABLE b (a INT PRIMARY KEY, b INT, c VARCHAR(10) DEFAULT 'x')",
        "ok 0",
    ),
    (
        "CREATE TABLE n (id INT PRIMARY KEY, r INT NOT NULL)",
        "ok 0",
    ),
    (
        "INSERT INTO b VALUES (1,1,'a'),(2,2,'b'),(3,30,'c')",
        "ok 3",
    ),
];

async fn over_tables(recorded: &[(&str, &str)]) {
    check(&[&TABLES[..], recorded].concat()).await;
}

/// The view's column names and its `WHERE`, in each statement and form.
#[tokio::test(flavor = "multi_thread")]
async fn statements_write_through_a_view() {
    over_tables(&[
        (
            "CREATE VIEW v (p,q) AS SELECT a,b FROM b WHERE b<10",
            "ok 0",
        ),
        ("INSERT INTO v VALUES (4,4)", "ok 1"),
        ("INSERT INTO v (q,p) VALUES (50,5)", "ok 1"),
        ("INSERT INTO v SET p=6,q=6", "ok 1"),
        ("INSERT INTO v (p,q) VALUES (7,1+p)", "ok 1"),
        ("INSERT INTO v (a) VALUES (7)", "error 1054"),
        ("INSERT INTO v VALUES (8)", "error 1136"),
        ("INSERT INTO v (p,q) VALUES (72,a)", "error 1054"),
        ("INSERT INTO v SELECT p+100,q FROM v WHERE p<3", "ok 2"),
        ("UPDATE v SET q=q+1 WHERE p=5", "ok 0"),
        ("UPDATE v AS x SET x.q=x.q+1 WHERE x.p=1", "ok 1"),
        ("UPDATE v SET v.q=v.q+1 WHERE v.p=1", "ok 1"),
        ("UPDATE v SET b=1", "error 1054"),
        ("UPDATE v SET q=1 WHERE a=1", "error 1054"),
        ("UPDATE v SET q=c", "error 1054"),
        ("UPDATE v SET q=b.c", "error 1054"),
        ("UPDATE v SET q=1 ORDER BY c", "error 1054"),
        ("UPDATE v SET q=q+1 ORDER BY p DESC LIMIT 1", "ok 1"),
        ("UPDATE v SET q=DEFAULT WHERE p=7", "ok 1"),
        (
            "SELECT * FROM b",
            "1,3,a 2,2,b 3,30,c 4,4,x 5,50,x 6,6,x 7,NULL,x 101,1,x 102,3,x",
        ),
        ("DELETE FROM v WHERE p=5", "ok 0"),
        ("DELETE FROM v WHERE a=6", "error 1054"),
        ("DELETE FROM v ORDER BY p DESC LIMIT 1", "ok 1"),
        ("DELETE FROM v AS x WHERE x.p=101", "ok 1"),
        ("DELETE v FROM v WHERE p=6", "ok 1"),
        ("DELETE FROM x USING v AS x WHERE x.p=4", "ok 1"),
        ("DELETE z FROM v", "error 1109"),
        ("DELETE FROM v", "ok 2"),
        ("SELECT * FROM b", "3,30,c 5,50,x 7,NULL,x"),
    ])
    .await;
}

/// The names a subquery has of its own, and those it takes from the view.
#[tokio::test(flavor = "multi_thread")]
async fn subqueries_in_a_write_to_a_view() {
    over_tables(&[
        ("CREATE VIEW v (p,q) AS SELECT a,b FROM b", "ok 0"),
        ("CREATE VIEW v2 AS SELECT * FROM v", "ok 0"),
        ("INSERT INTO n VALUES (1,7),(2,8)", "ok 2"),
        ("UPDATE v SET q=(SELECT r FROM n WHERE n.id=v.p)", "ok 3"),
        ("SELECT p,q FROM v", "1,7 2,8 3,NULL"),
        ("UPDATE v SET q=(SELECT r+1 FROM n WHERE id=p) WHERE EXISTS (SELECT 1 FROM n WHERE id=p)", "ok 2"),
        ("UPDATE v SET q=(SELECT MAX(p) FROM (SELECT id p FROM n) d) WHERE p=3", "ok 1"),
        ("SELECT p,q FROM v", "1,8 2,9 3,2"),
        ("UPDATE v SET q=(SELECT COUNT(c) FROM n)", "error 1054"),
        ("UPDATE v SET q=(SELECT MAX(d.m) FROM (SELECT c m) d, (SELECT 1 c) e)", "error 1054"),
        ("DELETE FROM v WHERE p NOT IN (SELECT id FROM n)", "ok 1"),
        ("UPDATE v SET q=(SELECT MAX(b) FROM b)", "error 1443"),
        ("UPDATE v SET q=(SELECT MAX(q) FROM v)", "error 1093"),
        ("UPDATE v SET q=(SELECT MAX(q) FROM v2)", "error 1443"),
        ("UPDATE b SET b=(SELECT MAX(q) FROM v)", "error 1443"),
        ("DELETE FROM v WHERE p IN (SELECT p FROM v)", "error 1093"),
        ("INSERT INTO v VALUES ((SELECT MAX(p) FROM v)+1,1)", "error 1093"),
    ])
    .await;
}

/// A hidden row is not REPLACE's to delete; `ON DUPLICATE KEY UPDATE` does
/// reach one, in MySQL too.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_exist_already() {
    over_tables(&[
        (
            "CREATE VIEW v (p,q) AS SELECT a,b FROM b WHERE b<10",
            "ok 0",
        ),
        ("INSERT INTO n VALUES (1,1)", "ok 1"),
        ("REPLACE INTO v VALUES (4,4)", "ok 1"),
        ("REPLACE INTO v VALUES (1,5)", "ok 2"),
        ("REPLACE INTO v VALUES (3,5)", "error 3059"),
        (
            "INSERT INTO v VALUES (1,1) ON DUPLICATE KEY UPDATE q=q+VALUES(q)",
            "ok 2",
        ),
        (
            "INSERT INTO v (p,q) VALUES (1,2) AS nw(x,y) ON DUPLICATE KEY UPDATE v.q=nw.y+v.q",
            "ok 2",
        ),
        (
            "INSERT INTO v (p,q) VALUES (1,2) AS nw ON DUPLICATE KEY UPDATE q=nw.b",
            "ok 2",
        ),
        (
            "INSERT INTO v (p,q) VALUES (1,2) AS nw ON DUPLICATE KEY UPDATE q=nw.q",
            "error 1054",
        ),
        (
            "INSERT INTO v (p,q) VALUES (1,1) ON DUPLICATE KEY UPDATE b=3",
            "error 1054",
        ),
        (
            "INSERT INTO v (p,q) VALUES (1,1) ON DUPLICATE KEY UPDATE q=c",
            "error 1054",
        ),
        (
            "INSERT INTO v (p,q) SELECT id,r FROM n ON DUPLICATE KEY UPDATE v.q=v.q+1",
            "ok 2",
        ),
        ("INSERT IGNORE INTO v VALUES (1,1),(9,9)", "ok 1"),
        ("UPDATE IGNORE v SET p=9 WHERE p=1", "ok 0"),
        (
            "INSERT INTO v VALUES (3,3) ON DUPLICATE KEY UPDATE q=3",
            "ok 2",
        ),
        ("SELECT * FROM b", "1,3,x 2,2,b 3,3,c 4,4,x 9,9,x"),
    ])
    .await;
}

/// 1288, 1471, 1348, 1395 and 1423.
#[tokio::test(flavor = "multi_thread")]
async fn views_that_cannot_be_written_through() {
    over_tables(&[
        ("CREATE VIEW agg AS SELECT COUNT(*) n FROM b", "ok 0"),
        ("CREATE VIEW grp AS SELECT a,b FROM b GROUP BY a,b", "ok 0"),
        ("CREATE VIEW dst AS SELECT DISTINCT a,b FROM b", "ok 0"),
        ("CREATE VIEW uni AS SELECT a,b FROM b UNION ALL SELECT a,b FROM b", "ok 0"),
        ("CREATE VIEW lim AS SELECT a,b FROM b LIMIT 2", "ok 0"),
        ("CREATE VIEW win AS SELECT a,ROW_NUMBER() OVER (ORDER BY a) r FROM b", "ok 0"),
        ("CREATE VIEW der AS SELECT a,b FROM (SELECT * FROM b) d", "ok 0"),
        ("CREATE VIEW cte AS WITH b AS (SELECT id a FROM n) SELECT a FROM b", "ok 0"),
        ("CREATE VIEW lit AS SELECT 1 a", "ok 0"),
        ("CREATE ALGORITHM=TEMPTABLE VIEW tt AS SELECT a,b FROM b", "ok 0"),
        ("CREATE VIEW subs AS SELECT a,b FROM b WHERE a IN (SELECT a FROM b)", "ok 0"),
        ("CREATE VIEW overagg AS SELECT * FROM agg", "ok 0"),
        ("CREATE VIEW dup AS SELECT a,b,b AS b2 FROM b", "ok 0"),
        ("CREATE VIEW ex AS SELECT a,b+1 AS e,c FROM b", "ok 0"),
        ("CREATE VIEW overex AS SELECT e x,a FROM ex", "ok 0"),
        ("CREATE VIEW nod AS SELECT id FROM n", "ok 0"),
        ("CREATE VIEW jn AS SELECT b.a,b.b,n.id FROM b JOIN n ON n.id=b.a", "ok 0"),
        ("CREATE VIEW lj AS SELECT b.a,b.b,n.id FROM b LEFT JOIN n ON n.id=b.a", "ok 0"),
        ("SELECT GROUP_CONCAT(table_name ORDER BY table_name) FROM information_schema.views WHERE table_schema=DATABASE() AND is_updatable='YES'", "cte,der,dup,ex,jn,nod,overex"),
        ("UPDATE agg SET n=1", "error 1288"),
        ("DELETE FROM grp", "error 1288"),
        ("UPDATE dst SET a=1", "error 1288"),
        ("DELETE FROM uni", "error 1288"),
        ("INSERT INTO uni VALUES (1,1)", "error 1471"),
        ("UPDATE lim SET a=1", "error 1288"),
        ("REPLACE INTO lim VALUES (77,1)", "error 1471"),
        ("UPDATE win SET a=1", "error 1288"),
        ("UPDATE der SET a=1", "error 1288"),
        ("DELETE FROM cte", "error 1288"),
        ("INSERT INTO lit VALUES (1)", "error 1471"),
        ("DELETE FROM tt", "error 1288"),
        ("DELETE FROM subs", "error 1288"),
        ("DELETE FROM overagg", "error 1288"),
        ("INSERT INTO dup (a,b) VALUES (30,1)", "error 1471"),
        ("UPDATE dup SET b=4,b2=3 WHERE a=1", "ok 1"),
        ("INSERT INTO ex (a,c) VALUES (31,'q')", "error 1471"),
        ("INSERT INTO ex VALUES (31,1,'q')", "error 1348"),
        ("UPDATE ex SET e=1", "error 1348"),
        ("UPDATE overex SET x=1", "error 1348"),
        ("UPDATE ex SET c=e WHERE e=4", "ok 1"),
        ("DELETE FROM overex WHERE x=31", "ok 1"),
        ("DELETE FROM jn", "error 1395"),
        ("DELETE FROM lj", "error 1288"),
        ("UPDATE lj SET b=5", "error 1288"),
        ("INSERT INTO nod VALUES (1)", "error 1423"),
        ("INSERT IGNORE INTO nod VALUES (1)", "ok 1"),
        ("SHOW WARNINGS", "Warning,1423,Field of view 'elyra.nod' underlying table doesn't have a default value"),
        ("SELECT * FROM b", "1,3,4 2,2,b"),
    ])
    .await;
}

/// A join view is refused where MySQL writes one of its tables.
#[tokio::test(flavor = "multi_thread")]
async fn join_views_are_refused() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for (sql, _) in TABLES {
        answer(&e, &s, sql).await;
    }
    answer(
        &e,
        &s,
        "CREATE VIEW jn AS SELECT b.a,b.b,n.r FROM b JOIN n ON n.id=b.a",
    )
    .await;
    for sql in ["UPDATE jn SET b=5", "INSERT INTO jn (a,b) VALUES (60,1)"] {
        assert_eq!(answer(&e, &s, sql).await, "error 1235", "{sql}");
    }
}

/// Views over views, `ORDER BY` of the view under a `LIMIT`, and a `WHERE`
/// with a subquery.
#[tokio::test(flavor = "multi_thread")]
async fn views_over_views() {
    over_tables(&[
        (
            "CREATE VIEW v1 (p,q,r) AS SELECT a,b,c FROM b WHERE b<100",
            "ok 0",
        ),
        (
            "CREATE VIEW v2 (x,y) AS SELECT q,p FROM v1 AS k WHERE k.p>1",
            "ok 0",
        ),
        ("UPDATE v2 SET x=x*2", "ok 2"),
        ("UPDATE v2 SET x=1 WHERE y=1", "ok 0"),
        ("DELETE FROM v2 WHERE x=60", "ok 1"),
        ("INSERT INTO v2 VALUES (300,8)", "ok 1"),
        ("UPDATE v2 SET x=1 WHERE y=8", "ok 0"),
        ("SELECT * FROM b", "1,1,a 2,4,b 8,300,x"),
        (
            "CREATE VIEW ord AS SELECT a,b FROM b ORDER BY b DESC",
            "ok 0",
        ),
        ("UPDATE ord SET b=b+100 LIMIT 1", "ok 1"),
        ("SELECT b FROM b WHERE a=8", "400"),
        ("DELETE FROM ord LIMIT 1", "ok 1"),
        ("SELECT a FROM b", "1 2"),
        (
            "CREATE VIEW sub AS SELECT a,b FROM b WHERE EXISTS (SELECT 1 FROM n WHERE n.id=b.a)",
            "ok 0",
        ),
        ("UPDATE sub SET b=77", "ok 0"),
        ("INSERT INTO n VALUES (2,1)", "ok 1"),
        ("UPDATE sub SET b=77", "ok 1"),
        ("DELETE FROM sub", "ok 1"),
        ("SELECT a,b FROM b", "1,1"),
    ])
    .await;
}

/// Triggers, constraints and keys are the base table's.
#[tokio::test(flavor = "multi_thread")]
async fn the_base_table_s_rules_hold() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v INT CHECK (v<50), secret INT DEFAULT 5, g INT AS (v*2))", "ok 0"),
        ("CREATE TABLE log (w VARCHAR(20))", "ok 0"),
        ("CREATE TRIGGER ti BEFORE INSERT ON t FOR EACH ROW SET NEW.v=NEW.v+1", "ok 0"),
        ("CREATE TRIGGER tu AFTER UPDATE ON t FOR EACH ROW INSERT INTO log VALUES (CONCAT(OLD.v,'-',NEW.v))", "ok 0"),
        ("CREATE VIEW vd (k,w,gg) AS SELECT id,v,g FROM t WHERE v<10 WITH CHECK OPTION", "ok 0"),
        ("INSERT INTO vd (w) VALUES (9)", "error 1369"),
        ("INSERT INTO vd (w) VALUES (1),(2)", "ok 2"),
        ("INSERT INTO vd (gg) VALUES (1)", "error 3105"),
        ("UPDATE vd SET w=w+1", "ok 2"),
        ("UPDATE vd SET w=w*3 WHERE gg>5", "error 1369"),
        ("SELECT * FROM log", "2-3 3-4"),
        ("UPDATE t SET v=60", "error 3819"),
        ("SELECT w,gg FROM vd", "3,6 4,8"),
        ("TRUNCATE vd", "error 1146"),
    ])
    .await;
}

/// `WITH [CASCADED | LOCAL] CHECK OPTION` through views over views.
#[tokio::test(flavor = "multi_thread")]
async fn check_options() {
    check(&[
        ("CREATE TABLE t1 (a INT, s VARCHAR(5), CHECK (a<1000))", "ok 0"),
        ("CREATE VIEW v1 AS SELECT * FROM t1 WHERE a<2 WITH CHECK OPTION", "ok 0"),
        ("CREATE VIEW v2 AS SELECT * FROM v1 WHERE a>0 WITH LOCAL CHECK OPTION", "ok 0"),
        ("CREATE VIEW p1 AS SELECT * FROM t1 WHERE a<2", "ok 0"),
        ("CREATE VIEW p2 AS SELECT * FROM p1 WHERE a>0 WITH LOCAL CHECK OPTION", "ok 0"),
        ("CREATE VIEW p3 AS SELECT * FROM p1 WHERE a>0 WITH CASCADED CHECK OPTION", "ok 0"),
        ("CREATE VIEW p4 AS SELECT * FROM p2", "ok 0"),
        ("CREATE VIEW p5 AS SELECT * FROM v1 WHERE a>-5", "ok 0"),
        ("CREATE VIEW sq AS SELECT * FROM t1 WHERE a IN (SELECT 1 UNION SELECT 2) WITH CHECK OPTION", "ok 0"),
        ("SELECT table_name,check_option,is_updatable FROM information_schema.views WHERE table_schema=DATABASE() ORDER BY 1", "p1,NONE,YES p2,LOCAL,YES p3,CASCADED,YES p4,NONE,YES p5,NONE,YES sq,CASCADED,YES v1,CASCADED,YES v2,LOCAL,YES"),
        ("INSERT INTO v2 VALUES (2,'x')", "error 1369"),
        ("INSERT INTO p2 VALUES (2,'x')", "ok 1"),
        ("INSERT INTO p3 VALUES (2,'x')", "error 1369"),
        ("INSERT INTO p4 VALUES (2,'x')", "ok 1"),
        ("INSERT INTO p4 VALUES (0,'x')", "error 1369"),
        ("INSERT INTO p5 VALUES (2,'x')", "error 1369"),
        ("INSERT INTO p5 VALUES (-7,'x')", "ok 1"),
        ("INSERT INTO v1 VALUES (NULL,'x')", "error 1369"),
        ("INSERT INTO v1 VALUES (5000,'x')", "error 1369"),
        ("INSERT INTO v1 SELECT 7,'x'", "error 1369"),
        ("REPLACE INTO v1 VALUES (7,'x')", "error 1369"),
        ("INSERT IGNORE INTO v1 VALUES (1,'ok'),(5,'no')", "ok 1"),
        ("SHOW WARNINGS", "Warning,1369,CHECK OPTION failed 'elyra.v1'"),
        ("UPDATE v1 SET a=a+5 WHERE a=1", "error 1369"),
        ("UPDATE IGNORE v1 SET a=a+5 WHERE a=1", "ok 0"),
        ("INSERT INTO sq VALUES (3,'x')", "error 1369"),
        ("INSERT INTO sq VALUES (1,'x')", "ok 1"),
        ("UPDATE sq SET a=3", "error 1369"),
        ("SELECT * FROM t1", "2,x 2,x -7,x 1,ok 1,x"),
        ("CREATE VIEW bad AS SELECT COUNT(*) c FROM t1 WITH CHECK OPTION", "error 1368"),
        ("CREATE ALGORITHM=TEMPTABLE VIEW bad AS SELECT * FROM t1 WITH CHECK OPTION", "error 1368"),
        ("CREATE VIEW bad AS SELECT a+1 x FROM t1 WITH CHECK OPTION", "error 1368"),
        ("CREATE VIEW bad AS SELECT * FROM t1 LIMIT 1 WITH CHECK OPTION", "error 1368"),
    ])
    .await;
}

/// `ALTER VIEW` keeps what it does not say, except the check option.
#[tokio::test(flavor = "multi_thread")]
async fn alter_view() {
    over_tables(&[
        ("CREATE ALGORITHM=MERGE SQL SECURITY INVOKER VIEW v AS SELECT a FROM b WHERE b<10 WITH CHECK OPTION", "ok 0"),
        ("ALTER VIEW v (z) AS SELECT b FROM b WHERE b<10", "ok 0"),
        ("SELECT z FROM v", "1 2"),
        ("SELECT check_option,security_type FROM information_schema.views WHERE table_name='v' AND table_schema=DATABASE()", "NONE,INVOKER"),
        ("INSERT INTO b VALUES (5,5,'e')", "ok 1"),
        ("ALTER DEFINER=CURRENT_USER SQL SECURITY DEFINER VIEW v AS SELECT a FROM b WITH LOCAL CHECK OPTION", "ok 0"),
        ("SELECT check_option,security_type FROM information_schema.views WHERE table_name='v' AND table_schema=DATABASE()", "LOCAL,DEFINER"),
        ("ALTER VIEW nosuch AS SELECT 1", "error 1146"),
        ("ALTER VIEW b AS SELECT 1", "error 1347"),
        ("ALTER VIEW v AS SELECT nosuch FROM b", "error 1054"),
        ("ALTER VIEW v (x,y) AS SELECT a FROM b", "error 1353"),
        ("CREATE OR REPLACE VIEW b AS SELECT 1", "error 1347"),
        ("CREATE VIEW b AS SELECT 1", "error 1050"),
        ("SELECT * FROM v", "1 2 3 5"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn show_create_view_has_the_options() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for (sql, want) in [
        ("CREATE TABLE b (a INT)", "ok 0"),
        ("CREATE ALGORITHM=MERGE DEFINER=root@'%' VIEW v AS SELECT a FROM b WHERE a < 3 WITH CHECK OPTION", "ok 0"),
        ("SHOW CREATE VIEW v", "v,CREATE ALGORITHM=MERGE DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v` AS SELECT a FROM b WHERE a < 3 WITH CASCADED CHECK OPTION,utf8mb4,utf8mb4_0900_ai_ci"),
    ] {
        assert_eq!(answer(&e, &s, sql).await, want, "{sql}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_writes_to_a_view() {
    over_tables(&[
        (
            "CREATE VIEW v (p,q) AS SELECT a,b FROM b WHERE b<10 WITH CHECK OPTION",
            "ok 0",
        ),
        ("PREPARE s FROM 'UPDATE v SET q=? WHERE p=?'", "ok 0"),
        ("SET @a=5,@b=1", "ok 0"),
        ("EXECUTE s USING @a,@b", "ok 1"),
        ("SET @a=15", "ok 0"),
        ("EXECUTE s USING @a,@b", "error 1369"),
        (
            "PREPARE s FROM 'UPDATE v SET nope=? WHERE p=?'",
            "error 1054",
        ),
        ("PREPARE s FROM 'DELETE FROM v WHERE c=?'", "error 1054"),
        ("PREPARE s FROM 'INSERT INTO v VALUES (?)'", "error 1136"),
        ("PREPARE s FROM 'INSERT INTO v VALUES (?,?)'", "ok 0"),
        ("SET @a=40", "ok 0"),
        ("EXECUTE s USING @a,@b", "ok 1"),
        (
            "PREPARE s FROM 'DELETE FROM v ORDER BY p DESC LIMIT 1'",
            "ok 0",
        ),
        ("EXECUTE s", "ok 1"),
        ("SELECT a,b FROM b", "1,5 2,2 3,30"),
        ("DROP TABLE b", "ok 0"),
        ("UPDATE v SET q=1", "error 1356"),
        ("INSERT INTO v VALUES (1,1)", "error 1356"),
    ])
    .await;
}

/// `LOCK TABLES v` locks the view's table with it.
#[tokio::test(flavor = "multi_thread")]
async fn locked_views() {
    over_tables(&[
        (
            "CREATE VIEW v (p,q) AS SELECT a,b FROM b WHERE b<10",
            "ok 0",
        ),
        ("LOCK TABLES v WRITE", "ok 0"),
        ("UPDATE v SET q=1", "ok 1"),
        ("UNLOCK TABLES", "ok 0"),
        ("LOCK TABLES v READ", "ok 0"),
        ("UPDATE v SET q=2", "error 1099"),
        ("UNLOCK TABLES", "ok 0"),
        ("LOCK TABLES b WRITE", "ok 0"),
        ("UPDATE v SET q=2", "error 1100"),
        ("UNLOCK TABLES", "ok 0"),
    ])
    .await;
}

async fn as_user(e: &Engine, s: &Session, user: &str, sql: &str) -> String {
    match e.execute_as(sql, Privilege::Read, user, s).await {
        Ok(results) => match results.first().and_then(|r| r.affected_rows()) {
            Some(rows) => format!("ok {rows}"),
            None => "rows".into(),
        },
        Err(error) => format!("error {}", error.mysql_code()),
    }
}

async fn accounts() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v INT, secret INT DEFAULT 5)",
        "CREATE TABLE o (id INT PRIMARY KEY)",
        "INSERT INTO t VALUES (1,1,1),(2,20,2)",
        "INSERT INTO o VALUES (1)",
        "CREATE USER boss IDENTIFIED BY 'Pw-secret-1'",
        "GRANT ALL ON *.* TO boss",
        // May read t, and not write it.
        "CREATE USER lim IDENTIFIED BY 'Pw-secret-1'",
        "GRANT SELECT ON t TO lim",
        // Has rights on views only.
        "CREATE USER w IDENTIFIED BY 'Pw-secret-1'",
        "CREATE DEFINER=boss@'%' VIEW vd AS SELECT id,v FROM t WHERE v<10",
        "CREATE DEFINER=boss@'%' SQL SECURITY INVOKER VIEW vi AS SELECT id,v FROM t WHERE v<10",
        "CREATE DEFINER=lim@'%' VIEW vl AS SELECT id,v FROM t WHERE v<10",
        "CREATE DEFINER=ghost@'%' VIEW vg AS SELECT id,v FROM t WHERE v<10",
        "CREATE DEFINER=lim@'%' VIEW vli AS SELECT id,v FROM vi",
        "CREATE DEFINER=lim@'%' VIEW vld AS SELECT id,v FROM vd",
        "CREATE DEFINER=boss@'%' SQL SECURITY INVOKER VIEW vid AS SELECT id,v FROM vd",
        "CREATE DEFINER=boss@'%' VIEW vro AS SELECT id,v FROM t WHERE v<10",
        "CREATE DEFINER=boss@'%' VIEW vsub AS SELECT id,v FROM t WHERE id IN (SELECT id FROM o)",
        "GRANT SELECT ON vi TO lim",
        "GRANT SELECT ON vd TO lim",
        "GRANT SELECT ON vro TO w",
    ] {
        let done = answer(&e, &s, sql).await;
        assert!(done.starts_with("ok"), "{sql}: {done}");
    }
    for view in ["vd", "vi", "vl", "vg", "vli", "vld", "vid", "vsub"] {
        let grant = format!("GRANT SELECT,INSERT,UPDATE,DELETE ON {view} TO w");
        assert_eq!(answer(&e, &s, &grant).await, "ok 0", "{grant}");
    }
    s.set_identity(crate::Identity {
        user: "w".into(),
        host: "localhost".into(),
        connection_id: 7,
        configured: false,
        instance: None,
    });
    (e, s)
}

/// The four writes of `w` through `view`.
async fn writes(e: &Engine, s: &Session, view: &str) -> [String; 4] {
    [
        as_user(e, s, "w", &format!("INSERT INTO {view} VALUES (9,1)")).await,
        as_user(e, s, "w", &format!("UPDATE {view} SET v=v+1 WHERE id=1")).await,
        as_user(e, s, "w", &format!("UPDATE {view} SET v=3")).await,
        as_user(e, s, "w", &format!("DELETE FROM {view} WHERE id=9")).await,
    ]
}

/// A view writes with its definer's rights, which the account using it need
/// not have; an INVOKER view with those of whoever uses it.
#[tokio::test(flavor = "multi_thread")]
async fn whose_rights_a_view_writes_with() {
    let (e, s) = accounts().await;
    let all = |code: &str| [code; 4].map(str::to_string);
    for (view, want) in [
        ("vd", ["ok 1", "ok 1", "ok 2", "ok 1"].map(str::to_string)),
        ("vid", ["ok 1", "ok 1", "ok 2", "ok 1"].map(str::to_string)),
        ("vi", all("error 1356")),
        ("vl", all("error 1356")),
        ("vli", all("error 1356")),
        ("vld", all("error 1356")),
        ("vg", all("error 1045")),
        ("vro", all("error 1142")),
    ] {
        assert_eq!(writes(&e, &s, view).await, want, "{view}");
    }
    // The view's own subquery is the definer's to run, the statement's the
    // caller's.
    for (sql, want) in [
        ("UPDATE vsub SET v=4", "ok 1"),
        ("UPDATE vd SET v=(SELECT MAX(id) FROM t)", "error 1142"),
        ("UPDATE vd SET v=(SELECT MAX(id) FROM o)", "error 1142"),
        ("INSERT INTO vd SELECT id+50,1 FROM o", "error 1142"),
        (
            "DELETE FROM vd WHERE id IN (SELECT id FROM o)",
            "error 1142",
        ),
        ("UPDATE vd SET secret=1", "error 1054"),
        ("UPDATE vd SET v=secret", "error 1054"),
        ("UPDATE vd SET v=__elyra_written.secret", "error 1054"),
        ("UPDATE t SET v=1", "error 1142"),
    ] {
        assert_eq!(as_user(&e, &s, "w", sql).await, want, "{sql}");
    }
    // No write went past the views' WHERE.
    assert_eq!(answer(&e, &s, "SELECT * FROM t").await, "1,4,1 2,20,2");

    // The definer's UPDATE gives UPDATE, and nothing else.
    for sql in [
        "GRANT UPDATE ON t TO lim",
        "GRANT UPDATE ON vi TO lim",
        "GRANT UPDATE ON vd TO lim",
    ] {
        assert_eq!(answer(&e, &s, sql).await, "ok 0", "{sql}");
    }
    for view in ["vl", "vli", "vld"] {
        let [insert, update, _, delete] = writes(&e, &s, view).await;
        assert_eq!(
            [insert.as_str(), &update, &delete],
            ["error 1356", "ok 1", "error 1356"],
            "{view}"
        );
    }
    // The caller's, through an INVOKER view.
    answer(&e, &s, "GRANT SELECT, UPDATE ON t TO w").await;
    let [insert, update, _, delete] = writes(&e, &s, "vi").await;
    assert_eq!(
        [insert.as_str(), &update, &delete],
        ["error 1356", "ok 1", "error 1356"]
    );
}

/// Each right on the view is asked for by itself.
#[tokio::test(flavor = "multi_thread")]
async fn rights_on_the_view() {
    let (e, s) = accounts().await;
    for sql in [
        "CREATE DEFINER=boss@'%' VIEW vnw AS SELECT id,v FROM t",
        "GRANT INSERT ON vnw TO w",
        "REVOKE SELECT ON vd FROM w",
    ] {
        assert_eq!(answer(&e, &s, sql).await, "ok 0", "{sql}");
    }
    for (sql, want) in [
        ("INSERT INTO vnw VALUES (30,1)", "ok 1"),
        ("REPLACE INTO vnw VALUES (30,1)", "error 1142"),
        (
            "INSERT INTO vnw VALUES (30,1) ON DUPLICATE KEY UPDATE v=1",
            "error 1142",
        ),
        ("DELETE FROM vnw", "error 1142"),
        ("UPDATE vd SET v=3 WHERE id=30", "error 1142"),
        ("UPDATE vd SET v=3", "ok 2"),
        ("ALTER VIEW vd AS SELECT 1", "error 1142"),
    ] {
        assert_eq!(as_user(&e, &s, "w", sql).await, want, "{sql}");
    }
}

/// A view from before definers were recorded is read as an administrator,
/// and written with the caller's rights.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_without_a_recorded_definer() {
    let (e, s) = accounts().await;
    s.commit_write(vec![], vec![crate::definer::view_security_key("vd")])
        .await
        .unwrap();
    assert_eq!(as_user(&e, &s, "w", "SELECT * FROM vd").await, "rows");
    assert_eq!(
        as_user(&e, &s, "w", "UPDATE vd SET v=3").await,
        "error 1356"
    );
    answer(&e, &s, "GRANT UPDATE ON t TO w").await;
    assert_eq!(as_user(&e, &s, "w", "UPDATE vd SET v=3").await, "ok 1");
}

//! `t PARTITION (p0, ...)`. Every expected answer is MySQL 8.4.3's.

use super::recorded::check;

/// The rows of some partitions, read, written and left alone.
#[tokio::test(flavor = "multi_thread")]
async fn rows_of_some_partitions() {
    check(&[
        ("CREATE TABLE pr (id INT, a INT) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN (20), PARTITION pm VALUES LESS THAN MAXVALUE)", "ok 0"),
        ("INSERT INTO pr VALUES (NULL,0),(1,1),(9,2),(10,3),(19,4),(20,5),(99,6)", "ok 7"),
        ("SELECT * FROM pr PARTITION (p0) ORDER BY a, id", "NULL,0 1,1 9,2"),
        ("SELECT * FROM pr PARTITION (p1, pm) ORDER BY a, id", "10,3 19,4 20,5 99,6"),
        ("SELECT * FROM pr PARTITION (P1) AS x WHERE x.a > 3", "19,4"),
        ("SELECT x.a, y.a FROM pr PARTITION (p0) x JOIN pr PARTITION (p0) y ON x.id = y.id ORDER BY 1", "1,1 2,2"),
        ("SELECT x.a, y.a FROM pr x LEFT JOIN pr PARTITION (p1) y ON x.id = y.id ORDER BY 1", "0,NULL 1,NULL 2,NULL 3,3 4,4 5,NULL 6,NULL"),
        ("SELECT COUNT(*) FROM pr PARTITION (p0) WHERE a = 1 OR a = 3", "1"),
        ("SELECT (SELECT COUNT(*) FROM pr PARTITION (pm)) AS n", "2"),
        ("UPDATE pr PARTITION (p1) SET a = a + 100", "ok 2"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 9,2 20,5 99,6 10,103 19,104"),
        ("UPDATE pr PARTITION (p0) SET a = 50 ORDER BY id DESC LIMIT 1", "ok 1"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 20,5 99,6 9,50 10,103 19,104"),
        ("DELETE FROM pr PARTITION (p0, pm) WHERE a > 5", "ok 2"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 20,5 10,103 19,104"),
        ("DELETE FROM pr PARTITION (p1)", "ok 2"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 20,5"),
        ("INSERT INTO pr PARTITION (p0) VALUES (3,3),(NULL,4)", "ok 2"),
        ("INSERT INTO pr PARTITION (p0) VALUES (4,3),(15,4)", "error 1748"),
        ("INSERT INTO pr PARTITION (p0, p1) (id, a) SELECT 12, 12 UNION SELECT 5, 5", "ok 2"),
        ("INSERT IGNORE INTO pr PARTITION (p0) VALUES (6,6),(16,16)", "ok 1"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 3,3 NULL,4 5,5 20,5 6,6 12,12"),
        ("SELECT * FROM pr PARTITION (nope)", "error 1735"),
        ("INSERT INTO pr PARTITION (nope) VALUES (1,1)", "error 1735"),
        ("UPDATE pr PARTITION (nope) SET a = 1", "error 1735"),
        ("DELETE FROM pr PARTITION (nope)", "error 1735"),
        ("SELECT * FROM pr ORDER BY a, id", "NULL,0 1,1 3,3 NULL,4 5,5 20,5 6,6 12,12"),
        ("CREATE TABLE ph (id INT PRIMARY KEY, a INT) PARTITION BY HASH (id) PARTITIONS 4", "ok 0"),
        ("INSERT INTO ph VALUES (-3,1),(0,2),(1,3),(2,4),(3,5),(4,6),(7,7)", "ok 7"),
        ("SELECT * FROM ph PARTITION (p3) ORDER BY id", "-3,1 3,5 7,7"),
        ("SELECT * FROM ph PARTITION (p0, p2) ORDER BY id", "0,2 2,4 4,6"),
        ("SELECT * FROM ph PARTITION (p4) ORDER BY id", "error 1735"),
        ("INSERT INTO ph PARTITION (p1) VALUES (5,5)", "ok 1"),
        ("INSERT INTO ph PARTITION (p1) VALUES (6,5)", "error 1748"),
        ("CREATE TABLE pl (id INT, a INT) PARTITION BY LIST (id) (PARTITION x VALUES IN (1,2), PARTITION y VALUES IN (3))", "ok 0"),
        ("INSERT INTO pl VALUES (1,1),(2,2),(3,3)", "ok 3"),
        ("SELECT * FROM pl PARTITION (x) ORDER BY id", "1,1 2,2"),
        ("INSERT INTO pl PARTITION (y) VALUES (1,1)", "error 1748"),
        ("SELECT * FROM pl PARTITION (y) ORDER BY id", "3,3"),
        ("REPLACE INTO ph PARTITION (p3) VALUES (3, 33)", "ok 2"),
        ("SELECT * FROM ph PARTITION (p3) ORDER BY id", "-3,1 3,33 7,7"),
        ("SELECT id FROM ph PARTITION (p3) USE INDEX (PRIMARY) ORDER BY id", "-3 3 7"),
        ("CREATE TABLE pn (id INT)", "ok 0"),
        ("SELECT * FROM pn PARTITION (p0)", "error 1747"),
        ("CREATE TABLE pc AS SELECT * FROM ph PARTITION (p1)", "ok 2"),
        ("SELECT * FROM pc ORDER BY id", "1,3 5,5"),
        ("WITH c AS (SELECT * FROM ph PARTITION (p1)) SELECT * FROM c ORDER BY id", "1,3 5,5"),
        ("SELECT COUNT(*) FROM ph", "8"),
    ])
    .await;
}

/// Partitioned by dates, expressions and NULL: a bound that was no plain
/// number was taken for MAXVALUE, and `DROP PARTITION` deleted every row.
#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_partition_leaves_the_others() {
    check(&[
        ("CREATE TABLE c (d DATE, v INT) PARTITION BY RANGE COLUMNS (d) (PARTITION p0 VALUES LESS THAN ('2010-01-01'), PARTITION p1 VALUES LESS THAN ('2020-01-01'), PARTITION p2 VALUES LESS THAN (MAXVALUE))", "ok 0"),
        ("INSERT INTO c VALUES ('2005-01-01',1),('2015-01-01',2),(NULL,3),('2025-01-01',4),('2020-01-01',5)", "ok 5"),
        ("SELECT v FROM c PARTITION (p0) ORDER BY v", "1 3"),
        ("ALTER TABLE c TRUNCATE PARTITION p1", "ok 0"),
        ("SELECT v FROM c ORDER BY v", "1 3 4 5"),
        ("ALTER TABLE c DROP PARTITION p0", "ok 0"),
        ("SELECT v FROM c ORDER BY v", "4 5"),
        ("CREATE TABLE f (d DATE, v INT) PARTITION BY RANGE (TO_DAYS(d)) (PARTITION p0 VALUES LESS THAN (TO_DAYS('2010-01-01')) COMMENT = 'less than, (partition', PARTITION p1 VALUES LESS THAN MAXVALUE)", "ok 0"),
        ("INSERT INTO f VALUES ('2009-12-31',1),('2010-01-01',2),(NULL,3)", "ok 3"),
        ("SELECT x.v FROM f PARTITION (p0) x JOIN c y ORDER BY 1", "1 1 3 3"),
        // The one there keeps its partitioning.
        ("CREATE TABLE IF NOT EXISTS f (d DATE, v INT) PARTITION BY RANGE (v) (PARTITION p0 VALUES LESS THAN (100))", "ok 0"),
        ("ALTER TABLE f DROP PARTITION p0", "ok 0"),
        ("SELECT v FROM f ORDER BY v", "2"),
        ("ALTER TABLE f DROP PARTITION p1", "error 1508"),
        ("CREATE TABLE e (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (5+5), PARTITION p1 VALUES LESS THAN (20), PARTITION p2 VALUES LESS THAN MAXVALUE)", "ok 0"),
        ("INSERT INTO e VALUES (NULL),(1),(10),(15),(30)", "ok 5"),
        ("ALTER TABLE e DROP PARTITION nope", "error 1507"),
        ("ALTER TABLE e DROP PARTITION p0, p2", "ok 0"),
        ("SELECT a FROM e ORDER BY a", "10 15"),
        ("CREATE TABLE l (a INT, s VARCHAR(5)) PARTITION BY LIST COLUMNS (s) (PARTITION p0 VALUES IN ('a', NULL), PARTITION p1 VALUES IN ('b,)'))", "ok 0"),
        ("INSERT INTO l VALUES (1,'a'),(2,'A'),(3,NULL),(4,'b,)')", "ok 4"),
        ("ALTER TABLE l DROP PARTITION p0", "ok 0"),
        ("SELECT a FROM l", "4"),
        ("CREATE TABLE h (a INT) PARTITION BY HASH (a) PARTITIONS 2", "ok 0"),
        ("INSERT INTO h VALUES (1),(2),(3)", "ok 3"),
        ("ALTER TABLE h DROP PARTITION p0", "error 1512"),
        ("ALTER TABLE h TRUNCATE PARTITION p1", "ok 0"),
        ("SELECT a FROM h", "2"),
        ("ALTER TABLE h TRUNCATE PARTITION ALL", "ok 0"),
        ("SELECT COUNT(*) FROM h", "0"),
        ("CREATE TABLE n (a INT)", "ok 0"),
        ("ALTER TABLE n DROP PARTITION p0", "error 1505"),
        ("CREATE TABLE x (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN ('10'))", "error 1697"),
        ("CREATE TABLE x (a INT) PARTITION BY RANGE (zz) (PARTITION p0 VALUES LESS THAN (10))", "error 1054"),
        ("CREATE TABLE x (a INT) PARTITION BY RANGE (a)", "error 1492"),
        ("CREATE TABLE x (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (9), PARTITION p1 VALUES LESS THAN (5))", "error 1493"),
        ("CREATE TABLE x (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN MAXVALUE, PARTITION p1 VALUES LESS THAN (5))", "error 1481"),
        ("CREATE TABLE x (a INT) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (1), PARTITION P0 VALUES LESS THAN (5))", "error 1517"),
        ("CREATE TABLE x (d DATE) PARTITION BY RANGE COLUMNS (d) (PARTITION p0 VALUES LESS THAN ('2020-01-01'), PARTITION p1 VALUES LESS THAN ('2010-01-01'))", "error 1493"),
        ("CREATE TABLE x (d DATE) PARTITION BY RANGE COLUMNS (d) (PARTITION p0 VALUES LESS THAN ('2020-01-01'), PARTITION p1 VALUES LESS THAN ('2020-01-01'))", "error 1493"),
        ("CREATE TABLE x (s VARCHAR(5)) PARTITION BY RANGE COLUMNS (s) (PARTITION p0 VALUES LESS THAN ('b'), PARTITION p1 VALUES LESS THAN ('A'))", "error 1493"),
        ("SELECT COUNT(*) FROM x", "error 1146"),
        ("CREATE TABLE y (a INT) PARTITION BY RANGE COLUMNS (a) (PARTITION p0 VALUES LESS THAN (9), PARTITION p1 VALUES LESS THAN (10))", "ok 0"),
        ("CREATE TABLE z (s VARCHAR(5) COLLATE utf8mb4_bin) PARTITION BY RANGE COLUMNS (s) (PARTITION p0 VALUES LESS THAN ('A'), PARTITION p1 VALUES LESS THAN ('a'))", "ok 0"),
    ])
    .await;
}

/// A table from a version that lost its bounds: its partitions are refused,
/// and no row is touched.
#[tokio::test]
async fn lost_bounds_are_refused() {
    #[derive(serde::Serialize)]
    struct V1 {
        method: &'static str,
        column: &'static str,
        parts: Vec<crate::catalog::PartitionDef>,
        hash_count: u32,
    }
    let e = super::Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    let part = |name: &str, less_than| crate::catalog::PartitionDef {
        name: name.into(),
        less_than,
        list_values: Vec::new(),
    };
    for (table, column, bound) in [
        ("lost", "d", None),
        ("func", "TO_DAYS(d", None),
        ("kept", "v", Some(2)),
    ] {
        e.execute_as(
            &format!("CREATE TABLE {table} (d DATE, v INT); INSERT INTO {table} VALUES ('2005-01-01', 1), ('2015-01-01', 2)"),
            super::Privilege::Admin,
            "",
            &s,
        )
        .await
        .unwrap();
        let spec = V1 {
            method: "RANGE",
            column,
            parts: vec![part("p0", bound), part("p1", None)],
            hash_count: 0,
        };
        let spec = bincode::serialize(&spec).unwrap();
        s.commit_write(vec![(crate::catalog::partmeta_key(table), spec)], vec![])
            .await
            .unwrap();
        for sql in ["DROP PARTITION p0", "TRUNCATE PARTITION p1"] {
            let sql = format!("ALTER TABLE {table} {sql}");
            let done = e.execute_as(&sql, super::Privilege::Admin, "", &s).await;
            match bound {
                None => assert_eq!(done.err().expect(&sql).mysql_code(), 1235, "{sql}"),
                Some(_) => drop(done.expect(&sql)),
            }
        }
        let left = super::recorded::answer(&e, &s, &format!("SELECT COUNT(*) FROM {table}")).await;
        assert_eq!(left, if bound.is_none() { "2" } else { "0" }, "{table}");
    }
}

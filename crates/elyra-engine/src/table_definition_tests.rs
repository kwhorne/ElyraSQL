//! What a foreign key may reference, what an `ALTER TABLE` may take away from
//! one, `ALTER TABLE ... ORDER BY`, NULL in a `HASH` partition, and one table
//! read by both SELECTs of a `UNION`. Every expected result is what MySQL
//! 8.4.3 did with the same statements.

use super::{Engine, Privilege, QueryResult, Session};

/// The rows of `sql`, `ok` without any, or `error <code>`.
async fn answer(e: &Engine, s: &Session, sql: &str) -> String {
    let result = match e.execute(sql, Privilege::Admin, s).await {
        Ok(mut results) => results.pop(),
        Err(error) => return format!("error {}", error.mysql_code()),
    };
    let Some(QueryResult::Rows(mut stream)) = result else {
        return "ok".into();
    };
    let mut out = Vec::new();
    loop {
        let batch = match stream.next_batch(1024).await {
            Ok(batch) => batch,
            Err(error) => return format!("error {}", error.mysql_code()),
        };
        if batch.is_empty() {
            return out.join(" ");
        }
        out.extend(batch.into_iter().map(|row| {
            row.iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(",")
        }));
    }
}

/// Runs `steps` in one session, each with the answer it is to have.
pub(super) async fn check(steps: &[(&str, &str)]) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for (sql, expected) in steps {
        assert_eq!(answer(&e, &s, sql).await, *expected, "{sql}");
    }
}

const PARENT: &str = "CREATE TABLE p (id INT PRIMARY KEY, u INT, n INT, s VARCHAR(5), \
                      UNIQUE KEY (u), KEY (n), UNIQUE KEY (s))";

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_key_references_a_unique_key_of_the_same_type() {
    check(&[
        (PARENT, "ok"),
        (
            "CREATE TABLE c (a INT, FOREIGN KEY (a) REFERENCES nosuch (id))",
            "error 1824",
        ),
        (
            "CREATE TABLE c (a INT, FOREIGN KEY (a) REFERENCES p (nosuch))",
            "error 3734",
        ),
        (
            "CREATE TABLE c (a INT, FOREIGN KEY (a) REFERENCES p (n))",
            "error 6125",
        ),
        (
            "CREATE TABLE c (a BIGINT, FOREIGN KEY (a) REFERENCES p (id))",
            "error 3780",
        ),
        (
            "CREATE TABLE c (a INT UNSIGNED, FOREIGN KEY (a) REFERENCES p (id))",
            "error 3780",
        ),
        (
            "CREATE TABLE c (a INT, FOREIGN KEY (a) REFERENCES p (id, u))",
            "error 1239",
        ),
        (
            "CREATE TABLE c (a INT, FOREIGN KEY (b) REFERENCES p (id))",
            "error 1072",
        ),
        (
            "CREATE TABLE c (a VARCHAR(5) COLLATE utf8mb4_bin, FOREIGN KEY (a) REFERENCES p (s))",
            "error 3780",
        ),
        // The length of a text does not matter.
        (
            "CREATE TABLE c (a VARCHAR(50), FOREIGN KEY (a) REFERENCES p (s))",
            "ok",
        ),
        ("CREATE TABLE d (a INT, b INT)", "ok"),
        (
            "ALTER TABLE d ADD FOREIGN KEY (a) REFERENCES p (n)",
            "error 6125",
        ),
        ("ALTER TABLE d ADD FOREIGN KEY (a) REFERENCES p (u)", "ok"),
        // The checks being off allows a table that is not there yet, no more.
        ("SET foreign_key_checks = 0", "ok"),
        (
            "CREATE TABLE e (a INT, FOREIGN KEY (a) REFERENCES late (id))",
            "ok",
        ),
        (
            "CREATE TABLE f (a INT, FOREIGN KEY (a) REFERENCES p (n))",
            "error 6125",
        ),
        ("CREATE TABLE late (id BIGINT PRIMARY KEY)", "error 3780"),
        ("CREATE TABLE late (id INT PRIMARY KEY)", "ok"),
        ("SELECT @@restrict_fk_on_non_standard_key", "1"),
        ("SET restrict_fk_on_non_standard_key = 0", "error 1235"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_foreign_key_needs_is_not_taken_from_it() {
    check(&[
        (PARENT, "ok"),
        (
            "CREATE TABLE c (id INT PRIMARY KEY, a INT, s VARCHAR(5), KEY ka (a), \
             CONSTRAINT fa FOREIGN KEY (a) REFERENCES p (u), \
             CONSTRAINT fs FOREIGN KEY (s) REFERENCES p (s))",
            "ok",
        ),
        ("DROP INDEX ka ON c", "error 1553"),
        ("ALTER TABLE p DROP INDEX u", "error 1553"),
        ("ALTER TABLE c MODIFY a BIGINT", "error 3780"),
        ("ALTER TABLE p MODIFY u BIGINT", "error 3780"),
        ("ALTER TABLE c MODIFY s VARCHAR(3)", "error 1832"),
        ("ALTER TABLE p MODIFY s VARCHAR(3)", "error 1833"),
        ("ALTER TABLE c MODIFY s VARCHAR(9)", "ok"),
        ("ALTER TABLE c DROP INDEX nosuch", "error 1091"),
        ("ALTER TABLE c DROP FOREIGN KEY nosuch", "error 1091"),
        ("INSERT INTO p VALUES (1,10,0,'a')", "ok"),
        ("INSERT INTO c VALUES (1,10,'a')", "ok"),
        ("INSERT INTO c VALUES (2,11,'a')", "error 1452"),
        ("ALTER TABLE c DROP FOREIGN KEY fa", "ok"),
        ("DROP INDEX ka ON c", "ok"),
        // A copy of the table has its indexes, not its foreign keys.
        ("CREATE TABLE l LIKE c", "ok"),
        ("INSERT INTO l VALUES (1,99,'zz')", "ok"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_collation_keeps_to_the_foreign_key() {
    const TO_BIN: &str = "ALTER TABLE c CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_bin";
    check(&[
        (
            "CREATE TABLE p (s VARCHAR(5) PRIMARY KEY, i INT, UNIQUE KEY (i))",
            "ok",
        ),
        (
            "CREATE TABLE c (s VARCHAR(5), i INT, FOREIGN KEY (s) REFERENCES p (s), \
             FOREIGN KEY (i) REFERENCES p (i))",
            "ok",
        ),
        (TO_BIN, "error 3780"),
        (
            "ALTER TABLE c MODIFY s VARCHAR(5) COLLATE utf8mb4_bin",
            "error 3780",
        ),
        // One side after the other, with the checks off. A type is no
        // collation.
        ("SET foreign_key_checks = 0", "ok"),
        (TO_BIN, "ok"),
        ("ALTER TABLE c MODIFY i BIGINT", "error 3780"),
        ("ALTER TABLE p MODIFY i BIGINT", "error 3780"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn alter_table_order_by_stores_the_rows_in_that_order() {
    check(&[
        (
            "CREATE TABLE o (beløp INT, `1a` INT, s VARCHAR(5), KEY kb (beløp), KEY ks (s, beløp))",
            "ok",
        ),
        (
            "INSERT INTO o VALUES (3,1,'b'),(1,2,'a'),(NULL,3,NULL),(2,4,'B'),(1,5,'A')",
            "ok",
        ),
        ("ALTER TABLE o ORDER BY beløp DESC, `1a` DESC", "ok"),
        ("SELECT `1a` FROM o", "1 4 5 2 3"),
        // The indexes follow the rows.
        ("SELECT `1a` FROM o WHERE beløp = 1 ORDER BY `1a`", "2 5"),
        ("SELECT `1a` FROM o WHERE s = 'b' ORDER BY `1a`", "1 4"),
        (
            "ALTER TABLE o ADD COLUMN n INT DEFAULT 7, ORDER BY o.s, `1a`",
            "ok",
        ),
        ("SELECT `1a`, n FROM o", "3,7 2,7 5,7 1,7 4,7"),
        ("INSERT INTO o VALUES (0,0,'',0)", "ok"),
        ("SELECT `1a` FROM o", "3 2 5 1 4 0"),
        ("DELETE FROM o WHERE beløp = 1", "ok"),
        ("SELECT `1a` FROM o", "3 1 4 0"),
        ("ALTER TABLE o ORDER BY nosuch", "error 1054"),
        ("ALTER TABLE o ORDER BY 1", "error 1064"),
        ("ALTER TABLE o ORDER BY n + 1", "error 1064"),
        ("ALTER TABLE o ORDER BY n LIMIT 1", "error 1064"),
        ("ALTER TABLE o ORDER BY n, ADD COLUMN y INT", "error 1064"),
        // An ENUM by its number, a SET by its bits.
        (
            "CREATE TABLE m (e ENUM('z','a','m'), st SET('z','a','m'))",
            "ok",
        ),
        (
            "INSERT INTO m VALUES ('m','z'),('a','m'),('z','a'),(NULL,'z,a')",
            "ok",
        ),
        ("ALTER TABLE m ORDER BY e", "ok"),
        ("SELECT e FROM m", "NULL z a m"),
        ("ALTER TABLE m ORDER BY st", "ok"),
        ("SELECT st FROM m", "z a z,a m"),
        // A table with a primary key is stored by that.
        ("CREATE TABLE k (id INT PRIMARY KEY, v INT)", "ok"),
        ("INSERT INTO k VALUES (1,3),(2,1),(3,2)", "ok"),
        ("ALTER TABLE k ORDER BY v", "ok"),
        (
            "SHOW WARNINGS",
            "Warning,1105,ORDER BY ignored as there is a user-defined clustered index in the \
             table 'k'",
        ),
        ("SELECT id FROM k", "1 2 3"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn null_has_the_hash_partition_it_has_in_mysql() {
    for (count, home) in [(3, 2), (4, 0), (5, 3), (6, 2), (7, 1)] {
        let table = format!("CREATE TABLE h (k INT) PARTITION BY HASH (k) PARTITIONS {count}");
        let there = format!("SELECT COUNT(*) FROM h PARTITION (p{home}) WHERE k IS NULL");
        let all = format!("ALTER TABLE h TRUNCATE PARTITION p{home}");
        check(&[
            (&table, "ok"),
            ("INSERT INTO h VALUES (NULL)", "ok"),
            (&there, "1"),
            (&all, "ok"),
            ("SELECT COUNT(*) FROM h", "0"),
        ])
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_selects_of_a_union_can_name_the_same_table() {
    check(&[
        ("CREATE TABLE h (id INT, k INT)", "ok"),
        ("CREATE TABLE g (id INT, k INT)", "ok"),
        ("INSERT INTO h VALUES (1,NULL),(2,-7),(3,3)", "ok"),
        ("INSERT INTO g VALUES (1,NULL),(2,-7),(3,3)", "ok"),
        (
            "SELECT h.id FROM h WHERE h.k = 3 UNION ALL SELECT h.id FROM h WHERE h.k = -7",
            "3 2",
        ),
        (
            "SELECT id FROM h WHERE h.k = 3 UNION ALL SELECT id FROM h",
            "3 1 2 3",
        ),
        (
            "SELECT x.id FROM h x WHERE x.k = 3 UNION ALL SELECT x.id FROM (SELECT 7 id) x",
            "3 7",
        ),
        (
            "SELECT h.id FROM h EXCEPT SELECT h.id FROM h WHERE h.k = 3 ORDER BY id",
            "1 2",
        ),
        (
            "SELECT id FROM h WHERE EXISTS (SELECT 1 FROM g WHERE g.id = h.id AND g.k = 3 \
             UNION ALL SELECT 1 FROM g WHERE g.id = h.id AND g.k = -7) ORDER BY id",
            "2 3",
        ),
        // Still only the tables of its own SELECT, and each once.
        (
            "SELECT id FROM h WHERE g.k = 3 UNION ALL SELECT id FROM g WHERE g.k = 3",
            "error 1054",
        ),
        ("SELECT h.id FROM h, h", "error 1066"),
        ("SELECT x.id FROM h x JOIN g x ON x.id = 1", "error 1066"),
    ])
    .await;
}

/// Rows that others store while `CONVERT TO` builds the indexes are in them
/// under the new collation. It used to miss those that came after its scan.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_stored_during_convert_to_are_in_the_indexes() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    answer(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20), KEY kn (n))",
    )
    .await;
    let rows: Vec<String> = (0..500).map(|i| format!("({i},'Ø{i}')")).collect();
    let sql = format!("INSERT INTO t VALUES {}", rows.join(","));
    assert_eq!(answer(&e, &s, &sql).await, "ok");
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = tokio::spawn({
        let (e, s, done) = (e.clone(), e.session(), done.clone());
        async move {
            let mut stored = 0;
            for i in 500.. {
                if done.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let sql = format!("INSERT INTO t VALUES ({i},'Ø{i}')");
                // Refused where the definition changed under it.
                stored += usize::from(answer(&e, &s, &sql).await == "ok");
            }
            stored
        }
    });
    for i in 0..6 {
        let to = ["utf8mb4_bin", "utf8mb4_0900_ai_ci"][i % 2];
        let sql = format!("ALTER TABLE t CONVERT TO CHARACTER SET utf8mb4 COLLATE {to}");
        assert_eq!(answer(&e, &s, &sql).await, "ok");
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let stored: usize = writer.await.unwrap();
    assert!(stored > 0);
    let count = answer(&e, &s, "SELECT COUNT(*) FROM t").await;
    assert_eq!(count, (500 + stored).to_string());
    let checked = answer(&e, &s, "CHECK TABLE t").await;
    assert!(checked.ends_with("OK"), "{checked}");
    let found = answer(&e, &s, "SELECT id FROM t WHERE n = 'ø500'").await;
    assert_eq!(found, "500");
}

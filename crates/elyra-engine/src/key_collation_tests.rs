//! A new collation for text in a primary key: `ALTER TABLE ... CONVERT TO` and
//! `MODIFY`. The answers are those of MySQL 8.4.3.

use super::accent_collation_tests::check;
use super::stored_program_tests::{run, session};

/// By `CONVERT TO`: the rows, and every index entry, as it ends in the key of its row.
#[tokio::test]
async fn rows_move_to_the_keys_of_the_new_collation() {
    check(&[
        ("CREATE TABLE p (n VARCHAR(20) PRIMARY KEY, c INT, s VARCHAR(20), KEY (c), UNIQUE KEY (s)) COLLATE utf8mb4_0900_ai_ci", &[]),
        ("INSERT INTO p VALUES ('øl',1,'ø'),('ål',2,'å'),('Zz',3,NULL),('a b',4,'x'),('',5,'y')", &[]),
        ("INSERT INTO p VALUES ('ol',6,'z')", &["E1062"]),
        ("ALTER TABLE p CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &[]),
        ("INSERT INTO p VALUES ('ol',6,'o')", &[]),
        ("SELECT n, c FROM p ORDER BY n", &["\t5", "a b\t4", "ål\t2", "ol\t6", "øl\t1", "Zz\t3"]),
        ("SELECT c FROM p WHERE n = 'ØL'", &["1"]),
        ("SELECT n FROM p WHERE c = 1", &["øl"]),
        ("SELECT n FROM p WHERE s = 'Ø'", &["øl"]),
        ("SELECT n FROM p WHERE n > 'al' ORDER BY n", &["ol", "øl", "Zz"]),
        ("SELECT n FROM p WHERE s IS NULL", &["Zz"]),
        ("UPDATE p SET c = 7 WHERE n = 'Øl'", &[]),
        ("SELECT COUNT(*), SUM(c) FROM p", &["6\t27"]),
        ("SELECT COLUMN_NAME, COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_NAME = 'p' AND TABLE_SCHEMA = DATABASE() ORDER BY ORDINAL_POSITION", &["n\tutf8mb4_unicode_ci", "c\tNULL", "s\tutf8mb4_unicode_ci"]),
        ("DELETE FROM p WHERE n = 'ÅL'", &[]),
        ("SELECT c FROM p ORDER BY c", &["3", "4", "5", "6", "7"]),
    ])
    .await;
}

/// And the table is as it was.
#[tokio::test]
async fn keys_that_become_equal_are_refused() {
    check(&[
        ("CREATE TABLE p (n VARCHAR(20) COLLATE utf8mb4_bin PRIMARY KEY, c INT, KEY (c)) COLLATE utf8mb4_bin", &[]),
        ("INSERT INTO p VALUES ('a',1),('A',2),('b',3)", &[]),
        ("ALTER TABLE p CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci", &["E1062"]),
        ("ALTER TABLE p MODIFY n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci", &["E1062"]),
        ("SELECT n FROM p WHERE n = 'A'", &["A"]),
        ("SELECT n FROM p WHERE c = 1", &["a"]),
        ("SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_NAME = 'p' AND TABLE_SCHEMA = DATABASE()", &["utf8mb4_bin"]),
        ("DELETE FROM p WHERE n = 'A'", &[]),
        ("ALTER TABLE p CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci", &[]),
        ("SELECT n FROM p WHERE n = 'A'", &["a"]),
        ("INSERT INTO p VALUES ('B',4)", &["E1062"]),
    ])
    .await;
}

/// In a key of two columns, and beside other changes in the same statement.
#[tokio::test]
async fn modify_moves_them_too() {
    check(&[
        ("CREATE TABLE m (a INT, n VARCHAR(20), v INT, PRIMARY KEY (a, n), KEY (v)) COLLATE utf8mb4_0900_ai_ci", &[]),
        ("INSERT INTO m VALUES (1,'ø',1),(1,'p',2),(2,'ø',3)", &[]),
        ("INSERT INTO m VALUES (1,'o',4)", &["E1062"]),
        ("ALTER TABLE m MODIFY n VARCHAR(30) COLLATE utf8mb4_unicode_ci NOT NULL", &[]),
        ("INSERT INTO m VALUES (1,'o',4)", &[]),
        ("SELECT a, n, v FROM m ORDER BY a, n", &["1\to\t4", "1\tø\t1", "1\tp\t2", "2\tø\t3"]),
        ("SELECT v FROM m WHERE a = 1 AND n = 'Ø'", &["1"]),
        ("SELECT n FROM m WHERE v = 3", &["ø"]),
        ("ALTER TABLE m CHANGE n k VARCHAR(30) COLLATE utf8mb4_bin NOT NULL, ADD COLUMN x INT DEFAULT 9, ADD KEY (x)", &[]),
        ("SELECT v, x FROM m WHERE a = 2 AND k = 'ø'", &["3\t9"]),
        ("SELECT v FROM m WHERE a = 2 AND k = 'Ø'", &[]),
        ("SELECT COUNT(*) FROM m WHERE x = 9", &["4"]),
    ])
    .await;
}

/// In the primary key as anywhere else.
#[tokio::test]
async fn a_column_without_a_collation_takes_the_tables() {
    check(&[
        ("CREATE TABLE t (n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci PRIMARY KEY) COLLATE utf8mb4_unicode_ci", &[]),
        ("INSERT INTO t VALUES ('ø')", &[]),
        ("ALTER TABLE t MODIFY n VARCHAR(20) NOT NULL", &[]),
        ("SELECT COLLATION(n) FROM t", &["utf8mb4_unicode_ci"]),
        ("INSERT INTO t VALUES ('o')", &[]),
        ("SELECT n FROM t WHERE n = 'Ø'", &["ø"]),
    ])
    .await;
}

/// One after the other. With the checks on, neither can be first.
#[tokio::test]
async fn both_sides_of_a_foreign_key_change_with_the_checks_off() {
    check(&[
        ("CREATE TABLE a (n VARCHAR(20) PRIMARY KEY) COLLATE utf8mb4_0900_ai_ci", &[]),
        ("CREATE TABLE b (id INT PRIMARY KEY, n VARCHAR(20), KEY (n), CONSTRAINT f FOREIGN KEY (n) REFERENCES a (n) ON DELETE CASCADE) COLLATE utf8mb4_0900_ai_ci", &[]),
        ("INSERT INTO a VALUES ('øl'),('x')", &[]),
        ("INSERT INTO b VALUES (1,'øl'),(2,'x')", &[]),
        ("ALTER TABLE a CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &["E3780"]),
        ("ALTER TABLE b CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &["E3780"]),
        ("SET foreign_key_checks = 0", &[]),
        ("ALTER TABLE a CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &[]),
        ("ALTER TABLE b CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &[]),
        ("SET foreign_key_checks = 1", &[]),
        ("INSERT INTO a VALUES ('ol')", &[]),
        ("INSERT INTO b VALUES (3,'OL')", &[]),
        ("DELETE FROM a WHERE n = 'ØL'", &[]),
        ("SELECT id FROM b ORDER BY id", &["2", "3"]),
        ("INSERT INTO b VALUES (4,'øl')", &["E1452"]),
    ])
    .await;
}

/// Both columns change at once.
#[tokio::test]
async fn a_table_that_refers_to_itself() {
    check(&[
        ("CREATE TABLE s (n VARCHAR(20) PRIMARY KEY, up VARCHAR(20), KEY (up), CONSTRAINT fs FOREIGN KEY (up) REFERENCES s (n)) COLLATE utf8mb4_0900_ai_ci", &[]),
        ("INSERT INTO s VALUES ('ø',NULL),('b','ø')", &[]),
        ("ALTER TABLE s CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &[]),
        ("SET foreign_key_checks = 0", &[]),
        ("ALTER TABLE s CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci", &[]),
        ("SET foreign_key_checks = 1", &[]),
        ("SELECT COLLATION(n), COLLATION(up) FROM s LIMIT 1", &["utf8mb4_unicode_ci\tutf8mb4_unicode_ci"]),
        ("DELETE FROM s WHERE n = 'Ø'", &["E1451"]),
        ("INSERT INTO s VALUES ('c','o')", &["E1452"]),
        ("SELECT n FROM s WHERE up = 'Ø'", &["b"]),
    ])
    .await;
}

/// Rows that others store while the keys are built are in every index, under the
/// new collation. `CONVERT TO` used to miss those that came after its scan.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_stored_meanwhile_get_the_new_keys() {
    for table in [
        "CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20), KEY kn (n))",
        "CREATE TABLE t (id INT, n VARCHAR(20) PRIMARY KEY, KEY kn (n, id))",
    ] {
        let (e, s) = session();
        run(&e, &s, table).await;
        let rows: Vec<String> = (0..500).map(|i| format!("({i},'Ø{i}')")).collect();
        let sql = format!("INSERT INTO t (id, n) VALUES {}", rows.join(","));
        assert_eq!(run(&e, &s, &sql).await, Vec::<String>::new());
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = tokio::spawn({
            let (e, s, done) = (e.clone(), e.session(), done.clone());
            async move {
                let mut stored = 0;
                for i in 500.. {
                    if done.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let sql = format!("INSERT INTO t (id, n) VALUES ({i},'Ø{i}')");
                    // Refused where the definition changed under it.
                    stored += usize::from(run(&e, &s, &sql).await.is_empty());
                }
                stored
            }
        });
        for i in 0..6 {
            let to = ["utf8mb4_bin", "utf8mb4_unicode_ci"][i % 2];
            let sql = format!("ALTER TABLE t CONVERT TO CHARACTER SET utf8mb4 COLLATE {to}");
            assert_eq!(run(&e, &s, &sql).await, Vec::<String>::new());
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let stored = writer.await.unwrap();
        assert!(stored > 0);
        let count = run(&e, &s, "SELECT COUNT(*) FROM t").await;
        assert_eq!(count, [(500 + stored).to_string()], "{table}");
        let checked = run(&e, &s, "CHECK TABLE t").await;
        assert!(checked[0].ends_with("OK"), "{table}: {checked:?}");
        let found = run(&e, &s, "SELECT id FROM t WHERE n = 'ø500'").await;
        assert_eq!(found, ["500"], "{table}");
    }
}

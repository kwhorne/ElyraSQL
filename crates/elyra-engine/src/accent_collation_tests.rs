//! `utf8mb4_0900_as_ci`: accents count and case does not, on every path.
//!
//! Every expected value is one MySQL 8.4.3 gave for the same statement.

use super::stored_program_tests::{run, session};

/// The rows of `sql`, or its error as `E1062`.
async fn answer(e: &crate::Engine, s: &crate::Session, sql: &str) -> Vec<String> {
    let mut rows = run(e, s, sql).await;
    for row in &mut rows {
        if let Some(error) = row.strip_prefix("ERROR ") {
            *row = format!("E{}", error.split(' ').next().unwrap_or_default());
        }
    }
    rows
}

/// Runs `cases` in turn on one session, each query in a transaction too, which
/// takes other paths.
pub(super) async fn check(cases: &[(&str, &[&str])]) {
    let (e, s) = session();
    let mut wrong = Vec::new();
    for (sql, want) in cases {
        let mut got = vec![answer(&e, &s, sql).await];
        if sql.starts_with("SELECT") {
            run(&e, &s, "BEGIN").await;
            got.push(answer(&e, &s, sql).await);
            run(&e, &s, "COMMIT").await;
        }
        for got in got {
            if got != *want {
                wrong.push(format!("{sql}\n  want {want:?}\n  got  {got:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Keys, comparisons, sorting, grouping, joins and the functions that search.
#[tokio::test]
async fn accents_tell_rows_apart_and_case_does_not() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20) NOT NULL, g INT, UNIQUE KEY (n), KEY (g, n)) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_ci", &[]),
        ("INSERT INTO t VALUES (1,'blå',1),(2,'bla',1),(3,'cote',1),(4,'coté',1),(5,'côte',2),(6,'côté',2),(7,'Bø',2),(8,'Bo',2),(9,'æ',3),(10,'ae',3),(11,'a b',3)", &[]),
        ("INSERT INTO t VALUES (12,'BLÅ',1)", &["E1062"]),
        ("INSERT INTO t VALUES (12,'A b',1)", &["E1062"]),
        ("SELECT id FROM t WHERE n = 'BLA'", &["2"]),
        ("SELECT id FROM t WHERE n = 'BLÅ'", &["1"]),
        ("SELECT id FROM t WHERE n = 'blå'", &["1"]),
        ("SELECT id FROM t WHERE CONCAT(n, '') = 'bø'", &["7"]),
        ("SELECT id FROM t WHERE n IN ('BØ', 'côte', 'AE') ORDER BY id", &["5", "7", "10"]),
        ("SELECT id FROM t WHERE n > 'cote' AND n < 'côté' ORDER BY n", &["4", "5"]),
        ("SELECT id FROM t WHERE g = 1 AND n >= 'coté' ORDER BY id", &["4"]),
        ("SELECT id FROM t WHERE n LIKE 'b%A' ORDER BY id", &["2"]),
        ("SELECT id FROM t WHERE n LIKE 'cot_' ORDER BY id", &["3", "4"]),
        ("SELECT id FROM t WHERE n LIKE '%Ø' ORDER BY id", &["7"]),
        ("SELECT GROUP_CONCAT(id ORDER BY n) FROM t", &["11,10,9,2,1,8,7,3,4,5,6"]),
        ("SELECT GROUP_CONCAT(id ORDER BY n DESC) FROM t", &["6,5,4,3,7,8,1,2,9,10,11"]),
        ("SELECT id FROM t ORDER BY n LIMIT 4", &["11", "10", "9", "2"]),
        ("SELECT COUNT(DISTINCT n), COUNT(DISTINCT n COLLATE utf8mb4_0900_ai_ci) FROM t", &["11\t5"]),
        ("SELECT MIN(n), MAX(n) FROM t WHERE id IN (3, 4, 5, 6)", &["cote\tcôté"]),
        ("SELECT COUNT(*) FROM t a JOIN t b ON a.n = b.n", &["11"]),
        ("SELECT a.id, b.id FROM t a JOIN t b ON a.n = CONCAT(b.n, '') WHERE a.id < 3 ORDER BY a.id", &["1\t1", "2\t2"]),
        ("SELECT COUNT(*) FROM t a JOIN t b ON a.n < b.n", &["55"]),
        ("SELECT id FROM t WHERE n = (SELECT 'BLA') ", &["2"]),
        ("SELECT id FROM t WHERE n IN (SELECT UPPER(n) FROM t WHERE id = 1)", &["1"]),
        ("SELECT id, RANK() OVER (ORDER BY n) FROM t WHERE id < 5 ORDER BY id", &["1\t2", "2\t1", "3\t3", "4\t4"]),
        ("SELECT CASE n WHEN 'bla' THEN 1 WHEN 'BLÅ' THEN 2 END FROM t WHERE id < 3 ORDER BY id", &["2", "1"]),
        ("SELECT FIND_IN_SET('BLÅ', CONCAT('bla,', n)), LOCATE('Å', n), LOCATE('ä', n), STRCMP(n, 'BLA'), n REGEXP '^BLÅ$' FROM t WHERE id = 1", &["2\t3\t0\t1\t1"]),
        ("INSERT INTO t VALUES (13,'Côte',9) ON DUPLICATE KEY UPDATE g = 7", &[]),
        ("SELECT id, g FROM t WHERE g = 7", &["5\t7"]),
        ("DELETE FROM t WHERE n = 'CÔTÉ'", &[]),
        ("SELECT COUNT(*) FROM t", &["10"]),
    ])
    .await;
}

/// Rows are stored under the key.
#[tokio::test]
async fn a_text_primary_key_keeps_accents() {
    check(&[
        ("CREATE TABLE p (n VARCHAR(20) COLLATE utf8mb4_0900_as_ci PRIMARY KEY, c INT DEFAULT 0)", &[]),
        ("INSERT INTO p (n) VALUES ('ål'),('al'),('Øl'),('ol')", &[]),
        ("INSERT INTO p (n) VALUES ('ÅL')", &["E1062"]),
        ("REPLACE INTO p VALUES ('AL', 5)", &[]),
        ("UPDATE p SET c = 9 WHERE n = 'øl'", &[]),
        ("SELECT n, c FROM p ORDER BY n", &["AL\t5", "ål\t0", "ol\t0", "Øl\t9"]),
        ("SELECT n FROM p WHERE n >= 'al' AND n <= 'ÅL' ORDER BY n", &["AL", "ål"]),
    ])
    .await;
}

/// The default collation does not read these characters as MySQL does; this one
/// does: a no-break space, a superscript, a byte order mark, a soft hyphen, a
/// full-width letter, and letters that are not Latin.
#[tokio::test]
async fn a_space_is_a_space_and_what_is_not_seen_is_nothing() {
    check(&[
        ("CREATE TABLE s (id INT PRIMARY KEY, n VARCHAR(20) COLLATE utf8mb4_0900_as_ci, KEY (n))", &[]),
        ("INSERT INTO s VALUES (1, CONVERT(X'61C2A062' USING utf8mb4)), (2, CONVERT(X'6DC2B2' USING utf8mb4)), (3, CONVERT(X'EFBBBF6162' USING utf8mb4)), (4, CONVERT(X'61C2AD62' USING utf8mb4)), (5, CONVERT(X'EFBCA1' USING utf8mb4)), (6, 'þ'), (7, 'Привет')", &[]),
        ("SELECT id FROM s WHERE n = 'A B'", &["1"]),
        ("SELECT id FROM s WHERE CONCAT(n, '') = 'A B'", &["1"]),
        ("SELECT id FROM s WHERE n LIKE 'a b'", &["1"]),
        ("SELECT id FROM s WHERE n = 'm2'", &["2"]),
        ("SELECT id FROM s WHERE n = 'ab' ORDER BY id", &["3", "4"]),
        ("SELECT id FROM s WHERE n = 'a'", &["5"]),
        ("SELECT id FROM s WHERE n = 'Þ'", &["6"]),
        ("SELECT id FROM s WHERE n = 'ПРИВЕТ'", &["7"]),
        ("SELECT COUNT(DISTINCT n) FROM s", &["6"]),
        ("SELECT COUNT(*) FROM (SELECT 1 FROM s GROUP BY n) q", &["6"]),
        ("SELECT FIND_IN_SET('a b', n) FROM s WHERE id = 1", &["1"]),
    ])
    .await;
}

/// An explicit `COLLATE` over columns of another collation.
#[tokio::test]
async fn an_expression_can_ask_for_accents() {
    check(&[
        ("CREATE TABLE d (id INT PRIMARY KEY, n VARCHAR(20))", &[]),
        ("INSERT INTO d VALUES (1,'cafe'),(2,'café'),(3,'CAFÉ')", &[]),
        ("SELECT 'é' = 'E' COLLATE utf8mb4_0900_as_ci, 'é' = 'É' COLLATE utf8mb4_0900_as_ci, 'é' = 'E'", &["0\t1\t1"]),
        ("SELECT id FROM d WHERE n = 'CAFE' COLLATE utf8mb4_0900_as_ci ORDER BY id", &["1"]),
        ("SELECT id FROM d WHERE n COLLATE utf8mb4_0900_as_ci LIKE '%É' ORDER BY id", &["2", "3"]),
        ("SELECT COUNT(*) FROM d GROUP BY n COLLATE utf8mb4_0900_as_ci", &["1", "2"]),
        ("SELECT id FROM d ORDER BY n COLLATE utf8mb4_0900_as_ci DESC, id", &["2", "3", "1"]),
        ("SELECT COLLATION('a' COLLATE utf8mb4_0900_as_ci), COERCIBILITY('a' COLLATE utf8mb4_0900_as_ci)", &["utf8mb4_0900_as_ci\t0"]),
        ("SELECT 'a' COLLATE utf8mb4_0900_as_ci = 'b' COLLATE utf8mb4_bin", &["E1267"]),
    ])
    .await;
}

/// The table hands it to its columns, and those keep it wherever they go.
#[tokio::test]
async fn definitions_name_the_collation() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20), b VARCHAR(20) COLLATE utf8mb4_0900_ai_ci) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_ci", &[]),
        ("ALTER TABLE t ADD COLUMN m VARCHAR(20)", &[]),
        ("SELECT COLUMN_NAME, COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_NAME = 't' AND TABLE_SCHEMA = DATABASE() ORDER BY ORDINAL_POSITION", &["id\tNULL", "n\tutf8mb4_0900_as_ci", "b\tutf8mb4_0900_ai_ci", "m\tutf8mb4_0900_as_ci"]),
        ("SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_NAME = 't' AND TABLE_SCHEMA = DATABASE()", &["utf8mb4_0900_as_ci"]),
        ("SELECT COLLATION(n), COLLATION(b) FROM t", &[]),
        ("INSERT INTO t VALUES (1, 'å', 'å', 'å')", &[]),
        ("SELECT COLLATION(n), COLLATION(b), COLLATION(m) FROM t", &["utf8mb4_0900_as_ci\tutf8mb4_0900_ai_ci\tutf8mb4_0900_as_ci"]),
        ("SELECT n = 'a', b = 'a', m = 'a' FROM t", &["0\t1\t0"]),
        ("CREATE TABLE u AS SELECT n FROM t", &[]),
        ("SELECT COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_NAME = 'u' AND TABLE_SCHEMA = DATABASE()", &["utf8mb4_0900_as_ci"]),
        ("CREATE VIEW v AS SELECT n FROM t", &[]),
        ("SELECT COUNT(*) FROM v WHERE n = 'a'", &["0"]),
        ("SELECT COUNT(*) FROM v WHERE n = 'Å'", &["1"]),
    ])
    .await;
}

/// A column that an older version mapped to the default collation gets this one
/// by an `ALTER TABLE`, which builds its keys again.
#[tokio::test]
async fn a_column_changes_to_it_and_back() {
    check(&[
        (
            "CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20) NOT NULL, UNIQUE KEY (n))",
            &[],
        ),
        ("INSERT INTO t VALUES (1,'blå')", &[]),
        ("INSERT INTO t VALUES (2,'bla')", &["E1062"]),
        (
            "ALTER TABLE t CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_as_ci",
            &[],
        ),
        ("INSERT INTO t VALUES (2,'bla')", &[]),
        ("SELECT id FROM t WHERE n = 'BLÅ'", &["1"]),
        ("SELECT id FROM t WHERE n = 'BLA'", &["2"]),
        (
            "ALTER TABLE t MODIFY n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci NOT NULL",
            &["E1062"],
        ),
        ("DELETE FROM t WHERE id = 2", &[]),
        (
            "ALTER TABLE t MODIFY n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci NOT NULL",
            &[],
        ),
        ("SELECT id FROM t WHERE n = 'BLA'", &["1"]),
    ])
    .await;
}

/// And finds the parent by it.
#[tokio::test]
async fn a_foreign_key_needs_the_same_collation() {
    check(&[
        ("CREATE TABLE a (n VARCHAR(20) COLLATE utf8mb4_0900_as_ci PRIMARY KEY)", &[]),
        ("INSERT INTO a VALUES ('ål')", &[]),
        ("CREATE TABLE b (n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci, FOREIGN KEY (n) REFERENCES a (n))", &["E3780"]),
        ("CREATE TABLE c (n VARCHAR(20) COLLATE utf8mb4_0900_as_ci, FOREIGN KEY (n) REFERENCES a (n) ON DELETE CASCADE)", &[]),
        ("INSERT INTO c VALUES ('al')", &["E1452"]),
        ("INSERT INTO c VALUES ('ÅL')", &[]),
        ("DELETE FROM a WHERE n = 'Ål'", &[]),
        ("SELECT COUNT(*) FROM c", &["0"]),
    ])
    .await;
}

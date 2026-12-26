//! `utf8mb4_unicode_ci`: neither accents nor case nor spaces at the end count,
//! and `ø` and `æ` are letters of their own, on every path.
//!
//! Every expected value is one MySQL 8.4.3 gave for the same statement.

use super::accent_collation_tests::check;

/// Keys, comparisons, sorting, grouping, joins and the functions that search.
#[tokio::test]
async fn letters_of_their_own_and_no_accents() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20) NOT NULL, g INT, UNIQUE KEY (n), KEY (g, n)) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci", &[]),
        ("INSERT INTO t VALUES (1,'Bø',1),(2,'Bo',1),(3,'bp',1),(4,'ærlig',1),(5,'ape',2),(6,'aerlig',2),(7,'bla',2),(8,'Łódź',2),(9,'lodz',3),(10,'lz',3),(11,'straße',3),(12,'zz',3)", &[]),
        ("INSERT INTO t VALUES (13,'BLÅ',1)", &["E1062"]),
        ("INSERT INTO t VALUES (13,'BØ',1)", &["E1062"]),
        ("INSERT INTO t VALUES (13,'bö',1)", &["E1062"]),
        ("INSERT INTO t VALUES (13,'STRASSE',1)", &["E1062"]),
        ("INSERT INTO t VALUES (13,'zz  ',1)", &["E1062"]),
        ("SELECT id FROM t WHERE n = 'bø'", &["1"]),
        ("SELECT id FROM t WHERE n = 'BÖ'", &["2"]),
        ("SELECT id FROM t WHERE CONCAT(n, '') = 'BÆ'", &[]),
        ("SELECT id FROM t WHERE n = 'Ærlig'", &["4"]),
        ("SELECT id FROM t WHERE n IN ('blå', 'strasse', 'łódz') ORDER BY id", &["7", "8", "11"]),
        ("SELECT id FROM t WHERE n > 'bo' AND n < 'bp' ORDER BY id", &["1"]),
        ("SELECT id FROM t WHERE g = 1 AND n >= 'bø' ORDER BY id", &["1", "3"]),
        ("SELECT GROUP_CONCAT(id ORDER BY n) FROM t", &["6,5,4,7,2,1,3,9,10,8,11,12"]),
        ("SELECT id FROM t ORDER BY n DESC LIMIT 5", &["12", "11", "8", "10", "9"]),
        ("SELECT id FROM t WHERE n LIKE 'b_' ORDER BY id", &["1", "2", "3"]),
        ("SELECT id FROM t WHERE n LIKE '%Ø' ORDER BY id", &["1"]),
        ("SELECT id FROM t WHERE n LIKE 'Æ%' ORDER BY id", &["4"]),
        ("SELECT id FROM t WHERE n LIKE 'a%' ORDER BY id", &["5", "6"]),
        ("SELECT id FROM t WHERE n LIKE '%ó%' ORDER BY id", &["2", "8", "9"]),
        ("SELECT COUNT(DISTINCT n), COUNT(DISTINCT n COLLATE utf8mb4_0900_ai_ci) FROM t", &["12\t9"]),
        ("SELECT MIN(n), MAX(n) FROM t WHERE id IN (1, 2, 4, 5)", &["ape\tBø"]),
        ("SELECT COUNT(*) FROM t a JOIN t b ON a.n = b.n", &["12"]),
        ("SELECT COUNT(*) FROM t a JOIN t b ON a.n < b.n", &["66"]),
        ("SELECT id FROM t WHERE n IN (SELECT UPPER(n) FROM t WHERE id = 1)", &["1"]),
        ("SELECT id, RANK() OVER (ORDER BY n) FROM t WHERE id < 5 ORDER BY id", &["1\t3", "2\t2", "3\t4", "4\t1"]),
        ("SELECT CASE n WHEN 'bo' THEN 1 WHEN 'BØ' THEN 2 END FROM t WHERE id < 3 ORDER BY id", &["2", "1"]),
        ("SELECT FIND_IN_SET('BØ', CONCAT('bo,', n)), LOCATE('Ø', n), LOCATE('o', n), STRCMP(n, 'bo') FROM t WHERE id = 1", &["2\t2\t0\t1"]),
    ])
    .await;
}

/// `PAD SPACE`, but for `LIKE`.
#[tokio::test]
async fn spaces_at_the_end_do_not_count() {
    check(&[
        ("CREATE TABLE s (id INT PRIMARY KEY, n VARCHAR(20) COLLATE utf8mb4_unicode_ci, KEY (n))", &[]),
        ("INSERT INTO s VALUES (1, 'a'), (2, 'a '), (3, 'a  '), (4, ''), (5, ' '), (6, ' a'), (7, 'a b')", &[]),
        ("SELECT id FROM s WHERE n = 'A' ORDER BY id", &["1", "2", "3"]),
        ("SELECT id FROM s WHERE n = 'a   ' ORDER BY id", &["1", "2", "3"]),
        ("SELECT id FROM s WHERE CONCAT(n, '') = 'a' ORDER BY id", &["1", "2", "3"]),
        ("SELECT id FROM s WHERE n = '' ORDER BY id", &["4", "5"]),
        ("SELECT id FROM s WHERE n > 'a' ORDER BY id", &["7"]),
        ("SELECT id FROM s WHERE n LIKE 'a' ORDER BY id", &["1"]),
        ("SELECT id FROM s WHERE n LIKE 'a ' ORDER BY id", &["2"]),
        ("SELECT COUNT(DISTINCT n) FROM s", &["4"]),
        ("SELECT COUNT(*) FROM s GROUP BY n ORDER BY n", &["2", "1", "3", "1"]),
        ("SELECT id, LENGTH(n) FROM s WHERE id < 4 ORDER BY id", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT a.id, b.id FROM s a JOIN s b ON a.n = b.n WHERE a.id = 2 ORDER BY b.id", &["2\t1", "2\t2", "2\t3"]),
        ("SELECT 'a' = 'a ' COLLATE utf8mb4_unicode_ci, 'a' = 'a ' COLLATE utf8mb4_0900_ai_ci, STRCMP('a', 'a ' COLLATE utf8mb4_unicode_ci)", &["1\t0\t0"]),
    ])
    .await;
}

/// Not by code point, through an index or without.
#[tokio::test]
async fn symbols_sort_as_in_mysql() {
    check(&[
        ("CREATE TABLE y (id INT PRIMARY KEY, n VARCHAR(20) COLLATE utf8mb4_unicode_ci, KEY (n))", &[]),
        ("INSERT INTO y VALUES (1,'a-b'),(2,'a_b'),(3,'a.b'),(4,'a~b'),(5,'a0'),(6,'a b'),(7,'ab'),(8,CONVERT(X'61C2AD62' USING utf8mb4)),(9,'a→b'),(10,'a@b'),(11,'a'),(12,CONVERT(X'610A62' USING utf8mb4)),(13,CONVERT(X'0A' USING utf8mb4)),(14,''),(15,CONVERT(X'6120200A62' USING utf8mb4)),(16,CONVERT(X'61200A' USING utf8mb4))", &[]),
        ("SELECT id FROM y ORDER BY n", &["13", "14", "12", "16", "15", "11", "6", "2", "8", "1", "3", "10", "9", "4", "5", "7"]),
        ("SELECT id FROM y WHERE n < 'a' ORDER BY n", &["13", "14", "12", "16", "15"]),
        ("SELECT id FROM y WHERE CONCAT(n, '') < 'a' ORDER BY CONCAT(n, '')", &["13", "14", "12", "16", "15"]),
        ("SELECT id FROM y WHERE CONCAT(n, '') > 'a-b' ORDER BY CONCAT(n, '')", &["3", "10", "9", "4", "5", "7"]),
        ("SELECT id FROM y WHERE n > 'a-b' AND n < 'a@b' ORDER BY n", &["3"]),
        ("SELECT id FROM y WHERE n LIKE 'a.%'", &["3"]),
        ("SELECT id FROM y WHERE n LIKE 'a~%'", &["4"]),
        ("SELECT id FROM y WHERE n LIKE 'a→_'", &["9"]),
        ("SELECT MIN(n), MAX(n) FROM y WHERE id < 5", &["a_b\ta~b"]),
        ("SELECT STRCMP('a_b', n), GREATEST(n, 'a_b') FROM y WHERE id = 1", &["-1\ta-b"]),
    ])
    .await;
}

/// A full-width `%` equals `%`, and is no wildcard. Nor is `X` the escape character
/// `x`.
#[tokio::test]
async fn wildcards_are_only_themselves() {
    check(&[
        ("SELECT 'abc' LIKE 'a％' COLLATE utf8mb4_unicode_ci, 'a%' LIKE 'a％' COLLATE utf8mb4_unicode_ci, 'abc' LIKE 'a％%' COLLATE utf8mb4_unicode_ci, 'a%' LIKE 'aX%' COLLATE utf8mb4_unicode_ci ESCAPE 'x', 'a%' LIKE 'ax%' COLLATE utf8mb4_unicode_ci ESCAPE 'x', 'a_' LIKE 'ax_' COLLATE utf8mb4_unicode_ci ESCAPE 'x', 'æ_%' LIKE '%Æx__' COLLATE utf8mb4_unicode_ci ESCAPE 'x'", &["0\t1\t0\t0\t1\t1\t1"]),
        ("SELECT 'abc' LIKE 'a％' COLLATE utf8mb4_0900_ai_ci, 'abc' LIKE 'a％%' COLLATE utf8mb4_0900_ai_ci, 'a%' LIKE 'aX%' COLLATE utf8mb4_0900_ai_ci ESCAPE 'x', 'a%' LIKE 'ax%' COLLATE utf8mb4_0900_ai_ci ESCAPE 'x', 'a_' LIKE 'ax_' COLLATE utf8mb4_0900_ai_ci ESCAPE 'x', 'æ_%' LIKE '%Æx__' COLLATE utf8mb4_0900_ai_ci ESCAPE 'x'", &["0\t0\t0\t1\t1\t1"]),
        ("SELECT 'abc' LIKE 'a％' COLLATE utf8mb4_0900_as_ci, 'a%' LIKE 'a％' COLLATE utf8mb4_0900_as_ci, 'abc' LIKE 'a％%' COLLATE utf8mb4_0900_as_ci, 'a%' LIKE 'aX%' COLLATE utf8mb4_0900_as_ci ESCAPE 'x', 'a%' LIKE 'ax%' COLLATE utf8mb4_0900_as_ci ESCAPE 'x', 'a_' LIKE 'ax_' COLLATE utf8mb4_0900_as_ci ESCAPE 'x', 'æ_%' LIKE '%Æx__' COLLATE utf8mb4_0900_as_ci ESCAPE 'x'", &["0\t1\t0\t0\t1\t1\t1"]),
    ])
    .await;
}

/// Rows are stored under the key.
#[tokio::test]
async fn a_text_primary_key_keeps_letters() {
    check(&[
        ("CREATE TABLE p (n VARCHAR(20) COLLATE utf8mb4_unicode_ci PRIMARY KEY, c INT DEFAULT 0)", &[]),
        ("INSERT INTO p (n) VALUES ('øl'),('ol'),('ål')", &[]),
        ("INSERT INTO p (n) VALUES ('al')", &["E1062"]),
        ("INSERT INTO p (n) VALUES ('ØL ')", &["E1062"]),
        ("UPDATE p SET c = 9 WHERE n = 'ØL'", &[]),
        ("SELECT n, c FROM p ORDER BY n", &["ål\t0", "ol\t0", "øl\t9"]),
        ("REPLACE INTO p VALUES ('AL', 5)", &[]),
        ("SELECT n, c FROM p WHERE n >= 'al' AND n <= 'OL' ORDER BY n", &["AL\t5", "ol\t0"]),
    ])
    .await;
}

/// A no-break space, a superscript, a combining accent, a full-width letter, and
/// letters that are not Latin.
#[tokio::test]
async fn what_is_not_seen_is_nothing() {
    check(&[
        ("CREATE TABLE s (id INT PRIMARY KEY, n VARCHAR(20) COLLATE utf8mb4_unicode_ci, KEY (n))", &[]),
        ("INSERT INTO s VALUES (1, CONVERT(X'61C2A062' USING utf8mb4)), (2, CONVERT(X'6DC2B2' USING utf8mb4)), (3, CONVERT(X'61CC8A' USING utf8mb4)), (4, CONVERT(X'EFBCA1' USING utf8mb4)), (5, 'þ'), (6, 'Привет'), (7, 'Ωμέγα')", &[]),
        ("SELECT id FROM s WHERE n = 'A B'", &["1"]),
        ("SELECT id FROM s WHERE n = 'm2'", &["2"]),
        ("SELECT id FROM s WHERE n = 'å' ORDER BY id", &["3", "4"]),
        ("SELECT id FROM s WHERE n = 'Þ'", &["5"]),
        ("SELECT id FROM s WHERE n = 'ПРИВЕТ'", &["6"]),
        ("SELECT id FROM s WHERE n = 'ωμεγα'", &["7"]),
        ("SELECT id FROM s WHERE CONCAT(n, '') = 'ΩΜΕΓΑ'", &["7"]),
        ("SELECT COUNT(DISTINCT n) FROM s", &["6"]),
    ])
    .await;
}

/// The table hands it to its columns, and those keep it wherever they go.
#[tokio::test]
async fn definitions_name_the_collation() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, n VARCHAR(20), b VARCHAR(20) COLLATE utf8mb4_0900_ai_ci COMMENT 'not COLLATE=x') DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci", &[]),
        ("ALTER TABLE t ADD COLUMN m VARCHAR(20)", &[]),
        ("SELECT COLUMN_NAME, COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_NAME = 't' AND TABLE_SCHEMA = DATABASE() ORDER BY ORDINAL_POSITION", &["id\tNULL", "n\tutf8mb4_unicode_ci", "b\tutf8mb4_0900_ai_ci", "m\tutf8mb4_unicode_ci"]),
        ("SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_NAME = 't' AND TABLE_SCHEMA = DATABASE()", &["utf8mb4_unicode_ci"]),
        ("INSERT INTO t VALUES (1, 'ø', 'ø', 'ø')", &[]),
        ("SELECT COLLATION(n), COLLATION(b), COLLATION(m) FROM t", &["utf8mb4_unicode_ci\tutf8mb4_0900_ai_ci\tutf8mb4_unicode_ci"]),
        ("SELECT n = 'o', b = 'o', m = 'o' FROM t", &["0\t1\t0"]),
        ("CREATE TABLE u AS SELECT n FROM t", &[]),
        ("SELECT COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_NAME = 'u' AND TABLE_SCHEMA = DATABASE()", &["utf8mb4_unicode_ci"]),
        ("CREATE VIEW v AS SELECT n FROM t", &[]),
        ("SELECT COUNT(*) FROM v WHERE n = 'o'", &["0"]),
        ("SELECT COUNT(*) FROM v WHERE n = 'Ø'", &["1"]),
        ("CREATE TABLE d (n VARCHAR(20) COMMENT 'a) COLLATE=utf8mb4_bin') AUTO_INCREMENT = 5 COMMENT = 'kept'", &[]),
        ("SELECT TABLE_COMMENT, TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_NAME = 'd' AND TABLE_SCHEMA = DATABASE()", &["kept\tutf8mb4_0900_ai_ci"]),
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
        ("INSERT INTO t VALUES (1,'Bø')", &[]),
        ("INSERT INTO t VALUES (2,'Bo')", &["E1062"]),
        (
            "ALTER TABLE t CONVERT TO CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
            &[],
        ),
        ("INSERT INTO t VALUES (2,'Bo')", &[]),
        ("SELECT id FROM t WHERE n = 'BØ'", &["1"]),
        (
            "ALTER TABLE t MODIFY n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci NOT NULL",
            &["E1062"],
        ),
        ("DELETE FROM t WHERE id = 2", &[]),
        (
            "ALTER TABLE t MODIFY n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci NOT NULL",
            &[],
        ),
        ("SELECT id FROM t WHERE n = 'BO'", &["1"]),
    ])
    .await;
}

/// And finds the parent by it.
#[tokio::test]
async fn a_foreign_key_needs_the_same_collation() {
    check(&[
        ("CREATE TABLE a (n VARCHAR(20) COLLATE utf8mb4_unicode_ci PRIMARY KEY)", &[]),
        ("INSERT INTO a VALUES ('øl')", &[]),
        ("CREATE TABLE b (n VARCHAR(20) COLLATE utf8mb4_0900_ai_ci, FOREIGN KEY (n) REFERENCES a (n))", &["E3780"]),
        ("CREATE TABLE c (n VARCHAR(20) COLLATE utf8mb4_unicode_ci, FOREIGN KEY (n) REFERENCES a (n) ON DELETE CASCADE)", &[]),
        ("INSERT INTO c VALUES ('ol')", &["E1452"]),
        ("INSERT INTO c VALUES ('ØL')", &[]),
        ("DELETE FROM a WHERE n = 'Øl'", &[]),
        ("SELECT COUNT(*) FROM c", &["0"]),
    ])
    .await;
}

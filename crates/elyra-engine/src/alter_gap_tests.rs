//! Forms of `CREATE TABLE`, `ALTER TABLE` and the index statements that were
//! refused, or that stored rows or keys MySQL refuses. Every expected answer is
//! MySQL 8.4's, but for the count of an ALTER, which is 0 here.

use super::recorded::check;

/// A row no partition takes is 1526, whichever statement writes it.
#[tokio::test(flavor = "multi_thread")]
async fn rows_of_no_partition() {
    check(&[
        ("CREATE TABLE r (id INT, v INT, PRIMARY KEY (id)) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN (20))", "ok 0"),
        ("INSERT INTO r VALUES (1,1),(15,1)", "ok 2"),
        ("INSERT INTO r VALUES (2,1),(20,1)", "error 1526"),
        ("SELECT COUNT(*) FROM r", "2"),
        ("INSERT IGNORE INTO r VALUES (3,1),(20,1),(30,1)", "ok 1"),
        ("SHOW WARNINGS", "Warning,1526,Table has no partition for value 20 Warning,1526,Table has no partition for value 30"),
        ("UPDATE r SET id = 25 WHERE id = 1", "error 1526"),
        ("UPDATE IGNORE r SET id = id + 9", "ok 2"),
        ("SHOW WARNINGS", "Warning,1526,Table has no partition for value 24"),
        ("SELECT * FROM r ORDER BY id", "10,1 12,1 15,1"),
        ("REPLACE INTO r VALUES (40,1)", "error 1526"),
        ("INSERT INTO r VALUES (15,1) ON DUPLICATE KEY UPDATE id = 99", "error 1526"),
        ("INSERT IGNORE INTO r VALUES (15,1) ON DUPLICATE KEY UPDATE id = 99", "ok 0"),
        ("SHOW WARNINGS", "Warning,1526,Table has no partition for value 99"),
        ("INSERT INTO r VALUES (16,1) ON DUPLICATE KEY UPDATE v = 5", "ok 1"),
        ("INSERT INTO r SELECT id + 15, v FROM r", "error 1526"),
        ("INSERT IGNORE INTO r SELECT id + 5, 7 FROM (SELECT 1 AS id UNION SELECT 15) q", "ok 1"),
        ("SELECT * FROM r ORDER BY id", "6,7 10,1 12,1 15,1 16,1"),
        ("INSERT INTO r PARTITION (p0) VALUES (50, 1)", "error 1526"),
        ("INSERT INTO r PARTITION (p0) VALUES (15, 1)", "error 1748"),
        ("INSERT IGNORE INTO r PARTITION (p0) VALUES (50, 1),(19,1),(7,1)", "ok 1"),
        ("SHOW WARNINGS", "Warning,1526,Table has no partition for value 50 Warning,1748,Found a row not matching the given partition set"),
        ("INSERT INTO r SET id = 77", "error 1526"),
        ("ALTER TABLE r DROP PARTITION p1", "ok 0"),
        ("INSERT INTO r VALUES (12,1)", "error 1526"),
        ("SELECT * FROM r ORDER BY id", "6,7 7,1"),
    ])
    .await;
}

/// NULL belongs to the lowest RANGE partition, and to the LIST partition that names it.
#[tokio::test(flavor = "multi_thread")]
async fn partition_expressions() {
    check(&[
        ("CREATE TABLE y (d DATE, v INT) PARTITION BY RANGE (YEAR(d)) (PARTITION p0 VALUES LESS THAN (2000), PARTITION p1 VALUES LESS THAN (2010))", "ok 0"),
        ("INSERT INTO y VALUES ('1999-01-01',1),('2009-12-31',2),(NULL,3)", "ok 3"),
        ("INSERT INTO y VALUES ('2010-01-01',1)", "error 1526"),
        ("SHOW WARNINGS", "Error,1526,Table has no partition for value 2010"),
        ("SELECT v FROM y PARTITION (p0) ORDER BY v", "1 3"),
        ("UPDATE y SET d = '2011-01-01' WHERE v = 2", "error 1526"),
        ("UPDATE y SET v = 9 WHERE v = 2", "ok 1"),
        ("CREATE TABLE l (a INT, v INT) PARTITION BY LIST (a) (PARTITION p0 VALUES IN (1,3), PARTITION p1 VALUES IN (2,NULL))", "ok 0"),
        ("INSERT INTO l VALUES (1,1),(NULL,1),(3,1)", "ok 3"),
        ("INSERT INTO l VALUES (4,1)", "error 1526"),
        ("SHOW WARNINGS", "Error,1526,Table has no partition for value 4"),
        ("CREATE TABLE l2 (a INT, v INT) PARTITION BY LIST (a + 1) (PARTITION p0 VALUES IN (1,3))", "ok 0"),
        ("INSERT INTO l2 VALUES (0,1),(2,2)", "ok 2"),
        ("INSERT INTO l2 VALUES (NULL,1)", "error 1526"),
        ("SHOW WARNINGS", "Error,1526,Table has no partition for value NULL"),
        ("INSERT INTO l2 VALUES (1,1)", "error 1526"),
        ("SHOW WARNINGS", "Error,1526,Table has no partition for value 2"),
        ("CREATE TABLE m (a INT, b INT GENERATED ALWAYS AS (a * 2) STORED) PARTITION BY RANGE (b) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN MAXVALUE)", "ok 0"),
        ("INSERT INTO m (a) VALUES (1),(1000000)", "ok 2"),
        ("CREATE TABLE h (a INT) PARTITION BY HASH (a) PARTITIONS 3", "ok 0"),
        ("INSERT INTO h VALUES (NULL),(-5),(7)", "ok 3"),
        ("CREATE TABLE un (a BIGINT UNSIGNED) PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (10))", "ok 0"),
        ("INSERT INTO un VALUES (18446744073709551615)", "error 1526"),
        ("SHOW WARNINGS", "Error,1526,Table has no partition for value 18446744073709551615"),
    ])
    .await;
}

/// `COLUMNS` compares as its columns do, several from the first on.
#[tokio::test(flavor = "multi_thread")]
async fn partition_column_lists() {
    check(&[
        ("CREATE TABLE c (d DATE, v INT) PARTITION BY RANGE COLUMNS (d) (PARTITION p0 VALUES LESS THAN ('2020-01-01'), PARTITION p1 VALUES LESS THAN ('2021-01-01'))", "ok 0"),
        ("INSERT INTO c VALUES ('2020-12-31',1),(NULL,2)", "ok 2"),
        ("INSERT INTO c VALUES ('2021-01-01',1)", "error 1526"),
        ("SHOW WARNINGS", "Error,1526,Table has no partition for value from column_list"),
        ("INSERT IGNORE INTO c VALUES ('2021-01-01',1)", "ok 0"),
        ("SHOW WARNINGS", "Warning,1526,Table has no partition for value from column_list"),
        ("CREATE TABLE s (s VARCHAR(10), v INT) PARTITION BY LIST COLUMNS (s) (PARTITION p0 VALUES IN ('a','B'), PARTITION p1 VALUES IN ('c'))", "ok 0"),
        ("INSERT INTO s VALUES ('A',1),('b',2),('c',3)", "ok 3"),
        ("INSERT INTO s VALUES ('d',1)", "error 1526"),
        ("INSERT INTO s VALUES (NULL,1)", "error 1526"),
        ("CREATE TABLE rc (a INT, b VARCHAR(5), c INT) PARTITION BY RANGE COLUMNS (a, b) (PARTITION p0 VALUES LESS THAN (1,'m'), PARTITION p1 VALUES LESS THAN (5,'m'), PARTITION p2 VALUES LESS THAN (7,MAXVALUE))", "ok 0"),
        ("INSERT INTO rc VALUES (1,'z',1),(5,'a',1),(7,'zzz',1),(NULL,NULL,1),(7,NULL,1)", "ok 5"),
        ("INSERT INTO rc VALUES (8,'a',1)", "error 1526"),
        ("CREATE TABLE r5 (a INT, b VARCHAR(5)) PARTITION BY RANGE COLUMNS (a, b) (PARTITION p1 VALUES LESS THAN (5,'m'))", "ok 0"),
        ("INSERT INTO r5 VALUES (5,'a'),(5,NULL),(4,'z')", "ok 3"),
        ("INSERT INTO r5 VALUES (5,'m')", "error 1526"),
        ("INSERT INTO r5 VALUES (5,'n')", "error 1526"),
        ("CREATE TABLE lc (a INT, b VARCHAR(5)) PARTITION BY LIST COLUMNS (a, b) (PARTITION p0 VALUES IN ((1,'a'),(2,NULL)), PARTITION p1 VALUES IN ((3,'c')))", "ok 0"),
        ("INSERT INTO lc VALUES (1,'A'),(2,NULL),(3,'c')", "ok 3"),
        ("INSERT INTO lc VALUES (1,'c')", "error 1526"),
        ("INSERT INTO lc VALUES (1,NULL)", "error 1526"),
        ("SELECT COUNT(*) FROM lc", "3"),
    ])
    .await;
}

/// A primary or unique key without all of them is 1503.
#[tokio::test(flavor = "multi_thread")]
async fn keys_include_the_partitioning_columns() {
    check(&[
        ("CREATE TABLE k (a INT PRIMARY KEY, b INT) PARTITION BY RANGE (b) (PARTITION p0 VALUES LESS THAN (10))", "error 1503"),
        ("SHOW WARNINGS", "Error,1503,A PRIMARY KEY must include all columns in the table's partitioning function (prefixed columns are not considered)."),
        ("CREATE TABLE k (a INT, b INT, UNIQUE (a)) PARTITION BY HASH (b) PARTITIONS 2", "error 1503"),
        ("SHOW WARNINGS", "Error,1503,A UNIQUE INDEX must include all columns in the table's partitioning function (prefixed columns are not considered)."),
        ("CREATE TABLE k (a INT, b INT, PRIMARY KEY (a, b), UNIQUE (b)) PARTITION BY HASH (a + b) PARTITIONS 2", "error 1503"),
        ("CREATE TABLE k (a INT, b VARCHAR(20), UNIQUE (a, b(5))) PARTITION BY RANGE COLUMNS (b) (PARTITION p0 VALUES LESS THAN ('m'))", "error 1503"),
        ("CREATE TABLE k (a INT, b INT, d DATE, KEY (a)) PARTITION BY RANGE (b) (PARTITION p0 VALUES LESS THAN (10))", "ok 0"),
        ("CREATE UNIQUE INDEX u ON k (a)", "error 1503"),
        ("ALTER TABLE k ADD UNIQUE (a, d)", "error 1503"),
        ("ALTER TABLE k ADD PRIMARY KEY (a)", "error 1503"),
        ("ALTER TABLE k ADD COLUMN e INT UNIQUE", "error 1503"),
        ("ALTER TABLE k ADD COLUMN e INT, ADD PRIMARY KEY (a)", "error 1503"),
        ("CREATE UNIQUE INDEX u ON k (a, b)", "ok 0"),
        ("ALTER TABLE k ADD PRIMARY KEY (b, a), ADD INDEX i (d)", "ok 0"),
        ("SHOW CREATE TABLE k", "k,CREATE TABLE `k` (\n  `a` int NOT NULL,\n  `b` int NOT NULL,\n  `d` date DEFAULT NULL,\n  PRIMARY KEY (`b`,`a`),\n  UNIQUE KEY `u` (`a`,`b`),\n  KEY `a` (`a`),\n  KEY `i` (`d`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n/*!50100 PARTITION BY RANGE (`b`)\n(PARTITION p0 VALUES LESS THAN (10) ENGINE = InnoDB) */"),
        ("CREATE TABLE IF NOT EXISTS k2 (a INT, b INT, UNIQUE KEY u (a)) PARTITION BY LIST (b) (PARTITION p0 VALUES IN (1))", "error 1503"),
        ("SHOW TABLES", "k"),
        ("CREATE TABLE q PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (2)) SELECT 1 AS a UNION SELECT 2", "error 1526"),
        ("SHOW TABLES", "k"),
        ("CREATE TABLE q PARTITION BY RANGE (zz) (PARTITION p0 VALUES LESS THAN (2)) SELECT 1 AS a", "error 1054"),
        ("CREATE TABLE q PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN (2)) SELECT 1 AS a", "ok 1"),
        ("SELECT * FROM q", "1"),
        ("CREATE TABLE k3 LIKE k", "ok 0"),
        ("SHOW CREATE TABLE k3", "k3,CREATE TABLE `k3` (\n  `a` int NOT NULL,\n  `b` int NOT NULL,\n  `d` date DEFAULT NULL,\n  PRIMARY KEY (`b`,`a`),\n  UNIQUE KEY `u` (`a`,`b`),\n  KEY `a` (`a`),\n  KEY `i` (`d`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n/*!50100 PARTITION BY RANGE (`b`)\n(PARTITION p0 VALUES LESS THAN (10) ENGINE = InnoDB) */"),
        ("INSERT INTO k3 (a, b) VALUES (1, 10)", "error 1526"),
        ("ALTER TABLE q RENAME TO q3", "ok 0"),
        ("INSERT INTO q3 VALUES (3)", "error 1526"),
    ])
    .await;
}

/// `ALTER TABLE ... ADD FULLTEXT`, alone and beside other clauses.
#[tokio::test(flavor = "multi_thread")]
async fn added_fulltext_indexes() {
    check(&[
        ("CREATE TABLE f (id INT PRIMARY KEY, a VARCHAR(50), b TEXT, n INT)", "ok 0"),
        ("INSERT INTO f VALUES (1,'red apple','sweet fruit',1),(2,'green pear','sour',2)", "ok 2"),
        ("ALTER TABLE f ADD FULLTEXT INDEX fa (a)", "ok 0"),
        ("SELECT id FROM f WHERE MATCH (a) AGAINST ('apple')", "1"),
        ("ALTER TABLE f ADD COLUMN c INT, ADD FULLTEXT KEY (a, b), ADD INDEX i (n)", "ok 0"),
        ("ALTER TABLE f ADD FULLTEXT (b) COMMENT 'words'", "ok 0"),
        ("SELECT id FROM f WHERE MATCH (a, b) AGAINST ('sour')", "2"),
        ("SHOW CREATE TABLE f", "f,CREATE TABLE `f` (\n  `id` int NOT NULL,\n  `a` varchar(50) DEFAULT NULL,\n  `b` text,\n  `n` int DEFAULT NULL,\n  `c` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  KEY `i` (`n`),\n  FULLTEXT KEY `fa` (`a`),\n  FULLTEXT KEY `a` (`a`,`b`),\n  FULLTEXT KEY `b` (`b`) COMMENT 'words'\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("INSERT INTO f VALUES (3,'blue','plum apple',3,NULL)", "ok 1"),
        ("SELECT id FROM f WHERE MATCH (b) AGAINST ('apple')", "3"),
        ("ALTER TABLE f ADD FULLTEXT fa (b)", "error 1061"),
        ("ALTER TABLE f ADD FULLTEXT fn (n)", "error 1283"),
        ("ALTER TABLE f ADD FULLTEXT fn (zz)", "error 1072"),
        ("ALTER TABLE f DROP INDEX fa, ADD FULLTEXT fa (b)", "ok 0"),
        ("SELECT index_name, column_name, index_type FROM information_schema.statistics WHERE table_name = 'f' ORDER BY index_name, seq_in_index", "a,a,FULLTEXT a,b,FULLTEXT b,b,FULLTEXT fa,b,FULLTEXT i,n,BTREE PRIMARY,id,BTREE"),
    ])
    .await;
}

/// `DROP PRIMARY KEY` keeps the rows, the other indexes and what the key's columns are.
#[tokio::test(flavor = "multi_thread")]
async fn dropped_primary_keys() {
    check(&[
        ("CREATE TABLE p (id INT PRIMARY KEY AUTO_INCREMENT, a INT, s VARCHAR(10), UNIQUE KEY u (a), KEY s (s))", "ok 0"),
        ("INSERT INTO p (a, s) VALUES (10,'x'),(20,'y'),(30,NULL)", "ok 3"),
        ("ALTER TABLE p DROP PRIMARY KEY", "error 1075"),
        ("SHOW WARNINGS", "Error,1075,Incorrect table definition; there can be only one auto column and it must be defined as a key"),
        ("ALTER TABLE p MODIFY id INT NOT NULL, DROP PRIMARY KEY", "ok 0"),
        ("SHOW CREATE TABLE p", "p,CREATE TABLE `p` (\n  `id` int NOT NULL,\n  `a` int DEFAULT NULL,\n  `s` varchar(10) DEFAULT NULL,\n  UNIQUE KEY `u` (`a`),\n  KEY `s` (`s`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("SELECT * FROM p ORDER BY id", "1,10,x 2,20,y 3,30,NULL"),
        ("SELECT id FROM p WHERE a = 20", "2"),
        ("SELECT id FROM p WHERE s = 'x'", "1"),
        ("SELECT id FROM p WHERE s IS NULL", "3"),
        ("INSERT INTO p VALUES (1,40,'x')", "ok 1"),
        ("INSERT INTO p VALUES (1,20,'x')", "error 1062"),
        ("INSERT INTO p VALUES (NULL,50,'x')", "error 1048"),
        ("UPDATE p SET a = 21 WHERE a = 20", "ok 1"),
        ("DELETE FROM p WHERE s IS NULL", "ok 1"),
        ("SELECT * FROM p ORDER BY a", "1,10,x 2,21,y 1,40,x"),
        ("ALTER TABLE p DROP PRIMARY KEY", "error 1091"),
        ("ALTER TABLE p ADD PRIMARY KEY (id)", "error 1062"),
        ("ALTER TABLE p ADD PRIMARY KEY (a)", "ok 0"),
        ("ALTER TABLE p DROP PRIMARY KEY, ADD PRIMARY KEY (id)", "error 1062"),
        ("SELECT id FROM p WHERE a = 21", "2"),
        ("ALTER TABLE p DROP PRIMARY KEY, ADD PRIMARY KEY (s, a)", "ok 0"),
        ("SELECT * FROM p WHERE s = 'x' ORDER BY a", "1,10,x 1,40,x"),
        ("SELECT s FROM p WHERE id = 2", "y"),
        ("INSERT INTO p VALUES (7,40,'X')", "error 1062"),
        ("SHOW CREATE TABLE p", "p,CREATE TABLE `p` (\n  `id` int NOT NULL,\n  `a` int NOT NULL,\n  `s` varchar(10) NOT NULL,\n  PRIMARY KEY (`s`,`a`),\n  UNIQUE KEY `u` (`a`),\n  KEY `s` (`s`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("CREATE TABLE ai (id INT AUTO_INCREMENT, a INT, PRIMARY KEY (id), KEY k (id))", "ok 0"),
        ("INSERT INTO ai (a) VALUES (1),(2)", "ok 2"),
        ("ALTER TABLE ai DROP PRIMARY KEY", "ok 0"),
        ("INSERT INTO ai (a) VALUES (3)", "ok 1"),
        ("SELECT * FROM ai ORDER BY id", "1,1 2,2 3,3"),
        ("ALTER TABLE ai DROP INDEX k", "error 1075"),
        ("DROP INDEX k ON ai", "error 1075"),
        ("ALTER TABLE ai DROP INDEX k, ADD UNIQUE k2 (id)", "ok 0"),
        ("ALTER TABLE ai ADD COLUMN n INT NOT NULL DEFAULT 5 FIRST, DROP INDEX k2, ADD PRIMARY KEY (id, n)", "ok 0"),
        ("SELECT * FROM ai ORDER BY id", "5,1,1 5,2,2 5,3,3"),
        ("SELECT index_name, seq_in_index, column_name FROM information_schema.statistics WHERE table_name = 'ai' ORDER BY 1, 2", "PRIMARY,1,id PRIMARY,2,n"),
        ("CREATE TABLE pi (id INT PRIMARY KEY, a INT)", "ok 0"),
        ("INSERT INTO pi VALUES (1,1),(2,1),(3,NULL)", "ok 3"),
        ("ALTER TABLE pi DROP PRIMARY KEY, ADD PRIMARY KEY (a)", "error 1138"),
        ("ALTER TABLE pi RENAME COLUMN id TO k, DROP PRIMARY KEY, ADD COLUMN z INT FIRST, ADD INDEX (a)", "ok 0"),
        ("SELECT * FROM pi ORDER BY k", "NULL,1,1 NULL,2,1 NULL,3,NULL"),
        ("SHOW CREATE TABLE pi", "pi,CREATE TABLE `pi` (\n  `z` int DEFAULT NULL,\n  `k` int NOT NULL,\n  `a` int DEFAULT NULL,\n  KEY `a` (`a`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
    ])
    .await;
}

/// A primary key that a foreign key needs is 1553.
#[tokio::test(flavor = "multi_thread")]
async fn primary_keys_foreign_keys_need() {
    check(&[
        ("CREATE TABLE par (id INT PRIMARY KEY, b INT, UNIQUE KEY b (b))", "ok 0"),
        ("CREATE TABLE chi (id INT PRIMARY KEY, p INT, FOREIGN KEY (p) REFERENCES par (id))", "ok 0"),
        ("INSERT INTO par VALUES (1,5),(2,6)", "ok 2"),
        ("INSERT INTO chi VALUES (1,1)", "ok 1"),
        ("ALTER TABLE par DROP PRIMARY KEY", "error 1553"),
        ("SHOW WARNINGS", "Error,1553,Cannot drop index 'PRIMARY': needed in a foreign key constraint"),
        ("ALTER TABLE par DROP PRIMARY KEY, ADD PRIMARY KEY (b)", "error 1553"),
        ("ALTER TABLE par DROP PRIMARY KEY, ADD PRIMARY KEY (id, b)", "error 1553"),
        ("ALTER TABLE par DROP PRIMARY KEY, ADD UNIQUE KEY i2 (id)", "ok 0"),
        ("INSERT INTO chi VALUES (2,3)", "error 1452"),
        ("INSERT INTO chi VALUES (2,2)", "ok 1"),
        ("DELETE FROM par WHERE id = 1", "error 1451"),
        ("CREATE TABLE own (id INT PRIMARY KEY, CONSTRAINT o FOREIGN KEY (id) REFERENCES par (id))", "ok 0"),
        ("ALTER TABLE own DROP PRIMARY KEY", "error 1553"),
        ("ALTER TABLE own DROP PRIMARY KEY, ADD INDEX (id)", "ok 0"),
        ("INSERT INTO own VALUES (9)", "error 1452"),
        ("INSERT INTO own VALUES (1),(1)", "ok 2"),
        ("SELECT COUNT(*) FROM own", "2"),
    ])
    .await;
}

/// `RENAME INDEX` beside other clauses, each over the indexes the table had.
#[tokio::test(flavor = "multi_thread")]
async fn renamed_indexes() {
    check(&[
        ("CREATE TABLE ri (id INT PRIMARY KEY, a INT, b INT, KEY ka (a), UNIQUE KEY kb (b))", "ok 0"),
        ("INSERT INTO ri VALUES (1,1,10),(2,2,20)", "ok 2"),
        ("ALTER TABLE ri RENAME INDEX ka TO k1, ADD COLUMN c INT, RENAME KEY kb TO `k 2`", "ok 0"),
        ("SELECT id FROM ri WHERE a = 2", "2"),
        ("INSERT INTO ri VALUES (3,3,10,0)", "error 1062"),
        ("ALTER TABLE ri RENAME INDEX k1 TO `k 2`, RENAME INDEX `k 2` TO k1", "ok 0"),
        ("SELECT index_name, non_unique, column_name FROM information_schema.statistics WHERE table_name = 'ri' ORDER BY 1", "k 2,1,a k1,0,b PRIMARY,0,id"),
        ("ALTER TABLE ri RENAME INDEX nope TO x", "error 1176"),
        ("SHOW WARNINGS", "Error,1176,Key 'nope' doesn't exist in table 'ri'"),
        ("ALTER TABLE ri RENAME INDEX k1 TO `k 2`", "error 1061"),
        ("SHOW WARNINGS", "Error,1061,Duplicate key name 'k 2'"),
        ("ALTER TABLE ri RENAME INDEX k1 TO x, RENAME INDEX k1 TO y", "error 1176"),
        ("ALTER TABLE ri RENAME INDEX k1 TO x, RENAME INDEX `k 2` TO x", "error 1061"),
        ("ALTER TABLE ri DROP INDEX k1, RENAME INDEX k1 TO x", "error 1176"),
        ("ALTER TABLE ri DROP INDEX k1, RENAME INDEX `k 2` TO k1", "ok 0"),
        ("ALTER TABLE ri RENAME INDEX k1 TO k0, ADD INDEX k1 (b)", "ok 0"),
        ("ALTER TABLE ri RENAME INDEX k1 TO k9, ADD INDEX k9 (b)", "error 1061"),
        ("ALTER TABLE ri RENAME INDEX k1 TO PRIMARY", "error 1064"),
        ("ALTER TABLE ri RENAME INDEX `PRIMARY` TO k3", "error 1280"),
        ("ALTER TABLE ri RENAME INDEX k1 TO K1", "ok 0"),
        ("SELECT index_name, column_name FROM information_schema.statistics WHERE table_name = 'ri' ORDER BY 1, 2", "k0,a K1,b PRIMARY,id"),
    ])
    .await;
}

/// `ALTER INDEX i {VISIBLE | INVISIBLE}`, and where it is shown.
#[tokio::test(flavor = "multi_thread")]
async fn index_visibility() {
    check(&[
        ("CREATE TABLE iv (id INT PRIMARY KEY, a INT, b INT NOT NULL, KEY ka (a), KEY kb (b) INVISIBLE)", "ok 0"),
        ("INSERT INTO iv VALUES (1,1,1)", "ok 1"),
        ("ALTER TABLE iv ALTER INDEX ka INVISIBLE", "ok 0"),
        ("ALTER TABLE iv ALTER INDEX kb VISIBLE, ADD COLUMN c INT", "ok 0"),
        ("SELECT index_name, is_visible, expression FROM information_schema.statistics WHERE table_name = 'iv' ORDER BY 1", "ka,NO,NULL kb,YES,NULL PRIMARY,YES,NULL"),
        ("SELECT id FROM iv WHERE a = 1", "1"),
        ("SHOW CREATE TABLE iv", "iv,CREATE TABLE `iv` (\n  `id` int NOT NULL,\n  `a` int DEFAULT NULL,\n  `b` int NOT NULL,\n  `c` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  KEY `ka` (`a`) /*!80000 INVISIBLE */,\n  KEY `kb` (`b`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("ALTER TABLE iv ALTER INDEX nope INVISIBLE", "error 1176"),
        ("SHOW WARNINGS", "Error,1176,Key 'nope' doesn't exist in table 'iv'"),
        ("ALTER TABLE iv ALTER INDEX `PRIMARY` INVISIBLE", "error 3522"),
        ("SHOW WARNINGS", "Error,3522,A primary key index cannot be invisible"),
        ("ALTER TABLE iv RENAME INDEX ka TO kc, ALTER INDEX ka VISIBLE", "error 1176"),
        ("ALTER TABLE iv DROP INDEX ka, ALTER INDEX ka VISIBLE", "error 1176"),
        ("ALTER TABLE iv ADD INDEX kd (c), ALTER INDEX kd INVISIBLE", "error 1176"),
        ("SELECT index_name, is_visible FROM information_schema.statistics WHERE table_name = 'iv' ORDER BY 1", "ka,NO kb,YES PRIMARY,YES"),
        ("DROP INDEX kb ON iv ALGORITHM=INPLACE LOCK=NONE", "ok 0"),
        ("CREATE INDEX kb ON iv (b)", "ok 0"),
        ("DROP INDEX kb ON iv LOCK NONE ALGORITHM = COPY", "error 1846"),
        ("DROP INDEX kb ON iv ALGORITHM=DEFAULT LOCK=SHARED", "ok 0"),
        ("DROP INDEX kb ON iv ALGORITHM=DEFAULT", "error 1091"),
        ("DROP INDEX ka ON iv ALGORITHM=QUICK", "error 1800"),
        ("DROP INDEX ka ON iv LOCK=WILD", "error 1801"),
        ("CREATE TABLE nk (a INT NOT NULL UNIQUE)", "ok 0"),
        ("ALTER TABLE nk ALTER INDEX a INVISIBLE", "error 3522"),
        ("SELECT column_name FROM information_schema.columns WHERE table_schema = 'information_schema' AND table_name = 'STATISTICS' ORDER BY ordinal_position", "TABLE_CATALOG TABLE_SCHEMA TABLE_NAME NON_UNIQUE INDEX_SCHEMA INDEX_NAME SEQ_IN_INDEX COLUMN_NAME COLLATION CARDINALITY SUB_PART PACKED NULLABLE INDEX_TYPE COMMENT INDEX_COMMENT IS_VISIBLE EXPRESSION"),
    ])
    .await;
}

/// `[NOT] ENFORCED`: kept, shown, and checked once it is turned on.
#[tokio::test(flavor = "multi_thread")]
async fn checks_not_enforced() {
    check(&[
        ("CREATE TABLE ce (id INT PRIMARY KEY, a INT CHECK (a > 0) NOT ENFORCED, b INT, CONSTRAINT cb CHECK (b < 10) NOT ENFORCED, CONSTRAINT cc CHECK (b > 0) ENFORCED, CHECK (a <> 5))", "ok 0"),
        ("INSERT INTO ce VALUES (1,-1,50)", "ok 1"),
        ("INSERT INTO ce VALUES (2,-1,0)", "error 3819"),
        ("INSERT INTO ce VALUES (2,5,1)", "error 3819"),
        ("SHOW CREATE TABLE ce", "ce,CREATE TABLE `ce` (\n  `id` int NOT NULL,\n  `a` int DEFAULT NULL,\n  `b` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  CONSTRAINT `cb` CHECK ((`b` < 10)) /*!80016 NOT ENFORCED */,\n  CONSTRAINT `cc` CHECK ((`b` > 0)),\n  CONSTRAINT `ce_chk_1` CHECK ((`a` > 0)) /*!80016 NOT ENFORCED */,\n  CONSTRAINT `ce_chk_2` CHECK ((`a` <> 5))\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("SELECT constraint_name, enforced FROM information_schema.table_constraints WHERE table_name = 'ce' ORDER BY 1", "cb,NO cc,YES ce_chk_1,NO ce_chk_2,YES PRIMARY,YES"),
        ("ALTER TABLE ce ALTER CHECK cb ENFORCED", "error 3819"),
        ("SHOW WARNINGS", "Error,3819,Check constraint 'cb' is violated."),
        ("UPDATE ce SET b = 5", "ok 1"),
        ("ALTER TABLE ce ALTER CHECK cb ENFORCED", "ok 0"),
        ("UPDATE ce SET b = 50", "error 3819"),
        ("ALTER TABLE ce ALTER CONSTRAINT CC NOT ENFORCED, ADD COLUMN z INT", "ok 0"),
        ("UPDATE ce SET b = -5", "ok 1"),
        ("ALTER TABLE ce ALTER CONSTRAINT cc ENFORCED", "error 3819"),
        ("ALTER TABLE ce ADD CONSTRAINT cz CHECK (z IS NOT NULL) NOT ENFORCED", "ok 0"),
        ("ALTER TABLE ce ADD CHECK (z IS NOT NULL)", "error 3819"),
        ("ALTER TABLE ce ADD CHECK (z IS NULL) ENFORCED", "ok 0"),
        ("ALTER TABLE ce ADD COLUMN y INT CHECK (y > 3) NOT ENFORCED", "ok 0"),
        ("INSERT INTO ce VALUES (3,1,1,NULL,1)", "ok 1"),
        ("ALTER TABLE ce ALTER CHECK nope ENFORCED", "error 3821"),
        ("SHOW WARNINGS", "Error,3821,Check constraint 'nope' is not found in the table."),
        ("ALTER TABLE ce ALTER CONSTRAINT nope NOT ENFORCED", "error 3940"),
        ("SHOW WARNINGS", "Error,3940,Constraint 'nope' does not exist."),
        ("ALTER TABLE ce DROP CHECK cc", "ok 0"),
        ("CREATE TABLE ce2 LIKE ce", "ok 0"),
        ("ALTER TABLE ce RENAME TO ce3", "ok 0"),
        ("INSERT INTO ce3 VALUES (4,-1,1,NULL,1)", "ok 1"),
        ("SHOW CREATE TABLE ce3", "ce3,CREATE TABLE `ce3` (\n  `id` int NOT NULL,\n  `a` int DEFAULT NULL,\n  `b` int DEFAULT NULL,\n  `z` int DEFAULT NULL,\n  `y` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  CONSTRAINT `cb` CHECK ((`b` < 10)),\n  CONSTRAINT `ce3_chk_1` CHECK ((`a` > 0)) /*!80016 NOT ENFORCED */,\n  CONSTRAINT `ce3_chk_2` CHECK ((`a` <> 5)),\n  CONSTRAINT `ce3_chk_3` CHECK ((`z` is null)),\n  CONSTRAINT `ce3_chk_4` CHECK ((`y` > 3)) /*!80016 NOT ENFORCED */,\n  CONSTRAINT `cz` CHECK ((`z` is not null)) /*!80016 NOT ENFORCED */\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("ALTER TABLE ce3 ALTER CONSTRAINT `PRIMARY` NOT ENFORCED", "error 3941"),
        ("CREATE TABLE fm (a INT CHECK (a > 1) /*!80016 NOT ENFORCED */, CONSTRAINT q CHECK ((a < 9)) /*!80016 NOT ENFORCED */)", "ok 0"),
        ("SHOW CREATE TABLE fm", "fm,CREATE TABLE `fm` (\n  `a` int DEFAULT NULL,\n  CONSTRAINT `fm_chk_1` CHECK ((`a` > 1)) /*!80016 NOT ENFORCED */,\n  CONSTRAINT `q` CHECK ((`a` < 9)) /*!80016 NOT ENFORCED */\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("INSERT INTO fm VALUES (0),(10)", "ok 2"),
        ("CREATE TABLE uc (v INT, w INT, CONSTRAINT CHECK (v > 0))", "ok 0"),
        ("ALTER TABLE uc ADD CONSTRAINT CHECK (w > 0) NOT ENFORCED, ADD CONSTRAINT FOREIGN KEY (v) REFERENCES ce3 (id)", "ok 0"),
        ("SHOW CREATE TABLE uc", "uc,CREATE TABLE `uc` (\n  `v` int DEFAULT NULL,\n  `w` int DEFAULT NULL,\n  KEY `v` (`v`),\n  CONSTRAINT `uc_ibfk_1` FOREIGN KEY (`v`) REFERENCES `ce3` (`id`),\n  CONSTRAINT `uc_chk_1` CHECK ((`v` > 0)),\n  CONSTRAINT `uc_chk_2` CHECK ((`w` > 0)) /*!80016 NOT ENFORCED */\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("CREATE TABLE enforced (enforced INT CHECK (enforced > 0), `not` INT)", "ok 0"),
        ("INSERT INTO enforced VALUES (0, 1)", "error 3819"),
    ])
    .await;
}

/// The standard's other names for CHAR and VARCHAR.
#[tokio::test(flavor = "multi_thread")]
async fn national_character_types() {
    check(&[
        ("CREATE TABLE nc (a NCHAR(3), b NVARCHAR(4), c NATIONAL CHAR(5), d NATIONAL VARCHAR(6), e CHARACTER VARYING(7), f NATIONAL CHAR VARYING(8), g NATIONAL CHARACTER(2) NOT NULL, h CHAR VARYING(9) DEFAULT 'x', i NATIONAL CHARACTER VARYING(10), j NCHAR VARYING(11), k NCHAR, `national` INT, nchar INT, l NCHAR VARCHAR(12))", "ok 0"),
        ("SELECT column_name, column_type, is_nullable, column_default FROM information_schema.columns WHERE table_name = 'nc' ORDER BY ordinal_position", "a,char(3),YES,NULL b,varchar(4),YES,NULL c,char(5),YES,NULL d,varchar(6),YES,NULL e,varchar(7),YES,NULL f,varchar(8),YES,NULL g,char(2),NO,NULL h,varchar(9),YES,x i,varchar(10),YES,NULL j,varchar(11),YES,NULL k,char(1),YES,NULL national,int,YES,NULL nchar,int,YES,NULL l,varchar(12),YES,NULL"),
        ("INSERT INTO nc (a, g) VALUES ('abcd', 'x')", "error 1406"),
        ("INSERT INTO nc (b, g) VALUES ('abcd', 'x')", "ok 1"),
        ("ALTER TABLE nc ADD COLUMN m NATIONAL VARCHAR(20) DEFAULT 'q' AFTER a, MODIFY b NCHAR(6), CHANGE c cc CHARACTER VARYING(20)", "ok 0"),
        ("ALTER TABLE nc ADD (n NVARCHAR(3), o NCHAR(4))", "ok 0"),
        ("SELECT column_name, column_type FROM information_schema.columns WHERE table_name = 'nc' ORDER BY ordinal_position", "a,char(3) m,varchar(20) b,char(6) cc,varchar(20) d,varchar(6) e,varchar(7) f,varchar(8) g,char(2) h,varchar(9) i,varchar(10) j,varchar(11) k,char(1) national,int nchar,int l,varchar(12) n,varchar(3) o,char(4)"),
    ])
    .await;
}

/// `ADD`, `REORGANIZE` and `COALESCE PARTITION` leave every row in the table.
#[tokio::test(flavor = "multi_thread")]
async fn added_and_reorganized_partitions() {
    check(&[
        ("CREATE TABLE a (id INT, v INT) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN (20))", "ok 0"),
        ("INSERT INTO a VALUES (1,1),(5,2),(15,3)", "ok 3"),
        ("ALTER TABLE a ADD PARTITION (PARTITION p2 VALUES LESS THAN (30), PARTITION p3 VALUES LESS THAN MAXVALUE)", "ok 0"),
        ("INSERT INTO a VALUES (25,4),(99,5)", "ok 2"),
        ("SELECT v FROM a PARTITION (p2, p3) ORDER BY v", "4 5"),
        ("ALTER TABLE a ADD PARTITION (PARTITION p4 VALUES LESS THAN (50))", "error 1481"),
        ("ALTER TABLE a DROP PARTITION p3", "ok 0"),
        ("ALTER TABLE a ADD PARTITION (PARTITION p4 VALUES LESS THAN (30))", "error 1493"),
        ("ALTER TABLE a ADD PARTITION (PARTITION p2 VALUES LESS THAN (50))", "error 1517"),
        ("ALTER TABLE a REORGANIZE PARTITION p0 INTO (PARTITION n0 VALUES LESS THAN (3), PARTITION n1 VALUES LESS THAN (10))", "ok 0"),
        ("SELECT v FROM a PARTITION (n0)", "1"),
        ("SELECT v FROM a PARTITION (n1)", "2"),
        ("ALTER TABLE a REORGANIZE PARTITION n0, n1 INTO (PARTITION p0 VALUES LESS THAN (9))", "error 1520"),
        ("ALTER TABLE a REORGANIZE PARTITION n0, n1 INTO (PARTITION p0 VALUES LESS THAN (10))", "ok 0"),
        ("ALTER TABLE a REORGANIZE PARTITION p2 INTO (PARTITION p2 VALUES LESS THAN (40))", "ok 0"),
        ("ALTER TABLE a REORGANIZE PARTITION p2 INTO (PARTITION p2 VALUES LESS THAN (25))", "error 1520"),
        ("ALTER TABLE a REORGANIZE PARTITION p0, p2 INTO (PARTITION p9 VALUES LESS THAN (40))", "error 1519"),
        ("ALTER TABLE a REORGANIZE PARTITION nope INTO (PARTITION p9 VALUES LESS THAN (40))", "error 1507"),
        ("ALTER TABLE a REORGANIZE PARTITION p0 INTO (PARTITION p1 VALUES LESS THAN (10))", "error 1517"),
        ("SHOW CREATE TABLE a", "a,CREATE TABLE `a` (\n  `id` int DEFAULT NULL,\n  `v` int DEFAULT NULL\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n/*!50100 PARTITION BY RANGE (`id`)\n(PARTITION p0 VALUES LESS THAN (10) ENGINE = InnoDB,\n PARTITION p1 VALUES LESS THAN (20) ENGINE = InnoDB,\n PARTITION p2 VALUES LESS THAN (40) ENGINE = InnoDB) */"),
        ("SELECT COUNT(*) FROM a", "4"),
        ("CREATE TABLE b (id INT) PARTITION BY LIST (id) (PARTITION p0 VALUES IN (1,2), PARTITION p1 VALUES IN (3))", "ok 0"),
        ("INSERT INTO b VALUES (1),(2),(3)", "ok 3"),
        ("ALTER TABLE b ADD PARTITION (PARTITION p2 VALUES IN (3,4))", "error 1495"),
        ("ALTER TABLE b ADD PARTITION (PARTITION p2 VALUES IN (4,NULL))", "ok 0"),
        ("INSERT INTO b VALUES (4),(NULL)", "ok 2"),
        ("ALTER TABLE b REORGANIZE PARTITION p0, p1 INTO (PARTITION p0 VALUES IN (1), PARTITION p1 VALUES IN (2,3,5))", "ok 0"),
        ("INSERT INTO b VALUES (5)", "ok 1"),
        ("SELECT * FROM b PARTITION (p1) ORDER BY id", "2 3 5"),
        ("SHOW CREATE TABLE b", "b,CREATE TABLE `b` (\n  `id` int DEFAULT NULL\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n/*!50100 PARTITION BY LIST (`id`)\n(PARTITION p0 VALUES IN (1) ENGINE = InnoDB,\n PARTITION p1 VALUES IN (2,3,5) ENGINE = InnoDB,\n PARTITION p2 VALUES IN (NULL,4) ENGINE = InnoDB) */"),
        ("CREATE TABLE bad (id INT) PARTITION BY LIST (id) (PARTITION p0 VALUES IN (1,2), PARTITION p1 VALUES IN (2))", "error 1495"),
        ("CREATE TABLE h (id INT) PARTITION BY HASH (id) PARTITIONS 4", "ok 0"),
        ("INSERT INTO h VALUES (1),(2),(3),(4),(5)", "ok 5"),
        ("ALTER TABLE h COALESCE PARTITION 2", "ok 0"),
        ("SELECT * FROM h PARTITION (p1) ORDER BY id", "1 3 5"),
        ("ALTER TABLE h COALESCE PARTITION 2", "error 1508"),
        ("ALTER TABLE h COALESCE PARTITION 0", "error 1515"),
        ("ALTER TABLE h ADD PARTITION PARTITIONS 3", "ok 0"),
        ("ALTER TABLE h ADD PARTITION", "error 1514"),
        ("SHOW CREATE TABLE h", "h,CREATE TABLE `h` (\n  `id` int DEFAULT NULL\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n/*!50100 PARTITION BY HASH (`id`)\nPARTITIONS 5 */"),
        ("SELECT COUNT(*) FROM h", "5"),
        ("ALTER TABLE a COALESCE PARTITION 1", "error 1509"),
        ("ALTER TABLE a ADD PARTITION PARTITIONS 2", "error 1492"),
        ("ALTER TABLE h REORGANIZE PARTITION p0 INTO (PARTITION p0)", "ok 0"),
        ("ALTER TABLE h ADD PARTITION (PARTITION x VALUES LESS THAN (5))", "error 1480"),
        ("CREATE TABLE plain (id INT)", "ok 0"),
        ("ALTER TABLE plain ADD PARTITION (PARTITION x VALUES LESS THAN (5))", "error 1505"),
        ("ALTER TABLE plain COALESCE PARTITION 1", "error 1505"),
        ("ALTER TABLE nosuch ADD PARTITION (PARTITION x VALUES LESS THAN (5))", "error 1146"),
    ])
    .await;
}

/// `PARTITION BY` and `REMOVE PARTITIONING` of a table that is there.
#[tokio::test(flavor = "multi_thread")]
async fn repartitioned_tables() {
    check(&[
        ("CREATE TABLE t1 (id INT, d DATE, s VARCHAR(5), KEY (id))", "ok 0"),
        ("INSERT INTO t1 VALUES (1,'2020-05-05','a'),(20,NULL,'b')", "ok 2"),
        ("ALTER TABLE t1 REMOVE PARTITIONING", "error 1505"),
        ("ALTER TABLE t1 PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10))", "error 1526"),
        ("ALTER TABLE t1 PARTITION BY RANGE (zz) (PARTITION p0 VALUES LESS THAN (10))", "error 1054"),
        ("ALTER TABLE t1 PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN (50))", "ok 0"),
        ("SELECT id FROM t1 PARTITION (p1)", "20"),
        ("ALTER TABLE t1 PARTITION BY RANGE COLUMNS (d) (PARTITION p0 VALUES LESS THAN ('2021-01-01'), PARTITION p1 VALUES LESS THAN ('2020-01-01'))", "error 1493"),
        ("ALTER TABLE t1 PARTITION BY RANGE COLUMNS (d) (PARTITION p0 VALUES LESS THAN ('2020-01-01'), PARTITION p1 VALUES LESS THAN ('2021-01-01'))", "ok 0"),
        ("SELECT id FROM t1 PARTITION (p0)", "20"),
        ("ALTER TABLE t1 PARTITION BY HASH (id) PARTITIONS 3", "ok 0"),
        ("SHOW CREATE TABLE t1", "t1,CREATE TABLE `t1` (\n  `id` int DEFAULT NULL,\n  `d` date DEFAULT NULL,\n  `s` varchar(5) DEFAULT NULL,\n  KEY `id` (`id`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci\n/*!50100 PARTITION BY HASH (`id`)\nPARTITIONS 3 */"),
        ("ALTER TABLE t1 REMOVE PARTITIONING", "ok 0"),
        ("SHOW CREATE TABLE t1", "t1,CREATE TABLE `t1` (\n  `id` int DEFAULT NULL,\n  `d` date DEFAULT NULL,\n  `s` varchar(5) DEFAULT NULL,\n  KEY `id` (`id`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci"),
        ("INSERT INTO t1 VALUES (1000,NULL,NULL)", "ok 1"),
        ("SELECT COUNT(*) FROM t1", "3"),
        ("CREATE TABLE t2 (id INT PRIMARY KEY, b INT)", "ok 0"),
        ("ALTER TABLE t2 PARTITION BY HASH (b) PARTITIONS 2", "error 1503"),
        ("ALTER TABLE t2 PARTITION BY HASH (id) PARTITIONS 2", "ok 0"),
        ("ALTER TABLE t2 DROP PRIMARY KEY, ADD PRIMARY KEY (b)", "error 1503"),
        ("ALTER TABLE t2 DROP PRIMARY KEY, ADD PRIMARY KEY (b, id)", "ok 0"),
    ])
    .await;
}

/// Partitions over several columns are read, emptied and dropped as others are.
#[tokio::test(flavor = "multi_thread")]
async fn partitions_of_several_columns() {
    check(&[
        ("CREATE TABLE m (a INT, b VARCHAR(5), v INT) PARTITION BY RANGE COLUMNS (a, b) (PARTITION p0 VALUES LESS THAN (1,'m'), PARTITION p1 VALUES LESS THAN (5,'m'), PARTITION p2 VALUES LESS THAN (MAXVALUE,MAXVALUE))", "ok 0"),
        ("INSERT INTO m VALUES (1,'a',1),(1,'m',2),(5,'a',3),(5,NULL,4),(5,'z',5),(NULL,'z',6),(1,NULL,7)", "ok 7"),
        ("SELECT v FROM m PARTITION (p0) ORDER BY v", "1 6 7"),
        ("SELECT v FROM m PARTITION (p1) ORDER BY v", "2 3 4"),
        ("SELECT v FROM m PARTITION (p2) ORDER BY v", "5"),
        ("ALTER TABLE m TRUNCATE PARTITION p1", "ok 0"),
        ("SELECT v FROM m ORDER BY v", "1 5 6 7"),
        ("ALTER TABLE m DROP PARTITION p0", "ok 0"),
        ("SELECT v FROM m ORDER BY v", "5"),
        ("INSERT INTO m VALUES (0,'a',8)", "ok 1"),
        ("SELECT v FROM m PARTITION (p1)", "8"),
        ("CREATE TABLE lm (a INT, b VARCHAR(5), v INT) PARTITION BY LIST COLUMNS (a, b) (PARTITION p0 VALUES IN ((1,'a'),(2,NULL)), PARTITION p1 VALUES IN ((3,'c'),(NULL,NULL)))", "ok 0"),
        ("INSERT INTO lm VALUES (1,'A',1),(2,NULL,2),(3,'c',3),(NULL,NULL,4)", "ok 4"),
        ("SELECT v FROM lm PARTITION (p1) ORDER BY v", "3 4"),
        ("ALTER TABLE lm DROP PARTITION p0", "ok 0"),
        ("SELECT v FROM lm ORDER BY v", "3 4"),
    ])
    .await;
}

/// The maintenance statements of single partitions.
#[tokio::test(flavor = "multi_thread")]
async fn maintained_partitions() {
    check(&[
        ("CREATE TABLE mp (id INT) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10), PARTITION p1 VALUES LESS THAN (20))", "ok 0"),
        ("INSERT INTO mp VALUES (1),(15)", "ok 2"),
        ("ALTER TABLE mp ANALYZE PARTITION p0", "elyra.mp,analyze,status,OK"),
        ("ALTER TABLE mp CHECK PARTITION p0, p1", "elyra.mp,check,status,OK"),
        ("ALTER TABLE mp OPTIMIZE PARTITION p0", "elyra.mp,optimize,note,Table does not support optimize on partitions. All partitions will be rebuilt and analyzed. elyra.mp,optimize,status,OK"),
        ("ALTER TABLE mp REPAIR PARTITION ALL", "elyra.mp,repair,status,OK"),
        ("ALTER TABLE mp REBUILD PARTITION p0, p1", "ok 0"),
        ("ALTER TABLE mp REBUILD PARTITION ALL", "ok 0"),
        ("ALTER TABLE mp REBUILD PARTITION nope", "error 1507"),
        ("ALTER TABLE mp ANALYZE PARTITION nope", "elyra.mp,analyze,Error,Error in list of partitions to elyra.mp elyra.mp,analyze,status,Operation failed"),
        ("ALTER TABLE mp CHECK PARTITION p0, nope", "elyra.mp,check,Error,Error in list of partitions to elyra.mp elyra.mp,check,status,Operation failed"),
        ("SELECT COUNT(*) FROM mp", "2"),
        ("CREATE TABLE np (id INT)", "ok 0"),
        ("ALTER TABLE np REBUILD PARTITION p0", "error 1505"),
        ("ALTER TABLE np ANALYZE PARTITION p0", "elyra.np,analyze,Error,Partition management on a not partitioned table is not possible elyra.np,analyze,status,Operation failed"),
    ])
    .await;
}

/// `CREATE TABLE (columns, keys) [IGNORE | REPLACE] SELECT`.
#[tokio::test(flavor = "multi_thread")]
async fn created_with_keys_and_rows() {
    check(&[
        ("CREATE TABLE src (id INT NOT NULL, a VARCHAR(10), n DECIMAL(6,2))", "ok 0"),
        ("INSERT INTO src VALUES (1,'x',1.5),(2,'y',2.5),(1,'z',3.5)", "ok 3"),
        ("CREATE TABLE c1 (id INT PRIMARY KEY, a VARCHAR(10)) SELECT id, a FROM src", "error 1062"),
        ("SELECT COUNT(*) FROM c1", "error 1146"),
        ("CREATE TABLE c1 (id INT PRIMARY KEY, a VARCHAR(10)) IGNORE SELECT id, a FROM src", "ok 2"),
        ("SHOW WARNINGS", "Warning,1062,Duplicate entry '1' for key 'c1.PRIMARY'"),
        ("SELECT * FROM c1 ORDER BY id", "1,x 2,y"),
        ("CREATE TABLE c2 (id INT PRIMARY KEY, a VARCHAR(10)) REPLACE SELECT id, a FROM src", "ok 4"),
        ("SELECT * FROM c2 ORDER BY id", "1,z 2,y"),
        ("CREATE TABLE c3 (k INT AUTO_INCREMENT PRIMARY KEY, a VARCHAR(10), KEY ia (a)) AS SELECT a, n, id + 1 AS m FROM src ORDER BY n", "ok 3"),
        ("SELECT * FROM c3 ORDER BY k", "1,x,1.50,2 2,y,2.50,3 3,z,3.50,2"),
        ("CREATE TABLE c4 (KEY (a), x INT DEFAULT 7, g INT AS (id * 2)) SELECT * FROM src WHERE n < 3", "ok 2"),
        ("SELECT * FROM c4 ORDER BY id", "7,2,1,x,1.50 7,4,2,y,2.50"),
        ("INSERT INTO c4 (id, a) VALUES (9,'q')", "ok 1"),
        ("SELECT x, g FROM c4 WHERE id = 9", "7,18"),
        ("CREATE TABLE c5 (UNIQUE KEY (id)) SELECT id FROM src", "error 1062"),
        ("CREATE TABLE c5 (UNIQUE KEY (zz)) SELECT id FROM src", "error 1072"),
        ("CREATE TABLE c5 (id INT CHECK (id < 2)) SELECT id FROM src", "error 3819"),
        ("CREATE TABLE c5 (nn INT NOT NULL) SELECT id FROM src", "error 1364"),
        ("SELECT COUNT(*) FROM c5", "error 1146"),
        ("CREATE TABLE c6 (a INT, id INT) SELECT id, 5 AS a FROM src WHERE n = 2.5", "ok 1"),
        ("SELECT * FROM c6", "2,5"),
        ("CREATE TEMPORARY TABLE tc (id INT PRIMARY KEY, x INT) SELECT 3 AS id", "ok 1"),
        ("SELECT * FROM tc", "NULL,3"),
        ("SELECT column_name FROM information_schema.columns WHERE table_name = 'c6' ORDER BY ordinal_position", "id a"),
        ("CREATE TABLE c7 (id INT PRIMARY KEY) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (2)) IGNORE SELECT id FROM src", "ok 1"),
        ("SELECT * FROM c7", "1"),
        ("CREATE TABLE IF NOT EXISTS c7 (id INT PRIMARY KEY) SELECT 50 AS id", "ok 0"),
        ("SELECT * FROM c7", "1"),
        ("CREATE TABLE c8 (id INT, FOREIGN KEY (id) REFERENCES c2 (id)) SELECT 77 AS id", "error 3978"),
        ("CREATE TABLE c9 (id INT PRIMARY KEY) SELECT 1 AS id, 2 AS id", "error 1060"),
        ("SHOW TABLES", "c1 c2 c3 c4 c6 c7 src"),
    ])
    .await;
}

/// `LOAD DATA` is held to the partitions too, and a table altered on disk is
/// what it was after the file is opened again.
#[tokio::test(flavor = "multi_thread")]
async fn files_keep_partitions_and_keys() {
    use super::recorded::answer;
    use super::Engine;
    let dir = std::env::temp_dir().join(format!("elyra-alter-gap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (data, rows) = (dir.join("x.edb"), dir.join("rows.csv"));
    std::fs::write(&rows, "1,1\n2,2\n30,3\n").unwrap();
    let load = |how: &str| {
        format!(
            "LOAD DATA INFILE '{}' {how} INTO TABLE r FIELDS TERMINATED BY ','",
            rows.display()
        )
    };
    {
        let e = Engine::new(elyra_storage::Db::open(&data).unwrap());
        let s = e.session();
        for (sql, want) in [
            ("CREATE TABLE r (id INT PRIMARY KEY, v INT, KEY kv (v)) PARTITION BY RANGE (id) (PARTITION p0 VALUES LESS THAN (10))", "ok 0"),
            (load("").as_str(), "error 1526"),
            ("SELECT COUNT(*) FROM r", "0"),
            (load("IGNORE").as_str(), "ok 2"),
            ("ALTER TABLE r DROP PRIMARY KEY", "ok 0"),
            ("INSERT INTO r VALUES (1, 9)", "ok 1"),
            ("ALTER TABLE r DROP PRIMARY KEY, ADD PRIMARY KEY (id)", "error 1091"),
            ("ALTER TABLE r ADD PRIMARY KEY (id, v), RENAME INDEX kv TO k2", "ok 0"),
            ("ALTER TABLE r DROP PRIMARY KEY, ADD PRIMARY KEY (id)", "error 1062"),
            ("ALTER TABLE r ADD CONSTRAINT c CHECK (v < 5) NOT ENFORCED", "ok 0"),
        ] {
            assert_eq!(answer(&e, &s, sql).await, want, "{sql}");
        }
    }
    // The rows under the old keys are cleaned up after the statement, which
    // holds the file a moment longer.
    let mut file = elyra_storage::Db::open(&data);
    for _ in 0..500 {
        if file.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        file = elyra_storage::Db::open(&data);
    }
    let e = Engine::new(file.unwrap());
    let s = e.session();
    for (sql, want) in [
        ("SELECT * FROM r ORDER BY id, v", "1,1 1,9 2,2"),
        ("SELECT id FROM r WHERE v = 9", "1"),
        ("INSERT INTO r VALUES (1, 9)", "error 1062"),
        ("INSERT INTO r VALUES (11, 1)", "error 1526"),
        ("INSERT INTO r VALUES (3, 30)", "ok 1"),
        ("ALTER TABLE r ALTER CHECK c ENFORCED", "error 3819"),
    ] {
        assert_eq!(answer(&e, &s, sql).await, want, "{sql}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A file of an earlier version may hold rows in no partition and keys without
/// the partitioning columns. It is read as it is, and such a row can be
/// changed, moved into a partition and deleted.
#[tokio::test(flavor = "multi_thread")]
async fn rows_from_before_the_check() {
    use super::recorded::answer;
    use super::{catalog, Engine};
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE o (id INT PRIMARY KEY, b INT, v INT)",
        "INSERT INTO o VALUES (1,1,1),(2,50,2),(3,60,3)",
    ] {
        assert!(!answer(&e, &s, sql).await.starts_with("error"), "{sql}");
    }
    let spec = crate::partdef::read(&s, "RANGE (b) (PARTITION p0 VALUES LESS THAN (10))").unwrap();
    s.commit_write(
        vec![(catalog::partmeta_key("o"), spec.encode().unwrap())],
        vec![],
    )
    .await
    .unwrap();
    for (sql, want) in [
        ("SELECT * FROM o ORDER BY id", "1,1,1 2,50,2 3,60,3"),
        ("UPDATE o SET v = v + 1", "ok 3"),
        ("UPDATE o SET b = 70 WHERE id = 2", "error 1526"),
        ("UPDATE o SET b = 5 WHERE id = 2", "ok 1"),
        (
            "ALTER TABLE o ADD COLUMN z INT, ADD UNIQUE KEY (b, v)",
            "ok 0",
        ),
        ("ALTER TABLE o ADD UNIQUE KEY (v)", "error 1503"),
        (
            "ALTER TABLE o ADD PARTITION (PARTITION p1 VALUES LESS THAN (55))",
            "ok 0",
        ),
        (
            "ALTER TABLE o PARTITION BY RANGE (b) (PARTITION p0 VALUES LESS THAN (10))",
            "error 1503",
        ),
        ("DELETE FROM o WHERE id = 3", "ok 1"),
        ("SELECT * FROM o ORDER BY id", "1,1,2,NULL 2,5,3,NULL"),
    ] {
        assert_eq!(answer(&e, &s, sql).await, want, "{sql}");
    }
}

/// What a table's definition keeps beside it, as an earlier version wrote it,
/// reads as before: every CHECK is enforced.
#[test]
fn definitions_from_before_not_enforced() {
    let old = r#"{"check_names":[["a > 1","c"]],"indexes":{"k":{"invisible":true}}}"#;
    let extras: crate::catalog::TableExtras = serde_json::from_str(old).unwrap();
    assert!(extras.enforces("c"));
    assert!(extras.index("K").unwrap().invisible);
    assert_eq!(serde_json::to_string(&extras).unwrap(), old);
}

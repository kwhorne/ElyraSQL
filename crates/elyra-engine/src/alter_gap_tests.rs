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

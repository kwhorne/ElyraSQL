//! NULL, and no value at all, for NOT NULL columns, in strict mode and outside
//! it. Every expected result is what MySQL 8.4.3 returned for the same statements.

use super::stored_program_tests::check;

/// `INSERT ... VALUES` of several rows stores the default; of one row it fails.
#[tokio::test]
async fn insert_values() {
    check(&[
        ("SET sql_mode=''", &[]),
        ("CREATE TABLE a (id INT PRIMARY KEY, i INT NOT NULL, v VARCHAR(9) NOT NULL, d DATE NOT NULL, e ENUM('p','q') NOT NULL, y YEAR NOT NULL, c DECIMAL(5,2) NOT NULL DEFAULT 7.5, j JSON NOT NULL)", &[]),
        ("INSERT INTO a VALUES (1,NULL,'a','2020-01-01','p',2020,1,'1')", &["ERROR 1048 (23000): Column 'i' cannot be null"]),
        ("INSERT INTO a SET id=1, i=NULL", &["ERROR 1048 (23000): Column 'i' cannot be null"]),
        ("REPLACE INTO a VALUES (1,NULL,'a','2020-01-01','p',2020,1,'1')", &["ERROR 1048 (23000): Column 'i' cannot be null"]),
        ("SELECT COUNT(*) FROM a", &["0"]),
        ("INSERT INTO a VALUES (1,NULL,NULL,NULL,NULL,NULL,NULL,NULL),(2,1,NULL,'2020-01-01','q',2020,1,'1')", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'v' cannot be null", "Warning\t1048\tColumn 'd' cannot be null", "Warning\t1048\tColumn 'e' cannot be null", "Warning\t1048\tColumn 'y' cannot be null", "Warning\t1048\tColumn 'c' cannot be null", "Warning\t1048\tColumn 'j' cannot be null"]),
        ("SELECT id,i,v,d,e,y+0,c,j FROM a ORDER BY id", &["1\t0\t\t0000-00-00\t\t0\t0.00\tnull", "2\t1\t\t2020-01-01\tq\t2020\t1.00\t1"]),
        ("REPLACE INTO a VALUES (1,5,'x',NULL,'p',2020,1,'1'),(2,NULL,'y','2020-01-01','p',2020,1,'1')", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'd' cannot be null", "Warning\t1048\tColumn 'i' cannot be null"]),
        ("SELECT id,i,v,d,e,y+0,c,j FROM a ORDER BY id", &["1\t5\tx\t0000-00-00\tp\t2020\t1.00\t1", "2\t0\ty\t2020-01-01\tp\t2020\t1.00\t1"]),
        ("INSERT INTO a (id,i,j) VALUES (NULL,1,'1'),(5,1,'1')", &[]),
        ("SELECT id,i,v,d,e,y+0,c,j FROM a ORDER BY id", &["0\t1\t\t0000-00-00\tp\t0\t7.50\t1", "1\t5\tx\t0000-00-00\tp\t2020\t1.00\t1", "2\t0\ty\t2020-01-01\tp\t2020\t1.00\t1", "5\t1\t\t0000-00-00\tp\t0\t7.50\t1"]),
        ("SET sql_mode=DEFAULT", &[]),
        ("INSERT INTO a (id,i,v) VALUES (8,1,NULL),(9,1,'x')", &["ERROR 1048 (23000): Column 'v' cannot be null"]),
        ("INSERT IGNORE INTO a VALUES (9,NULL,'a','2020-01-01',NULL,2020,1,NULL)", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'e' cannot be null", "Warning\t1048\tColumn 'j' cannot be null"]),
        ("SELECT * FROM a WHERE id=9", &["9\t0\ta\t2020-01-01\t\t2020\t1.00\tnull"]),
        ("DROP TABLE a", &[]),
    ])
    .await;
}

/// `INSERT ... SELECT` stores the default, but its ON DUPLICATE KEY UPDATE does not.
#[tokio::test]
async fn insert_select() {
    check(&[
        ("SET sql_mode=''", &[]),
        (
            "CREATE TABLE b (id INT PRIMARY KEY, i INT NOT NULL, v VARCHAR(9) NOT NULL)",
            &[],
        ),
        ("CREATE TABLE b2 (id INT, n INT)", &[]),
        ("INSERT INTO b2 VALUES (1,NULL),(2,7)", &[]),
        ("INSERT INTO b SELECT id,n,n FROM b2", &[]),
        (
            "SHOW WARNINGS",
            &[
                "Warning\t1048\tColumn 'i' cannot be null",
                "Warning\t1048\tColumn 'v' cannot be null",
            ],
        ),
        ("SELECT * FROM b ORDER BY id", &["1\t0\t", "2\t7\t7"]),
        (
            "INSERT INTO b SELECT id,n,'z' FROM b2 ON DUPLICATE KEY UPDATE v=NULL",
            &["ERROR 1048 (23000): Column 'v' cannot be null"],
        ),
        (
            "INSERT INTO b SELECT id,n,'z' FROM b2 ON DUPLICATE KEY UPDATE v=VALUES(v)",
            &[],
        ),
        ("SELECT * FROM b ORDER BY id", &["1\t0\tz", "2\t7\tz"]),
        (
            "INSERT INTO b VALUES (1,1,'a') ON DUPLICATE KEY UPDATE i=NULL",
            &["ERROR 1048 (23000): Column 'i' cannot be null"],
        ),
        (
            "INSERT INTO b VALUES (1,1,'a'),(2,1,'a') ON DUPLICATE KEY UPDATE i=NULL, v=i",
            &[],
        ),
        (
            "SHOW WARNINGS",
            &["Warning\t1048\tColumn 'i' cannot be null"],
        ),
        ("SELECT * FROM b ORDER BY id", &["1\t0\t0", "2\t0\t0"]),
        ("SET sql_mode=DEFAULT", &[]),
        (
            "INSERT INTO b SELECT 3,NULL,'a'",
            &["ERROR 1048 (23000): Column 'i' cannot be null"],
        ),
        ("DROP TABLE b, b2", &[]),
    ])
    .await;
}

/// An UPDATE stores the default at the assignment, for the ones after it to read.
#[tokio::test]
async fn update() {
    check(&[
        ("SET sql_mode=''", &[]),
        ("CREATE TABLE c (id INT PRIMARY KEY, i INT NOT NULL, v VARCHAR(9) NOT NULL, e ENUM('p','q') NOT NULL, k INT NOT NULL, KEY(k))", &[]),
        ("INSERT INTO c VALUES (1,1,'a','p',1),(2,2,'b','q',2)", &[]),
        ("UPDATE c SET i=NULL, v=i, k=i+1, e=NULL", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'e' cannot be null", "Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'e' cannot be null"]),
        ("SELECT * FROM c ORDER BY id", &["1\t0\t0\t\t1", "2\t0\t0\t\t1"]),
        ("UPDATE c SET k=NULL WHERE id=1", &[]),
        ("SELECT id FROM c WHERE k=0", &["1"]),
        ("UPDATE c SET id=NULL WHERE id=2", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'id' cannot be null"]),
        ("SELECT * FROM c ORDER BY id", &["0\t0\t0\t\t1", "1\t0\t0\t\t0"]),
        ("CREATE TABLE c2 (id INT PRIMARY KEY, n INT, m INT NOT NULL)", &[]),
        ("INSERT INTO c2 VALUES (0,NULL,1),(1,NULL,1)", &[]),
        ("UPDATE c JOIN c2 USING (id) SET c.i=c2.n, c2.m=NULL, c.v='j'", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'm' cannot be null", "Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'm' cannot be null"]),
        ("SELECT c.id,i,v,m FROM c JOIN c2 USING (id) ORDER BY id", &["0\t0\tj\t0", "1\t0\tj\t0"]),
        ("SET sql_mode=DEFAULT", &[]),
        ("UPDATE c SET i=NULL", &["ERROR 1048 (23000): Column 'i' cannot be null"]),
        ("UPDATE IGNORE c SET v=NULL, i=4", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'v' cannot be null", "Warning\t1048\tColumn 'v' cannot be null"]),
        ("SELECT * FROM c ORDER BY id", &["0\t4\t\t\t1", "1\t4\t\t\t0"]),
        ("DROP TABLE c, c2", &[]),
    ])
    .await;
}

/// A BEFORE trigger finds the NULL and may replace it, but one it sets itself is an error.
#[tokio::test]
async fn triggers() {
    check(&[
        ("SET sql_mode=''", &[]),
        ("CREATE TABLE t (id INT PRIMARY KEY, i INT NOT NULL, v VARCHAR(9) NOT NULL, w VARCHAR(9))", &[]),
        ("CREATE TRIGGER tb BEFORE INSERT ON t FOR EACH ROW SET NEW.w=IFNULL(NEW.i,'null'), NEW.i=COALESCE(NEW.i,42)", &[]),
        ("INSERT INTO t (id,i,v) VALUES (1,NULL,'a')", &[]),
        ("INSERT INTO t (id,i,v) VALUES (1,NULL,NULL),(2,3,'a')", &["ERROR 1062 (23000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'v' cannot be null", "Error\t1062\tDuplicate entry '1' for key 't.PRIMARY'"]),
        ("INSERT INTO t (id,v) VALUES (3,'c')", &[]),
        ("SHOW WARNINGS", &[]),
        ("SELECT * FROM t ORDER BY id", &["1\t42\ta\tnull", "3\t42\tc\tnull"]),
        ("DROP TRIGGER tb", &[]),
        ("CREATE TRIGGER tb BEFORE INSERT ON t FOR EACH ROW BEGIN IF NEW.id=4 THEN SET NEW.i=NULL; END IF; END", &[]),
        ("INSERT INTO t (id,i,v) VALUES (4,1,'a'),(5,NULL,'b')", &["ERROR 1048 (23000): Column 'i' cannot be null"]),
        ("INSERT IGNORE INTO t (id,i,v) VALUES (5,NULL,'b'),(4,1,'a')", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null", "Warning\t1048\tColumn 'i' cannot be null"]),
        ("CREATE TRIGGER tu BEFORE UPDATE ON t FOR EACH ROW BEGIN IF NEW.id=5 THEN SET NEW.v=NULL; END IF; SET NEW.w=IFNULL(NEW.i,'null'); END", &[]),
        ("UPDATE t SET i=NULL WHERE id<3", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null"]),
        ("UPDATE t SET i=8", &["ERROR 1048 (23000): Column 'v' cannot be null"]),
        ("UPDATE IGNORE t SET i=8 ORDER BY id", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'v' cannot be null"]),
        ("SELECT * FROM t ORDER BY id", &["1\t8\ta\t8", "3\t8\tc\t8", "5\t0\tb\tNULL"]),
        ("DROP TABLE t", &[]),
    ])
    .await;
}

/// A column left out gets the implicit default outside strict mode, and an ENUM its first member in any.
#[tokio::test]
async fn missing_values() {
    check(&[
        ("CREATE TABLE m (id INT PRIMARY KEY, i INT NOT NULL, e ENUM('p','q') NOT NULL, s VARCHAR(5) NOT NULL, g INT AS (i+1) STORED)", &[]),
        ("INSERT INTO m (id) VALUES (1)", &["ERROR 1364 (HY000): Field 'i' doesn't have a default value"]),
        ("INSERT INTO m (id,i,s) VALUES (1,1,'a')", &[]),
        ("INSERT IGNORE INTO m (id) VALUES (2)", &[]),
        ("SHOW WARNINGS", &["Warning\t1364\tField 'i' doesn't have a default value", "Warning\t1364\tField 's' doesn't have a default value"]),
        ("SET sql_mode=''", &[]),
        ("INSERT INTO m (id) VALUES (3)", &[]),
        ("SHOW WARNINGS", &["Warning\t1364\tField 'i' doesn't have a default value", "Warning\t1364\tField 's' doesn't have a default value"]),
        ("INSERT INTO m (id,i,s) VALUES (4,DEFAULT,'x'),(5,NULL,'y')", &[]),
        ("SHOW WARNINGS", &["Warning\t1364\tField 'i' doesn't have a default value", "Warning\t1048\tColumn 'i' cannot be null"]),
        ("SELECT * FROM m ORDER BY id", &["1\t1\tp\ta\t2", "2\t0\tp\t\t1", "3\t0\tp\t\t1", "4\t0\tp\tx\t1", "5\t0\tp\ty\t1"]),
        ("DROP TABLE m", &[]),
    ])
    .await;
}

/// Prepared statements, procedures and transactions follow the session's mode.
#[tokio::test]
async fn prepared_and_programs() {
    check(&[
        ("SET sql_mode=''", &[]),
        ("CREATE TABLE p (id INT PRIMARY KEY, i INT NOT NULL, CHECK (i < 9))", &[]),
        ("PREPARE s FROM 'INSERT INTO p VALUES (?,?),(?,?)'", &[]),
        ("SET @a=1, @b=2, @n=NULL", &[]),
        ("EXECUTE s USING @a,@n,@b,@n", &[]),
        ("SHOW WARNINGS", &["Warning\t1048\tColumn 'i' cannot be null"]),
        ("SELECT * FROM p", &["1\t0", "2\t0"]),
        ("START TRANSACTION", &[]),
        ("UPDATE p SET i=5", &[]),
        ("UPDATE p SET i=NULL WHERE id=1", &[]),
        ("SELECT * FROM p", &["1\t0", "2\t5"]),
        ("ROLLBACK", &[]),
        ("CREATE PROCEDURE pp(x INT) BEGIN INSERT INTO p SELECT x,NULL; UPDATE p SET i=NULL; END", &[]),
        ("CALL pp(5)", &[]),
        ("SET sql_mode=DEFAULT", &[]),
        ("CALL pp(6)", &[]),
        ("SELECT * FROM p", &["1\t0", "2\t0", "5\t0", "6\t0"]),
        ("DROP PROCEDURE pp", &[]),
        ("DROP TABLE p", &[]),
    ])
    .await;
}

//! SQL statements and subqueries in BEFORE triggers, and rows written one at a
//! time around their triggers.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or the error as the mysql
//! client writes it.

use super::stored_program_tests::check;

/// Each row of an INSERT, UPDATE, DELETE, REPLACE and upsert is written, its
/// triggers run around it, before the next: a trigger that reads its own table
/// sees what MySQL's sees.
#[tokio::test]
async fn a_row_sees_the_rows_before_it() {
    check(&[
        ("CREATE TABLE t (id INT AUTO_INCREMENT PRIMARY KEY, a INT, seq INT, u VARCHAR(20))", &[]),
        ("CREATE TABLE log (id INT AUTO_INCREMENT PRIMARY KEY, msg VARCHAR(200))", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN SET NEW.seq = (SELECT COALESCE(MAX(seq),0)+1 FROM t); INSERT INTO log(msg) VALUES (CONCAT('bi a=',NEW.a,' id=',NEW.id,' cnt=',(SELECT COUNT(*) FROM t))); END", &[]),
        ("CREATE TRIGGER t_ai AFTER INSERT ON t FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('ai id=',NEW.id,' cnt=',COUNT(*)) FROM t", &[]),
        ("CREATE TRIGGER t_bu BEFORE UPDATE ON t FOR EACH ROW BEGIN DECLARE s INT; SELECT SUM(a) INTO s FROM t; INSERT INTO log(msg) VALUES (CONCAT('bu id=',OLD.id,' ',OLD.a,'->',NEW.a,' sum=',s)); SET NEW.u = CONCAT('s', s); END", &[]),
        ("CREATE TRIGGER t_au AFTER UPDATE ON t FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('au id=',OLD.id,' sum=',SUM(a)) FROM t", &[]),
        ("CREATE TRIGGER t_bd BEFORE DELETE ON t FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('bd id=',OLD.id,' cnt=',COUNT(*)) FROM t", &[]),
        ("CREATE TRIGGER t_ad AFTER DELETE ON t FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('ad id=',OLD.id,' cnt=',COUNT(*)) FROM t", &[]),
        ("INSERT INTO t(a) VALUES (10),(20),(30)", &[]),
        ("SELECT ROW_COUNT(), LAST_INSERT_ID()", &["3\t1"]),
        ("SELECT id, a, seq FROM t", &["1\t10\t1", "2\t20\t2", "3\t30\t3"]),
        ("SELECT msg FROM log ORDER BY id", &["bi a=10 id=0 cnt=0", "ai id=1 cnt=1", "bi a=20 id=0 cnt=1", "ai id=2 cnt=2", "bi a=30 id=0 cnt=2", "ai id=3 cnt=3"]),
        ("DELETE FROM log", &[]),
        ("INSERT INTO t(a) SELECT a+1 FROM t ORDER BY id", &[]),
        ("SELECT LAST_INSERT_ID()", &["4"]),
        ("SELECT id, a, seq FROM t", &["1\t10\t1", "2\t20\t2", "3\t30\t3", "4\t11\t4", "5\t21\t5", "6\t31\t6"]),
        ("DELETE FROM log", &[]),
        ("UPDATE t SET a=a+1 WHERE id<4", &[]),
        ("SELECT ROW_COUNT()", &["3"]),
        ("SELECT msg FROM log ORDER BY id", &["bu id=1 10->11 sum=123", "au id=1 sum=124", "bu id=2 20->21 sum=124", "au id=2 sum=125", "bu id=3 30->31 sum=125", "au id=3 sum=126"]),
        ("DELETE FROM log", &[]),
        ("UPDATE t SET a=0 ORDER BY id DESC LIMIT 2", &[]),
        ("SELECT msg FROM log ORDER BY id", &["bu id=6 31->0 sum=126", "au id=6 sum=95", "bu id=5 21->0 sum=95", "au id=5 sum=74"]),
        ("DELETE FROM log", &[]),
        ("DELETE FROM t WHERE id IN (1,2,3)", &[]),
        ("SELECT ROW_COUNT()", &["3"]),
        ("SELECT msg FROM log ORDER BY id", &["bd id=1 cnt=6", "ad id=1 cnt=5", "bd id=2 cnt=5", "ad id=2 cnt=4", "bd id=3 cnt=4", "ad id=3 cnt=3"]),
        ("DELETE FROM log", &[]),
        ("REPLACE INTO t(id,a) VALUES (4,400),(100,1)", &[]),
        ("SELECT ROW_COUNT()", &["3"]),
        ("SELECT msg FROM log ORDER BY id", &["bi a=400 id=4 cnt=3", "bd id=4 cnt=3", "ad id=4 cnt=2", "ai id=4 cnt=3", "bi a=1 id=100 cnt=3", "ai id=100 cnt=4"]),
        ("DELETE FROM log", &[]),
        ("INSERT INTO t(id,a) VALUES (4,1),(101,2),(4,3) ON DUPLICATE KEY UPDATE a=a+1", &[]),
        ("SELECT msg FROM log ORDER BY id", &["bi a=1 id=4 cnt=4", "bu id=4 400->401 sum=401", "au id=4 sum=402", "bi a=2 id=101 cnt=4", "ai id=101 cnt=5", "bi a=3 id=4 cnt=5", "bu id=4 401->402 sum=404", "au id=4 sum=405"]),
        ("DELETE FROM log", &[]),
        ("INSERT IGNORE INTO t(id,a) VALUES (4,1),(102,2),(102,3)", &[]),
        ("SELECT msg FROM log ORDER BY id", &["bi a=1 id=4 cnt=5", "bi a=2 id=102 cnt=5", "ai id=102 cnt=6", "bi a=3 id=102 cnt=6"]),
        ("SELECT id, a, seq, u FROM t", &["4\t402\t7\ts404", "5\t0\t5\ts95", "6\t0\t6\ts126", "100\t1\t8\tNULL", "101\t2\t9\tNULL", "102\t2\t10\tNULL"]),
    ])
    .await;
}

/// A statement that fails is undone with what its triggers wrote before, in
/// autocommit and inside a transaction, which goes on.
#[tokio::test]
async fn a_failed_statement_undoes_what_its_triggers_wrote() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT)", &[]),
        ("CREATE TABLE log (id INT AUTO_INCREMENT PRIMARY KEY, msg VARCHAR(200))", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN INSERT INTO log(msg) VALUES (NEW.id); IF NEW.a < 0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'negative'; END IF; END", &[]),
        ("INSERT INTO t VALUES (1,1),(2,2)", &[]),
        ("INSERT INTO t VALUES (3,1),(1,1)", &["ERROR 1062 (23000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("INSERT INTO t VALUES (3,1),(4,-1)", &["ERROR 1644 (45000): negative"]),
        ("SELECT msg FROM log ORDER BY id", &["1", "2"]),
        ("SELECT id FROM t", &["1", "2"]),
        ("START TRANSACTION", &[]),
        ("INSERT INTO t VALUES (5,1)", &[]),
        ("INSERT INTO t VALUES (6,1),(1,1)", &["ERROR 1062 (23000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("SELECT msg FROM log ORDER BY id", &["1", "2", "5"]),
        ("SELECT id FROM t", &["1", "2", "5"]),
        ("ROLLBACK", &[]),
        ("SELECT msg FROM log ORDER BY id", &["1", "2"]),
        ("SELECT id FROM t", &["1", "2"]),
        ("INSERT IGNORE INTO t VALUES (7,1),(8,-1)", &["ERROR 1644 (45000): negative"]),
        ("SELECT id FROM t", &["1", "2"]),
        ("SET autocommit=0", &[]),
        ("INSERT INTO t VALUES (10,1)", &[]),
        ("SAVEPOINT a", &[]),
        ("INSERT INTO t VALUES (11,1)", &[]),
        ("ROLLBACK TO SAVEPOINT a", &[]),
        ("COMMIT", &[]),
        ("SET autocommit=1", &[]),
        ("SELECT msg FROM log ORDER BY id", &["1", "2", "10"]),
        ("SELECT id FROM t", &["1", "2", "10"]),
    ])
    .await;
}

/// 1442: a trigger, or a procedure it calls or a trigger it fires, may read a
/// table a statement around it uses, and not write it.
#[tokio::test]
async fn a_table_in_use_is_not_written() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT)", &[]),
        ("CREATE TABLE u (id INT PRIMARY KEY, a INT)", &[]),
        ("INSERT INTO u VALUES (1,1),(2,2)", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW UPDATE t SET a=1", &[]),
        ("INSERT INTO t VALUES (1,1)", &["ERROR 1442 (HY000): Can't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("SHOW WARNINGS", &["Error\t1442\tCan't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW UPDATE u SET a=a+1 WHERE id=1", &[]),
        ("INSERT INTO t SELECT * FROM u", &["ERROR 1442 (HY000): Can't update table 'u' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("INSERT INTO t VALUES ((SELECT MAX(id) FROM u),1)", &["ERROR 1442 (HY000): Can't update table 'u' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("CREATE VIEW uv AS SELECT id+10 id, a FROM u", &[]),
        ("INSERT INTO t SELECT * FROM uv", &["ERROR 1442 (HY000): Can't update table 'u' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("INSERT INTO t VALUES (5,5)", &[]),
        ("SELECT * FROM u", &["1\t2", "2\t2"]),
        ("CREATE TRIGGER u_bu BEFORE UPDATE ON u FOR EACH ROW INSERT INTO t VALUES (99,99)", &[]),
        ("INSERT INTO t VALUES (6,6)", &["ERROR 1442 (HY000): Can't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("DROP TRIGGER u_bu", &[]),
        ("CREATE TRIGGER u_bu BEFORE UPDATE ON u FOR EACH ROW SET NEW.a = (SELECT COUNT(*) FROM t)", &[]),
        ("INSERT INTO t VALUES (7,7)", &[]),
        ("SELECT * FROM t", &["5\t5", "7\t7"]),
        ("SELECT * FROM u", &["1\t1", "2\t2"]),
        ("CREATE TRIGGER t_au AFTER UPDATE ON t FOR EACH ROW DELETE FROM t WHERE id=1", &[]),
        ("UPDATE t SET a=a+1", &["ERROR 1442 (HY000): Can't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("UPDATE t SET a=a+1 WHERE id=12345", &[]),
        ("DROP TRIGGER t_au", &[]),
        ("CREATE PROCEDURE wt() DELETE FROM t", &[]),
        ("CREATE TRIGGER t_bd BEFORE DELETE ON t FOR EACH ROW CALL wt()", &[]),
        ("DELETE FROM t WHERE id=5", &["ERROR 1442 (HY000): Can't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("SELECT * FROM t", &["5\t5", "7\t7"]),
    ])
    .await;
}

/// SELECT INTO, cursors, handlers, CALL with OUT to a local and to NEW, user
/// variables, temporary tables; and what MySQL refuses in a procedure called.
#[tokio::test]
async fn what_a_before_trigger_may_run() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(40))", &[]),
        ("CREATE TABLE u (id INT PRIMARY KEY, a INT)", &[]),
        ("INSERT INTO u VALUES (1,1),(2,2)", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN DECLARE d INT DEFAULT 0; DECLARE v INT; DECLARE r VARCHAR(40) DEFAULT ''; DECLARE c CURSOR FOR SELECT a FROM u ORDER BY id; DECLARE CONTINUE HANDLER FOR NOT FOUND SET d=1; OPEN c; l: LOOP FETCH c INTO v; IF d THEN LEAVE l; END IF; SET r=CONCAT(r,v,','); END LOOP; CLOSE c; SELECT SUM(a) INTO @sum FROM u; SET NEW.s=r; END", &[]),
        ("INSERT INTO t VALUES (1,1,NULL)", &[]),
        ("SELECT * FROM t", &["1\t1\t1,2,"]),
        ("SELECT @sum", &["3"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN DECLARE CONTINUE HANDLER FOR 1062 SET NEW.a = -1; INSERT INTO u VALUES (NEW.id,1); END", &[]),
        ("INSERT INTO t VALUES (30,1,NULL),(2,2,NULL)", &[]),
        ("SHOW WARNINGS", &[]),
        ("SELECT id, a FROM t", &["1\t1", "2\t-1", "30\t1"]),
        ("SELECT * FROM u", &["1\t1", "2\t2", "30\t1"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE PROCEDURE p(IN x INT, OUT y INT) SELECT SUM(a)+x INTO y FROM u", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN DECLARE v INT; CALL p(NEW.id, v); CALL p(1000, NEW.a); SET NEW.s=v; END", &[]),
        ("INSERT INTO t VALUES (41,1,NULL)", &[]),
        ("SELECT * FROM t WHERE id=41", &["41\t1004\t45"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TEMPORARY TABLE tt (a INT)", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW INSERT INTO tt VALUES (NEW.id)", &[]),
        ("INSERT INTO t(id) VALUES (50),(51)", &[]),
        ("SELECT * FROM tt", &["50", "51"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW SET NEW.a = (SELECT a FROM u)", &[]),
        ("INSERT INTO t(id) VALUES (60)", &["ERROR 1242 (21000): Subquery returns more than 1 row"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW CALL q()", &[]),
        ("CREATE PROCEDURE q() TRUNCATE TABLE u", &[]),
        ("INSERT INTO t(id) VALUES (61)", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("DROP PROCEDURE q", &[]),
        ("CREATE PROCEDURE q() COMMIT", &[]),
        ("INSERT INTO t(id) VALUES (61)", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("DROP PROCEDURE q", &[]),
        ("CREATE PROCEDURE q() SELECT 1", &[]),
        ("INSERT INTO t(id) VALUES (61)", &["ERROR 1415 (0A000): Not allowed to return a result set from a trigger"]),
        ("DROP PROCEDURE q", &[]),
        ("INSERT INTO t(id) VALUES (61)", &["ERROR 1305 (42000): PROCEDURE elyra.q does not exist"]),
        ("SELECT COUNT(*) FROM t WHERE id>=60", &["0"]),
    ])
    .await;
}

/// `NEW.id` is 0 for a row that is to have its next id, which it takes when no
/// trigger gave it one; `LAST_INSERT_ID()` is the statement's own again after
/// its triggers.
#[tokio::test]
async fn ids_and_counts_around_triggers() {
    check(&[
        ("CREATE TABLE t (id INT AUTO_INCREMENT PRIMARY KEY, a INT, m VARCHAR(100))", &[]),
        ("CREATE TABLE log (id INT AUTO_INCREMENT PRIMARY KEY, msg VARCHAR(200))", &[]),
        ("CREATE TABLE l2 (id INT AUTO_INCREMENT PRIMARY KEY, msg VARCHAR(200))", &[]),
        ("INSERT INTO log(msg) VALUES ('x'),('y')", &[]),
        ("INSERT INTO t(a) VALUES (1)", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN DECLARE v VARCHAR(100) DEFAULT CONCAT('id=',NEW.id,' l0=',LAST_INSERT_ID()); INSERT INTO log(msg) VALUES ('p'); SET v = CONCAT(v,' l1=',LAST_INSERT_ID()); INSERT INTO l2(msg) VALUES ('q'),('r'); SET v = CONCAT(v,' l2=',LAST_INSERT_ID(),' rc=',ROW_COUNT()); SET NEW.m = v; END", &[]),
        ("INSERT INTO t(a) VALUES (2),(3)", &[]),
        ("SELECT LAST_INSERT_ID(), ROW_COUNT()", &["2\t2"]),
        ("INSERT INTO t(id,a) VALUES (NULL,4),(0,5)", &[]),
        ("SELECT LAST_INSERT_ID(), ROW_COUNT()", &["4\t2"]),
        ("INSERT INTO t(id,a) VALUES (50,4)", &[]),
        ("SELECT LAST_INSERT_ID(), ROW_COUNT()", &["4\t1"]),
        ("SELECT * FROM t", &["1\t1\tNULL", "2\t2\tid=0 l0=1 l1=3 l2=1 rc=2", "3\t3\tid=0 l0=1 l1=4 l2=3 rc=2", "4\t4\tid=0 l0=2 l1=5 l2=5 rc=2", "5\t5\tid=0 l0=2 l1=6 l2=7 rc=2", "50\t4\tid=50 l0=4 l1=7 l2=9 rc=2"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW SET NEW.id=NEW.a", &[]),
        ("INSERT INTO t(a) VALUES (70),(71)", &[]),
        ("INSERT INTO t(a) VALUES (0)", &[]),
        ("SELECT LAST_INSERT_ID()", &["72"]),
        ("SELECT id, a FROM t WHERE id>=70", &["70\t70", "71\t71", "72\t0"]),
        ("DROP TRIGGER t_bi", &[]),
        ("CREATE TRIGGER t_ai AFTER INSERT ON t FOR EACH ROW INSERT INTO log(msg) VALUES (NEW.id)", &[]),
        ("INSERT INTO t(a) VALUES (9)", &[]),
        ("SELECT LAST_INSERT_ID(), ROW_COUNT()", &["73\t1"]),
    ])
    .await;
}

/// Generated columns follow what a BEFORE trigger sets; a warning in a trigger's
/// query is an error when the statement and the trigger are both strict.
#[tokio::test]
async fn generated_columns_and_strictness() {
    check(&[
        (
            "CREATE TABLE g (id INT PRIMARY KEY, a INT, b INT AS (a*2) STORED)",
            &[],
        ),
        (
            "CREATE TRIGGER g_bi BEFORE INSERT ON g FOR EACH ROW SET NEW.a=NEW.a+1",
            &[],
        ),
        (
            "CREATE TRIGGER g_bu BEFORE UPDATE ON g FOR EACH ROW SET NEW.a=NEW.a+100",
            &[],
        ),
        ("INSERT INTO g(id,a) VALUES (1,1),(2,2)", &[]),
        ("SELECT * FROM g", &["1\t2\t4", "2\t3\t6"]),
        ("UPDATE g SET a=a+1", &[]),
        ("SELECT * FROM g", &["1\t103\t206", "2\t104\t208"]),
        (
            "INSERT INTO g(id,a) VALUES (1,5) ON DUPLICATE KEY UPDATE a=7",
            &[],
        ),
        ("SELECT * FROM g", &["1\t107\t214", "2\t104\t208"]),
        ("CREATE TABLE t (id INT PRIMARY KEY, a VARCHAR(10))", &[]),
        ("SET sql_mode=''", &[]),
        (
            "CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW SET NEW.a=(SELECT 'x'+0)",
            &[],
        ),
        ("SET sql_mode=DEFAULT", &[]),
        ("INSERT INTO t(id) VALUES (1)", &[]),
        ("SHOW WARNINGS", &[]),
        ("SELECT * FROM t", &["1\t0"]),
        ("DROP TRIGGER t_bi", &[]),
        (
            "CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW SET NEW.a=(SELECT 'x'+0)",
            &[],
        ),
        (
            "INSERT INTO t(id) VALUES (2)",
            &["ERROR 1292 (22007): Truncated incorrect DOUBLE value: 'x'"],
        ),
        ("SELECT * FROM t", &["1\t0"]),
    ])
    .await;
}

/// A trigger may insert the parent its row needs; cascades fire no triggers, and
/// the rows they delete are not the statement's; and the triggers of a
/// multi-table UPDATE and DELETE.
#[tokio::test]
async fn foreign_keys_and_several_tables() {
    check(&[
        ("CREATE TABLE log (id INT AUTO_INCREMENT PRIMARY KEY, msg VARCHAR(200))", &[]),
        ("CREATE TABLE p (id INT PRIMARY KEY, n INT)", &[]),
        ("CREATE TABLE c (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES p(id) ON DELETE CASCADE)", &[]),
        ("CREATE TRIGGER c_bi BEFORE INSERT ON c FOR EACH ROW INSERT INTO p VALUES (NEW.pid, 0)", &[]),
        ("CREATE TRIGGER c_bd BEFORE DELETE ON c FOR EACH ROW INSERT INTO log(msg) VALUES ('c')", &[]),
        ("CREATE TRIGGER p_ad AFTER DELETE ON p FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('p ',OLD.id,' c=',COUNT(*)) FROM c", &[]),
        ("INSERT INTO c VALUES (20,50),(21,51)", &[]),
        ("DELETE FROM p", &[]),
        ("SELECT msg FROM log ORDER BY id", &["p 50 c=1", "p 51 c=0"]),
        ("SELECT COUNT(*) FROM c", &["0"]),
        ("DELETE FROM log", &[]),
        ("CREATE TABLE s (id INT PRIMARY KEY, up INT, depth INT, FOREIGN KEY (up) REFERENCES s(id) ON DELETE CASCADE)", &[]),
        ("CREATE TRIGGER s_bi BEFORE INSERT ON s FOR EACH ROW SET NEW.depth=COALESCE((SELECT depth+1 FROM s WHERE id=NEW.up),0)", &[]),
        ("INSERT INTO s(id,up) VALUES (1,NULL),(2,1),(3,2),(4,3),(5,NULL)", &[]),
        ("SELECT * FROM s", &["1\tNULL\t0", "2\t1\t1", "3\t2\t2", "4\t3\t3", "5\tNULL\t0"]),
        ("CREATE TRIGGER s_bd BEFORE DELETE ON s FOR EACH ROW INSERT INTO log(msg) VALUES (OLD.id)", &[]),
        ("DELETE FROM s", &[]),
        ("SELECT ROW_COUNT()", &["2"]),
        ("SELECT msg FROM log ORDER BY id", &["1", "5"]),
        ("DELETE FROM log", &[]),
        ("CREATE TABLE m1 (id INT PRIMARY KEY, a INT)", &[]),
        ("CREATE TABLE m2 (id INT PRIMARY KEY, a INT)", &[]),
        ("INSERT INTO m1 VALUES (1,1),(2,2),(3,3)", &[]),
        ("INSERT INTO m2 VALUES (1,10),(2,20),(3,30)", &[]),
        ("CREATE TRIGGER m1_bu BEFORE UPDATE ON m1 FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('m1 ',OLD.id,' ',OLD.a,'>',NEW.a,' s=',SUM(a)) FROM m1", &[]),
        ("CREATE TRIGGER m1_bd BEFORE DELETE ON m1 FOR EACH ROW INSERT INTO log(msg) SELECT CONCAT('m1d ',OLD.id,' s=',SUM(a)) FROM m1", &[]),
        ("UPDATE m1 JOIN m2 USING (id) SET m1.a=m2.a, m2.a=0 WHERE m1.id>1", &[]),
        ("SELECT ROW_COUNT()", &["4"]),
        ("SELECT msg FROM log ORDER BY id", &["m1 2 2>20 s=6", "m1 3 3>30 s=24"]),
        ("DELETE FROM log", &[]),
        ("DELETE m1,m2 FROM m1 JOIN m2 USING (id) WHERE m1.id<3", &[]),
        ("SELECT ROW_COUNT()", &["4"]),
        ("SELECT msg FROM log ORDER BY id", &["m1d 1 s=51", "m1d 2 s=50"]),
        ("SELECT * FROM m1", &["3\t30"]),
        ("SELECT * FROM m2", &["3\t0"]),
    ])
    .await;
}

//! Stored functions: `CREATE FUNCTION`, and calls of one wherever an
//! expression may stand.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or the error as the mysql
//! client writes it.

use super::stored_program_tests::check;

/// In every clause of a query, under aggregates and windows, in subqueries,
/// CTEs and views.
#[tokio::test]
async fn a_call_stands_wherever_an_expression_may() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("INSERT INTO t VALUES (1,5,'x'),(2,3,'y'),(3,NULL,'x'),(4,8,NULL)", &[]),
        ("CREATE FUNCTION dbl(a INT) RETURNS INT DETERMINISTIC RETURN a*2", &[]),
        ("SELECT dbl(dbl(a)), dbl(NULL) FROM t", &["20\tNULL", "12\tNULL", "NULL\tNULL", "32\tNULL"]),
        ("SELECT SUM(dbl(a)), MAX(dbl(a)), COUNT(dbl(a)), GROUP_CONCAT(dbl(a) ORDER BY dbl(id) DESC) FROM t", &["32\t16\t3\t16,6,10"]),
        ("SELECT dbl(SUM(a)), dbl(COUNT(*))+1 FROM t", &["32\t9"]),
        ("SELECT s, dbl(SUM(a)) d FROM t GROUP BY s HAVING dbl(SUM(a))>8 ORDER BY dbl(SUM(a))", &["x\t10", "NULL\t16"]),
        ("SELECT dbl(a) k, COUNT(*) FROM t GROUP BY dbl(a) ORDER BY k DESC", &["16\t1", "10\t1", "6\t1", "NULL\t1"]),
        ("SELECT DISTINCT dbl(CHAR_LENGTH(s)) FROM t", &["2", "NULL"]),
        ("SELECT id, SUM(dbl(a)) OVER (ORDER BY id), dbl(ROW_NUMBER() OVER (ORDER BY id DESC)) FROM t ORDER BY id", &["1\t10\t8", "2\t16\t6", "3\t16\t4", "4\t32\t2"]),
        ("SELECT x.id, y.id FROM t x LEFT JOIN t y ON dbl(x.id)=y.id AND dbl(y.a)>6 ORDER BY x.id", &["1\tNULL", "2\t4", "3\tNULL", "4\tNULL"]),
        ("SELECT id FROM t WHERE id IN (dbl(1),dbl(2)) AND EXISTS (SELECT 1 FROM t u WHERE dbl(u.id)>dbl(t.id))", &["2"]),
        ("WITH c AS (SELECT dbl(id) x FROM t) SELECT SUM(x), dbl(MAX(x)) FROM c", &["20\t16"]),
        ("WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT dbl(n) FROM r WHERE n<50) SELECT GROUP_CONCAT(n) FROM r", &["1,2,4,8,16,32,64"]),
        ("SELECT dbl(1) UNION SELECT dbl(2) UNION ALL SELECT dbl(1)", &["2", "4", "2"]),
        ("SELECT * FROM (SELECT id, dbl(a) d FROM t) q WHERE d>6 ORDER BY dbl(d) DESC", &["4\t16", "1\t10"]),
        ("SELECT CASE dbl(id) WHEN 2 THEN 'two' WHEN dbl(2) THEN 'four' ELSE dbl(7) END FROM t", &["two", "four", "14", "14"]),
        ("SELECT id FROM t ORDER BY dbl(a) DESC, dbl(id) LIMIT 2", &["4", "1"]),
        ("CREATE VIEW v AS SELECT id, dbl(a) d FROM t", &[]),
        ("SELECT * FROM v WHERE d>6 ORDER BY dbl(d)", &["1\t10", "4\t16"]),
        ("SELECT DATA_TYPE FROM information_schema.COLUMNS WHERE TABLE_NAME='v' AND COLUMN_NAME='d' AND TABLE_SCHEMA=DATABASE()", &["int"]),
        ("INSERT INTO t VALUES (dbl(5), dbl(3), dbl(1)) ON DUPLICATE KEY UPDATE a=dbl(a)", &[]),
        ("INSERT INTO t VALUES (dbl(5), 0, NULL) ON DUPLICATE KEY UPDATE a=dbl(a)", &[]),
        ("UPDATE t SET a=dbl(a) WHERE dbl(id)=2", &[]),
        ("DELETE FROM t WHERE dbl(id)=4", &[]),
        ("SELECT * FROM t ORDER BY id", &["1\t10\tx", "3\tNULL\tx", "4\t8\tNULL", "10\t12\t2"]),
        ("SET @a=dbl(4)+1, @b=(SELECT dbl(MAX(id)) FROM t)", &[]),
        ("SELECT @a, @b", &["9\t20"]),
        ("DO dbl(1), 2", &[]),
        ("SELECT ROW_COUNT()", &["0"]),
        ("PREPARE p FROM 'SELECT id, dbl(id+?) FROM t WHERE dbl(id)<?'", &[]),
        ("SET @x=1, @y=7", &[]),
        ("EXECUTE p USING @x, @y", &["1\t4", "3\t8"]),
        ("SELECT id, dbl(s) FROM t GROUP BY id", &["ERROR 1366 (HY000): Incorrect integer value: 'x' for column 'a' at row 1"]),
        ("SELECT s, dbl(id) FROM t GROUP BY s", &["ERROR 1055 (42000): Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by"]),
    ])
    .await;
}

/// A call is evaluated once for each row that needs its value, and not in a
/// branch that is not taken.
#[tokio::test]
async fn a_call_runs_for_each_row_that_needs_it() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("INSERT INTO t VALUES (1,5,'x'),(2,3,'y'),(3,NULL,'x'),(4,8,NULL)", &[]),
        ("CREATE TABLE lg (id INT AUTO_INCREMENT PRIMARY KEY, m VARCHAR(50))", &[]),
        ("CREATE FUNCTION wl(x VARCHAR(50)) RETURNS INT READS SQL DATA BEGIN INSERT INTO lg(m) VALUES (x); RETURN 1; END", &[]),
        ("CREATE FUNCTION seq() RETURNS INT NO SQL BEGIN SET @s=COALESCE(@s,0)+1; RETURN @s; END", &[]),
        ("SELECT seq()", &["1"]),
        ("SELECT id, seq() FROM t", &["1\t2", "2\t3", "3\t4", "4\t5"]),
        ("SELECT @s", &["5"]),
        ("SELECT wl('a') FROM t LIMIT 2", &["1", "1"]),
        ("SELECT COUNT(*), GROUP_CONCAT(m ORDER BY id) FROM lg", &["2\ta,a"]),
        ("SELECT IF(0,wl('no'),2), COALESCE(1,wl('no')), CASE WHEN 1 THEN 3 ELSE wl('no') END, 0 AND wl('no'), 1 OR wl('no')", &["2\t1\t3\t0\t1"]),
        ("SELECT COUNT(*), GROUP_CONCAT(m ORDER BY id) FROM lg", &["2\ta,a"]),
        ("SELECT id FROM t WHERE id=99 AND wl('no')=1", &[]),
        ("SELECT COUNT(*), GROUP_CONCAT(m ORDER BY id) FROM lg", &["2\ta,a"]),
    ])
    .await;
}

/// A statement that fails is undone with what the functions it called wrote,
/// in a transaction too, which goes on.
#[tokio::test]
async fn a_statement_is_one_unit_with_what_its_functions_write() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("CREATE TABLE lg (id INT AUTO_INCREMENT PRIMARY KEY, m VARCHAR(50))", &[]),
        ("CREATE FUNCTION w(a INT) RETURNS INT READS SQL DATA BEGIN INSERT INTO lg(m) VALUES (CONCAT('w',a)); IF a<0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='negative', MYSQL_ERRNO=5001; END IF; RETURN a; END", &[]),
        ("INSERT INTO t(id,a) VALUES (1,w(1)),(2,w(-1)),(3,w(2))", &["ERROR 5001 (45000): negative"]),
        ("SHOW WARNINGS", &["Error\t5001\tnegative"]),
        ("SELECT COUNT(*), GROUP_CONCAT(m ORDER BY id) FROM lg", &["0\tNULL"]),
        ("SELECT COUNT(*) FROM t", &["0"]),
        ("START TRANSACTION", &[]),
        ("INSERT INTO lg(m) VALUES ('keep')", &[]),
        ("INSERT INTO t(id,a) VALUES (1,w(1)),(2,w(-1))", &["ERROR 5001 (45000): negative"]),
        ("SELECT w(7)", &["7"]),
        ("SELECT GROUP_CONCAT(m) FROM lg", &["keep,w7"]),
        ("SAVEPOINT s", &[]),
        ("SELECT w(8)", &["8"]),
        ("ROLLBACK TO SAVEPOINT s", &[]),
        ("COMMIT", &[]),
        ("SELECT GROUP_CONCAT(m) FROM lg", &["keep,w7"]),
        ("SET autocommit=0", &[]),
        ("SELECT w(9)", &["9"]),
        ("ROLLBACK", &[]),
        ("SET autocommit=1", &[]),
        ("SELECT GROUP_CONCAT(m) FROM lg", &["keep,w7"]),
        ("DELETE FROM lg", &[]),
        ("SELECT w(5), LAST_INSERT_ID()", &["5\t3"]),
        ("SELECT LAST_INSERT_ID()", &["3"]),
        ("START TRANSACTION READ ONLY", &[]),
        ("SELECT w(1)", &["ERROR 1792 (25006): Cannot execute statement in a READ ONLY transaction."]),
        ("COMMIT", &[]),
        ("SELECT COUNT(*) FROM lg", &["1"]),
    ])
    .await;
}

/// 1442 for a table the statement that calls uses, which it may read; 1424 for a
/// function that calls itself, also through another.
#[tokio::test]
async fn a_function_may_not_write_a_table_in_use() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("INSERT INTO t VALUES (1,5,'x'),(2,3,'y'),(3,NULL,'x'),(4,8,NULL)", &[]),
        ("CREATE TABLE lg (id INT AUTO_INCREMENT PRIMARY KEY, m VARCHAR(50))", &[]),
        ("CREATE FUNCTION wl(x VARCHAR(50)) RETURNS INT READS SQL DATA BEGIN INSERT INTO lg(m) VALUES (x); RETURN 1; END", &[]),
        ("CREATE FUNCTION tcnt() RETURNS INT READS SQL DATA RETURN (SELECT COUNT(*) FROM t)", &[]),
        ("CREATE FUNCTION upd(i INT) RETURNS INT READS SQL DATA BEGIN UPDATE t SET a=a+1 WHERE id=i; RETURN ROW_COUNT(); END", &[]),
        ("SELECT upd(1)", &["1"]),
        ("SELECT upd(id) FROM t", &["ERROR 1442 (HY000): Can't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("INSERT INTO t VALUES (9,upd(1),NULL)", &["ERROR 1442 (HY000): Can't update table 't' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("SELECT wl('x') FROM lg", &[]),
        ("INSERT INTO lg(m) VALUES (wl('x'))", &["ERROR 1442 (HY000): Can't update table 'lg' in stored function/trigger because it is already used by statement which invoked this stored function/trigger."]),
        ("INSERT INTO t VALUES (10,tcnt(),NULL)", &[]),
        ("UPDATE t SET a=tcnt() WHERE id=1", &[]),
        ("SELECT id, a FROM t ORDER BY id", &["1\t5", "2\t3", "3\tNULL", "4\t8", "10\t4"]),
        ("CREATE FUNCTION fac(n INT) RETURNS INT DETERMINISTIC BEGIN IF n<2 THEN RETURN 1; END IF; RETURN n*fac(n-1); END", &[]),
        ("SELECT fac(1)", &["1"]),
        ("SELECT fac(3)", &["ERROR 1424 (HY000): Recursive stored functions and triggers are not allowed."]),
        ("CREATE FUNCTION g2(n INT) RETURNS INT DETERMINISTIC RETURN h2(n)", &[]),
        ("CREATE FUNCTION h2(n INT) RETURNS INT DETERMINISTIC RETURN g2(n)", &[]),
        ("SELECT g2(1)", &["ERROR 1424 (HY000): Recursive stored functions and triggers are not allowed."]),
    ])
    .await;
}

/// To the declared types: an error in strict mode, cut with a warning without.
#[tokio::test]
async fn arguments_and_results_are_converted() {
    check(&[
        ("CREATE FUNCTION ri(a INT) RETURNS INT DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rt(a INT) RETURNS TINYINT DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rv(a VARCHAR(9)) RETURNS VARCHAR(3) DETERMINISTIC RETURN CONCAT(a,'')", &[]),
        ("CREATE FUNCTION rs(a VARCHAR(20)) RETURNS INT DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rd(a VARCHAR(20)) RETURNS DECIMAL(5,2) DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rdt(a VARCHAR(30)) RETURNS DATETIME DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION re(a INT) RETURNS ENUM('x','y') DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rc() RETURNS CHAR(5) DETERMINISTIC RETURN 'ab  '", &[]),
        ("CREATE FUNCTION ru(a INT) RETURNS INT UNSIGNED DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rj(a VARCHAR(20)) RETURNS JSON DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION ry(a VARCHAR(9)) RETURNS BINARY(4) DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION rb(a VARCHAR(9) CHARSET utf8mb4 COLLATE utf8mb4_bin) RETURNS VARCHAR(9) CHARSET utf8mb4 COLLATE utf8mb4_bin DETERMINISTIC RETURN a", &[]),
        ("SELECT ri('5'), ri(2.6), ri(NULL)", &["5\t3\tNULL"]),
        ("SELECT ri('abc')", &["ERROR 1366 (HY000): Incorrect integer value: 'abc' for column 'a' at row 1"]),
        ("SELECT rt(300)", &["ERROR 1264 (22003): Out of range value for column 'rt(300)' at row 1"]),
        ("SELECT rt(300) AS n", &["ERROR 1264 (22003): Out of range value for column 'n' at row 1"]),
        ("SELECT rv('abc')", &["abc"]),
        ("SELECT rv('abcd')", &["ERROR 1406 (22001): Data too long for column 'rv('abcd')' at row 1"]),
        ("SELECT rs('12abc')", &["ERROR 1265 (01000): Data truncated for column 'rs('12abc')' at row 1"]),
        ("SELECT rs('abc')", &["ERROR 1366 (HY000): Incorrect integer value: 'abc' for column 'rs('abc')' at row 1"]),
        ("SELECT rd('1.005'), rd('7')", &["1.01\t7.00"]),
        ("SELECT rd('1234.5')", &["ERROR 1264 (22003): Out of range value for column 'rd('1234.5')' at row 1"]),
        ("SELECT rdt('2024-01-02 03:04:05.6'), rdt('2024-01-02')", &["2024-01-02 03:04:06\t2024-01-02 00:00:00"]),
        ("SELECT rdt('nope')", &["ERROR 1292 (22007): Incorrect datetime value: 'nope' for column 'rdt('nope')' at row 1"]),
        ("SELECT re(2)", &["y"]),
        ("SELECT re(3)", &["ERROR 1265 (01000): Data truncated for column 're(3)' at row 1"]),
        ("SELECT CONCAT('[',rc(),']')", &["[ab]"]),
        ("SELECT ru(-1)", &["ERROR 1264 (22003): Out of range value for column 'ru(-1)' at row 1"]),
        ("SELECT rj('{\"b\":1, \"a\":2}')", &["{\"a\": 2, \"b\": 1}"]),
        ("SELECT HEX(ry('ab'))", &["61620000"]),
        ("SELECT rb('a')='A', COLLATION(rb('a')), COERCIBILITY(rb('a')), COLLATION(rv('a')), COERCIBILITY(ri(1))", &["0\tutf8mb4_bin\t4\tutf8mb4_0900_ai_ci\t4"]),
        ("SET sql_mode=''", &[]),
        ("SELECT rt(300)", &["ERROR 1264 (22003): Out of range value for column 'rt(300)' at row 1"]),
        ("SHOW WARNINGS", &["Error\t1264\tOut of range value for column 'rt(300)' at row 1"]),
        ("CREATE FUNCTION lt(a INT) RETURNS TINYINT DETERMINISTIC RETURN a", &[]),
        ("CREATE FUNCTION ls(a VARCHAR(3)) RETURNS INT DETERMINISTIC RETURN a", &[]),
        ("SELECT lt(300)", &["127"]),
        ("SHOW WARNINGS", &["Warning\t1264\tOut of range value for column 'lt(300)' at row 1"]),
        ("SELECT ls('12abc')", &["12"]),
        ("SHOW WARNINGS", &["Warning\t1265\tData truncated for column 'a' at row 1", "Warning\t1265\tData truncated for column 'ls('12abc')' at row 1"]),
    ])
    .await;
}

/// What the body may do and how it ends.
#[tokio::test]
async fn a_functions_body() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("INSERT INTO t VALUES (1,5,'x'),(2,3,'y'),(3,NULL,'x'),(4,8,NULL)", &[]),
        ("CREATE TABLE lg (id INT AUTO_INCREMENT PRIMARY KEY, m VARCHAR(50))", &[]),
        ("CREATE FUNCTION wl(x VARCHAR(50)) RETURNS INT READS SQL DATA BEGIN INSERT INTO lg(m) VALUES (x); RETURN 1; END", &[]),
        ("CREATE FUNCTION hnd(x INT) RETURNS VARCHAR(20) NO SQL BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RETURN 'err'; IF x=1 THEN SIGNAL SQLSTATE '45000'; END IF; RETURN 'ok'; END", &[]),
        ("CREATE FUNCTION loopf(n INT) RETURNS INT NO SQL BEGIN DECLARE i,t INT DEFAULT 0; l: REPEAT SET i=i+1; IF i%2 THEN ITERATE l; END IF; SET t=t+i; UNTIL i>=n END REPEAT; RETURN t; END", &[]),
        ("CREATE FUNCTION cur() RETURNS VARCHAR(100) READS SQL DATA BEGIN DECLARE d INT DEFAULT 0; DECLARE x VARCHAR(20); DECLARE r VARCHAR(100) DEFAULT ''; DECLARE c CURSOR FOR SELECT s FROM t WHERE s IS NOT NULL ORDER BY id; DECLARE CONTINUE HANDLER FOR NOT FOUND SET d=1; OPEN c; l: LOOP FETCH c INTO x; IF d THEN LEAVE l; END IF; SET r=CONCAT(r,x); END LOOP; CLOSE c; RETURN r; END", &[]),
        ("CREATE FUNCTION nor(x INT) RETURNS INT NO SQL BEGIN IF x THEN RETURN 1; END IF; END", &[]),
        ("SELECT hnd(1), hnd(2), loopf(10), cur(), nor(1)", &["err\tok\t30\txyx\t1"]),
        ("SELECT nor(0)", &["ERROR 1321 (2F005): FUNCTION nor ended without RETURN"]),
        ("CREATE PROCEDURE pw(OUT o INT) BEGIN INSERT INTO lg(m) VALUES ('pw'); SET o=9; END", &[]),
        ("CREATE PROCEDURE pc() BEGIN COMMIT; END", &[]),
        ("CREATE PROCEDURE pr() BEGIN SELECT 5; END", &[]),
        ("CREATE FUNCTION d1() RETURNS INT NO SQL BEGIN CALL pc(); RETURN 1; END", &[]),
        ("CREATE FUNCTION d2() RETURNS INT NO SQL BEGIN CALL pr(); RETURN 1; END", &[]),
        ("CREATE FUNCTION d3() RETURNS INT NO SQL BEGIN DECLARE x INT; CALL pw(x); RETURN x; END", &[]),
        ("SELECT d1()", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("SELECT d2()", &["ERROR 1415 (0A000): Not allowed to return a result set from a function"]),
        ("SELECT d3()", &["9"]),
        ("SELECT COUNT(*), GROUP_CONCAT(m ORDER BY id) FROM lg", &["1\tpw"]),
        ("CREATE FUNCTION tmpf() RETURNS INT NO SQL BEGIN CREATE TEMPORARY TABLE IF NOT EXISTS tq(a INT); INSERT INTO tq VALUES (1),(2); RETURN (SELECT COUNT(*) FROM tq); END", &[]),
        ("SELECT tmpf()", &["2"]),
        ("SELECT COUNT(*) FROM tq", &["2"]),
        ("CREATE FUNCTION b1() RETURNS INT NO SQL RETURN nosuchfn(1)", &[]),
        ("SELECT b1()", &["ERROR 1305 (42000): FUNCTION elyra.nosuchfn does not exist"]),
        ("CREATE FUNCTION b2() RETURNS INT NO SQL RETURN (SELECT id FROM t)", &[]),
        ("SELECT b2()", &["ERROR 1242 (21000): Subquery returns more than 1 row"]),
    ])
    .await;
}

/// What MySQL refuses when the function is created.
#[tokio::test]
async fn create_function_checks_the_body() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("CREATE FUNCTION dbl(a INT) RETURNS INT DETERMINISTIC RETURN a*2", &[]),
        ("CREATE FUNCTION DBL() RETURNS INT NO SQL RETURN 1", &["ERROR 1304 (42000): FUNCTION DBL already exists"]),
        ("CREATE FUNCTION IF NOT EXISTS dbl() RETURNS INT NO SQL RETURN 1", &[]),
        ("SHOW WARNINGS", &["Note\t1304\tFUNCTION dbl already exists"]),
        ("CREATE FUNCTION c() RETURNS INT NO SQL BEGIN START TRANSACTION; RETURN 1; END", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("CREATE FUNCTION c() RETURNS INT NO SQL BEGIN CREATE TABLE zz(a INT); RETURN 1; END", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("CREATE FUNCTION c() RETURNS INT NO SQL BEGIN SELECT 1; RETURN 1; END", &["ERROR 1415 (0A000): Not allowed to return a result set from a function"]),
        ("CREATE FUNCTION c() RETURNS INT NO SQL BEGIN PREPARE s FROM 'SELECT 1'; RETURN 1; END", &["ERROR 1336 (0A000): Dynamic SQL is not allowed in stored function or trigger"]),
        ("CREATE FUNCTION c() RETURNS INT NO SQL BEGIN SET autocommit=1; RETURN 1; END", &["ERROR 1445 (HY000): Not allowed to set autocommit from a stored function or trigger"]),
        ("CREATE FUNCTION c() RETURNS INT NO SQL BEGIN DECLARE x INT; END", &["ERROR 1320 (42000): No RETURN found in FUNCTION elyra.c"]),
        ("CREATE FUNCTION c(a INT, A INT) RETURNS INT NO SQL RETURN 1", &["ERROR 1330 (42000): Duplicate parameter: A"]),
        ("CREATE PROCEDURE c() RETURN 1", &["ERROR 1313 (42000): RETURN is only allowed in a FUNCTION"]),
        ("CREATE TRIGGER c BEFORE INSERT ON t FOR EACH ROW RETURN 1", &["ERROR 1313 (42000): RETURN is only allowed in a FUNCTION"]),
        ("SELECT dbl()", &["ERROR 1318 (42000): Incorrect number of arguments for FUNCTION elyra.dbl; expected 1, got 0"]),
        ("SELECT dbl(1,2)", &["ERROR 1318 (42000): Incorrect number of arguments for FUNCTION elyra.dbl; expected 1, got 2"]),
        ("PREPARE p FROM 'SELECT dbl()'", &["ERROR 1318 (42000): Incorrect number of arguments for FUNCTION elyra.dbl; expected 1, got 0"]),
        ("CREATE TABLE g (a INT, b INT AS (dbl(a)))", &["ERROR 3763 (HY000): Expression of generated column 'b' contains a disallowed function: `dbl`."]),
        ("CREATE TABLE g (a INT DEFAULT (dbl(1)))", &["ERROR 3770 (HY000): Default value expression of column 'a' contains a disallowed function: `dbl`."]),
        ("CREATE TABLE g (a INT, CHECK (dbl(a)>1))", &["ERROR 3814 (HY000): An expression of a check constraint 'g_chk_1' contains disallowed function: `dbl`."]),
        ("ALTER TABLE t ADD CONSTRAINT kk CHECK (dbl(a)>1)", &["ERROR 3814 (HY000): An expression of a check constraint 'kk' contains disallowed function: `dbl`."]),
        ("CREATE INDEX ix ON t ((dbl(a)))", &["ERROR 3758 (HY000): Expression of functional index 'ix' contains a disallowed function."]),
        ("DROP FUNCTION dbl", &[]),
        ("SELECT dbl(1)", &["ERROR 1305 (42000): FUNCTION elyra.dbl does not exist"]),
        ("DROP FUNCTION dbl", &["ERROR 1305 (42000): FUNCTION elyra.dbl does not exist"]),
        ("DROP FUNCTION IF EXISTS dbl", &[]),
        ("SHOW WARNINGS", &["Note\t1305\tFUNCTION elyra.dbl does not exist"]),
    ])
    .await;
}

/// A built-in function hides a stored one of its name from a call without the
/// database; what information_schema says of a function.
#[tokio::test]
async fn names_and_metadata() {
    check(&[
        ("CREATE FUNCTION abs(x INT) RETURNS INT DETERMINISTIC RETURN 777", &[]),
        ("CREATE FUNCTION `my fn`(x INT) RETURNS INT DETERMINISTIC RETURN x+100", &[]),
        ("SELECT ABS(-1), elyra.abs(-1), `my fn`(1)", &["1\t777\t101"]),
        ("CREATE FUNCTION mx(a VARCHAR(5), b DECIMAL(6,2)) RETURNS VARCHAR(20) NO SQL SQL SECURITY INVOKER COMMENT 'it''s' RETURN a", &[]),
        ("SELECT ROUTINE_NAME, ROUTINE_TYPE, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, CHARACTER_OCTET_LENGTH, NUMERIC_PRECISION, NUMERIC_SCALE, DTD_IDENTIFIER, ROUTINE_DEFINITION, IS_DETERMINISTIC, SQL_DATA_ACCESS, SECURITY_TYPE, ROUTINE_COMMENT FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA=DATABASE() ORDER BY ROUTINE_NAME", &["abs\tFUNCTION\tint\tNULL\tNULL\t10\t0\tint\tRETURN 777\tYES\tCONTAINS SQL\tDEFINER\t", "mx\tFUNCTION\tvarchar\t20\t80\tNULL\tNULL\tvarchar(20)\tRETURN a\tNO\tNO SQL\tINVOKER\tit's", "my fn\tFUNCTION\tint\tNULL\tNULL\t10\t0\tint\tRETURN x+100\tYES\tCONTAINS SQL\tDEFINER\t"]),
        ("SELECT SPECIFIC_NAME, ORDINAL_POSITION, PARAMETER_MODE, PARAMETER_NAME, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, NUMERIC_PRECISION, NUMERIC_SCALE, DTD_IDENTIFIER, ROUTINE_TYPE FROM information_schema.PARAMETERS WHERE SPECIFIC_SCHEMA=DATABASE() ORDER BY SPECIFIC_NAME, ORDINAL_POSITION", &["abs\t0\tNULL\tNULL\tint\tNULL\t10\t0\tint\tFUNCTION", "abs\t1\tIN\tx\tint\tNULL\t10\t0\tint\tFUNCTION", "mx\t0\tNULL\tNULL\tvarchar\t20\tNULL\tNULL\tvarchar(20)\tFUNCTION", "mx\t1\tIN\ta\tvarchar\t5\tNULL\tNULL\tvarchar(5)\tFUNCTION", "mx\t2\tIN\tb\tdecimal\tNULL\t6\t2\tdecimal(6,2)\tFUNCTION", "my fn\t0\tNULL\tNULL\tint\tNULL\t10\t0\tint\tFUNCTION", "my fn\t1\tIN\tx\tint\tNULL\t10\t0\tint\tFUNCTION"]),
    ])
    .await;
}

/// In a trigger, and in the variables, conditions and arguments of a procedure.
#[tokio::test]
async fn programs_call_functions() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(20))", &[]),
        ("CREATE TABLE lg (id INT AUTO_INCREMENT PRIMARY KEY, m VARCHAR(50))", &[]),
        ("CREATE FUNCTION dbl(a INT) RETURNS INT DETERMINISTIC RETURN a*2", &[]),
        ("CREATE TRIGGER tb BEFORE INSERT ON t FOR EACH ROW SET NEW.a=dbl(NEW.a)", &[]),
        ("CREATE TRIGGER ta AFTER INSERT ON t FOR EACH ROW INSERT INTO lg(m) VALUES (CONCAT('t',dbl(NEW.a)))", &[]),
        ("INSERT INTO t(id,a) VALUES (1,4),(2,5)", &[]),
        ("SELECT id,a FROM t", &["1\t8", "2\t10"]),
        ("SELECT COUNT(*), GROUP_CONCAT(m ORDER BY id) FROM lg", &["2\tt16,t20"]),
        ("CREATE PROCEDURE p(IN x INT, INOUT z INT) BEGIN DECLARE v INT DEFAULT dbl(x); WHILE dbl(v)<50 DO SET v=dbl(v); END WHILE; IF dbl(v)>50 THEN SET z=dbl(z)+v; END IF; END", &[]),
        ("SET @z=dbl(4)", &[]),
        ("CALL p(dbl(2),@z)", &[]),
        ("SELECT @z", &["48"]),
    ])
    .await;
}

/// Arguments and the result are stored as local variables are: a VARCHAR
/// column or variable that is cut is 1265 and a computed text 1406, which one
/// of another collation is; an ENUM is its number where one is wanted. A
/// variable that is a `LIMIT` operand in an expression is an integer.
#[tokio::test]
async fn values_are_stored_as_in_variables() {
    check(&[
        ("CREATE TABLE mc (id INT PRIMARY KEY, c VARCHAR(10), b VARCHAR(10) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin, k CHAR(10), t TEXT, e ENUM('p','q'))", &[]),
        ("INSERT INTO mc VALUES (1, 'abcdef', 'abcdef', 'abcdef', 'abcdef', 'q')", &[]),
        ("CREATE FUNCTION fc(p VARCHAR(3)) RETURNS VARCHAR(3) DETERMINISTIC RETURN p", &[]),
        ("CREATE FUNCTION fb(p VARCHAR(3) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin) RETURNS VARCHAR(3) DETERMINISTIC RETURN p", &[]),
        ("CREATE FUNCTION fe(p INT) RETURNS INT DETERMINISTIC RETURN p", &[]),
        ("SELECT fc(c) FROM mc", &["ERROR 1265 (01000): Data truncated for column 'p' at row 1"]),
        ("SELECT fc(b) FROM mc", &["ERROR 1406 (22001): Data too long for column 'p' at row 1"]),
        ("SELECT fc(t) FROM mc", &["ERROR 1406 (22001): Data too long for column 'p' at row 1"]),
        ("SELECT fb(c) FROM mc", &["ERROR 1406 (22001): Data too long for column 'p' at row 1"]),
        ("SELECT fb(b) FROM mc", &["ERROR 1265 (01000): Data truncated for column 'p' at row 1"]),
        ("SELECT fc(CONCAT(c, '')) FROM mc", &["ERROR 1406 (22001): Data too long for column 'p' at row 1"]),
        ("SELECT fc('abc  ') FROM mc", &["abc"]),
        ("SELECT fe(e) FROM mc", &["2"]),
        ("SELECT fe(e + 0) FROM mc", &["2"]),
        ("CREATE FUNCTION fr(p VARCHAR(9)) RETURNS VARCHAR(3) DETERMINISTIC RETURN p", &[]),
        ("SELECT fr('abcd')", &["ERROR 1265 (01000): Data truncated for column 'fr('abcd')' at row 1"]),
        ("SELECT fr('abc ')", &["ERROR 1265 (01000): Data truncated for column 'fr('abc ')' at row 1"]),
        ("CREATE PROCEDURE l1(x DOUBLE) BEGIN DECLARE v INT; SET v = (SELECT id FROM mc LIMIT x); END", &["ERROR 1064 (42000): The variable \"x\" has a non-integer based type near 'x); END' at line 1"]),
        ("CREATE PROCEDURE l2(x DOUBLE) BEGIN IF (SELECT id FROM mc LIMIT x) THEN SELECT 1; END IF; END", &["ERROR 1064 (42000): The variable \"x\" has a non-integer based type near 'x) THEN SELECT 1; END IF; END' at line 1"]),
        ("CREATE PROCEDURE l3(x DOUBLE) BEGIN DECLARE v INT DEFAULT (SELECT id FROM mc LIMIT x); END", &["ERROR 1064 (42000): The variable \"x\" has a non-integer based type near 'x); END' at line 1"]),
        ("CREATE FUNCTION l4(x DATE) RETURNS INT READS SQL DATA RETURN (SELECT id FROM mc LIMIT x)", &["ERROR 1064 (42000): The variable \"x\" has a non-integer based type near 'x)' at line 1"]),
        ("CREATE FUNCTION l5(x INT) RETURNS INT READS SQL DATA RETURN (SELECT id FROM mc LIMIT x)", &[]),
        ("SELECT l5(1), l5(0)", &["1\tNULL"]),
    ])
    .await;
}

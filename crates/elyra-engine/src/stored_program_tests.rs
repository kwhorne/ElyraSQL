//! `CASE`, `SIGNAL`, `RESIGNAL` and `GET DIAGNOSTICS`, bodies of a single
//! statement, what `CREATE PROCEDURE` and `CREATE TRIGGER` refuse, triggers
//! that refuse a write, and a `CALL` that fails after result sets.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or the error as the mysql
//! client writes it.

use super::{Engine, Error, Privilege, QueryResult, Session};

pub(super) fn session() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    (e, s)
}

async fn rows(results: Vec<QueryResult>, out: &mut Vec<String>) -> elyra_core::Result<()> {
    for result in results {
        let QueryResult::Rows(mut stream) = result else {
            continue;
        };
        loop {
            let batch = stream.next_batch(256).await?;
            if batch.is_empty() {
                break;
            }
            out.extend(batch.iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join("\t")
            }));
        }
    }
    Ok(())
}

fn shown(error: &Error) -> String {
    let state = String::from_utf8_lossy(error.sqlstate()).into_owned();
    format!("ERROR {} ({state}): {error}", error.mysql_code())
}

/// What a client sees of `sql`: its rows, those a `CALL` returned before it
/// failed too, and its error.
pub(super) async fn run(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let ran = match e.execute(sql, Privilege::Admin, s).await {
        Ok(results) => rows(results, &mut out).await,
        Err(error) => {
            rows(s.take_results_before_error(), &mut out).await.unwrap();
            Err(error)
        }
    };
    if let Err(error) = ran {
        out.push(shown(&error));
    }
    out
}

/// Runs `cases` in turn on one session.
pub(crate) async fn check(cases: &[(&str, &[&str])]) {
    let (e, s) = session();
    for (sql, want) in cases {
        assert_eq!(run(&e, &s, sql).await, *want, "{sql}");
    }
}

/// `CASE`, simple and searched: nested, with NULL, with its operand evaluated once, and 1339 when no branch is true.
#[tokio::test]
async fn case_statement() {
    check(&[
        ("CREATE PROCEDURE a1(x INT) BEGIN CASE x WHEN NULL THEN SELECT 'null'; WHEN 1 THEN SELECT 'one'; ELSE SELECT 'else'; END CASE; END", &[]),
        ("CALL a1(NULL)", &["else"]),
        ("CALL a1(1)", &["one"]),
        ("CREATE PROCEDURE a2(x INT, y INT) BEGIN CASE x WHEN 1 THEN CASE WHEN y = 1 THEN SELECT '1-1'; WHEN y IS NULL THEN SELECT '1-n'; ELSE BEGIN DECLARE z INT DEFAULT 5; SELECT z + y; END; END CASE; SELECT 'after inner'; WHEN 2 THEN SELECT 'two'; SELECT 'two b'; END CASE; SELECT 'end'; END", &[]),
        ("CALL a2(1,1)", &["1-1", "after inner", "end"]),
        ("CALL a2(1,NULL)", &["1-n", "after inner", "end"]),
        ("CALL a2(1,7)", &["12", "after inner", "end"]),
        ("CALL a2(2,0)", &["two", "two b", "end"]),
        ("CALL a2(3,0)", &["ERROR 1339 (20000): Case not found for CASE statement"]),
        ("SHOW WARNINGS", &["Error	1339	Case not found for CASE statement"]),
        ("CREATE PROCEDURE a3() BEGIN DECLARE CONTINUE HANDLER FOR 1339 SELECT 'caught code'; CASE 5 WHEN 1 THEN SELECT 1; END CASE; SELECT 'cont'; END", &[]),
        ("CALL a3()", &["caught code", "cont"]),
        ("CREATE PROCEDURE a4() BEGIN DECLARE EXIT HANDLER FOR SQLSTATE '20000' SELECT 'caught state'; CASE 5 WHEN 1 THEN SELECT 1; END CASE; SELECT 'not here'; END", &[]),
        ("CALL a4()", &["caught state"]),
        ("CREATE PROCEDURE a5() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION SELECT 'caught ex'; CASE WHEN NULL THEN SELECT 1; END CASE; SELECT 'not here'; END", &[]),
        ("CALL a5()", &["caught ex"]),
        ("CREATE PROCEDURE a6(x INT) BEGIN CASE x WHEN 1 THEN SELECT 1; ELSE BEGIN END; END CASE; SELECT 'done'; END", &[]),
        ("CALL a6(9)", &["done"]),
        ("CREATE PROCEDURE b1(x INT) BEGIN CASE CASE x WHEN 1 THEN 'a' ELSE 'b' END WHEN 'a' THEN SELECT 'A'; WHEN 'b' THEN SELECT CASE WHEN x > 5 THEN 'big' ELSE 'small' END AS r; END CASE; END", &[]),
        ("CALL b1(1)", &["A"]),
        ("CALL b1(2)", &["small"]),
        ("CALL b1(9)", &["big"]),
        ("CREATE PROCEDURE b2(x VARCHAR(10)) BEGIN CASE x WHEN 'ABC' THEN SELECT 'ci match'; ELSE SELECT 'no'; END CASE; END", &[]),
        ("CALL b2('abc')", &["ci match"]),
        ("CREATE PROCEDURE b3(x INT) CASE x WHEN 1 THEN SELECT 'one'; ELSE SELECT 'other'; END CASE", &[]),
        ("CALL b3(1)", &["one"]),
        ("CREATE PROCEDURE b4() BEGIN DECLARE i INT DEFAULT 0; l: LOOP SET i = i + 1; CASE WHEN i = 2 THEN ITERATE l; WHEN i > 3 THEN LEAVE l; ELSE SELECT i; END CASE; END LOOP; SELECT 'end', i; END", &[]),
        ("CALL b4()", &["1", "3", "end	4"]),
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("INSERT INTO t VALUES (1,10),(2,20)", &[]),
        ("CREATE PROCEDURE b6(x INT) BEGIN CASE (SELECT v FROM t WHERE id = x) WHEN 10 THEN SELECT 'ten'; WHEN (SELECT MAX(v) FROM t) THEN SELECT 'max'; ELSE SELECT 'none'; END CASE; IF EXISTS (SELECT 1 FROM t WHERE id = x) THEN SELECT 'there'; END IF; END", &[]),
        ("CALL b6(1)", &["ten", "there"]),
        ("CALL b6(2)", &["max", "there"]),
        ("CALL b6(3)", &["none"]),
    ])
    .await;
}

/// What MySQL's grammar refuses at `CREATE PROCEDURE`, with the text it stops at.
#[tokio::test]
async fn case_statement_syntax() {
    check(&[
        ("CREATE PROCEDURE a7(x INT) BEGIN CASE x WHEN 1 THEN ELSE SELECT 2; END CASE; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'ELSE SELECT 2; END CASE; END' at line 1"]),
        ("CREATE PROCEDURE a8(x INT) BEGIN CASE x END CASE; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'END CASE; END' at line 1"]),
        ("CREATE PROCEDURE a9(x INT) BEGIN CASE x WHEN 1 THEN SELECT 1; END; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '; END' at line 1"]),
        ("CREATE PROCEDURE a9b(x INT) BEGIN CASE x WHEN 1 THEN SELECT 1; END CASE a; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'a; END' at line 1"]),
        ("CREATE PROCEDURE a9c(x INT) BEGIN CASE x WHEN 1 THEN SELECT 1; ELSE SELECT 2; WHEN 3 THEN SELECT 3; END CASE; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'WHEN 3 THEN SELECT 3; END CASE; END' at line 1"]),
        ("CALL a7(1)", &["ERROR 1305 (42000): PROCEDURE elyra.a7 does not exist"]),
    ])
    .await;
}

/// `SIGNAL` of each class with its defaults, and what each item takes.
#[tokio::test]
async fn signal_outside_a_program() {
    check(&[
        ("SIGNAL SQLSTATE '45000'", &["ERROR 1644 (45000): Unhandled user-defined exception condition"]),
        ("SHOW WARNINGS", &["Error	1644	Unhandled user-defined exception condition"]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'nope', MYSQL_ERRNO = 5000", &["ERROR 5000 (45000): nope"]),
        ("SHOW ERRORS", &["Error	5000	nope"]),
        ("SIGNAL SQLSTATE '01000'", &[]),
        ("SHOW WARNINGS", &["Warning	1642	Unhandled user-defined warning condition"]),
        ("SIGNAL SQLSTATE VALUE '02000'", &["ERROR 1643 (02000): Unhandled user-defined not found condition"]),
        ("SHOW WARNINGS", &["Error	1643	Unhandled user-defined not found condition"]),
        ("SIGNAL SQLSTATE '01234' SET MESSAGE_TEXT = 'careful', MYSQL_ERRNO = 1234", &[]),
        ("SHOW WARNINGS", &["Warning	1234	careful"]),
        ("SIGNAL SQLSTATE '00000'", &["ERROR 1407 (42000): Bad SQLSTATE: '00000'"]),
        ("SIGNAL SQLSTATE '4500'", &["ERROR 1407 (42000): Bad SQLSTATE: '4500'"]),
        ("SIGNAL SQLSTATE '45-00'", &["ERROR 1407 (42000): Bad SQLSTATE: '45-00'"]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'a', MESSAGE_TEXT = 'b'", &["ERROR 1641 (42000): Duplicate condition information item 'MESSAGE_TEXT'"]),
        ("SIGNAL SQLSTATE '45000' SET MYSQL_ERRNO = 0", &["ERROR 1231 (42000): Variable 'MYSQL_ERRNO' can't be set to the value of '0'"]),
        ("SIGNAL SQLSTATE '45000' SET MYSQL_ERRNO = 70000", &["ERROR 1231 (42000): Variable 'MYSQL_ERRNO' can't be set to the value of '70000'"]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = NULL", &["ERROR 1231 (42000): Variable 'MESSAGE_TEXT' can't be set to the value of 'NULL'"]),
        ("SIGNAL SQLSTATE '45000' SET MYSQL_ERRNO = 1.5e3", &["ERROR 1500 (45000): Unhandled user-defined exception condition"]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = '0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789'", &["ERROR 1648 (HY000): Data too long for condition item 'MESSAGE_TEXT'"]),
        ("SIGNAL SQLSTATE '45000' SET TABLE_NAME = '01234567890123456789012345678901234567890123456789012345678901234'", &["ERROR 1648 (HY000): Data too long for condition item 'TABLE_NAME'"]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = nosuch", &["ERROR 1054 (42S22): Unknown column 'nosuch' in 'field list'"]),
        ("SIGNAL mycond", &["ERROR 1319 (42000): Undefined CONDITION: mycond"]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = CONCAT('a', 'b')", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '('a', 'b')' at line 1"]),
        ("SIGNAL SQLSTATE '45000' SET NOPE = 'x'", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'NOPE = 'x'' at line 1"]),
        ("SIGNAL SQLSTATE 45000", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '45000' at line 1"]),
        ("SIGNAL", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '' at line 1"]),
        ("RESIGNAL", &["ERROR 1645 (0K000): RESIGNAL when handler not active"]),
        ("SHOW WARNINGS", &["Error	1064	You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '' at line 1", "Error	1645	RESIGNAL when handler not active"]),
        ("RESIGNAL SQLSTATE '45000'", &["ERROR 1645 (0K000): RESIGNAL when handler not active"]),
        ("PREPARE s FROM 'SIGNAL SQLSTATE ''45000'''", &["ERROR 1295 (HY000): This command is not supported in the prepared statement protocol yet"]),
        ("PREPARE s FROM 'RESIGNAL'", &["ERROR 1295 (HY000): This command is not supported in the prepared statement protocol yet"]),
        ("PREPARE s FROM 'GET DIAGNOSTICS @n = NUMBER'", &["ERROR 1295 (HY000): This command is not supported in the prepared statement protocol yet"]),
    ])
    .await;
}

/// `GET DIAGNOSTICS` of the statement and of its conditions, outside a program.
#[tokio::test]
async fn get_diagnostics() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(5))", &[]),
        ("INSERT INTO t VALUES (1,'a'),(2,'b')", &[]),
        ("GET DIAGNOSTICS @n = NUMBER, @r = ROW_COUNT", &[]),
        ("SELECT @n AS n, @r AS r", &["0	2"]),
        ("INSERT INTO t VALUES (1,'a')", &["ERROR 1062 (23000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("GET CURRENT DIAGNOSTICS CONDITION 1 @co = CLASS_ORIGIN, @so = SUBCLASS_ORIGIN, @s = RETURNED_SQLSTATE, @m = MESSAGE_TEXT, @e = MYSQL_ERRNO, @t = TABLE_NAME, @c = CONSTRAINT_NAME", &[]),
        ("SELECT @co AS co, @so AS so, @s AS s, @m AS m, @e AS e, @t AS t, @c AS c", &["ISO 9075	ISO 9075	23000	Duplicate entry '1' for key 't.PRIMARY'	1062		"]),
        ("GET DIAGNOSTICS @n = NUMBER, @r = ROW_COUNT", &[]),
        ("SELECT @n AS n, @r AS r", &["0	-1"]),
        ("SIGNAL SQLSTATE '45000' SET CLASS_ORIGIN = 'co', SUBCLASS_ORIGIN = 'so', CONSTRAINT_CATALOG = 'cc', CONSTRAINT_SCHEMA = 'cs', CONSTRAINT_NAME = 'cn', CATALOG_NAME = 'can', SCHEMA_NAME = 'sn', TABLE_NAME = 'tn', COLUMN_NAME = 'coln', CURSOR_NAME = 'cun', MESSAGE_TEXT = 'a', MYSQL_ERRNO = 5000", &["ERROR 5000 (45000): a"]),
        ("GET DIAGNOSTICS CONDITION 1 @a1 = CLASS_ORIGIN, @a2 = SUBCLASS_ORIGIN, @a3 = CONSTRAINT_CATALOG, @a4 = CONSTRAINT_SCHEMA, @a5 = CONSTRAINT_NAME, @a6 = CATALOG_NAME, @a7 = SCHEMA_NAME, @a8 = TABLE_NAME, @a9 = COLUMN_NAME, @a10 = CURSOR_NAME, @a11 = MESSAGE_TEXT, @a12 = MYSQL_ERRNO, @a13 = RETURNED_SQLSTATE", &[]),
        ("SELECT @a1 AS a1, @a2 AS a2, @a3 AS a3, @a4 AS a4, @a5 AS a5, @a6 AS a6, @a7 AS a7, @a8 AS a8, @a9 AS a9, @a10 AS a10, @a11 AS a11, @a12 AS a12, @a13 AS a13", &["co	so	cc	cs	cn	can	sn	tn	coln	cun	a	5000	45000"]),
        ("SET @m = 'kept'", &[]),
        ("SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'first'", &["ERROR 1644 (45000): first"]),
        ("GET DIAGNOSTICS CONDITION 2 @m = MESSAGE_TEXT", &[]),
        ("SHOW WARNINGS", &["Error	1644	first", "Error	1758	Invalid condition number"]),
        ("SELECT @m AS m", &["kept"]),
        ("GET STACKED DIAGNOSTICS @n = NUMBER", &["ERROR 3004 (0Z002): GET STACKED DIAGNOSTICS when handler not active"]),
        ("GET DIAGNOSTICS @n = MESSAGE_TEXT", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'MESSAGE_TEXT' at line 1"]),
        ("GET DIAGNOSTICS CONDITION 1 @n = NUMBER", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'NUMBER' at line 1"]),
        ("GET DIAGNOSTICS nope = NUMBER", &["ERROR 1327 (42000): Undeclared variable: nope"]),
    ])
    .await;
}

/// Which handler takes a signalled condition, and `GET DIAGNOSTICS` into user variables, locals and OUT parameters.
#[tokio::test]
async fn handlers_and_get_diagnostics() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(5))", &[]),
        ("INSERT INTO t VALUES (1,'a')", &[]),
        ("CREATE PROCEDURE h1(s CHAR(5)) BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'ex'; DECLARE CONTINUE HANDLER FOR SQLWARNING SELECT 'warn'; DECLARE CONTINUE HANDLER FOR NOT FOUND SELECT 'nf'; CASE s WHEN '45000' THEN SIGNAL SQLSTATE '45000'; WHEN '01000' THEN SIGNAL SQLSTATE '01000'; ELSE SIGNAL SQLSTATE '02000'; END CASE; SELECT 'end'; END", &[]),
        ("CALL h1('45000')", &["ex", "end"]),
        ("CALL h1('01000')", &["warn", "end"]),
        ("CALL h1('02000')", &["nf", "end"]),
        ("CREATE PROCEDURE h2() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'class'; DECLARE CONTINUE HANDLER FOR SQLSTATE '23000' SELECT 'state'; DECLARE CONTINUE HANDLER FOR 1062 SELECT 'code'; INSERT INTO t VALUES (1,'a'); END", &[]),
        ("CALL h2()", &["code"]),
        ("CREATE PROCEDURE h3() BEGIN DECLARE c CONDITION FOR SQLSTATE '45001'; DECLARE EXIT HANDLER FOR c BEGIN GET DIAGNOSTICS CONDITION 1 @m = MESSAGE_TEXT, @e = MYSQL_ERRNO, @s = RETURNED_SQLSTATE; SELECT @m AS m, @e AS e, @s AS s; END; SIGNAL c SET MESSAGE_TEXT = 'named'; SELECT 'not here'; END", &[]),
        ("CALL h3()", &["named	1644	45001"]),
        ("SHOW WARNINGS", &[]),
        ("CREATE PROCEDURE h4(OUT o INT, OUT s CHAR(5), INOUT io VARCHAR(100)) BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN DECLARE k INT DEFAULT 1; GET DIAGNOSTICS o = NUMBER; GET DIAGNOSTICS CONDITION k s = RETURNED_SQLSTATE, io = MESSAGE_TEXT; END; INSERT INTO t VALUES (1,'a'); END", &[]),
        ("SET @io = 'q'", &[]),
        ("CALL h4(@o, @s, @io)", &[]),
        ("SELECT @o AS o, @s AS s, @io AS io", &["0	NULL	q"]),
        ("CREATE PROCEDURE h5() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN SELECT * FROM t WHERE id = 1; GET CURRENT DIAGNOSTICS @c = NUMBER; GET STACKED DIAGNOSTICS @n = NUMBER, @r = ROW_COUNT; GET STACKED DIAGNOSTICS CONDITION 1 @m = MESSAGE_TEXT; SELECT @c AS c, @n AS n, @r AS r, @m AS m; END; INSERT INTO t VALUES (1,'a'); END", &[]),
        ("CALL h5()", &["1	a", "0	1	-1	Duplicate entry '1' for key 't.PRIMARY'"]),
        ("CREATE PROCEDURE h6() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'handler'; GET STACKED DIAGNOSTICS @n = NUMBER; SELECT 'not here'; END", &[]),
        ("CALL h6()", &["ERROR 3004 (0Z002): GET STACKED DIAGNOSTICS when handler not active"]),
        ("CREATE PROCEDURE h7() BEGIN DECLARE m TEXT DEFAULT 'init'; DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'handler'; GET DIAGNOSTICS CONDITION 5 m = MESSAGE_TEXT; SELECT m; END", &[]),
        ("CALL h7()", &["init"]),
        ("CREATE PROCEDURE h8() BEGIN GET DIAGNOSTICS nope = NUMBER; END", &["ERROR 1327 (42000): Undeclared variable: nope"]),
        ("CREATE PROCEDURE h9() BEGIN DECLARE CONTINUE HANDLER FOR SQLWARNING BEGIN GET DIAGNOSTICS CONDITION 1 @m = MESSAGE_TEXT; SELECT @m AS m; END; INSERT IGNORE INTO t VALUES (9,'toolong'); SELECT 'end'; END", &[]),
        ("CALL h9()", &["Data truncated for column 'v' at row 1", "end"]),
    ])
    .await;
}

/// Items take a local, a parameter or a user variable; a condition declared for an error code cannot be signalled.
#[tokio::test]
async fn signal_items_from_variables() {
    check(&[
        ("CREATE PROCEDURE v1(p INT) BEGIN DECLARE msg VARCHAR(20) DEFAULT 'local msg'; SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = msg, MYSQL_ERRNO = p; END", &[]),
        ("CALL v1(5005)", &["ERROR 5005 (45000): local msg"]),
        ("SET @u = 'from @u'", &[]),
        ("CREATE PROCEDURE v2() SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = @u", &[]),
        ("CALL v2()", &["ERROR 1644 (45000): from @u"]),
        ("CREATE PROCEDURE v3() BEGIN DECLARE c CONDITION FOR 1062; SIGNAL c; END", &["ERROR 1646 (HY000): SIGNAL/RESIGNAL can only use a CONDITION defined with SQLSTATE"]),
        ("CREATE PROCEDURE v4() BEGIN SIGNAL nosuch; END", &["ERROR 1319 (42000): Undefined CONDITION: nosuch"]),
        ("CREATE PROCEDURE v5() BEGIN SIGNAL SQLSTATE '00001'; END", &["ERROR 1407 (42000): Bad SQLSTATE: '00001'"]),
    ])
    .await;
}

/// `RESIGNAL` as it was, changed in place, and with another SQLSTATE: a second condition.
#[tokio::test]
async fn resignal() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("INSERT INTO t VALUES (1,1)", &[]),
        ("CREATE PROCEDURE r1() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN SELECT 1; RESIGNAL; END; INSERT INTO t VALUES (1,1); END", &[]),
        ("CALL r1()", &["1", "ERROR 1062 (23000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("SHOW WARNINGS", &["Error	1062	Duplicate entry '1' for key 't.PRIMARY'"]),
        ("CREATE PROCEDURE r2() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SET MESSAGE_TEXT = 'changed', MYSQL_ERRNO = 7000; INSERT INTO t VALUES (1,1); END", &[]),
        ("CALL r2()", &["ERROR 7000 (23000): changed"]),
        ("SHOW WARNINGS", &["Error	7000	changed"]),
        ("CREATE PROCEDURE r3() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SQLSTATE '46000' SET MYSQL_ERRNO = 9; INSERT INTO t VALUES (1,1); END", &[]),
        ("CALL r3()", &["ERROR 9 (46000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("SHOW WARNINGS", &["Error	1062	Duplicate entry '1' for key 't.PRIMARY'", "Error	9	Duplicate entry '1' for key 't.PRIMARY'"]),
        ("CALL r3()", &["ERROR 9 (46000): Duplicate entry '1' for key 't.PRIMARY'"]),
        ("GET DIAGNOSTICS CONDITION 2 @c = CLASS_ORIGIN, @m = MESSAGE_TEXT, @e = MYSQL_ERRNO, @s = RETURNED_SQLSTATE", &[]),
        ("SELECT @c AS c, @m AS m, @e AS e, @s AS s", &["ISO 9075	Duplicate entry '1' for key 't.PRIMARY'	9	46000"]),
        ("CREATE PROCEDURE r4() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION RESIGNAL SQLSTATE '01000'; INSERT INTO t VALUES (1,1); SHOW WARNINGS; SELECT 'on'; END", &[]),
        ("CALL r4()", &["Error	1062	Duplicate entry '1' for key 't.PRIMARY'", "Warning	1642	Duplicate entry '1' for key 't.PRIMARY'", "on"]),
        ("CREATE PROCEDURE r5() BEGIN RESIGNAL; END", &[]),
        ("CALL r5()", &["ERROR 1645 (0K000): RESIGNAL when handler not active"]),
        ("CREATE PROCEDURE r6() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SET MESSAGE_TEXT = NULL; INSERT INTO t VALUES (1,1); END", &[]),
        ("CALL r6()", &["ERROR 1231 (42000): Variable 'MESSAGE_TEXT' can't be set to the value of 'NULL'"]),
        ("SHOW WARNINGS", &["Error	1062	Duplicate entry '1' for key 't.PRIMARY'", "Error	1231	Variable 'MESSAGE_TEXT' can't be set to the value of 'NULL'"]),
        ("CREATE PROCEDURE r7() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL SET MESSAGE_TEXT = 'inner'; SIGNAL SQLSTATE '45000'; END; INSERT INTO t VALUES (1,1); END", &[]),
        ("CALL r7()", &["ERROR 1644 (45000): inner"]),
        ("CREATE PROCEDURE r8() BEGIN DECLARE x INT; DECLARE EXIT HANDLER FOR NOT FOUND RESIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'gone'; SELECT v INTO x FROM t WHERE id = 99; END", &[]),
        ("CALL r8()", &["ERROR 1644 (45000): gone"]),
        ("SHOW WARNINGS", &["Warning	1329	No data - zero rows fetched, selected, or processed", "Error	1644	gone"]),
    ])
    .await;
}

/// A BEFORE trigger that signals refuses the whole statement, and nothing of it is stored.
#[tokio::test]
async fn before_triggers_that_signal() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("INSERT INTO t VALUES (1,1)", &[]),
        ("CREATE TRIGGER bi BEFORE INSERT ON t FOR EACH ROW BEGIN IF NEW.v < 0 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'negative', MYSQL_ERRNO = 5001; END IF; CASE NEW.v WHEN 8 THEN SET NEW.v = 80; ELSE SET NEW.v = NEW.v + 1; END CASE; END", &[]),
        ("CREATE TRIGGER bu BEFORE UPDATE ON t FOR EACH ROW IF NEW.v > 200 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'too big'; END IF", &[]),
        ("CREATE TRIGGER bd BEFORE DELETE ON t FOR EACH ROW IF OLD.id = 1 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'keep 1'; END IF", &[]),
        ("INSERT INTO t VALUES (2,8),(3,-1)", &["ERROR 5001 (45000): negative"]),
        ("SHOW WARNINGS", &["Error	5001	negative"]),
        ("INSERT IGNORE INTO t VALUES (2,8),(3,-1)", &["ERROR 5001 (45000): negative"]),
        ("INSERT INTO t SELECT id + 10, -v FROM t", &["ERROR 5001 (45000): negative"]),
        ("SELECT * FROM t ORDER BY id", &["1	1"]),
        ("INSERT INTO t VALUES (2,8),(3,3)", &[]),
        ("SELECT * FROM t ORDER BY id", &["1	1", "2	80", "3	4"]),
        ("UPDATE t SET v = v + 150 ORDER BY id", &["ERROR 1644 (45000): too big"]),
        ("UPDATE t SET v = 7 WHERE id = 1", &[]),
        ("INSERT INTO t VALUES (3,3) ON DUPLICATE KEY UPDATE v = 900", &["ERROR 1644 (45000): too big"]),
        ("DELETE FROM t ORDER BY id DESC", &["ERROR 1644 (45000): keep 1"]),
        ("DELETE t FROM t JOIN (SELECT 1 AS a) d ON a <= id", &["ERROR 1644 (45000): keep 1"]),
        ("REPLACE INTO t VALUES (3,3),(1,5)", &["ERROR 1644 (45000): keep 1"]),
        ("SELECT * FROM t ORDER BY id", &["1	7", "2	80", "3	4"]),
        ("START TRANSACTION", &[]),
        ("INSERT INTO t VALUES (4,4)", &[]),
        ("INSERT INTO t VALUES (5,5),(6,-6)", &["ERROR 5001 (45000): negative"]),
        ("COMMIT", &[]),
        ("SELECT * FROM t ORDER BY id", &["1	7", "2	80", "3	4", "4	5"]),
        ("DELETE FROM t WHERE id > 1", &[]),
        ("SELECT * FROM t ORDER BY id", &["1	7"]),
    ])
    .await;
}

/// An AFTER trigger that fails undoes the statement and what the triggers before it wrote.
#[tokio::test]
async fn after_triggers_undo_the_statement() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("CREATE TABLE lg (a INT PRIMARY KEY, m VARCHAR(20))", &[]),
        ("CREATE TRIGGER ai AFTER INSERT ON t FOR EACH ROW BEGIN DECLARE k INT; SET k = NEW.v; INSERT INTO lg VALUES (NEW.id, 'ins'); IF k = 9 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'no nines'; END IF; END", &[]),
        ("CREATE TRIGGER ad AFTER DELETE ON t FOR EACH ROW INSERT INTO lg VALUES (OLD.id, 'del')", &[]),
        ("INSERT INTO t VALUES (1,1),(2,9)", &["ERROR 1644 (45000): no nines"]),
        ("SELECT COUNT(*) FROM t", &["0"]),
        ("SELECT COUNT(*) FROM lg", &["0"]),
        ("INSERT INTO t VALUES (1,1),(2,2)", &[]),
        ("SELECT * FROM lg ORDER BY a", &["1	ins", "2	ins"]),
        ("DELETE FROM t", &["ERROR 1062 (23000): Duplicate entry '1' for key 'lg.PRIMARY'"]),
        ("SELECT * FROM t ORDER BY id", &["1	1", "2	2"]),
        ("START TRANSACTION", &[]),
        ("INSERT INTO t VALUES (3,3)", &[]),
        ("INSERT INTO t VALUES (4,4),(5,9)", &["ERROR 1644 (45000): no nines"]),
        ("COMMIT", &[]),
        ("SELECT * FROM t ORDER BY id", &["1	1", "2	2", "3	3"]),
        ("SELECT * FROM lg ORDER BY a", &["1	ins", "2	ins", "3	ins"]),
        ("CREATE TRIGGER aw AFTER UPDATE ON t FOR EACH ROW SIGNAL SQLSTATE '01000' SET MESSAGE_TEXT = 'only a warning'", &[]),
        ("UPDATE t SET v = 11 WHERE id = 1", &[]),
        ("SHOW WARNINGS", &[]),
        ("SELECT v FROM t WHERE id = 1", &["11"]),
    ])
    .await;
}

/// What MySQL checks when a trigger is created.
#[tokio::test]
async fn create_trigger_errors() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("CREATE TRIGGER e1 BEFORE INSERT ON t FOR EACH ROW BEGIN SET undeclared = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'undeclared'"]),
        ("CREATE TRIGGER e2 BEFORE INSERT ON t FOR EACH ROW BEGIN SELEC 1; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '1; END' at line 1"]),
        ("CREATE TRIGGER e3 BEFORE INSERT ON t FOR EACH ROW SIGNAL nosuch", &["ERROR 1319 (42000): Undefined CONDITION: nosuch"]),
        ("CREATE TRIGGER e4 AFTER INSERT ON t FOR EACH ROW SELECT 1", &["ERROR 1415 (0A000): Not allowed to return a result set from a trigger"]),
        ("CREATE TRIGGER e5 AFTER INSERT ON t FOR EACH ROW SET NEW.v = 1", &["ERROR 1362 (HY000): Updating of NEW row is not allowed in after trigger"]),
        ("CREATE TRIGGER e6 BEFORE UPDATE ON t FOR EACH ROW SET OLD.v = 1", &["ERROR 1362 (HY000): Updating of OLD row is not allowed in trigger"]),
        ("CREATE TRIGGER e7 BEFORE DELETE ON t FOR EACH ROW SET @x = NEW.id", &["ERROR 1363 (HY000): There is no NEW row in on DELETE trigger"]),
        ("CREATE TRIGGER e8 BEFORE INSERT ON t FOR EACH ROW SET @x = OLD.id", &["ERROR 1363 (HY000): There is no OLD row in on INSERT trigger"]),
        ("CREATE TRIGGER e9 BEFORE INSERT ON t FOR EACH ROW SET NEW.zz = 1", &["ERROR 1054 (42S22): Unknown column 'zz' in 'NEW'"]),
        ("CREATE TRIGGER e10 AFTER UPDATE ON t FOR EACH ROW INSERT INTO t SELECT OLD.zz, 1 FROM t", &["ERROR 1054 (42S22): Unknown column 'zz' in 'OLD'"]),
        ("CREATE TRIGGER e11 BEFORE INSERT ON t FOR EACH ROW GET DIAGNOSTICS NEW.v = NUMBER", &["ERROR 1327 (42000): Undeclared variable: NEW"]),
        ("CREATE TRIGGER e12 AFTER UPDATE t FOR EACH ROW SET @a = 1", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 't FOR EACH ROW SET @a = 1' at line 1"]),
        ("CREATE TRIGGER f0 AFTER INSERT ON t FOR EACH ROW COMMIT", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("CREATE TRIGGER f1 AFTER INSERT ON t FOR EACH ROW IF 1 THEN START TRANSACTION; END IF", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("CREATE TRIGGER f2 AFTER INSERT ON t FOR EACH ROW ROLLBACK", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("CREATE TRIGGER f3 AFTER INSERT ON t FOR EACH ROW DROP TABLE q", &["ERROR 1422 (HY000): Explicit or implicit commit is not allowed in stored function or trigger."]),
        ("CREATE TRIGGER f4 AFTER INSERT ON t FOR EACH ROW SET autocommit = 1", &["ERROR 1445 (HY000): Not allowed to set autocommit from a stored function or trigger"]),
        ("CREATE TRIGGER f5 AFTER INSERT ON t FOR EACH ROW SET @@session.autocommit = 1", &["ERROR 1445 (HY000): Not allowed to set autocommit from a stored function or trigger"]),
        ("CREATE TRIGGER f6 AFTER INSERT ON t FOR EACH ROW PREPARE s FROM 'SELECT 1'", &["ERROR 1336 (0A000): Dynamic SQL is not allowed in stored function or trigger"]),
        ("CREATE TRIGGER f7 AFTER INSERT ON t FOR EACH ROW FLUSH TABLES", &["ERROR 1336 (0A000): FLUSH is not allowed in stored function or trigger"]),
        ("CREATE TRIGGER trg_insert_or_update BEFORE DELETE ON t FOR EACH  ROW SET @d = OLD.id", &[]),
        ("INSERT INTO t VALUES (3,3)", &[]),
        ("DELETE FROM t", &[]),
        ("SELECT @d AS d", &["3"]),
    ])
    .await;
}

/// `CREATE PROCEDURE` without a block, and what is read back of it.
#[tokio::test]
async fn a_body_of_one_statement() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("CREATE PROCEDURE s1() SELECT 1 AS one", &[]),
        ("CALL s1()", &["1"]),
        ("CREATE PROCEDURE s2(x INT) INSERT INTO t VALUES (x, x * 2)", &[]),
        ("CALL s2(4)", &[]),
        ("SELECT * FROM t", &["4	8"]),
        ("CREATE PROCEDURE s3(x INT) IF x THEN SELECT 'yes'; ELSE SELECT 'no'; END IF", &[]),
        ("CALL s3(0)", &["no"]),
        ("CREATE PROCEDURE s4() lab: LOOP LEAVE lab; END LOOP", &[]),
        ("CALL s4()", &[]),
        ("CREATE PROCEDURE s5() NOT DETERMINISTIC READS SQL DATA SQL SECURITY INVOKER COMMENT 'it''s' SELECT 5", &[]),
        ("CALL s5()", &["5"]),
        ("CREATE PROCEDURE s6(OUT o INT) SET o = 6", &[]),
        ("CALL s6(@o)", &[]),
        ("SELECT @o AS o", &["6"]),
        ("SELECT ROUTINE_NAME, ROUTINE_DEFINITION, SQL_DATA_ACCESS, SECURITY_TYPE, ROUTINE_COMMENT FROM information_schema.routines WHERE ROUTINE_SCHEMA = DATABASE() ORDER BY 1", &["s1	SELECT 1 AS one	CONTAINS SQL	DEFINER	", "s2	INSERT INTO t VALUES (x, x * 2)	CONTAINS SQL	DEFINER	", "s3	IF x THEN SELECT 'yes'; ELSE SELECT 'no'; END IF	CONTAINS SQL	DEFINER	", "s4	lab: LOOP LEAVE lab; END LOOP	CONTAINS SQL	DEFINER	", "s5	SELECT 5	READS SQL DATA	INVOKER	it's", "s6	SET o = 6	CONTAINS SQL	DEFINER	"]),
    ])
    .await;
}

/// A body's syntax errors and undeclared names are refused when it is created.
#[tokio::test]
async fn errors_at_create_procedure() {
    check(&[
        ("CREATE PROCEDURE e1() BEGIN SELEC 1; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '1; END' at line 1"]),
        ("CREATE PROCEDURE e2() BEGIN SET undeclared = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'undeclared'"]),
        ("CREATE PROCEDURE e3() BEGIN SET @@nosuch = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'nosuch'"]),
        ("CREATE PROCEDURE e4() BEGIN SET SESSION nosuch = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'nosuch'"]),
        ("CREATE PROCEDURE e5() BEGIN SET a.b = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'a.b'"]),
        ("CREATE PROCEDURE e6() BEGIN SET NEW.x = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'NEW.x'"]),
        ("CREATE PROCEDURE e7() BEGIN DECLARE x INT; SET x = 1, y = 2; END", &["ERROR 1193 (HY000): Unknown system variable 'y'"]),
        ("CREATE PROCEDURE e8() BEGIN BEGIN DECLARE x INT; END; SET x = 1; END", &["ERROR 1193 (HY000): Unknown system variable 'x'"]),
        ("CREATE PROCEDURE e9() BEGIN SELECT 1 END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '' at line 1"]),
        ("CREATE PROCEDURE e10() BEGIN IF 1 THEN END IF; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'END IF; END' at line 1"]),
        ("CREATE PROCEDURE e11() BEGIN SET x; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '; END' at line 1"]),
        ("CREATE PROCEDURE e12() BEGIN SELECT 1;", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '' at line 1"]),
        ("CREATE PROCEDURE e13()", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '' at line 1"]),
        ("CALL e1()", &["ERROR 1305 (42000): PROCEDURE elyra.e1 does not exist"]),
    ])
    .await;
}

/// `ROW_COUNT()` between a body's statements and after the `CALL`.
#[tokio::test]
async fn row_count_in_a_body() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, v INT)", &[]),
        ("CREATE PROCEDURE c1() BEGIN DECLARE x INT; INSERT INTO t VALUES (1,1),(2,2); SET x = 1; SELECT ROW_COUNT(); SELECT ROW_COUNT(); INSERT INTO t VALUES (3,1),(4,2); SET @u = 1; SELECT ROW_COUNT(); SELECT v INTO x FROM t WHERE id = 1; SELECT ROW_COUNT(); END", &[]),
        ("CALL c1()", &["2", "-1", "0", "1"]),
        ("SELECT ROW_COUNT()", &["0"]),
        ("CREATE PROCEDURE c2() BEGIN DECLARE x INT; INSERT INTO t VALUES (5,1),(6,2); SET x = 1; END", &[]),
        ("CALL c2()", &[]),
        ("SELECT ROW_COUNT()", &["2"]),
    ])
    .await;
}

/// A `CALL` that fails has returned the result sets of the statements before.
#[tokio::test]
async fn results_before_an_error() {
    check(&[
        ("CREATE PROCEDURE p1() BEGIN SELECT 'first'; SELECT 'second'; SIGNAL SQLSTATE '45000'; SELECT 'never'; END", &[]),
        ("CALL p1()", &["first", "second", "ERROR 1644 (45000): Unhandled user-defined exception condition"]),
        ("CREATE PROCEDURE p2() BEGIN SELECT 'outer'; CALL p1(); SELECT 'never'; END", &[]),
        ("CALL p2()", &["outer", "first", "second", "ERROR 1644 (45000): Unhandled user-defined exception condition"]),
        ("CREATE PROCEDURE p3() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'handled'; CALL p1(); SELECT 'after'; END", &[]),
        ("CALL p3()", &["first", "second", "handled", "after"]),
        ("SELECT 'next'", &["next"]),
    ])
    .await;
}

/// A routine is stored as before: a body an earlier version stored without
/// its checks -- it took any name a `SET` first set for a local -- still runs.
#[tokio::test]
async fn bodies_of_an_earlier_version_still_run() {
    let (e, s) = session();
    for (name, body) in [
        ("o1", "SET undeclared = x + 1; SELECT undeclared"),
        ("o2", "DECLARE i INT DEFAULT 0; WHILE i < x DO SET i = i + 1; END WHILE; IF i = 3 THEN SELECT 'three'; ELSE SELECT i; END IF;"),
    ] {
        let def = crate::proc::ProcDef {
            params: vec![("x".into(), crate::proc::ParamMode::In)],
            body: body.into(),
        };
        let bytes = bincode::serialize(&def).unwrap();
        s.commit_write(vec![(crate::catalog::proc_key(name), bytes)], vec![])
            .await
            .unwrap();
    }
    assert_eq!(run(&e, &s, "CALL o1(4)").await, ["5"]);
    assert_eq!(run(&e, &s, "CALL o2(3)").await, ["three"]);
    assert_eq!(run(&e, &s, "CALL o2(4)").await, ["4"]);
}

/// A statement MySQL has and ElyraSQL does not parse is no error at `CREATE
/// PROCEDURE`, so that a dump loads; it fails when it runs.
#[tokio::test]
async fn a_statement_only_mysql_parses_is_refused_when_it_runs() {
    let (e, s) = session();
    let create = "CREATE PROCEDURE p() BEGIN SELECT 'ran'; LOCK INSTANCE FOR BACKUP; END";
    assert_eq!(run(&e, &s, create).await, [""; 0]);
    let got = run(&e, &s, "CALL p()").await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], "ran");
    assert!(got[1].starts_with("ERROR "), "{got:?}");
}

/// A system variable a body sets is the session's, as in MySQL; it was
/// ignored.
#[tokio::test]
async fn a_body_sets_the_sessions_variables() {
    check(&[
        ("CREATE PROCEDURE p() BEGIN SET foreign_key_checks = 0; SET SESSION group_concat_max_len = 5; END", &[]),
        ("CALL p()", &[]),
        ("SELECT @@foreign_key_checks, @@group_concat_max_len", &["0\t5"]),
        // A local of the name hides it.
        ("CREATE PROCEDURE q() BEGIN DECLARE group_concat_max_len INT; SET group_concat_max_len = 7; SELECT group_concat_max_len; END", &[]),
        ("CALL q()", &["7"]),
        ("SELECT @@group_concat_max_len", &["5"]),
    ])
    .await;
}

/// A killed statement ends the program: no handler goes on after it.
#[tokio::test]
async fn a_handler_does_not_take_a_kill() {
    let (e, s) = session();
    let create =
        "CREATE PROCEDURE p() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET @h = 1; \
                  WHILE 1 DO SET @i = 1; END WHILE; END";
    assert_eq!(run(&e, &s, create).await, [""; 0]);
    let token = s.cancel_token();
    token.begin();
    let (_, killed) = tokio::join!(
        async {
            tokio::task::yield_now().await;
            token.kill_query();
        },
        e.execute("CALL p()", Privilege::Admin, &s)
    );
    assert_eq!(killed.err().map(|e| e.mysql_code()), Some(1317));
}

/// A cursor without a name is an error in a body an earlier version stored
/// too, whose parse is not strict; it once was a panic.
#[test]
fn a_stored_cursor_needs_a_name() {
    for body in [
        "DECLARE CURSOR FOR SELECT 1;",
        "DECLARE  cursor FOR SELECT id FROM t;",
    ] {
        let err = crate::proc::parse(body).unwrap_err().to_string();
        assert!(err.contains("cursor name"), "{body}: {err}");
    }
    assert!(crate::proc::parse("DECLARE c CURSOR FOR SELECT 1; OPEN c; CLOSE c;").is_ok());
}

/// A local variable that is an OUT or INOUT argument gets the value; it
/// stayed as it was, and `@f` below was NULL. Measured on MySQL 8.4.3.
#[tokio::test]
async fn a_call_writes_its_out_arguments_to_local_variables() {
    check(&[
        ("CREATE PROCEDURE a1(IN i INT, OUT o INT, INOUT s VARCHAR(20)) BEGIN SET o = i + 1; SET s = CONCAT(s, '-', i); END", &[]),
        ("CREATE PROCEDURE a2() BEGIN DECLARE x INT; DECLARE t VARCHAR(20) DEFAULT 'a,b)'; DECLARE n INT DEFAULT 0; WHILE n < 3 DO CALL a1(n, x, t); SET n = x; END WHILE; SELECT n, x, t; END", &[]),
        ("CALL a2()", &["3\t3\ta,b)-0-1-2"]),
        // An inner block's variable, not the outer one of its name.
        ("CREATE PROCEDURE a3() BEGIN DECLARE x INT DEFAULT 1; BEGIN DECLARE x INT; CALL a1(4, x, @s); SELECT x; END; SELECT x; END", &[]),
        ("CALL a3()", &["5", "1"]),
        // Nothing is written when the call fails.
        ("CREATE PROCEDURE a4(OUT o INT) BEGIN SET o = 3; SIGNAL SQLSTATE '45000'; END", &[]),
        ("CREATE PROCEDURE a5() BEGIN DECLARE x INT DEFAULT 1; BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN END; CALL a4(x); END; SELECT x; END", &[]),
        ("CALL a5()", &["1"]),
        ("SET max_sp_recursion_depth = 20", &[]),
        ("CREATE PROCEDURE rec(IN n INT, OUT f INT) BEGIN DECLARE g INT; IF n < 2 THEN SET f = 1; ELSE CALL rec(n - 1, g); SET f = n * g; END IF; END", &[]),
        ("CALL rec(3, @f)", &[]),
        ("SELECT @f", &["6"]),
    ])
    .await;
}

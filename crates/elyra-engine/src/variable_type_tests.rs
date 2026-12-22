//! Local variables and parameters of stored programs have their declared type:
//! what is assigned to one is converted to it as a column's value is, with
//! MySQL's warnings, or its errors in strict mode.
//!
//! Every expected value and message is one MySQL 8.4.3 gave for the same
//! statements in the same order.

use super::stored_program_tests::{check, run, session};

/// The type, what is read of the variable, and for each value assigned what
/// that is and the first condition's message: in strict mode, and without it.
type Assigned<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str, &'a str)]);

/// What each type makes of the values assigned to it.
#[tokio::test]
async fn an_assigned_value_is_converted() {
    let (e, s) = session();
    let types: &[Assigned] = &[
        ("TINYINT", "v", &[
            ("300", "NULL\tOut of range value for column 'v' at row 1", "127\tOut of range value for column 'v' at row 1"),
            ("-129", "NULL\tOut of range value for column 'v' at row 1", "-128\tOut of range value for column 'v' at row 1"),
            ("2.5", "3\tok", "3\tok"),
            ("-2.5", "-3\tok", "-3\tok"),
            ("'12'", "12\tok", "12\tok"),
            ("'12x'", "NULL\tData truncated for column 'v' at row 1", "12\tData truncated for column 'v' at row 1"),
            ("'abc'", "NULL\tIncorrect integer value: 'abc' for column 'v' at row 1", "0\tIncorrect integer value: 'abc' for column 'v' at row 1"),
            ("''", "NULL\tIncorrect integer value: '' for column 'v' at row 1", "0\tIncorrect integer value: '' for column 'v' at row 1"),
            ("TRUE", "1\tok", "1\tok"),
            ("NULL", "NULL\tok", "NULL\tok"),
        ]),
        ("INT UNSIGNED", "v", &[
            ("-1", "NULL\tOut of range value for column 'v' at row 1", "0\tOut of range value for column 'v' at row 1"),
            ("4294967296", "NULL\tOut of range value for column 'v' at row 1", "4294967295\tOut of range value for column 'v' at row 1"),
            ("'7.6'", "8\tok", "8\tok"),
        ]),
        ("BIGINT", "v", &[
            ("9223372036854775808", "NULL\tOut of range value for column 'v' at row 1", "9223372036854775807\tOut of range value for column 'v' at row 1"),
            ("1e30", "NULL\tOut of range value for column 'v' at row 1", "9223372036854775807\tOut of range value for column 'v' at row 1"),
        ]),
        ("BIGINT UNSIGNED", "v", &[
            ("18446744073709551615", "18446744073709551615\tok", "18446744073709551615\tok"),
            ("18446744073709551616", "NULL\tOut of range value for column 'v' at row 1", "18446744073709551615\tOut of range value for column 'v' at row 1"),
        ]),
        ("BOOLEAN", "v", &[
            ("200", "NULL\tOut of range value for column 'v' at row 1", "127\tOut of range value for column 'v' at row 1"),
        ]),
        ("DECIMAL(5,2)", "v", &[
            ("1.005", "1.01\tData truncated for column 'v' at row 1", "1.01\tData truncated for column 'v' at row 1"),
            ("-1.005", "-1.01\tData truncated for column 'v' at row 1", "-1.01\tData truncated for column 'v' at row 1"),
            ("1234.5", "NULL\tOut of range value for column 'v' at row 1", "999.99\tOut of range value for column 'v' at row 1"),
            ("'9.999'", "10.00\tData truncated for column 'v' at row 1", "10.00\tData truncated for column 'v' at row 1"),
            ("'x'", "NULL\tIncorrect decimal value: 'x' for column 'v' at row 1", "0.00\tIncorrect decimal value: 'x' for column 'v' at row 1"),
            ("1e2", "100.00\tok", "100.00\tok"),
        ]),
        ("DECIMAL", "v", &[
            ("2.5", "3\tData truncated for column 'v' at row 1", "3\tData truncated for column 'v' at row 1"),
            ("'3.49'", "3\tData truncated for column 'v' at row 1", "3\tData truncated for column 'v' at row 1"),
        ]),
        ("DOUBLE", "v", &[
            ("'1.5'", "1.5\tok", "1.5\tok"),
            ("'1.5x'", "NULL\tData truncated for column 'v' at row 1", "1.5\tData truncated for column 'v' at row 1"),
            ("2", "2\tok", "2\tok"),
        ]),
        ("DOUBLE(5,2)", "v", &[
            ("1.239", "1.24\tok", "1.24\tok"),
            ("12345", "NULL\tOut of range value for column 'v' at row 1", "999.99\tOut of range value for column 'v' at row 1"),
        ]),
        ("CHAR(3)", "v", &[
            ("'ab  '", "ab\tok", "ab\tok"),
            ("'abcd'", "NULL\tData too long for column 'v' at row 1", "abc\tData truncated for column 'v' at row 1"),
            ("12", "12\tok", "12\tok"),
            ("'æøå'", "æøå\tok", "æøå\tok"),
        ]),
        ("VARCHAR(3)", "v", &[
            ("'ab    '", "ab \tData truncated for column 'v' at row 1", "ab \tData truncated for column 'v' at row 1"),
            ("'abcd'", "NULL\tData too long for column 'v' at row 1", "abc\tData truncated for column 'v' at row 1"),
            ("12345", "NULL\tData too long for column 'v' at row 1", "123\tData truncated for column 'v' at row 1"),
            ("1.5", "1.5\tok", "1.5\tok"),
            ("'æøåx'", "NULL\tData too long for column 'v' at row 1", "æøå\tData truncated for column 'v' at row 1"),
        ]),
        ("TINYTEXT", "v", &[
            ("'abc'", "abc\tok", "abc\tok"),
        ]),
        ("BINARY(3)", "HEX(v)", &[
            ("'a'", "610000\tok", "610000\tok"),
            ("'abcd'", "NULL\tData too long for column 'v' at row 1", "616263\tData truncated for column 'v' at row 1"),
        ]),
        ("VARBINARY(2)", "HEX(v)", &[
            ("'a'", "61\tok", "61\tok"),
            ("'abc'", "NULL\tData too long for column 'v' at row 1", "6162\tData truncated for column 'v' at row 1"),
        ]),
        ("ENUM('x','Y')", "v", &[
            ("'y'", "Y\tok", "Y\tok"),
            ("2", "Y\tok", "Y\tok"),
            ("'z'", "NULL\tData truncated for column 'v' at row 1", "\tData truncated for column 'v' at row 1"),
            ("3", "NULL\tData truncated for column 'v' at row 1", "\tData truncated for column 'v' at row 1"),
            ("0", "NULL\tData truncated for column 'v' at row 1", "\tData truncated for column 'v' at row 1"),
            ("''", "NULL\tData truncated for column 'v' at row 1", "\tData truncated for column 'v' at row 1"),
        ]),
        ("SET('a','b','c')", "v", &[
            ("'c,a'", "a,c\tok", "a,c\tok"),
            ("5", "a,c\tok", "a,c\tok"),
            ("'a,z'", "NULL\tData truncated for column 'v' at row 1", "a\tData truncated for column 'v' at row 1"),
            ("9", "NULL\tData truncated for column 'v' at row 1", "a\tData truncated for column 'v' at row 1"),
            ("''", "\tok", "\tok"),
        ]),
        ("YEAR", "v+0", &[
            ("24", "2024\tok", "2024\tok"),
            ("'70'", "1970\tok", "1970\tok"),
            ("1900", "NULL\tOut of range value for column 'v' at row 1", "0\tOut of range value for column 'v' at row 1"),
            ("'x'", "NULL\tIncorrect integer value: 'x' for column 'v' at row 1", "0\tIncorrect integer value: 'x' for column 'v' at row 1"),
            ("2024", "2024\tok", "2024\tok"),
        ]),
        ("BIT(3)", "v+0", &[
            ("5", "5\tok", "5\tok"),
            ("9", "NULL\tData too long for column 'v' at row 1", "7\tOut of range value for column 'v' at row 1"),
        ]),
        ("DATE", "v", &[
            ("'2024-1-5'", "2024-01-05\tok", "2024-01-05\tok"),
            ("20240131", "2024-01-31\tok", "2024-01-31\tok"),
            ("'2024-02-30'", "NULL\tIncorrect date value: '2024-02-30' for column 'v' at row 1", "0000-00-00\tOut of range value for column 'v' at row 1"),
            ("'x'", "NULL\tIncorrect date value: 'x' for column 'v' at row 1", "0000-00-00\tData truncated for column 'v' at row 1"),
            ("'2024-01-31 10:11:12'", "2024-01-31\tok", "2024-01-31\tData truncated for column 'v' at row 1"),
            ("0", "NULL\tIncorrect date value: '0' for column 'v' at row 1", "0000-00-00\tok"),
        ]),
        ("DATETIME", "v", &[
            ("'2024-01-31 10:11:12.56'", "2024-01-31 10:11:13\tok", "2024-01-31 10:11:13\tok"),
            ("'2024-01-31'", "2024-01-31 00:00:00\tok", "2024-01-31 00:00:00\tok"),
            ("'nope'", "NULL\tIncorrect datetime value: 'nope' for column 'v' at row 1", "0000-00-00 00:00:00\tData truncated for column 'v' at row 1"),
        ]),
        ("DATETIME(1)", "MICROSECOND(v)", &[
            ("'2024-01-31 10:11:12.56'", "600000\tok", "600000\tok"),
        ]),
        ("TIME", "v", &[
            ("'10:11:12.5'", "10:11:13\tok", "10:11:13\tok"),
            ("'900:00:00'", "NULL\tIncorrect time value: '900:00:00' for column 'v' at row 1", "838:59:59\tOut of range value for column 'v' at row 1"),
            ("101112", "10:11:12\tok", "10:11:12\tok"),
            ("'x'", "NULL\tIncorrect time value: 'x' for column 'v' at row 1", "00:00:00\tData truncated for column 'v' at row 1"),
        ]),
        ("TIME(2)", "MICROSECOND(v)", &[
            ("'10:11:12.555'", "560000\tok", "560000\tok"),
        ]),
        ("JSON", "v", &[
            ("'{\"b\":1,\"a\":2}'", "{\"a\": 2, \"b\": 1}\tok", "{\"a\": 2, \"b\": 1}\tok"),
            ("'x'", "NULL\tInvalid JSON text: \"Invalid value.\" at position 0 in value for column '.v'.", "NULL\tInvalid JSON text: \"Invalid value.\" at position 0 in value for column '.v'."),
            ("'[1,'", "NULL\tInvalid JSON text: \"Invalid value.\" at position 3 in value for column '.v'.", "NULL\tInvalid JSON text: \"Invalid value.\" at position 3 in value for column '.v'."),
            ("1", "NULL\tInvalid JSON text: \"not a JSON text, may need CAST\" at position 0 in value for column '.v'.", "NULL\tInvalid JSON text: \"not a JSON text, may need CAST\" at position 0 in value for column '.v'."),
            ("JSON_ARRAY(1,'a')", "[1, \"a\"]\tok", "[1, \"a\"]\tok"),
        ]),
        ("INT", "v", &[
            ("JSON_EXTRACT('[7]','$[0]')", "7\tok", "7\tok"),
        ]),
    ];
    for (ty, read, values) in types {
        for (value, strict, lenient) in *values {
            for (mode, want) in [("DEFAULT", strict), ("''", lenient)] {
                for sql in [
                    format!("SET sql_mode = {mode}"),
                    "DROP PROCEDURE IF EXISTS sp".into(),
                    format!(
                        "CREATE PROCEDURE sp() BEGIN DECLARE v {ty}; DECLARE m TEXT DEFAULT 'ok'; \
                         DECLARE CONTINUE HANDLER FOR SQLWARNING, SQLEXCEPTION \
                         GET DIAGNOSTICS CONDITION 1 m = MESSAGE_TEXT; \
                         SET v = {value}; SELECT {read}, m; END"
                    ),
                ] {
                    assert!(run(&e, &s, &sql).await.is_empty(), "{sql}");
                }
                let got = run(&e, &s, "CALL sp()").await;
                assert_eq!(got, [*want], "{ty} <- {value}, sql_mode {mode}");
            }
        }
    }
}

/// A value is converted wherever a variable takes one: `DEFAULT`, `SET`, `SELECT ... INTO`, `FETCH`, `GET DIAGNOSTICS`, and an `OUT` argument of a `CALL`.
#[tokio::test]
async fn where_a_value_comes_from() {
    check(&[
        ("CREATE TABLE vt (id INT PRIMARY KEY, s VARCHAR(10), d DECIMAL(8,3), dt DATETIME)", &[]),
        ("INSERT INTO vt VALUES (1,'abcdef',1.255,'2024-01-31 10:11:12')", &[]),
        ("CREATE PROCEDURE p1() BEGIN DECLARE a, b TINYINT DEFAULT '7'; DECLARE c DECIMAL(4,1) DEFAULT 1.25; SELECT a, b, c; END", &[]),
        ("CALL p1()", &["7\t7\t1.3"]),
        ("CREATE PROCEDURE p2() BEGIN DECLARE a DECIMAL(4,1); DECLARE b DATE; SELECT d, dt INTO a, b FROM vt; SELECT a, b; END", &[]),
        ("CALL p2()", &["1.3\t2024-01-31"]),
        ("CREATE PROCEDURE p3() BEGIN DECLARE a DECIMAL(4,1); DECLARE b VARCHAR(3); DECLARE k CURSOR FOR SELECT d, id FROM vt; OPEN k; FETCH k INTO a, b; CLOSE k; SELECT a, b; END", &[]),
        ("CALL p3()", &["1.3\t1"]),
        ("CREATE PROCEDURE p4() BEGIN DECLARE b VARCHAR(3); SELECT s INTO b FROM vt; SELECT b; END", &[]),
        ("CALL p4()", &["ERROR 1265 (01000): Data truncated for column 'b' at row 1"]),
        ("CREATE PROCEDURE p5() BEGIN DECLARE b VARCHAR(3) DEFAULT 'abcdef'; SELECT b; END", &[]),
        ("CALL p5()", &["ERROR 1406 (22001): Data too long for column 'b' at row 1"]),
        ("CREATE PROCEDURE p6() BEGIN DECLARE b VARCHAR(4); DECLARE n INT; DECLARE CONTINUE HANDLER FOR SQLEXCEPTION GET DIAGNOSTICS CONDITION 1 b = RETURNED_SQLSTATE, n = MYSQL_ERRNO; INSERT INTO vt (id) VALUES (1); SELECT b, n; END", &[]),
        ("CALL p6()", &["2300\t1062"]),
        ("CREATE PROCEDURE q7(OUT o DECIMAL(6,3)) SET o = 2.7182", &[]),
        ("CREATE PROCEDURE p7() BEGIN DECLARE b INT; CALL q7(b); SELECT b; END", &[]),
        ("CALL p7()", &["3"]),
        ("CALL q7(@o)", &[]),
        ("SELECT @o", &["2.718"]),
    ])
    .await;
}

/// An argument is converted before the body runs, so a handler of the body does not take the error, and `OUT` arguments stay as they were when the `CALL` fails.
#[tokio::test]
async fn parameters_take_their_type() {
    check(&[
        ("CREATE PROCEDURE p1(a TINYINT, b DECIMAL(4,1), c CHAR(3)) SELECT a, b, c", &[]),
        ("CALL p1('12', 1.25, 'ab ')", &["12\t1.3\tab"]),
        ("CALL p1(300, 1, 'a')", &["ERROR 1264 (22003): Out of range value for column 'a' at row 1"]),
        ("CALL p1(1, 1, 'abcd')", &["ERROR 1406 (22001): Data too long for column 'c' at row 1"]),
        ("CREATE PROCEDURE p2(a TINYINT) BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'caught'; SELECT a; END", &[]),
        ("CALL p2(300)", &["ERROR 1264 (22003): Out of range value for column 'a' at row 1"]),
        ("CREATE PROCEDURE p3(INOUT a INT, OUT b INT) BEGIN SET a = a * 2; SET b = 1; SET a = 'x'; END", &[]),
        ("SET @a = 5, @b = 9", &[]),
        ("CALL p3(@a, @b)", &["ERROR 1366 (HY000): Incorrect integer value: 'x' for column 'a' at row 1"]),
        ("SELECT @a, @b", &["5\t9"]),
        ("CREATE PROCEDURE p4(INOUT a INT) SET a = a / 2", &[]),
        ("CALL p4(@a)", &[]),
        ("SELECT @a", &["3"]),
        ("CREATE PROCEDURE p5(a ENUM('x','y')) SELECT a", &[]),
        ("CALL p5(2)", &["y"]),
        ("CALL p5('Y')", &["y"]),
        ("CALL p5('z')", &["ERROR 1265 (01000): Data truncated for column 'a' at row 1"]),
    ])
    .await;
}

/// In strict mode a value that does not fit is an error: a handler of the block takes it, that of a `DEFAULT` only an outer block's (and none when the block has one for it, not active yet), and the variable is NULL after it.
#[tokio::test]
async fn a_failed_assignment() {
    check(&[
        ("CREATE PROCEDURE p1() BEGIN DECLARE v INT DEFAULT 5; DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'caught'; SET v = 'abc'; SELECT v; END", &[]),
        ("CALL p1()", &["caught", "NULL"]),
        ("CREATE PROCEDURE p2() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'outer'; BEGIN DECLARE v INT DEFAULT 'abc'; DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'inner'; SELECT v; END; SELECT 'end'; END", &[]),
        ("CALL p2()", &["ERROR 1366 (HY000): Incorrect integer value: 'abc' for column 'v' at row 1"]),
        ("CREATE PROCEDURE p2b() BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'outer'; BEGIN DECLARE v INT DEFAULT 'abc'; DECLARE CONTINUE HANDLER FOR SQLWARNING SELECT 'inner'; SELECT v; END; SELECT 'end'; END", &[]),
        ("CALL p2b()", &["outer", "NULL", "end"]),
        ("CREATE PROCEDURE p3() BEGIN DECLARE v, w INT DEFAULT 5; DECLARE CONTINUE HANDLER FOR SQLSTATE '22003' SELECT 'range'; SELECT 6, 99999999999 INTO v, w; SELECT v, w; END", &[]),
        ("CALL p3()", &["range", "6\tNULL"]),
        ("CREATE PROCEDURE p4() BEGIN DECLARE v INT DEFAULT 5; DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'caught'; SET v = 1/0; SELECT v; END", &[]),
        ("CALL p4()", &["caught", "NULL"]),
        ("CREATE PROCEDURE p5() BEGIN DECLARE v INT; SET v = 'abc'; SELECT 'not here'; END", &[]),
        ("CALL p5()", &["ERROR 1366 (HY000): Incorrect integer value: 'abc' for column 'v' at row 1"]),
        ("SHOW WARNINGS", &["Error\t1366\tIncorrect integer value: 'abc' for column 'v' at row 1"]),
        ("CREATE PROCEDURE p6() BEGIN DECLARE v DECIMAL(4,1); SET v = 1.25; END", &[]),
        ("CALL p6()", &[]),
        ("SHOW WARNINGS", &["Note\t1265\tData truncated for column 'v' at row 1"]),
        ("CREATE PROCEDURE p7() BEGIN DECLARE v DATE; SET v = '2024-01-31 10:11:12'; END", &[]),
        ("CALL p7()", &[]),
        ("SHOW WARNINGS", &["Note\t1292\tIncorrect date value: '2024-01-31 10:11:12' for column 'v' at row 1"]),
        ("CREATE PROCEDURE p8() BEGIN DECLARE v TIME; SET v = '2024-01-31 10:11:12'; END", &[]),
        ("CALL p8()", &[]),
        ("SHOW WARNINGS", &["Note\t1292\tIncorrect time value: '2024-01-31 10:11:12' for column 'v' at row 1"]),
    ])
    .await;
}

/// Assignments in a body follow the `sql_mode` the routine was made with, its arguments the caller's.
#[tokio::test]
async fn the_routines_own_sql_mode() {
    check(&[
        ("SET sql_mode = ''", &[]),
        ("CREATE PROCEDURE loose(a TINYINT) BEGIN DECLARE v TINYINT; SET v = 999; SELECT a, v; END", &[]),
        ("CALL loose(300)", &["127\t127"]),
        ("SET sql_mode = DEFAULT", &[]),
        ("CREATE PROCEDURE strict(a TINYINT) BEGIN DECLARE v TINYINT; SET v = 999; SELECT a, v; END", &[]),
        ("CALL loose(1)", &["1\t127"]),
        ("CALL loose(300)", &["ERROR 1264 (22003): Out of range value for column 'a' at row 1"]),
        ("CALL strict(1)", &["ERROR 1264 (22003): Out of range value for column 'v' at row 1"]),
        ("SET sql_mode = ''", &[]),
        ("CALL strict(300)", &["ERROR 1264 (22003): Out of range value for column 'v' at row 1"]),
    ])
    .await;
}

/// What MySQL refuses in a declaration, and a parameter's.
#[tokio::test]
async fn types_that_create_refuses() {
    check(&[
        ("CREATE PROCEDURE r1() BEGIN DECLARE v VARCHAR; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '; END' at line 1"]),
        ("CREATE PROCEDURE r2() BEGIN DECLARE v NOSUCH; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'NOSUCH; END' at line 1"]),
        ("CREATE PROCEDURE r3() BEGIN DECLARE v DECIMAL(5,6); END", &["ERROR 1427 (42000): For float(M,D), double(M,D) or decimal(M,D), M must be >= D (column '')."]),
        ("CREATE PROCEDURE r4() BEGIN DECLARE v DECIMAL(66,2); END", &["ERROR 1426 (42000): Too-big precision 66 specified for ''. Maximum is 65."]),
        ("CREATE PROCEDURE r5() BEGIN DECLARE v CHAR(256); END", &["ERROR 1074 (42000): Column length too big for column '' (max = 255); use BLOB or TEXT instead"]),
        ("CREATE PROCEDURE r6() BEGIN DECLARE v ENUM('a','A'); END", &["ERROR 1291 (HY000): Column '' has duplicated value 'a' in ENUM"]),
        ("CREATE PROCEDURE r7() BEGIN DECLARE v DATETIME(7); END", &["ERROR 1426 (42000): Too-big precision 7 specified for ''. Maximum is 6."]),
        ("CREATE PROCEDURE r8() BEGIN DECLARE v BIT(65); END", &["ERROR 1439 (42000): Display width out of range for column '' (max = 64)"]),
        ("CREATE PROCEDURE r9() BEGIN DECLARE v INT NOT NULL; END", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'NOT NULL; END' at line 1"]),
        ("CREATE PROCEDURE r10(a VARCHAR) SELECT a", &["ERROR 1064 (42000): You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near ') SELECT a' at line 1"]),
        ("CREATE PROCEDURE r11(a DECIMAL(5,6)) SELECT a", &["ERROR 1427 (42000): For float(M,D), double(M,D) or decimal(M,D), M must be >= D (column '')."]),
        ("CREATE PROCEDURE r12() BEGIN DECLARE v CHAR(3) CHARACTER SET nosuch; END", &["ERROR 1115 (42000): Unknown character set: 'nosuch'"]),
    ])
    .await;
}

/// A `LIMIT` takes a variable or parameter of an integer type only.
#[tokio::test]
async fn limit_takes_an_integer_variable() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY)", &[]),
        ("INSERT INTO t VALUES (1),(2),(3)", &[]),
        ("CREATE PROCEDURE ok1(n INT UNSIGNED) BEGIN DECLARE o TINYINT DEFAULT 1; SELECT id FROM t ORDER BY id LIMIT o, n; END", &[]),
        ("CALL ok1(1)", &["2"]),
        ("CREATE PROCEDURE no1() BEGIN DECLARE n VARCHAR(5) DEFAULT '2'; SELECT id FROM t LIMIT n; END", &["ERROR 1064 (42000): The variable \"n\" has a non-integer based type near 'n; END' at line 1"]),
        ("CREATE PROCEDURE no2(n DECIMAL(5,0)) SELECT id FROM t LIMIT n", &["ERROR 1064 (42000): The variable \"n\" has a non-integer based type near 'n' at line 1"]),
        ("CREATE PROCEDURE no3(n INT) BEGIN DECLARE x DOUBLE; SELECT id FROM t LIMIT n OFFSET x; END", &["ERROR 1064 (42000): The variable \"x\" has a non-integer based type near 'x; END' at line 1"]),
        ("CREATE PROCEDURE no4() BEGIN DECLARE n INT DEFAULT 1; BEGIN DECLARE n DATE; SELECT id FROM t LIMIT n; END; END", &["ERROR 1064 (42000): The variable \"n\" has a non-integer based type near 'n; END; END' at line 1"]),
        ("CREATE PROCEDURE ok2() BEGIN DECLARE n INT DEFAULT 1; BEGIN DECLARE n DATE; END; SELECT id FROM t ORDER BY id LIMIT n; END", &[]),
        ("CALL ok2()", &["1"]),
        ("CREATE PROCEDURE no5(n YEAR) SELECT id FROM t ORDER BY id LIMIT n", &["ERROR 1064 (42000): The variable \"n\" has a non-integer based type near 'n' at line 1"]),
        ("CREATE PROCEDURE ok3(n BOOL) SELECT id FROM t ORDER BY id LIMIT n", &[]),
        ("CREATE PROCEDURE no6(n BIT(3)) SELECT id FROM t ORDER BY id LIMIT n", &["ERROR 1064 (42000): The variable \"n\" has a non-integer based type near 'n' at line 1"]),
    ])
    .await;
}

/// Variables of a trigger have their types too, and a value that does not fit refuses the row.
#[tokio::test]
async fn variables_of_a_trigger() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, s VARCHAR(10))", &[]),
        ("CREATE TABLE lg (a VARCHAR(10), b DECIMAL(6,3))", &[]),
        ("CREATE TRIGGER tr AFTER INSERT ON t FOR EACH ROW BEGIN DECLARE v VARCHAR(3); DECLARE d DECIMAL(4,1); SET v = NEW.s; SET d = NEW.id / 8; INSERT INTO lg VALUES (v, d); END", &[]),
        ("INSERT INTO t VALUES (2,'abc')", &[]),
        ("SELECT a, b FROM lg", &["abc\t0.300"]),
        ("INSERT INTO t VALUES (3,'abcdef')", &["ERROR 1265 (01000): Data truncated for column 'v' at row 1"]),
        ("SELECT COUNT(*) FROM t", &["1"]),
    ])
    .await;
}

/// A JSON variable is a document, and a DOUBLE one is a DOUBLE.
#[tokio::test]
async fn variables_keep_their_type_in_expressions() {
    check(&[
        ("CREATE PROCEDURE p1() BEGIN DECLARE j JSON DEFAULT '{\"a\": 1}'; SELECT JSON_ARRAY(j), JSON_EXTRACT(j, '$.a'), JSON_SET('{}', '$.x', j); END", &[]),
        ("CALL p1()", &["[{\"a\": 1}]\t1\t{\"x\": {\"a\": 1}}"]),
        ("CREATE PROCEDURE p2() BEGIN DECLARE f DOUBLE DEFAULT 1; SELECT f / 3; END", &[]),
        ("CALL p2()", &["0.3333333333333333"]),
        ("CREATE PROCEDURE p3() BEGIN DECLARE v INT; SET v = 7 / 2; SELECT v, v / 2; END", &[]),
        ("CALL p3()", &["4\t2.0000"]),
        ("CREATE PROCEDURE p4() BEGIN DECLARE s VARCHAR(5) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT 'a'; SELECT s = 'A'; END", &[]),
        ("CALL p4()", &["0"]),
    ])
    .await;
}

/// What `CREATE` refuses now, but an earlier version stored, loads and runs
/// as it did: a type that is none keeps the value as it is, and a `LIMIT`
/// takes a variable of any type that holds a whole number.
#[tokio::test]
async fn a_routine_an_earlier_version_stored_runs() {
    use crate::{catalog, proc};
    let (e, s) = session();
    assert!(run(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY)")
        .await
        .is_empty());
    assert!(run(&e, &s, "INSERT INTO t VALUES (1),(2),(3)")
        .await
        .is_empty());
    let mode = proc::ParamMode::In;
    let stored = [
        (
            "(a VARCHAR, b NOSUCH)",
            "SELECT a, b",
            "'abcdef', 1.25",
            "abcdef\t1.25",
        ),
        ("(a, b INT)", "SELECT a, b", "'x', '7'", "x\t7"),
        (
            "(a INT, b INT)",
            "DECLARE v INT NOT NULL DEFAULT 5; DECLARE w NOSUCH DEFAULT 'q'; SELECT v, w",
            "1, 2",
            "5\tq",
        ),
        (
            "(a VARCHAR(5), b INT)",
            "SELECT id FROM t ORDER BY id LIMIT a",
            "1, 2",
            "1",
        ),
        (
            "(a DOUBLE, b DECIMAL(5,2))",
            "SELECT id FROM t ORDER BY id LIMIT a OFFSET b",
            "1, 2",
            "3",
        ),
    ];
    for (parameters, body, arguments, want) in stored {
        let def = proc::ProcDef {
            params: vec![("a".into(), mode), ("b".into(), mode)],
            body: body.into(),
        };
        let source = catalog::ProcSource {
            name: "old".into(),
            definition: format!("{parameters}\nBEGIN {body}; END"),
            created: 0,
            sql_mode: None,
        };
        s.commit_write(
            vec![
                (catalog::proc_key("old"), bincode::serialize(&def).unwrap()),
                (
                    catalog::procsrc_key("old"),
                    bincode::serialize(&source).unwrap(),
                ),
            ],
            vec![],
        )
        .await
        .unwrap();
        let got = run(&e, &s, &format!("CALL old({arguments})")).await;
        assert_eq!(got, [want], "{parameters} {body}");
    }
}

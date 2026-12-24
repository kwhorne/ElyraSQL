//! Dates and times stored in numeric columns, and text that looks like one.
//! Every expected result is what MySQL 8.4.3 returned for the same statements.

use super::stored_program_tests::check;

/// Each temporal type into each numeric one, from a literal, a CAST, a function and a column.
#[tokio::test]
async fn every_type() {
    check(&[
        ("CREATE TABLE src (id INT, d DATE, dt DATETIME, dt6 DATETIME(6), ts TIMESTAMP(3) NULL, t TIME, t2 TIME(2))", &[]),
        ("INSERT INTO src VALUES (1,'2020-01-02','2020-01-02 03:04:05','2020-01-02 03:04:05.678901','2020-01-02 03:04:05.678','12:34:56','-12:34:56.78'),(2,NULL,NULL,NULL,NULL,NULL,NULL)", &[]),
        ("CREATE TABLE n (id INT, b BIGINT, c DECIMAL(30,8), f DOUBLE, u BIGINT UNSIGNED)", &[]),
        ("INSERT INTO n SELECT id,d,d,d,d FROM src", &[]),
        ("INSERT INTO n SELECT id,dt,dt,dt,dt FROM src WHERE id=1", &[]),
        ("INSERT INTO n SELECT id,dt6,dt6,dt6,dt6 FROM src WHERE id=1", &[]),
        ("INSERT INTO n SELECT id,ts,ts,ts,ts FROM src WHERE id=1", &[]),
        ("INSERT INTO n SELECT id,t,t,t,t FROM src WHERE id=1", &[]),
        ("SELECT * FROM n", &["1\t20200102000000\t20200102.00000000\t20200102\t20200102000000", "2\tNULL\tNULL\tNULL\tNULL", "1\t20200102030405\t20200102030405.00000000\t20200102030405\t20200102030405", "1\t20200102030406\t20200102030405.67890100\t20200102030405.68\t20200102030406", "1\t20200102030406\t20200102030405.67800000\t20200102030405.68\t20200102030406", "1\t123456\t123456.00000000\t123456\t123456"]),
        ("DELETE FROM n", &[]),
        ("INSERT INTO n VALUES (1,DATE '2020-01-02',DATE '2020-01-02',DATE '2020-01-02',DATE '2020-01-02')", &[]),
        ("INSERT INTO n VALUES (2,TIMESTAMP '2020-01-02 03:04:05.6',TIMESTAMP '2020-01-02 03:04:05.6',TIMESTAMP '2020-01-02 03:04:05.6',CAST('2020-01-02 03:04:05' AS DATETIME))", &[]),
        ("INSERT INTO n VALUES (3,TIME '-01:02:03.5',TIME '-01:02:03.5',TIME '-01:02:03.5',CAST('01:02:03' AS TIME))", &[]),
        ("INSERT INTO n VALUES (4,DATE_ADD(DATE '2020-01-31', INTERVAL 1 MONTH),MAKETIME(1,2,3),LAST_DAY('2020-02-01'),TIMESTAMP('2020-01-02'))", &[]),
        ("SELECT * FROM n", &["1\t20200102\t20200102.00000000\t20200102\t20200102", "2\t20200102030406\t20200102030405.60000000\t20200102030405.6\t20200102030405", "3\t-10204\t-10203.50000000\t-10203.5\t10203", "4\t20200229\t10203.00000000\t20200229\t20200102000000"]),
        ("INSERT INTO n (id,u) VALUES (5,TIME '-01:02:03')", &["ERROR 1264 (22003): Out of range value for column 'u' at row 1"]),
        ("DROP TABLE src, n", &[]),
    ])
    .await;
}

/// A number out of the column's range is 1264, clamped outside strict mode.
#[tokio::test]
async fn ranges() {
    check(&[
        ("CREATE TABLE r (id INT, i INT, s SMALLINT, y YEAR, c DECIMAL(6,2), x BIT(32))", &[]),
        ("INSERT INTO r (id,i) VALUES (1,DATE '2020-01-02')", &[]),
        ("INSERT INTO r (id,i) VALUES (1,TIMESTAMP '2020-01-02 03:04:05')", &["ERROR 1264 (22003): Out of range value for column 'i' at row 1"]),
        ("INSERT INTO r (id,s) VALUES (1,DATE '2020-01-02')", &["ERROR 1264 (22003): Out of range value for column 's' at row 1"]),
        ("INSERT INTO r (id,c) VALUES (1,DATE '2020-01-02')", &["ERROR 1264 (22003): Out of range value for column 'c' at row 1"]),
        ("INSERT INTO r (id,s) VALUES (2,TIME '01:02:03')", &[]),
        ("INSERT INTO r (id,y) VALUES (3,DATE '2020-01-02')", &[]),
        ("SET sql_mode=''", &[]),
        ("INSERT INTO r (id,i,s,c) VALUES (4,TIMESTAMP '2020-01-02 03:04:05',DATE '2020-01-02',DATE '2020-01-02')", &[]),
        ("SHOW WARNINGS", &["Warning\t1264\tOut of range value for column 'i' at row 1", "Warning\t1264\tOut of range value for column 's' at row 1", "Warning\t1264\tOut of range value for column 'c' at row 1"]),
        ("SELECT id,i,s,y,c FROM r", &["1\t20200102\tNULL\tNULL\tNULL", "2\tNULL\t10203\tNULL\tNULL", "3\tNULL\tNULL\t2020\tNULL", "4\t2147483647\t32767\tNULL\t9999.99"]),
        ("DROP TABLE r", &[]),
    ])
    .await;
}

/// Text that looks like a date is not one: 1265 where it starts with a number, 1366 where not.
#[tokio::test]
async fn text() {
    check(&[
        ("CREATE TABLE x (i INT, c DECIMAL(10,2), f DOUBLE)", &[]),
        (
            "INSERT INTO x (i) VALUES ('2020-01-02')",
            &["ERROR 1265 (01000): Data truncated for column 'i' at row 1"],
        ),
        (
            "INSERT INTO x (i) VALUES ('abc')",
            &["ERROR 1366 (HY000): Incorrect integer value: 'abc' for column 'i' at row 1"],
        ),
        (
            "INSERT INTO x (c) VALUES ('abc')",
            &["ERROR 1366 (HY000): Incorrect decimal value: 'abc' for column 'c' at row 1"],
        ),
        (
            "INSERT INTO x (f) VALUES ('2020-01-02')",
            &["ERROR 1265 (01000): Data truncated for column 'f' at row 1"],
        ),
        ("SET sql_mode=''", &[]),
        (
            "INSERT INTO x VALUES ('2020-01-02','2020-01-02','2020-01-02')",
            &[],
        ),
        (
            "SHOW WARNINGS",
            &[
                "Warning\t1265\tData truncated for column 'i' at row 1",
                "Note\t1265\tData truncated for column 'c' at row 1",
                "Warning\t1265\tData truncated for column 'f' at row 1",
            ],
        ),
        ("SELECT * FROM x", &["2020\t2020.00\t2020"]),
        ("DROP TABLE x", &[]),
    ])
    .await;
}

/// UPDATE, REPLACE, ON DUPLICATE KEY UPDATE, joins and column defaults store the number too.
#[tokio::test]
async fn statements() {
    check(&[
        ("CREATE TABLE s (id INT PRIMARY KEY, b BIGINT, d DATE, e BIGINT DEFAULT (DATE '2021-03-04'))", &[]),
        ("INSERT INTO s (id,b,d) VALUES (1,0,'2020-01-02'),(2,0,'2020-05-06')", &[]),
        ("UPDATE s SET b=d WHERE id=1", &[]),
        ("UPDATE s SET b=DATE '2022-07-08' WHERE id=2", &[]),
        ("SELECT * FROM s", &["1\t20200102000000\t2020-01-02\t20210304", "2\t20220708\t2020-05-06\t20210304"]),
        ("REPLACE INTO s (id,b,d) VALUES (1,CAST('2020-01-02' AS DATE),NULL)", &[]),
        ("INSERT INTO s (id,b) VALUES (2,1) ON DUPLICATE KEY UPDATE b=TIMESTAMP(d)", &[]),
        ("SELECT * FROM s", &["1\t20200102\tNULL\t20210304", "2\t20200506000000\t2020-05-06\t20210304"]),
        ("UPDATE s a JOIN s z ON a.id=1 AND z.id=2 SET a.b=z.d", &[]),
        ("SELECT id,b FROM s", &["1\t20200506000000", "2\t20200506000000"]),
        ("PREPARE p FROM 'UPDATE s SET b=DATE_ADD(d, INTERVAL ? DAY) WHERE id=2'", &[]),
        ("SET @n=1", &[]),
        ("EXECUTE p USING @n", &[]),
        ("SELECT id,b FROM s", &["1\t20200506000000", "2\t20200507"]),
        ("SET @d=DATE '2020-01-02'", &[]),
        ("UPDATE s SET b=@d WHERE id=1", &["ERROR 1265 (01000): Data truncated for column 'b' at row 1"]),
        ("DROP TABLE s", &[]),
    ])
    .await;
}

/// Triggers and the variables of a procedure.
#[tokio::test]
async fn programs() {
    check(&[
        ("CREATE TABLE g (id INT PRIMARY KEY, b BIGINT, d DATE)", &[]),
        ("CREATE TRIGGER gb BEFORE INSERT ON g FOR EACH ROW SET NEW.b=NEW.d", &[]),
        ("INSERT INTO g VALUES (1,5,'2020-01-02')", &[]),
        ("SELECT * FROM g", &["1\t20200102000000\t2020-01-02"]),
        ("CREATE PROCEDURE gp() BEGIN DECLARE x BIGINT DEFAULT DATE '2020-01-02'; DECLARE y BIGINT; DECLARE z INT; SET y=TIMESTAMP '2020-01-02 03:04:05'; SELECT x,y; SET z=TIME '10:11:12'; SELECT z; SET z=TIMESTAMP '2020-01-02 03:04:05'; END", &[]),
        ("CALL gp()", &["20200102\t20200102030405", "101112", "ERROR 1264 (22003): Out of range value for column 'z' at row 1"]),
        ("DROP PROCEDURE gp", &[]),
        ("DROP TABLE g", &[]),
    ])
    .await;
}

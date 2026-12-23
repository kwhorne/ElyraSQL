//! Subqueries as operands, user variables, bit operators, and the warnings of
//! comparisons.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or its error.

use super::stored_program_tests::check;
use super::{Engine, Privilege};

#[tokio::test]
async fn subqueries_as_operands() {
    check(&[
        ("CREATE TABLE p (id INT PRIMARY KEY, s VARCHAR(20), n INT)", &[]),
        ("CREATE TABLE c (pid INT, w VARCHAR(20), k INT)", &[]),
        ("INSERT INTO p VALUES (1,'apple',3),(2,'banana',7),(3,NULL,NULL),(4,'cherry',9)", &[]),
        ("INSERT INTO c VALUES (1,'a%',2),(2,'x%',8),(4,'%y',9)", &[]),
        ("SELECT (SELECT MAX(s) FROM p) LIKE 'c%', 'apple' LIKE (SELECT w FROM c WHERE pid = 1), (SELECT 5) IN (1,5), (SELECT 5) BETWEEN 1 AND (SELECT 4), (SELECT 'a') REGEXP '^A$', (SELECT NULL) LIKE 'a'", &["1\t1\t1\t0\t1\tNULL"]),
        ("SELECT id FROM p WHERE s LIKE (SELECT w FROM c WHERE c.pid = p.id)", &["1", "4"]),
        ("SELECT id FROM p WHERE (SELECT w FROM c WHERE c.pid = p.id) LIKE 'x%'", &["2"]),
        ("SELECT id FROM p WHERE n BETWEEN (SELECT k FROM c WHERE c.pid = p.id) AND 9", &["1", "4"]),
        ("SELECT id FROM p WHERE (SELECT k FROM c WHERE c.pid = p.id) IN (2,9)", &["1", "4"]),
        ("SELECT id, CASE (SELECT k FROM c WHERE c.pid = p.id) WHEN 8 THEN 'eight' ELSE 'no' END, -(SELECT k FROM c WHERE c.pid = p.id), (SELECT k FROM c WHERE c.pid = p.id) IS NULL FROM p", &["1\tno\t-2\t0", "2\teight\t-8\t0", "3\tno\tNULL\t1", "4\tno\t-9\t0"]),
        ("SELECT id FROM p WHERE (SELECT id, k FROM c) LIKE 'a'", &["ERROR 1241 (21000): Operand should contain 1 column(s)"]),
        ("SELECT (SELECT s FROM p) LIKE 'a'", &["ERROR 1242 (21000): Subquery returns more than 1 row"]),
        ("SELECT p.id, SUM(c.k) FROM p JOIN c ON c.pid = p.id GROUP BY p.id HAVING (SELECT MAX(k) FROM c) IN (SUM(c.k), 1)", &["4\t9"]),
    ])
    .await;
}

/// A string's collation stays with the variable.
#[tokio::test]
async fn user_variables() {
    check(&[
        ("CREATE TABLE m (id INT PRIMARY KEY, s VARCHAR(20))", &[]),
        ("INSERT INTO m VALUES (1,'hello'),(2,'HELLO')", &[]),
        ("SET @u = 'A' COLLATE utf8mb4_bin, @c = 'A', @b = x'41', @n = 5, @z = NULL", &[]),
        ("SELECT @u = 'a', @c = 'a', @b = 'a', 'a' = @u, @u IN ('a'), @u LIKE 'a', STRCMP(@u,'a'), @u BETWEEN 'a' AND 'b'", &["0\t1\t0\t0\t0\t0\t-1\t0"]),
        ("SELECT COLLATION(@u), COLLATION(@c), COLLATION(@b), COLLATION(@n), COLLATION(@z), COLLATION(@nope)", &["utf8mb4_bin\tutf8mb4_0900_ai_ci\tbinary\tbinary\tbinary\tbinary"]),
        ("SELECT COERCIBILITY(@u), COERCIBILITY(@c), COERCIBILITY(@n), COERCIBILITY(@z), COLLATION(CONCAT(@u,'x'))", &["2\t2\t2\t2\tutf8mb4_bin"]),
        ("SET @h = 'HELLO' COLLATE utf8mb4_bin, @i = 'hello', @v = @u", &[]),
        ("SELECT GROUP_CONCAT(id) FROM m WHERE s = @h", &["2"]),
        ("SELECT GROUP_CONCAT(id) FROM m WHERE s = @i", &["1,2"]),
        ("SELECT @v = 'a', COLLATION(@v), COALESCE(@z, @u) = 'a', @u COLLATE utf8mb4_0900_ai_ci = 'a'", &["0\tutf8mb4_bin\t0\t1"]),
        ("SET @x = (SELECT MAX(id) FROM m)", &[]),
        ("SELECT s COLLATE utf8mb4_bin FROM m WHERE id = 1 INTO @s", &[]),
        ("SELECT @x, @s = 'HELLO', COLLATION(@s)", &["2\t0\tutf8mb4_bin"]),
        ("PREPARE q FROM 'SELECT ? = \"a\", COLLATION(?)'", &[]),
        ("EXECUTE q USING @u, @u", &["1\tutf8mb4_0900_ai_ci"]),
        ("EXECUTE q USING @c, @c", &["1\tutf8mb4_0900_ai_ci"]),
    ])
    .await;
}

#[tokio::test]
async fn bit_operators() {
    check(&[
        ("SELECT 'a'|0, '5x'&7, '1.6'|0, 1.6|0, 1.5e0|0, -1.5|0, '1e2'|0, NULL|1, 1e30|0, DATE'2024-01-02'|0", &["0\t5\t1\t2\t2\t18446744073709551614\t1\tNULL\t9223372036854775807\t20240102"]),
        ("SELECT 1<<63, 1<<64, 1<<-1, ~1, ~'5x', x'05'|1, HEX(_binary'a'|_binary'b'), HEX(~_binary x'0f'), HEX(_binary'ab'<<9), HEX(_binary'ab'>>1), BIT_COUNT(_binary'ab'), BIT_COUNT(-1), BIT_COUNT('5x')", &["9223372036854775808\t0\t0\t18446744073709551614\t18446744073709551610\t5\t63\tF0\tC400\t30B1\t6\t64\t2"]),
        ("SELECT _binary'ab' | _binary'a'", &["ERROR 3513 (HY000): Binary operands of bitwise operators must be of equal length"]),
        ("SELECT -99999999999999999999.5|0", &["9223372036854775808"]),
    ])
    .await;
}

/// One for each value that is read.
#[tokio::test]
async fn warnings_of_comparisons() {
    check(&[
        ("CREATE TABLE m (id INT PRIMARY KEY, s VARCHAR(20))", &[]),
        ("INSERT INTO m VALUES (1,'7x'),(2,'8')", &[]),
        (
            "SELECT s IN (7,8), s BETWEEN 1 AND 7 FROM m",
            &["1\t1", "1\t0"],
        ),
        (
            "SHOW WARNINGS",
            &[
                "Warning\t1292\tTruncated incorrect DOUBLE value: '7x'",
                "Warning\t1292\tTruncated incorrect DOUBLE value: '7x'",
            ],
        ),
        (
            "SELECT CASE s WHEN 7 THEN 'seven' WHEN 8 THEN 'eight' END FROM m",
            &["seven", "eight"],
        ),
        (
            "SHOW WARNINGS",
            &["Warning\t1292\tTruncated incorrect DOUBLE value: '7x'"],
        ),
        ("SELECT id FROM m WHERE s IN (0,8)", &["2"]),
        (
            "SHOW WARNINGS",
            &["Warning\t1292\tTruncated incorrect DOUBLE value: '7x'"],
        ),
        (
            "SELECT 'x' + 1, '2y' * 1.5, NULLIF('3z',3)",
            &["1\t3\tNULL"],
        ),
        (
            "SHOW WARNINGS",
            &[
                "Warning\t1292\tTruncated incorrect DOUBLE value: 'x'",
                "Warning\t1292\tTruncated incorrect DOUBLE value: '2y'",
                "Warning\t1292\tTruncated incorrect DOUBLE value: '3z'",
            ],
        ),
    ])
    .await;
}

/// Binary strings in documents, and what is true of a document.
#[tokio::test]
async fn json_values() {
    check(&[
        ("CREATE TABLE j (id INT PRIMARY KEY, vb VARBINARY(9), bl BLOB, d JSON)", &[]),
        ("INSERT INTO j VALUES (1,'abc','abc','0'),(2,'x','x','\"0\"'),(3,NULL,NULL,'null'),(4,'','','[]')", &[]),
        ("SELECT JSON_ARRAY(vb, bl), JSON_OBJECT('a', vb) FROM j", &["[\"base64:type15:YWJj\", \"base64:type252:YWJj\"]\t{\"a\": \"base64:type15:YWJj\"}", "[\"base64:type15:eA==\", \"base64:type252:eA==\"]\t{\"a\": \"base64:type15:eA==\"}", "[null, null]\t{\"a\": null}", "[\"base64:type15:\", \"base64:type252:\"]\t{\"a\": \"base64:type15:\"}"]),
        ("SELECT id, IF(d,'true','false'), d IS TRUE, NOT d FROM j", &["1\tfalse\t0\t1", "2\tfalse\t1\t0", "3\tfalse\t1\t0", "4\tfalse\t1\t0"]),
        ("SELECT id FROM j WHERE d", &["2", "3", "4"]),
        ("SELECT JSON_EXTRACT(vb,'$') FROM j", &["ERROR 3144 (22032): Cannot create a JSON value from a string with CHARACTER SET 'binary'."]),
        ("SELECT JSON_QUOTE(1)", &["ERROR 3064 (HY000): Incorrect type for argument 1 in function json_quote."]),
        ("SELECT JSON_OBJECT(NULL,1)", &["ERROR 3158 (22032): JSON documents may not contain NULL member names."]),
        ("SELECT JSON_VALID('1'), JSON_VALID(1), JSON_VALID(NULL), JSON_CONTAINS('[1,2]','2'), JSON_EXTRACT('{\"a\":1}',NULL)", &["1\t0\tNULL\t1\tNULL"]),
    ])
    .await;
}

/// Of a table the account may not read, no operand gives anything away.
#[tokio::test]
async fn a_subquery_as_an_operand_takes_select() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE sec (a INT, s VARCHAR(9))",
        "INSERT INTO sec VALUES (1, 'x')",
        "CREATE TABLE pub (a INT, s VARCHAR(9))",
        "INSERT INTO pub VALUES (1, 'x')",
        "CREATE USER u IDENTIFIED BY 'u-secret-1'",
        "GRANT SELECT ON pub TO u",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.expect(sql);
    }
    for sql in [
        "SET @x = (SELECT MAX(s) FROM sec)",
        "DO (SELECT s FROM sec)",
        "SELECT (SELECT s FROM sec) LIKE 'x'",
        "SELECT a FROM pub WHERE s RLIKE (SELECT s FROM sec)",
        "SELECT a FROM pub WHERE a BETWEEN (SELECT a FROM sec) AND 5",
        "SELECT a FROM pub p WHERE (SELECT s FROM sec q WHERE q.a = p.a) LIKE 'x'",
        "SELECT COUNT(DISTINCT a, (SELECT s FROM sec)) FROM pub",
        "SELECT ~(SELECT a FROM sec)",
        "SELECT SLEEP((SELECT a FROM sec))",
    ] {
        let error = e.execute_as(sql, Privilege::Read, "u", &s).await.err();
        assert_eq!(
            error.expect(sql).to_string(),
            "SELECT command denied to user 'u'@'localhost' for table 'sec'",
            "{sql}"
        );
    }
}

/// `^` binds above `*` and below the signs.
#[tokio::test]
async fn xor_of_bits_binds_as_in_mysql() {
    check(&[
        (
            "SELECT 6 & 5 ^ 3, 2 ^ 3 * 4, 2 * 3 ^ 1, 5 | 1 ^ 1, 7 DIV 2 ^ 1, 7 MOD 3 ^ 1",
            &["6\t4\t4\t5\t2\t1"],
        ),
        (
            "SELECT -2 ^ 3, !0 ^ 1, ~5 ^ 2, -2 * 3, - -2, -5 % 3, 10 - 2 - 3, -9223372036854775808",
            &["18446744073709551613\t0\t18446744073709551608\t-6\t2\t-2\t5\t-9223372036854775808"],
        ),
    ])
    .await;
}

//! String functions: padding, case, quoting, sets of strings, positions and
//! numbers in other bases.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or its error.

use super::stored_program_tests::check;

/// What pads, with nothing to pad with; and binary strings, which have no case.
#[tokio::test]
async fn padding_and_case() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, s VARCHAR(20), b VARBINARY(20), f BINARY(3), l BLOB, n INT)", &[]),
        ("INSERT INTO t VALUES (1,'aB','aB','aB','aB',5),(2,'é','é','x','x',NULL),(3,NULL,NULL,NULL,NULL,-1)", &[]),
        ("SELECT RPAD('a',5,''), RPAD('a',5,NULL), RPAD('a',-1,'x'), RPAD('abc',2,''), RPAD('a',NULL,'x'), LPAD('a',5,''), LPAD('a',5,NULL), LPAD('a',-1,'x'), LPAD('abc',2,'')", &["\tNULL\tNULL\tab\tNULL\t\tNULL\tNULL\tab"]),
        ("SELECT RPAD(s,n,'xy'), LPAD(s,4,s), RPAD(n,3,0) FROM t", &["aBxyx\taBaB\t500", "NULL\téééé\tNULL", "NULL\tNULL\t-10"]),
        ("SELECT UPPER(b), LOWER(b), HEX(UPPER(f)), LOWER(l), UPPER(s), LCASE(s), UCASE(b) FROM t", &["aB\taB\t614200\taB\tAB\tab\taB", "é\té\t780000\tx\tÉ\té\té", "NULL\tNULL\tNULL\tNULL\tNULL\tNULL\tNULL"]),
        ("SELECT UPPER(_binary 'a'), LOWER(CAST('A' AS BINARY)), UPPER(x'61'), UPPER(CONVERT(b USING utf8mb4)), UPPER(CONCAT(b,'x')), UPPER(COALESCE(b,'x')) FROM t WHERE id = 1", &["a\tA\ta\tAB\taBx\taB"]),
        ("SELECT COLLATION(UPPER(b)), COLLATION(UPPER(s)), COLLATION(RPAD(b,3,'x')) FROM t WHERE id = 1", &["binary\tutf8mb4_0900_ai_ci\tbinary"]),
    ])
    .await;
}

#[tokio::test]
async fn quoting_and_sets() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, s VARCHAR(20), n INT)", &[]),
        ("INSERT INTO t VALUES (1,'it''s',5),(2,'a\\\\b\\Zc',NULL),(3,NULL,0)", &[]),
        ("SELECT QUOTE(s), QUOTE(n) FROM t", &["'it\\'s'\t'5'", "'a\\\\b\\Zc'\tNULL", "NULL\t'0'"]),
        ("SELECT MAKE_SET(n,'a','b','c'), MAKE_SET(3,s,NULL,'z'), MAKE_SET(1|4,'x','y','z') FROM t", &["a,c\tit's\tx,z", "NULL\ta\\b\u{1a}c\tx,z", "\t\tx,z"]),
        ("SELECT EXPORT_SET(n,'Y','N',',',4), EXPORT_SET(6,'1','0','',10), EXPORT_SET(1,NULL,'0'), LENGTH(EXPORT_SET(1,'a','b')), EXPORT_SET(5,'Y','N',',',-1) = EXPORT_SET(5,'Y','N',',',64) FROM t", &["Y,N,Y,N\t0110000000\tNULL\t127\t1", "NULL\t0110000000\tNULL\t127\t1", "N,N,N,N\t0110000000\tNULL\t127\t1"]),
        ("SELECT INTERVAL(5,1,5,10), INTERVAL(0,1), INTERVAL(NULL,1), INTERVAL(23,1,15,17,30,44,200), INTERVAL(n,0,3) FROM t", &["2\t0\t-1\t3\t2", "2\t0\t-1\t3\t-1", "2\t0\t-1\t3\t1"]),
        ("SELECT BIT_LENGTH('é'), BIT_LENGTH(NULL), BIT_LENGTH(x'0102'), BIT_LENGTH(n) FROM t", &["16\tNULL\t16\t8", "16\tNULL\t16\tNULL", "16\tNULL\t16\t8"]),
        ("SELECT ELT(1,'a','b'), ELT(0,'a'), ELT(3,'a','b'), ELT(NULL,'a'), FIELD('b','a','B'), FIELD(2,1,'2'), FIELD(NULL,NULL)", &["a\tNULL\tNULL\tNULL\t2\t2\t0"]),
        ("SELECT JSON_QUOTE(s) = '\"it''s\"', JSON_QUOTE('A') = '\"A\"', JSON_QUOTE('A') = '\"a\"' FROM t WHERE id = 1", &["1\t1\t0"]),
    ])
    .await;
}

#[tokio::test]
async fn positions() {
    check(&[
        ("SELECT LOCATE('b','abcb',3), LOCATE('b','abcb',0), LOCATE('b','abcb',-1), LOCATE('','abc',4), LOCATE('','abc',5), LOCATE(NULL,'a',1), LOCATE('b','abc',NULL), LOCATE('B','abc',1), LOCATE('B',_binary'abc',1), LOCATE('é','aéé',3)", &["4\t0\t0\t4\t0\tNULL\tNULL\t2\t0\t3"]),
        ("SELECT 'Hello' SOUNDS LIKE 'hallo', 'a' SOUNDS LIKE 'b', NULL SOUNDS LIKE 'a', NOT 'a' SOUNDS LIKE 'a', 'a' SOUNDS LIKE 'a' AND 1", &["1\t0\tNULL\t0\t1"]),
        ("SELECT SUBSTRING_INDEX('a.b.c','.',-2), SUBSTRING_INDEX('a.b.c','',1), INSERT('abc',2,1,'xyz'), INSERT('abc',9,1,'x'), REPEAT('ab',-1), REVERSE('aé')", &["b.c\t\taxyzc\tabc\t\téa"]),
        ("SELECT TRIM(' a '), TRIM(LEADING 'x' FROM 'xxa'), TRIM('ab' FROM 'ababcab'), TRIM(NULL FROM 'a'), HEX(TRIM('\\ta\\n'))", &["a\ta\tc\tNULL\t09610A"]),
    ])
    .await;
}

#[tokio::test]
async fn bases_and_bytes() {
    check(&[
        ("SELECT HEX(1.5), HEX(CAST(1.7 AS DOUBLE)), HEX(-1), HEX('é'), HEX(NULL), HEX(2.5e0), HEX(DATE'2024-01-02')", &["2\t1\tFFFFFFFFFFFFFFFF\tC3A9\tNULL\t2\t323032342D30312D3032"]),
        ("SELECT CONV('ff',16,10), CONV(-1,10,16), CONV(-1,10,-16), CONV('z',36,2), CONV('9',8,10), CONV('a',10,99), BIN(5), OCT('9x')", &["255\tFFFFFFFFFFFFFFFF\t-1\t100011\t0\tNULL\t101\t11"]),
        ("SELECT NULLIF(x'05',5), NULLIF('A','a'), NULLIF(_binary'A','a'), NULLIF(1,NULL), NULLIF(NULL,1)", &["NULL\tNULL\tA\t1\tNULL"]),
        ("SELECT _binary b'1000001', _utf8mb4 b'1000001', HEX(_binary b'101'), HEX(_utf8mb4 b'101'), HEX(b'101'), _utf8mb4 x'41'", &["A\tA\t05\t05\t05\tA"]),
        ("SELECT HEX(COMPRESS('')), UNCOMPRESSED_LENGTH(COMPRESS('abcabc')), UNCOMPRESS(COMPRESS('abc')), COMPRESS(NULL), UNCOMPRESS('')", &["\t6\tabc\tNULL\t"]),
        ("SELECT TO_BASE64('abc'), FROM_BASE64('YWJj'), FROM_BASE64('?'), CHAR(77,121,NULL,83), HEX(CHAR(256)), CHAR(0x41 USING utf8mb4), HEX(UNHEX('g')), COLLATION(UNHEX('41'))", &["YWJj\tabc\tNULL\tMyS\t0100\tA\tNULL\tbinary"]),
        ("SELECT CAST('abc' AS CHAR(2)), CAST('aé' AS BINARY(2)) = x'61c3', CONVERT('é' USING ascii), HEX(CONVERT('é' USING latin1)), CONVERT('abc', CHAR(1))", &["ab\t1\t?\tE9\ta"]),
        ("SHOW WARNINGS", &["Warning\t1292\tTruncated incorrect CHAR(2) value: 'abc'", "Warning\t1292\tTruncated incorrect BINARY(2) value: 'a\\xC3\\xA9'", "Warning\t1292\tTruncated incorrect CHAR(1) value: 'abc'"]),
        ("SELECT STRCMP('a','B'), STRCMP(2,10), STRCMP(_binary'a','B'), GREATEST('B','a'), LEAST('B','a'), GREATEST(_binary'B','a'), GREATEST('10',9), GREATEST(1,NULL)", &["-1\t1\t1\tB\ta\ta\t9\tNULL"]),
    ])
    .await;
}

/// Not in a generated column, a CHECK or a DEFAULT: what gives another value
/// each time.
#[tokio::test]
async fn in_a_definition() {
    check(&[
        ("CREATE TABLE t (a INT, b DOUBLE GENERATED ALWAYS AS (RAND()))", &["ERROR 3763 (HY000): Expression of generated column 'b' contains a disallowed function: rand."]),
        ("CREATE TABLE t (a INT, b INT GENERATED ALWAYS AS (SLEEP(1)))", &["ERROR 3763 (HY000): Expression of generated column 'b' contains a disallowed function: sleep."]),
        ("CREATE TABLE t (a INT, CHECK (a < UNIX_TIMESTAMP()))", &["ERROR 3814 (HY000): An expression of a check constraint 't_chk_1' contains disallowed function: unix_timestamp."]),
        ("CREATE TABLE t (a INT, b INT DEFAULT (SLEEP(0)))", &["ERROR 3770 (HY000): Default value expression of column 'b' contains a disallowed function: sleep."]),
        ("CREATE TABLE t (s VARCHAR(9), g INT GENERATED ALWAYS AS (LOCATE('b',s,2)) STORED, h VARCHAR(20) GENERATED ALWAYS AS (QUOTE(s)), r DOUBLE DEFAULT (RAND(3)), CHECK (BIT_LENGTH(s) < 60))", &[]),
        ("INSERT INTO t (s) VALUES ('abcb'),(NULL)", &[]),
        ("SELECT s, g, h, ROUND(r,5) FROM t", &["abcb\t2\t'abcb'\t0.90577", "NULL\tNULL\tNULL\t0.37308"]),
        ("ALTER TABLE t ADD COLUMN u VARCHAR(40) GENERATED ALWAYS AS (UUID())", &["ERROR 3763 (HY000): Expression of generated column 'u' contains a disallowed function: uuid."]),
    ])
    .await;
}

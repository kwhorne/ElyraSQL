//! `REGEXP_LIKE`, `REGEXP_INSTR`, `REGEXP_SUBSTR` and `REGEXP_REPLACE` with their
//! positions, occurrences and match types.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or its error.

use super::stored_program_tests::check;

#[tokio::test]
async fn positions_and_occurrences() {
    check(&[
        ("SELECT REGEXP_INSTR('dog cat dog','dog'), REGEXP_INSTR('dog cat dog','dog',2), REGEXP_INSTR('aa aaa aaaa','a{2}',1,2), REGEXP_INSTR('dog cat dog','dog',1,2,1), REGEXP_INSTR('abc','x'), REGEXP_INSTR(NULL,'x'), REGEXP_INSTR('abc','B',1,1,0,'c')", &["1\t9\t4\t12\t0\tNULL\t0"]),
        ("SELECT REGEXP_REPLACE('a b c','b','X'), REGEXP_REPLACE('abc def ghi','[a-z]+','X',1,3), REGEXP_REPLACE('aaa','a','b',2), REGEXP_REPLACE('aaa','a','b',1,0), REGEXP_REPLACE('abc','(b)','<$1>'), REGEXP_REPLACE('ABC','b','x',1,0,'c'), REGEXP_REPLACE('abc',NULL,'x')", &["a X c\tabc def X\tabb\tbbb\ta<b>c\tABC\tNULL"]),
        ("SELECT REGEXP_SUBSTR('abc def ghi','[a-z]+'), REGEXP_SUBSTR('abc def ghi','[a-z]+',1,3), REGEXP_SUBSTR('abc def ghi','[a-z]+',6), REGEXP_SUBSTR('abc','x'), REGEXP_SUBSTR('éa é','é',2)", &["abc\tghi\tef\tNULL\té"]),
        ("SELECT REGEXP_LIKE('a','A'), REGEXP_LIKE('a','A','c'), REGEXP_LIKE('a\\nb','^b'), REGEXP_LIKE('a\\nb','^b','m'), REGEXP_LIKE('a\\nb','a.b'), REGEXP_LIKE('a\\nb','a.b','n'), REGEXP_LIKE('a','A','ci'), REGEXP_LIKE('a','A','ic')", &["1\t0\t0\t1\t0\t1\t1\t0"]),
        ("SELECT 'é' REGEXP '^.$', 'Michael!' REGEXP '.*', 'a' REGEXP '[[:alpha:]]', 'a b' REGEXP 'a\\\\sb', 'a' RLIKE BINARY 'A'", &["ERROR 3995 (HY000): Character set 'utf8mb4_0900_ai_ci' cannot be used in conjunction with 'binary' in call to regexp_like."]),
    ])
    .await;
}

/// By the collation of the column, and a pattern from each row.
#[tokio::test]
async fn columns() {
    check(&[
        ("CREATE TABLE t (id INT, s VARCHAR(20), c VARCHAR(20) COLLATE utf8mb4_bin, p VARCHAR(20))", &[]),
        ("INSERT INTO t VALUES (1,'Abc','Abc','^a'),(2,'xyz','xyz','Y'),(3,NULL,NULL,'a'),(4,'q','q',NULL)", &[]),
        ("SELECT id, s REGEXP p, c REGEXP p, REGEXP_INSTR(s,p), REGEXP_REPLACE(c,'a','-'), REGEXP_SUBSTR(s,p) FROM t", &["1\t1\t0\t1\tAbc\tA", "2\t1\t0\t2\txyz\ty", "3\tNULL\tNULL\tNULL\tNULL\tNULL", "4\tNULL\tNULL\tNULL\tq\tNULL"]),
        ("SELECT id FROM t WHERE s RLIKE (SELECT MAX(p) FROM t)", &["2"]),
    ])
    .await;
}

#[tokio::test]
async fn errors() {
    check(&[
        ("SELECT REGEXP_LIKE('a','(')", &["ERROR 3691 (HY000): Mismatched parenthesis in regular expression."]),
        ("SELECT REGEXP_LIKE('a','')", &["ERROR 3685 (HY000): Illegal argument to a regular expression."]),
        ("SELECT REGEXP_LIKE('a','a','x')", &["ERROR 1210 (HY000): Incorrect arguments to regexp_like"]),
        ("SELECT REGEXP_INSTR('abc','b',9)", &["ERROR 3686 (HY000): Index out of bounds in regular expression search."]),
        ("SELECT REGEXP_INSTR('abc','b',-9223372036854775808)", &["ERROR 3686 (HY000): Index out of bounds in regular expression search."]),
        ("SELECT LOCATE('b','abc',-9223372036854775808)", &["0"]),
        ("SELECT 'a' REGEXP REPEAT('(a|b)',4000000)", &["ERROR 3700 (HY000): The regular expression pattern exceeds limits on size or complexity."]),
        ("SELECT REGEXP_REPLACE('abc','b','x',0)", &["ERROR 1583 (42000): Incorrect parameters in the call to native function 'regexp_replace'"]),
        ("SELECT REGEXP_LIKE('a', _binary'a')", &["ERROR 3995 (HY000): Character set 'utf8mb4_0900_ai_ci' cannot be used in conjunction with 'binary' in call to regexp_like."]),
        ("SELECT REGEXP_INSTR('a','a',1,1,2)", &["ERROR 1210 (HY000): Incorrect arguments to regexp_instr: return_option must be 1 or 0."]),
    ])
    .await;
}

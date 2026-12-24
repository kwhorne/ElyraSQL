//! BIT values through subqueries, conditionals, windows, JSON, unions and
//! assignments. Every expected result is what MySQL 8.4.3 returned for the same
//! statements.

use super::stored_program_tests::check;

/// A BIT read by a subquery is still one: its bytes in a string, its number in arithmetic.
#[tokio::test]
async fn subqueries() {
    check(&[
        ("CREATE TABLE b (id INT, b BIT(8), c BIT(16), n INT)", &[]),
        ("INSERT INTO b VALUES (1,65,16706,1),(2,NULL,NULL,2),(3,66,65,3)", &[]),
        ("SELECT HEX(CONCAT((SELECT b FROM b WHERE id=1),'x')), (SELECT b FROM b WHERE id=1)+0", &["4178\t65"]),
        ("SELECT id, CONCAT(CAST((SELECT x.b FROM b x WHERE x.id=o.id) AS CHAR),'|') FROM b o", &["1\tA|", "2\tNULL", "3\tB|"]),
        ("SELECT id, (SELECT CONCAT(o.b,'x')) FROM b o", &["1\tAx", "2\tNULL", "3\tBx"]),
        ("SELECT id FROM b o WHERE EXISTS (SELECT 1 FROM b x WHERE x.b=o.b AND CONCAT(o.b,'')='A')", &["1"]),
        ("CREATE VIEW vb AS SELECT id, IF(n=1,b,c) x, (SELECT MAX(y.n) FROM b y) m FROM b", &[]),
        ("SELECT id, x+0, m FROM vb", &["1\t65\t3", "2\tNULL\t3", "3\t65\t3"]),
        ("DROP VIEW vb", &[]),
        ("DROP TABLE b", &[]),
    ])
    .await;
}

/// IF, CASE and NULLIF give bytes; COALESCE, IFNULL, GREATEST and LEAST give the digits.
#[tokio::test]
async fn conditionals() {
    check(&[
        ("CREATE TABLE b (id INT, b BIT(8), c BIT(16), n INT)", &[]),
        ("INSERT INTO b VALUES (1,65,16706,1),(2,NULL,16706,2),(3,66,65,3)", &[]),
        ("SELECT id, HEX(CONCAT(IF(n=1,b,c),'')), HEX(CONCAT(CASE n WHEN 1 THEN b WHEN 3 THEN c END,'')), IF(n=1,b,c)+0 FROM b", &["1\t41\t41\t65", "2\t4142\tNULL\t16706", "3\t0041\t0041\t65"]),
        ("SELECT id, CONCAT(COALESCE(b,c),''), CONCAT(IFNULL(b,c),''), CONCAT(GREATEST(b,c),''), CONCAT(LEAST(b,c),'') FROM b", &["1\t65\t65\t16706\t65", "2\t16706\t16706\tNULL\tNULL", "3\t66\t66\t66\t65"]),
        ("SELECT id, COALESCE(b,c)+0, LENGTH(IFNULL(b,c)), LENGTH(NULLIF(b,c)) FROM b", &["1\t65\t2\t1", "2\t16706\t5\tNULL", "3\t66\t2\t1"]),
        ("CREATE TABLE d AS SELECT id, IFNULL(b,c) i, IF(n=1,b,b) f, b FROM b", &[]),
        ("SELECT id, i+0, f+0, HEX(b) FROM d", &["1\t65\t65\t41", "2\t16706\tNULL\tNULL", "3\t66\t66\t42"]),
        ("DROP TABLE b, d", &[]),
    ])
    .await;
}

/// JSON keeps a BIT as base64 data, over a window as well.
#[tokio::test]
async fn json() {
    check(&[
        ("CREATE TABLE j (id INT, b BIT(8), g INT)", &[]),
        ("INSERT INTO j VALUES (1,65,1),(2,NULL,1),(3,66,2)", &[]),
        (
            "SELECT id, JSON_ARRAYAGG(b) OVER () FROM j",
            &[
                "1\t[\"base64:type16:QQ==\", null, \"base64:type16:Qg==\"]",
                "2\t[\"base64:type16:QQ==\", null, \"base64:type16:Qg==\"]",
                "3\t[\"base64:type16:QQ==\", null, \"base64:type16:Qg==\"]",
            ],
        ),
        (
            "SELECT id, JSON_ARRAYAGG(b) OVER (PARTITION BY g ORDER BY id) FROM j",
            &[
                "1\t[\"base64:type16:QQ==\"]",
                "2\t[\"base64:type16:QQ==\", null]",
                "3\t[\"base64:type16:Qg==\"]",
            ],
        ),
        (
            "SELECT JSON_ARRAY((SELECT b FROM j WHERE id=1))",
            &["[\"base64:type16:QQ==\"]"],
        ),
        ("SELECT GROUP_CONCAT(b) FROM j", &["A,B"]),
        ("DROP TABLE j", &[]),
    ])
    .await;
}

/// A TEXT or BLOB column stores the bytes, a VARCHAR the digits.
#[tokio::test]
async fn stored() {
    check(&[
        (
            "CREATE TABLE s (id INT PRIMARY KEY, b BIT(8), w BIT(16))",
            &[],
        ),
        ("INSERT INTO s VALUES (1,65,16706),(2,200,65)", &[]),
        (
            "CREATE TABLE t (id INT PRIMARY KEY, x TEXT, y BLOB, v VARCHAR(20), m MEDIUMTEXT)",
            &[],
        ),
        ("INSERT INTO t SELECT id,b,w,b,w FROM s WHERE id=1", &[]),
        (
            "INSERT INTO t VALUES (3,b'01000001',b'01000001',b'01000001',b'01000001')",
            &[],
        ),
        (
            "SELECT id, x, HEX(y), v, m FROM t",
            &["1\tA\t4142\t65\tAB", "3\tA\t41\tA\tA"],
        ),
        (
            "INSERT INTO t (id,x) SELECT id,b FROM s WHERE id=2",
            &["ERROR 1366 (HY000): Incorrect string value: '\\xC8' for column 'x' at row 1"],
        ),
        ("INSERT INTO t (id,y) SELECT id,b FROM s WHERE id=2", &[]),
        ("SELECT id, HEX(y) FROM t WHERE id=2", &["2\tC8"]),
        (
            "UPDATE t JOIN s USING (id) SET t.x=s.w, t.v=s.w WHERE id=1",
            &[],
        ),
        ("SELECT id, x, v FROM t WHERE id=1", &["1\tAB\t16706"]),
        ("SET sql_mode=''", &[]),
        ("UPDATE t JOIN s USING (id) SET t.x=s.b WHERE id=2", &[]),
        (
            "SHOW WARNINGS",
            &["Warning\t1366\tIncorrect string value: '\\xC8' for column 'x' at row 1"],
        ),
        ("SELECT id, HEX(x) FROM t WHERE id=2", &["2\t"]),
        ("DROP TABLE s, t", &[]),
    ])
    .await;
}

/// Over a union, a derived table and a group.
#[tokio::test]
async fn unions() {
    check(&[
        ("CREATE TABLE u (id INT, b BIT(8))", &[]),
        ("INSERT INTO u VALUES (1,65),(2,66),(3,65)", &[]),
        (
            "SELECT CONCAT(x,'|') FROM (SELECT b x FROM u UNION SELECT b FROM u) q",
            &["A|", "B|"],
        ),
        (
            "SELECT CONCAT(x,'|') FROM (SELECT IF(id=1,b,b) x FROM u) q",
            &["A|", "B|", "A|"],
        ),
        (
            "SELECT b+0, COUNT(*) FROM u GROUP BY b",
            &["65\t2", "66\t1"],
        ),
        (
            "SELECT CONCAT(MAX(b),'|'), CONCAT(MIN(b),'|') FROM u",
            &["B|\tA|"],
        ),
        (
            "CREATE TABLE k AS SELECT b FROM u UNION ALL SELECT b FROM u",
            &[],
        ),
        ("SELECT HEX(CONCAT(b,'')) FROM k LIMIT 2", &["41", "42"]),
        ("DROP TABLE u, k", &[]),
    ])
    .await;
}

/// A variable and a trigger of BIT type.
#[tokio::test]
async fn programs() {
    check(&[
        ("CREATE TABLE z (id INT, b BIT(8), x TEXT, v VARCHAR(9))", &[]),
        ("CREATE TRIGGER zb BEFORE INSERT ON z FOR EACH ROW SET NEW.x=NEW.b, NEW.v=NEW.b", &[]),
        ("INSERT INTO z (id,b) VALUES (1,65)", &[]),
        ("SELECT id, b+0, x, v FROM z", &["1\t65\tA\t65"]),
        ("CREATE PROCEDURE zp() BEGIN DECLARE a BIT(8) DEFAULT 65; DECLARE t TEXT; SET t=a; SELECT t, CONCAT(a,'!'), a+1; END", &[]),
        ("CALL zp()", &["A\tA!\t66"]),
        ("DROP PROCEDURE zp", &[]),
        ("DROP TABLE z", &[]),
    ])
    .await;
}

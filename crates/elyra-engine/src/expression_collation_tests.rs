//! An expression compares, sorts and groups under the collation its operands
//! give it, on every path a statement can take.
//!
//! Every expected value is one MySQL 8.4.3 gave for the same statement.

use super::stored_program_tests::{run, session};

const TABLES: &[&str] = &[
    "CREATE TABLE t (id INT PRIMARY KEY, b VARCHAR(20) COLLATE utf8mb4_bin, c VARCHAR(20), j JSON)",
    "INSERT INTO t VALUES (1,'a','a','\"a\"'),(2,'A','A','\"A\"'),(3,'b','b','\"b\"')",
    "CREATE TABLE d (n INT, w VARCHAR(20))",
    "INSERT INTO d VALUES (1,'A')",
    "CREATE FUNCTION fci(x VARCHAR(20)) RETURNS VARCHAR(20) DETERMINISTIC RETURN x",
    "CREATE FUNCTION fbn(x VARCHAR(20)) RETURNS VARCHAR(20) CHARSET utf8mb4 COLLATE utf8mb4_bin DETERMINISTIC RETURN x",
];

/// Runs `cases` in turn on one session that has [`TABLES`].
async fn check(cases: &[(&str, &[&str])]) {
    let (e, s) = session();
    for sql in TABLES {
        assert!(run(&e, &s, sql).await.is_empty(), "{sql}");
    }
    let mut wrong = Vec::new();
    for (sql, want) in cases {
        let got = run(&e, &s, sql).await;
        if got != *want {
            wrong.push(format!("{sql}\n  want {want:?}\n  got  {got:?}"));
        }
        // A query in a transaction takes other paths.
        if sql.starts_with("SELECT") {
            run(&e, &s, "BEGIN").await;
            let got = run(&e, &s, sql).await;
            run(&e, &s, "COMMIT").await;
            if got != *want {
                wrong.push(format!(
                    "{sql} in a transaction\n  want {want:?}\n  got  {got:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Each clause of [`CLAUSES`] over each expression of [`RESULTS`].
#[tokio::test]
async fn every_clause_compares_an_expression_the_same_way() {
    let (e, s) = session();
    for sql in TABLES {
        assert!(run(&e, &s, sql).await.is_empty(), "{sql}");
    }
    let mut wrong = Vec::new();
    for (expr, results) in RESULTS {
        let mut results = results.split(' ');
        for clause in CLAUSES {
            let want = results.next().expect("a result for each clause");
            // `*`: a subquery is refused here, or reads another table.
            if want == "*" {
                continue;
            }
            let sql = clause.replace("{}", expr);
            let got = run(&e, &s, &sql).await;
            let got = match got.is_empty() {
                true => "-".to_string(),
                false => got.join("/").replace('\t', ","),
            };
            if got != want {
                wrong.push(format!("{sql}\n  want {want}\n  got  {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const CLAUSES: &[&str] = &[
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {}='A'",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE 'A'={}",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {} IN ('A','AA')",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {} NOT IN ('A','AA')",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {} LIKE 'A%'",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {} BETWEEN 'A' AND 'AZ'",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE CASE {} WHEN 'A' THEN 1 ELSE 0 END",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {}=(SELECT w FROM d)",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {} IN (SELECT w FROM d)",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE INSTR({},'A')=1",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE FIELD({},'A')=1",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {}=CONCAT(CONVERT('A' USING utf8mb4),'')",
    "SELECT GROUP_CONCAT(id ORDER BY id) FROM t WHERE {}=UPPER(c)",
    "SELECT id FROM (SELECT id, {} k FROM t) s WHERE k='A' ORDER BY id",
    "SELECT id FROM (SELECT id, {} k FROM t UNION ALL SELECT 9, 'A') s WHERE k='A' ORDER BY id",
    "SELECT id, {} k FROM t HAVING k='A' ORDER BY id",
    "SELECT COUNT(DISTINCT {}) FROM t",
    "SELECT COUNT(*) FROM (SELECT DISTINCT {} FROM t) s",
    "SELECT n FROM (SELECT {} k, COUNT(*) n FROM t GROUP BY k) s ORDER BY n",
    "SELECT id FROM t ORDER BY {}, id",
    "SELECT id FROM t ORDER BY {} DESC, id LIMIT 2",
    "SELECT MIN({}) IN ('A'), MAX({}) IN ('B') FROM t",
    "SELECT COUNT(*) FROM (SELECT {} FROM t UNION SELECT 'A') s",
    "SELECT RANK() OVER (ORDER BY {}) r FROM t ORDER BY r",
    "SELECT COUNT(*) OVER (PARTITION BY {}) n FROM t ORDER BY n",
    "SELECT t.id FROM t JOIN d ON {}=d.w ORDER BY 1",
];

const RESULTS: &[(&str, &str)] = &[
    (
        "b",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "c",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "CONCAT(b,'')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "CONCAT(c,'')",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "CONCAT(c,b)",
        "NULL NULL 2 1,3 2 2 NULL NULL NULL 2 NULL NULL NULL - 9 - 3 3 1/1/1 2/1/3 3/1 0,0 4 1/2/3 1/1/1 -",
    ),
    (
        "CONCAT_WS('',b,NULL)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "SUBSTRING(CONCAT(c,b),1,1)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "UPPER(LOWER(b))",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,A/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "TRIM(b)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "TRIM(LEADING b FROM CONCAT('x',c))",
        "NULL NULL NULL 1,2,3 NULL NULL NULL NULL NULL NULL NULL NULL NULL - 9 - 2 2 1/2 1/2/3 3/1 0,0 3 1/1/3 1/2/2 -",
    ),
    (
        "SUBSTRING(b,1,1)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "SUBSTRING(c,1,1)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "LEFT(b,1)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "RIGHT(c,1)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "REVERSE(b)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "REPEAT(b,1)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "REPLACE(b,'x','')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "REPLACE(c,'x',b)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "INSERT(c,2,0,LEFT(b,0))",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "LPAD(b,1,c)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "LPAD(c,1,b)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "SUBSTRING_INDEX(b,'x',1)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "REGEXP_REPLACE(b,'x','')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "COALESCE(b,'z')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "COALESCE(c,b)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "COALESCE(c,'z')",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "IFNULL(NULL,b)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "IF(1,b,'q')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "IF(1,c,b)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "IF(1,c,'q')",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "CASE WHEN id THEN b ELSE 'q' END",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "CASE id WHEN 9 THEN b ELSE c END",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "NULLIF(b,'x')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "NULLIF(c,b COLLATE utf8mb4_0900_ai_ci)",
        "NULL NULL NULL NULL NULL NULL NULL NULL NULL NULL NULL NULL NULL - 9 - 0 1 3 1/2/3 1/2 NULL,NULL 2 1/1/1 3/3/3 -",
    ),
    (
        "GREATEST(b,'')",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "GREATEST(c,'')",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "LEAST(c,'zz',b)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "CAST(b AS CHAR)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "CAST(b AS BINARY)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "b COLLATE utf8mb4_0900_ai_ci",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "CONCAT(b COLLATE utf8mb4_0900_ai_ci,'')",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "c COLLATE utf8mb4_bin",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "UPPER(c COLLATE utf8mb4_bin)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,A/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "IF(1,c,'q' COLLATE utf8mb4_bin)",
        "2 2 2 1,3 2 2 2 2 2 2 2 2 2 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 2",
    ),
    (
        "j->>'$'",
        "2 2 2 1,3 2 2 2 1,2 1,2 2 2 1,2 1,2,3 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 1/2",
    ),
    (
        "JSON_UNQUOTE(JSON_EXTRACT(j,'$'))",
        "2 2 2 1,3 2 2 2 1,2 1,2 2 2 1,2 1,2,3 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 1/2",
    ),
    (
        "fci(b)",
        "1,2 1,2 1,2 3 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A 2 2 1/2 1/2/3 3/1 1,1 2 1/1/3 1/2/2 1/2",
    ),
    (
        "fbn(c)",
        "2 2 2 1,3 2 2 2 1,2 1,2 2 2 1,2 1,2,3 2 2/9 2,A 3 3 1/1/1 2/1/3 3/1 1,0 3 1/2/3 1/1/1 1/2",
    ),
    (
        "(SELECT x.b FROM t x WHERE x.id=t.id)",
        "2 2 2 1,3 * 2 2 2 2 2 2 2 2 2 2/9 2,A * 3 1/1/1 2/1/3 3/1 * 3 * * *",
    ),
    (
        "(SELECT CONCAT(x.c,'') FROM t x WHERE x.id=t.id)",
        "1,2 1,2 1,2 3 * 1,2 1,2 1,2 1,2 1,2 1,2 1,2 1,2,3 1/2 1/2/9 1,a/2,A * 2 1/2 1/2/3 3/1 * 2 * * *",
    ),
];

/// An index on a column holds its keys as the column compares, and is not used
/// for a comparison under the other collation.
#[tokio::test]
async fn an_index_answers_only_comparisons_under_its_collation() {
    check(&[
        ("CREATE TABLE ix (id INT PRIMARY KEY, b VARCHAR(20) COLLATE utf8mb4_bin, c VARCHAR(20), v VARBINARY(20), KEY kb (b), KEY kc (c), KEY kcb (c,b), KEY kv (v))", &[]),
        ("INSERT INTO ix VALUES (1,'a','a','a'),(2,'A','A','A'),(3,'b','b','b'),(4,'ax','aX','ax'),(5,'Ax','AX','Ax'),(6,'bx','bX','bx')", &[]),
        ("SELECT id FROM ix WHERE c='A' ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE b='A' ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c=x'41' ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE b=x'41' ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE v=x'41' ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE v='A' ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c=_binary'A' ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE x'41'=c ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c<=>x'41' ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c IN (x'41') ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c IN (x'41','b') ORDER BY id", &["1", "2", "3"]),
        ("SELECT id FROM ix WHERE c=CAST('A' AS BINARY) ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE b=CAST('A' AS BINARY) ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c>=x'41' AND c<=x'41' ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c BETWEEN x'41' AND x'41' ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c='A' COLLATE utf8mb4_bin ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE b='A' COLLATE utf8mb4_0900_ai_ci ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c=CONCAT('A' COLLATE utf8mb4_bin,'') ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE b=CONCAT('A' COLLATE utf8mb4_0900_ai_ci,'') ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c IN (CONCAT('A' COLLATE utf8mb4_bin,''),'B') ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c BETWEEN CONCAT('A' COLLATE utf8mb4_bin,'') AND 'B' ORDER BY id", &["2", "5"]),
        ("SELECT id FROM ix WHERE c>=UPPER('a' COLLATE utf8mb4_bin) AND c<'B' ORDER BY id", &["1", "2", "4", "5"]),
        ("SELECT id FROM ix WHERE c=(SELECT b FROM t WHERE id=2) ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c=(SELECT CONCAT(b,'') FROM t WHERE id=2) ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c=(SELECT c FROM t WHERE id=2) ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE b=(SELECT c FROM t WHERE id=2) ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE b=(SELECT c COLLATE utf8mb4_0900_ai_ci FROM t WHERE id=2) ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c>=(SELECT CONCAT(b,'') FROM t WHERE id=1) ORDER BY id", &["1", "3", "4", "6"]),
        ("SELECT id FROM ix WHERE c BETWEEN (SELECT CONCAT(b,'') FROM t WHERE id=1) AND 'z' ORDER BY id", &["1", "3", "4", "6"]),
        ("SELECT id FROM ix WHERE c IN (SELECT CONCAT(b,'') FROM t WHERE id=2) ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE b IN (SELECT c COLLATE utf8mb4_0900_ai_ci FROM t WHERE id=1) ORDER BY id", &["1", "2"]),
        ("SELECT id FROM ix WHERE c LIKE CONCAT(b,'') ORDER BY id", &["1", "2", "3"]),
        ("SELECT id FROM ix WHERE c=b AND b='A' ORDER BY id", &["2"]),
        ("SELECT id FROM ix WHERE c=CONCAT(b,'') AND c='A' ORDER BY id", &["1", "2"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.c=CONCAT(t.b,'') ORDER BY 1,2", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.b=UPPER(t.c) ORDER BY 1,2", &["1\t2", "2\t2"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.b=t.c COLLATE utf8mb4_0900_ai_ci ORDER BY 1,2", &["1\t1", "1\t2", "2\t1", "2\t2", "3\t3"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.c=t.b ORDER BY 1,2", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.b=t.c ORDER BY 1,2", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.c=t.c ORDER BY 1,2", &["1\t1", "1\t2", "2\t1", "2\t2", "3\t3"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.c=t.c AND CONCAT(t.b,'')=ix.c ORDER BY 1,2", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT DISTINCT t.id, ix.id FROM t JOIN ix ON ix.c=t.b ORDER BY 1,2", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT t.id, ix.id FROM t JOIN ix ON ix.b=t.c COLLATE utf8mb4_0900_ai_ci AND ix.id<2 LIMIT 1", &["1\t1"]),
        ("SELECT t.id, COUNT(ix.id) FROM t LEFT JOIN ix ON ix.c=t.b GROUP BY t.id", &["1\t1", "2\t1", "3\t1"]),
        ("SELECT id,(SELECT COUNT(*) FROM ix WHERE ix.c=CONCAT(t.b,'')) FROM t ORDER BY id", &["1\t1", "2\t1", "3\t1"]),
        ("SELECT id,(SELECT MIN(id) FROM ix WHERE ix.c=t.b) FROM t ORDER BY id", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT id FROM t WHERE EXISTS (SELECT 1 FROM ix WHERE ix.c=t.b AND ix.id=2)", &["2"]),
        ("SELECT id FROM t WHERE NOT EXISTS (SELECT 1 FROM ix WHERE CONCAT(ix.b,'')=t.c AND ix.id=1)", &["2", "3"]),
        ("SELECT id FROM ix ORDER BY b", &["2", "5", "1", "4", "3", "6"]),
        ("SELECT id FROM ix ORDER BY b COLLATE utf8mb4_0900_ai_ci, id", &["1", "2", "4", "5", "3", "6"]),
        ("SELECT id FROM ix ORDER BY CONCAT(b,'') LIMIT 3", &["2", "5", "1"]),
        ("SELECT id FROM ix ORDER BY c COLLATE utf8mb4_bin LIMIT 3", &["2", "5", "1"]),
        ("SELECT MIN(b),MAX(b) FROM ix", &["A\tbx"]),
    ])
    .await;
}

/// `UPDATE` and `DELETE`, their `ORDER BY`, and `ON DUPLICATE KEY UPDATE`.
#[tokio::test]
async fn writes_choose_the_rows_a_query_does() {
    check(&[
        ("CREATE TABLE dml (id INT PRIMARY KEY, b VARCHAR(20) COLLATE utf8mb4_bin, c VARCHAR(20))", &[]),
        ("INSERT INTO dml VALUES (1,'a','a'),(2,'A','A'),(3,'b','b'),(4,'ax','aX'),(5,'Ax','AX'),(6,'bx','bX')", &[]),
        ("UPDATE dml SET c='upd' WHERE CONCAT(b,'')='a'", &[]),
        ("UPDATE dml SET c='no' WHERE UPPER(b)='b'", &[]),
        ("SELECT id,c FROM dml ORDER BY id", &["1\tupd", "2\tA", "3\tb", "4\taX", "5\tAX", "6\tbX"]),
        ("UPDATE dml SET c=IF(CONCAT(b,'')='A','yes','no') ORDER BY CONCAT(b,'') LIMIT 3", &[]),
        ("SELECT id,c FROM dml ORDER BY id", &["1\tno", "2\tyes", "3\tb", "4\taX", "5\tno", "6\tbX"]),
        ("UPDATE dml x JOIN t y ON y.c=CONCAT(x.b,'') SET x.c='j'", &[]),
        ("SELECT id,c FROM dml ORDER BY id", &["1\tj", "2\tj", "3\tj", "4\taX", "5\tno", "6\tbX"]),
        ("DELETE FROM dml WHERE CONCAT(b,'')='A'", &[]),
        ("DELETE FROM dml WHERE CONCAT(b,'') IN ('B','AX')", &[]),
        ("SELECT id FROM dml ORDER BY id", &["1", "3", "4", "5", "6"]),
        ("DELETE x FROM dml x JOIN t y ON y.c=CONCAT(x.b,'') WHERE y.id=1", &[]),
        ("SELECT id FROM dml ORDER BY id", &["3", "4", "5", "6"]),
        ("INSERT INTO dml VALUES (3,'B','') ON DUPLICATE KEY UPDATE c=IF(CONCAT(VALUES(b),'')='b','fold','exact')", &[]),
        ("SELECT id,b,c FROM dml WHERE id=3", &["3\tb\texact"]),
        ("INSERT INTO dml SELECT 9,b,c FROM t WHERE CONCAT(b,'')='A'", &[]),
        ("SELECT id,b FROM dml WHERE id=9", &["9\tA"]),
        ("DROP TABLE dml", &[]),
    ])
    .await;
}

/// Views, generated columns, checks and a table made of a query.
#[tokio::test]
async fn definitions_keep_the_collation() {
    check(&[
        ("CREATE VIEW v AS SELECT id, CONCAT(b,'') q, UPPER(c) u, j->>'$' x, IF(1,b,c) f FROM t", &[]),
        ("SELECT column_name, collation_name FROM information_schema.columns WHERE table_name='v' AND table_schema=DATABASE() ORDER BY ordinal_position", &["id\tNULL", "q\tutf8mb4_bin", "u\tutf8mb4_0900_ai_ci", "x\tutf8mb4_bin", "f\tutf8mb4_bin"]),
        ("SELECT id FROM v WHERE q='A'", &["2"]),
        ("SELECT id FROM v WHERE CONCAT(q,'')='A'", &["2"]),
        ("SELECT COUNT(*) FROM v GROUP BY q", &["1", "1", "1"]),
        ("SELECT id FROM v ORDER BY q", &["2", "1", "3"]),
        ("SELECT v.id, t.id FROM v JOIN t ON v.q=t.c ORDER BY 1", &["1\t1", "2\t2", "3\t3"]),
        ("SELECT id FROM v WHERE x='A'", &["2"]),
        ("DROP VIEW v", &[]),
        ("CREATE TABLE ct AS SELECT id, CONCAT(b,'') q, UPPER(c) u, c, IF(1,b,c) f, 'x' COLLATE utf8mb4_bin l FROM t", &[]),
        ("SELECT column_name, collation_name FROM information_schema.columns WHERE table_name='ct' AND table_schema=DATABASE() ORDER BY ordinal_position", &["id\tNULL", "q\tutf8mb4_bin", "u\tutf8mb4_0900_ai_ci", "c\tutf8mb4_0900_ai_ci", "f\tutf8mb4_bin", "l\tutf8mb4_bin"]),
        ("SELECT id FROM ct WHERE q='A'", &["2"]),
        ("SELECT id FROM ct WHERE u='a'", &["1", "2"]),
        ("DROP TABLE ct", &[]),
        ("CREATE TABLE gc (id INT, b VARCHAR(9) COLLATE utf8mb4_bin, f INT AS (CONCAT(b,'')='a') STORED, g INT AS (UPPER(b)='a') VIRTUAL, h VARCHAR(9) AS (CONCAT(b,'')), CHECK (CONCAT(b,'')<>'Z'))", &[]),
        ("INSERT INTO gc (id,b) VALUES (1,'a'),(2,'A'),(3,'z')", &[]),
        ("INSERT INTO gc (id,b) VALUES (4,'Z')", &["ERROR 3819 (HY000): Check constraint 'gc_chk_1' is violated."]),
        ("SELECT id,f,g FROM gc ORDER BY id", &["1\t1\t0", "2\t0\t0", "3\t0\t0"]),
        ("SELECT id FROM gc WHERE h='a' ORDER BY id", &["1", "2"]),
        ("DROP TABLE gc", &[]),
    ])
    .await;
}

/// `NEW` and `OLD`, local variables, and the parameters of a prepared statement.
#[tokio::test]
async fn stored_programs_and_parameters_compare_the_same() {
    check(&[
        ("CREATE TABLE tr (id INT, b VARCHAR(9) COLLATE utf8mb4_bin, c VARCHAR(9), r VARCHAR(20))", &[]),
        ("CREATE TRIGGER t1 BEFORE INSERT ON tr FOR EACH ROW SET NEW.r=CONCAT(CONCAT(NEW.b,'')='a', NEW.b='a', NEW.b=NEW.c, NEW.b COLLATE utf8mb4_0900_ai_ci='a', NEW.c='a')", &[]),
        ("CREATE TRIGGER t2 BEFORE UPDATE ON tr FOR EACH ROW BEGIN IF CONCAT(NEW.b,'')='a' THEN SET NEW.r='exact'; ELSEIF NEW.c='a' THEN SET NEW.r='fold'; ELSE SET NEW.r=NEW.b; END IF; SET NEW.c=(SELECT MAX(id) FROM t WHERE c=OLD.b); END", &[]),
        ("INSERT INTO tr (id,b,c) VALUES (1,'a','a'),(2,'A','a'),(3,'b','b')", &[]),
        ("SELECT id,r FROM tr ORDER BY id", &["1\t11111", "2\t00011", "3\t00100"]),
        ("UPDATE tr SET id=id+10", &[]),
        ("SELECT id,c,r FROM tr ORDER BY id", &["11\t1\texact", "12\t2\tfold", "13\t3\tb"]),
        ("DROP TABLE tr", &[]),
        ("CREATE PROCEDURE p() BEGIN DECLARE x VARCHAR(9) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT 'A'; DECLARE y VARCHAR(9) DEFAULT 'A'; SELECT CONCAT(x,'')='a', x='a', CONCAT(y,'')='a', x='a' COLLATE utf8mb4_0900_ai_ci, COERCIBILITY(x), NULLIF(x,'a'); SELECT id FROM t WHERE c=x; SELECT id FROM t WHERE CONCAT(c,'')=LOWER(x); SELECT id FROM t WHERE c COLLATE utf8mb4_0900_ai_ci=x ORDER BY id; IF CONCAT(x,'')='a' THEN SELECT 'fold'; ELSE SELECT 'exact'; END IF; END", &[]),
        ("CALL p()", &["0\t0\t1\t1\t2\tA", "2", "1", "1", "2", "exact"]),
        ("DROP PROCEDURE p", &[]),
        ("SET @p='a'", &[]),
        ("PREPARE s FROM \"SELECT id FROM t WHERE CONCAT(b,'')=?\"", &[]),
        ("EXECUTE s USING @p", &["1"]),
        ("PREPARE s FROM \"SELECT id FROM t WHERE CONCAT(b,'') IN (?,?) ORDER BY CONCAT(b,?)\"", &[]),
        ("EXECUTE s USING @p,@p,@p", &["1"]),
        ("PREPARE s FROM \"SELECT id FROM t WHERE CONCAT(c,'')=? ORDER BY id\"", &[]),
        ("EXECUTE s USING @p", &["1", "2"]),
    ])
    .await;
}

/// How strong a collation is goes with the column a query makes, and two
/// explicit ones are an error.
#[tokio::test]
async fn a_result_keeps_the_strength_of_its_collation() {
    check(&[
        ("SELECT COERCIBILITY(k) FROM (SELECT CONCAT(b,'') k FROM t) s LIMIT 1", &["2"]),
        ("SELECT COERCIBILITY(k) FROM (SELECT b COLLATE utf8mb4_0900_ai_ci k FROM t) s LIMIT 1", &["0"]),
        ("SELECT s.id FROM (SELECT id, b COLLATE utf8mb4_0900_ai_ci k FROM t) s JOIN t ON s.k=t.b ORDER BY 1", &["1", "1", "2", "2", "3"]),
        ("SELECT s.id FROM (SELECT id, 'A' k FROM t) s JOIN t ON s.k=t.b ORDER BY 1", &["1", "2", "3"]),
        ("SELECT COUNT(*) FROM t WHERE b COLLATE utf8mb4_0900_ai_ci=c COLLATE utf8mb4_bin", &["ERROR 1267 (HY000): Illegal mix of collations (utf8mb4_0900_ai_ci,EXPLICIT) and (utf8mb4_bin,EXPLICIT) for operation '='"]),
        ("SELECT COUNT(*) FROM t WHERE CONCAT(b COLLATE utf8mb4_0900_ai_ci,'')=c COLLATE utf8mb4_bin", &["ERROR 1267 (HY000): Illegal mix of collations (utf8mb4_0900_ai_ci,EXPLICIT) and (utf8mb4_bin,EXPLICIT) for operation '='"]),
        ("SELECT id FROM t WHERE c='A' COLLATE utf8mb4_bin", &["2"]),
        ("SELECT GROUP_CONCAT(DISTINCT CONCAT(b,'') ORDER BY CONCAT(b,'')) FROM t", &["A,a,b"]),
        ("SELECT id FROM t ORDER BY (SELECT x.b FROM t x WHERE x.id=t.id)", &["2", "1", "3"]),
        ("SELECT (SELECT x.b FROM t x WHERE x.id=t.id) k, COUNT(*) FROM t GROUP BY k ORDER BY k", &["A\t1", "a\t1", "b\t1"]),
    ])
    .await;
}

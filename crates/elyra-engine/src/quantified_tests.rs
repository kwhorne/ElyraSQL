//! Comparisons with `ANY` and `ALL` of a subquery, a subquery's row in a
//! set, and the collation of what a subquery reads.
//!
//! Every expected value is one MySQL 8.4.3 returned for the same statements
//! over the same tables, in the same order.

use super::{Engine, Privilege, QueryResult, Session};

const SETUP: &[&str] = &[
"CREATE TABLE u (x INT, y INT)",
"INSERT INTO u VALUES (1,1),(1,2)",
"CREATE TABLE n (x INT, y INT)",
"INSERT INTO n VALUES (1,1),(NULL,2)",
"CREATE TABLE e (x INT, y INT)",
"CREATE TABLE s (id INT PRIMARY KEY, c VARCHAR(10), b VARCHAR(10) COLLATE utf8mb4_bin, d DATE, m DECIMAL(6,2), KEY (c), KEY (b))",
"INSERT INTO s VALUES (1,'a','a','2024-01-01',1.5),(2,'B','B','2024-02-01',2.5),(3,'A','b',NULL,NULL)",
];

/// The rows of every result set of `sql`'s statements.
async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for statement in sql.split("; ") {
        for result in e.execute_text(statement, Privilege::Admin, "", s).await? {
            let QueryResult::Rows(mut stream) = result else {
                continue;
            };
            loop {
                let batch = stream.next_batch(1024).await?;
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" ")
                }));
            }
        }
    }
    Ok(out)
}

/// Statements, and the rows or the error code and text they give.
type Case = (
    &'static str,
    Result<&'static [&'static str], (u16, &'static str)>,
);

async fn check(cases: &[Case]) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        run(&e, &s, sql).await.unwrap();
    }
    for (sql, want) in cases {
        match (run(&e, &s, sql).await, want) {
            (Ok(got), Ok(want)) => assert_eq!(got, *want, "{sql}"),
            (Err(got), Err((code, text))) => {
                assert_eq!(got.mysql_code(), *code, "{sql}: {got}");
                assert!(got.to_string().ends_with(text), "{sql}: {got}");
            }
            (got, _) => panic!("{sql}: {got:?}, want {want:?}"),
        }
    }
}

/// `ANY`, `SOME` and `ALL` of the values of a subquery, NULLs and no values
/// among them.
#[tokio::test]
async fn a_value_compares_with_any_and_all_of_a_subquery() {
    check(&[
("SELECT 2 > ANY (SELECT x FROM u), 1 = ALL (SELECT x FROM u), 1 <> ANY (SELECT x FROM u), 1 >= ALL (SELECT x FROM n), 1 < SOME (SELECT y FROM u)", Ok(&["1 1 0 NULL 1"])),
("SELECT 1 = ALL (SELECT x FROM e), 1 > ANY (SELECT x FROM e), NULL > ANY (SELECT x FROM e), NULL > ALL (SELECT x FROM e), NULL > ANY (SELECT 1)", Ok(&["1 0 0 1 NULL"])),
("SELECT 1 > ANY (SELECT x FROM n), 2 > ANY (SELECT x FROM n), 2 > ALL (SELECT x FROM n), 1 > ALL (SELECT x FROM n), 1 <> ANY (SELECT y FROM u)", Ok(&["NULL 1 NULL 0 1"])),
("SELECT NOT (1 > ALL (SELECT x FROM u)), (1 > ALL (SELECT x FROM u)) IS NULL, (2 > ANY (SELECT x FROM u)) + 1", Ok(&["1 0 2"])),
("SELECT id FROM s WHERE d >= ALL (SELECT d FROM s WHERE d IS NOT NULL)", Ok(&["2"])),
("SELECT id FROM s WHERE d >= ALL (SELECT d FROM s)", Ok(&[])),
("SELECT id FROM s WHERE d > ANY (SELECT d FROM s)", Ok(&["2"])),
("SELECT '2024-01-15' > ANY (SELECT d FROM s), '2024-01-15' > ALL (SELECT d FROM s), 20240115 > ANY (SELECT d FROM s), '10' > ALL (SELECT m FROM s WHERE id < 3)", Ok(&["1 0 1 1"])),
("SELECT id FROM s WHERE c >= ALL (SELECT c FROM s) ORDER BY id", Ok(&["2"])),
("SELECT 0 < ANY (SELECT 'abc')", Ok(&["0"])),
("SELECT 1 > ANY (SELECT * FROM u)", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT (1,2) > ANY (SELECT x, y FROM u)", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT (1,2) = ALL (SELECT x, y FROM u)", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT (1,2) <> ANY (SELECT x, y FROM u)", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT (1,2) > ANY (SELECT x FROM u)", Err((1241, "Operand should contain 2 column(s)"))),
("SELECT 1 > ANY (SELECT x, y FROM u)", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT (SELECT 1,2) > ANY (SELECT 1,2)", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT (SELECT 1) > ANY (SELECT 0)", Ok(&["1"])),
]).await;
}

/// Correlated, grouped, beside windows and joins, and in writes.
#[tokio::test]
async fn any_and_all_stand_in_every_clause() {
    check(&[
("SELECT o.id, (SELECT COUNT(*) FROM u WHERE o.id > ANY (SELECT x FROM u u2 WHERE u2.y = u.y)) k FROM s o ORDER BY o.id", Ok(&["1 0", "2 2", "3 2"])),
("SELECT x, SUM(y) FROM u GROUP BY x HAVING SUM(y) >= ALL (SELECT SUM(y) FROM u GROUP BY x)", Ok(&["1 3"])),
("SELECT x, COUNT(*) > ANY (SELECT y FROM u u2 WHERE u2.x = u.x) k FROM u GROUP BY x ORDER BY COUNT(*) >= ALL (SELECT y FROM u)", Ok(&["1 1"])),
("SELECT y > ALL (SELECT x FROM u) k, COUNT(*) FROM u GROUP BY k ORDER BY k", Ok(&["0 1", "1 1"])),
("SELECT y, ROW_NUMBER() OVER (ORDER BY y DESC) >= ALL (SELECT y FROM u) FROM u ORDER BY y", Ok(&["1 1", "2 0"])),
("SELECT SUM(y > ANY (SELECT x FROM u)), MAX(y) >= ALL (SELECT y FROM u) FROM u", Ok(&["1 1"])),
("SELECT a.y FROM u a JOIN u b ON a.y = b.y AND a.y > ANY (SELECT z.x FROM u z WHERE z.y = b.y)", Ok(&["2"])),
("SELECT a.y FROM u a LEFT JOIN u b ON a.y > ALL (SELECT z.y FROM u z WHERE z.y <= a.x) ORDER BY 1", Ok(&["1", "2", "2"])),
("WITH w AS (SELECT y FROM u WHERE y >= ALL (SELECT y FROM u)) SELECT y FROM w", Ok(&["2"])),
("SELECT y FROM u WHERE y > ANY (SELECT x FROM u UNION SELECT 5)", Ok(&["2"])),
("SELECT c FROM s ORDER BY id >= ALL (SELECT id FROM s), id", Ok(&["a", "B", "A"])),
("SELECT 5 > ANY (SELECT x FROM u WHERE x > ALL (SELECT y - 5 FROM u))", Ok(&["1"])),
("INSERT INTO e SELECT x, y FROM u WHERE y > ANY (SELECT x FROM u); SELECT x, y FROM e", Ok(&["1 2"])),
("UPDATE e SET y = 7 WHERE x < ALL (SELECT 2); SELECT x, y FROM e", Ok(&["1 7"])),
("DELETE FROM e WHERE x >= ALL (SELECT x FROM u); SELECT COUNT(*) FROM e", Ok(&["0"])),
("UPDATE s SET m = 1 WHERE id > ANY (SELECT id FROM s)", Err((1093, "You can't specify target table 's' for update in FROM clause"))),
("CREATE VIEW v AS SELECT id FROM s WHERE id >= ALL (SELECT id FROM s); SELECT * FROM v", Ok(&["3"])),
("PREPARE p FROM 'SELECT ? > ALL (SELECT y FROM u WHERE y < ?)'; SET @a = 2, @b = 3; EXECUTE p USING @a, @b; SET @a = 3; EXECUTE p USING @a, @b", Ok(&["0", "1"])),
]).await;
}

/// `(SELECT a, b ...) IN (...)`, a list or a subquery.
#[tokio::test]
async fn the_row_of_a_subquery_is_in_a_set() {
    check(&[
("SELECT (SELECT 1,2) IN (SELECT x, y FROM u), (SELECT 1,2) = ANY (SELECT x, y FROM u), (SELECT 1,2) NOT IN (SELECT x, y FROM u)", Ok(&["1 1 0"])),
("SELECT (SELECT x, y FROM e) IN (SELECT x, y FROM u), (SELECT 1,2) IN (SELECT x, y FROM e), (SELECT 1,2) NOT IN (SELECT x, y FROM n)", Ok(&["NULL 0 NULL"])),
("SELECT (SELECT * FROM u LIMIT 1) IN (SELECT * FROM u), (SELECT x FROM u LIMIT 1) IN (SELECT x FROM u)", Ok(&["1 1"])),
("SELECT (SELECT 1,2) IN ((1,2),(3,4)), (SELECT 1,2) NOT IN ((1,3),(SELECT 1,2)), (SELECT 1,NULL) IN ((1,2),(3,3)), (SELECT 1,NULL) IN ((2,2),(3,3))", Ok(&["1 0 NULL 0"])),
("SELECT x, y, (SELECT u.x, u.y + 1) IN (SELECT x, y FROM u) FROM u ORDER BY y", Ok(&["1 1 1", "1 2 0"])),
("SELECT x, COUNT(*) c FROM u GROUP BY x HAVING (x, COUNT(*)) = (SELECT 1,2) AND (SELECT 1,2) IN (SELECT x, y FROM u)", Ok(&["1 2"])),
("SELECT (SELECT x, y FROM u) IN (SELECT x, y FROM u)", Err((1242, "Subquery returns more than 1 row"))),
("SELECT (SELECT 1,2) IN (SELECT 1)", Err((1241, "Operand should contain 2 column(s)"))),
("SELECT (SELECT 1,2) IN (1,2)", Err((1241, "Operand should contain 2 column(s)"))),
("SELECT (SELECT 1,2) IN ((1,2,3),(1,2,4))", Err((1241, "Operand should contain 2 column(s)"))),
("SELECT (SELECT 1) IN ((1,2),(3,4))", Err((1241, "Operand should contain 1 column(s)"))),
("SELECT 1 IN ((SELECT x FROM u)), 1 NOT IN ((SELECT x FROM u)), (1,2) IN ((SELECT x, y FROM e))", Ok(&["1 0 0"])),
]).await;
}

/// Of no values, `IN` is 0 and `NOT IN` 1, whatever stands on the left.
#[tokio::test]
async fn nothing_is_in_an_empty_set() {
    check(&[
("SELECT NULL IN (SELECT x FROM e), NULL NOT IN (SELECT x FROM e), (NULL,1) IN (SELECT x, y FROM e), (NULL,1) NOT IN (SELECT x, y FROM e)", Ok(&["0 1 0 1"])),
("SELECT COUNT(*) FROM n WHERE x NOT IN (SELECT x FROM e)", Ok(&["2"])),
("SELECT id FROM s o WHERE m NOT IN (SELECT i.m FROM s i WHERE i.id > o.id) ORDER BY id", Ok(&["3"])),
("SELECT id FROM s WHERE m <> ALL (SELECT x FROM e) ORDER BY id", Ok(&["1", "2", "3"])),
]).await;
}

/// A value read from a `_bin` column, by a subquery or from an outer row, is
/// compared as the column is.
#[tokio::test]
async fn a_subquerys_value_keeps_its_columns_collation() {
    check(&[
("SELECT 'A' = (SELECT b FROM s WHERE id = 1), (SELECT b FROM s WHERE id = 1) = 'A', (SELECT b FROM s WHERE id = 1) = (SELECT c FROM s WHERE id = 3)", Ok(&["0 0 0"])),
("SELECT id FROM s WHERE c = (SELECT b FROM s WHERE id = 1) ORDER BY id", Ok(&["1"])),
("SELECT id FROM s WHERE c IN (SELECT b FROM s WHERE id = 1) ORDER BY id", Ok(&["1"])),
("SELECT id FROM s WHERE b IN (SELECT b FROM s WHERE id = 1) ORDER BY id", Ok(&["1"])),
("SELECT id FROM s WHERE b = (SELECT c FROM s WHERE id = 3) ORDER BY id", Ok(&[])),
("SELECT id FROM s WHERE c > (SELECT b FROM s WHERE id = 2) ORDER BY id", Ok(&["1"])),
("SELECT id FROM s WHERE c BETWEEN (SELECT b FROM s WHERE id = 1) AND (SELECT b FROM s WHERE id = 3) ORDER BY id", Ok(&["1"])),
("SELECT id FROM s o WHERE EXISTS (SELECT 1 FROM s i WHERE i.c = o.b AND i.id <> o.id) ORDER BY id", Ok(&[])),
("SELECT id, (SELECT COUNT(*) FROM s i WHERE i.c = o.b) FROM s o ORDER BY id", Ok(&["1 1", "2 1", "3 0"])),
("SELECT id FROM s WHERE (id, c) IN (SELECT 3, b FROM s WHERE id = 1)", Ok(&[])),
("SELECT id FROM s WHERE (id, c) = (SELECT 3, b FROM s WHERE id = 1)", Ok(&[])),
("SELECT 'A' IN (SELECT b FROM s), 'A' = ANY (SELECT b FROM s), 'A' = ALL (SELECT b FROM s WHERE id = 1), 'A' < ANY (SELECT b FROM s WHERE id = 1), 'A' = ALL (SELECT c FROM s WHERE id = 1)", Ok(&["0 0 0 1 1"])),
("SELECT (SELECT b FROM s WHERE id = 1) = 'A' COLLATE utf8mb4_0900_ai_ci, 'A' COLLATE utf8mb4_0900_ai_ci IN (SELECT b FROM s)", Ok(&["1 1"])),
("SELECT CONCAT((SELECT b FROM s WHERE id = 1), 'x')", Ok(&["ax"])),
]).await;
}

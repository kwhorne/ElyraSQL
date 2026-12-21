//! The number of columns `INSERT`, a view and a column list are given.
//!
//! Every expected value -- rows, error code and text, and warnings -- is one
//! MySQL 8.4.3 returned for the same statement over the same tables. An empty
//! error text is one whose code alone is compared: ElyraSQL words it in its
//! own way. A query without `ORDER BY` is compared as a set of rows.

use super::{Engine, Privilege, QueryResult, Session};

const SETUP: &[&str] = &[
"CREATE TABLE t (id INT PRIMARY KEY, g INT, v VARCHAR(20), d DATE, dt DATETIME)",
"INSERT INTO t VALUES (1,1,'a','2024-01-31','2024-01-31 10:00:00'),(2,1,'b','2024-02-01',NULL),(3,2,'c',NULL,'2024-03-01 00:00:00'),(4,2,'c','2024-05-05','2024-05-05 05:05:05')",
"CREATE TABLE u (id INT, t_id INT, n INT)",
"INSERT INTO u VALUES (1,1,10),(2,1,20),(3,2,5),(4,4,7)",
"CREATE TABLE c (id INT PRIMARY KEY, a INT, b INT, s VARCHAR(10), k VARCHAR(10) COLLATE utf8mb4_bin, KEY ab (a, b))",
"INSERT INTO c VALUES (1,1,1,'a','a'),(2,1,NULL,'A','A'),(3,NULL,1,'b','b'),(4,NULL,NULL,NULL,NULL),(5,2,3,'é','É'),(6,1,2,'z','z')",
"CREATE TABLE e (a INT, b INT)",
"CREATE TABLE p (a INT, b INT, x INT, PRIMARY KEY (a, b))",
"INSERT INTO p VALUES (1,1,11),(1,2,12),(2,1,21),(2,2,22)",
];

const FULL: &str = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES";

async fn engine(mode: &str) -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        run(&e, &s, sql).await.unwrap();
    }
    run(&e, &s, &format!("SET sql_mode = '{mode}'"))
        .await
        .unwrap();
    (e, s)
}

/// The rows of the result set `sql` gives.
async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for result in e.execute_text(sql, Privilege::Admin, "", s).await? {
        if let QueryResult::Rows(mut stream) = result {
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

/// A statement, the rows or the error it gives, and the warnings it leaves.
type Case = (
    &'static str,
    Result<&'static [&'static str], (u16, &'static str)>,
    &'static [&'static str],
);

fn is_refusal(got: &elyra_core::Result<Vec<String>>, (code, text): (u16, &str), sql: &str) {
    match got {
        Err(error) => {
            assert_eq!(error.mysql_code(), code, "{sql}: {error}");
            assert!(error.to_string().ends_with(text), "{sql}: {error}");
        }
        Ok(rows) => panic!("{sql}: {rows:?}, want {code} {text}"),
    }
}

/// The cases one after another in one session.
async fn in_order(cases: &[Case]) {
    let (e, s) = engine(FULL).await;
    for (sql, want, warnings) in cases {
        let got = run(&e, &s, sql).await;
        match want {
            Ok(rows) => {
                let got = got.unwrap_or_else(|error| panic!("{sql}: {error}"));
                assert_eq!(got, *rows, "{sql}");
                let shown = run(&e, &s, "SHOW WARNINGS").await.unwrap();
                assert_eq!(shown, *warnings, "warnings of {sql}");
            }
            Err(error) => is_refusal(&got, *error, sql),
        }
    }
}

/// 1136, whatever the shape of the query and also when it has no row.
#[tokio::test]
async fn insert_counts_the_columns_of_its_query() {
    in_order(&[
("CREATE TABLE i (a INT, b INT DEFAULT 7)", Ok(&[]), &[]),
("CREATE TABLE ig (a INT PRIMARY KEY AUTO_INCREMENT, b INT, g INT AS (b+1))", Ok(&[]), &[]),
("INSERT INTO i SELECT 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a,b) SELECT 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a,b) SELECT id FROM t", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a) SELECT id, g FROM t", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT * FROM t", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT * FROM t WHERE 1=0", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT id FROM t WHERE 1=0", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a) SELECT id, g FROM t WHERE 1=0", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a) SELECT * FROM e", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT id, g, v FROM t JOIN u USING (id)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT t.id FROM t JOIN u ON u.t_id = t.id", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT 1 UNION SELECT 2", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT 1,2 UNION SELECT 2", Err((1222, "The used SELECT statements have a different number of columns")), &[]),
("INSERT INTO i SELECT 1,2,3 UNION SELECT 2,3,4", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i WITH q AS (SELECT 1) SELECT * FROM q", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a) WITH q AS (SELECT 1,2) SELECT * FROM q", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("WITH q AS (SELECT 1) SELECT * FROM q", Ok(&["1"]), &[]),
("INSERT INTO i SELECT COUNT(*) FROM t", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT g FROM t GROUP BY g", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT id FROM t ON DUPLICATE KEY UPDATE b = 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT IGNORE INTO i SELECT 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("REPLACE INTO i SELECT 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("REPLACE INTO i (a) SELECT 1, 2", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i () SELECT 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i () SELECT 1, 2", Ok(&[]), &[]),
("INSERT INTO i SELECT DISTINCT id FROM t", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT id FROM t LIMIT 0", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT (SELECT 1)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i SELECT * FROM (SELECT 1) q", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO ig SELECT 1, 2", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO ig (b) SELECT 1, 2", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO ig (a, b, g) SELECT 1, 2", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO ig SELECT 1, 2, 3", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("INSERT INTO ig SELECT 1", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO ig SELECT 1,2,3,4", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i VALUES (1)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i VALUES (1,2,3)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i VALUES (1,2),(1)", Err((1136, "Column count doesn't match value count at row 2")), &[]),
("INSERT INTO i (a) VALUES (1,2)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a, b) VALUES (1,2),(1,2,3)", Err((1136, "Column count doesn't match value count at row 2")), &[]),
("INSERT INTO i VALUES ()", Ok(&[]), &[]),
("INSERT INTO i VALUES (), (1,2)", Err((1136, "Column count doesn't match value count at row 2")), &[]),
("INSERT INTO i VALUES (1,2), ()", Err((1136, "Column count doesn't match value count at row 2")), &[]),
("INSERT INTO i (a) VALUES ()", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i () VALUES ()", Ok(&[]), &[]),
("INSERT INTO i () VALUES (1)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i VALUES ROW(1,2), ROW(3)", Err((1136, "Column count doesn't match value count at row 2")), &[]),
("INSERT INTO i VALUES ROW(1), ROW(3)", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a, nocol) SELECT 1", Err((1054, "")), &[]),
("INSERT INTO i (a, a) SELECT 1", Err((1110, "Column 'a' specified twice")), &[]),
("INSERT INTO i SELECT nocol FROM t", Err((1054, "")), &[]),
("INSERT INTO i SELECT id FROM nope", Err((1146, "")), &[]),
("PREPARE s FROM 'INSERT INTO i SELECT ?'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("SET @a = 1", Ok(&[]), &[]),
("EXECUTE s USING @a", Err((1243, "Unknown prepared statement handler (s) given to EXECUTE")), &[]),
("PREPARE s FROM 'INSERT INTO i (a) SELECT id, ? FROM t'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("EXECUTE s USING @a", Err((1243, "Unknown prepared statement handler (s) given to EXECUTE")), &[]),
("WITH q (a, b) AS (SELECT 1) SELECT * FROM q", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("SELECT * FROM (SELECT 1) q (a, b)", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("SELECT * FROM i ORDER BY a, b", Ok(&["NULL 7", "NULL 7", "1 2"]), &[]),
("SELECT 1 UNION SELECT 1, 2", Err((1222, "The used SELECT statements have a different number of columns")), &[]),
("DROP TABLE i, ig", Ok(&[]), &[]),
]).await;
}

/// 1110 and 3105, and the counts as `PREPARE` reports them.
#[tokio::test]
async fn insert_names_a_column_once_and_no_generated_one() {
    in_order(&[
("CREATE TABLE i (a INT, b INT DEFAULT 7)", Ok(&[]), &[]),
("CREATE TABLE ig (a INT PRIMARY KEY AUTO_INCREMENT, b INT, g INT AS (b+1))", Ok(&[]), &[]),
("INSERT INTO i (a, a) VALUES (1, 2)", Err((1110, "Column 'a' specified twice")), &[]),
("INSERT INTO i (a, A) VALUES (1)", Err((1110, "Column 'a' specified twice")), &[]),
("INSERT INTO i (a, a) SELECT 1, 2", Err((1110, "Column 'a' specified twice")), &[]),
("INSERT INTO i (a, nocol, a) VALUES (1, 2, 3)", Err((1054, "")), &[]),
("INSERT INTO i SET a = 1, a = 2", Err((1110, "Column 'a' specified twice")), &[]),
("REPLACE INTO i (a, a) VALUES (1, 2)", Err((1110, "Column 'a' specified twice")), &[]),
("INSERT INTO ig (g) SELECT 1", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("INSERT INTO ig (g) SELECT 1 FROM t WHERE 1 = 0", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("INSERT IGNORE INTO ig SELECT 1, 2, 3", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("REPLACE INTO ig SELECT 1, 2, 3", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("INSERT INTO ig SELECT 7, 2, NULL", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("INSERT INTO ig (b) SELECT 5", Ok(&[]), &[]),
("SELECT b, g FROM ig ORDER BY a", Ok(&["5 6"]), &[]),
("PREPARE s FROM 'INSERT INTO i VALUES (?)'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("PREPARE s FROM 'INSERT INTO i VALUES (?, ?), (?)'", Err((1136, "Column count doesn't match value count at row 2")), &[]),
("PREPARE s FROM 'INSERT INTO i (a) VALUES (?, ?)'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("PREPARE s FROM 'INSERT INTO i (a, a) VALUES (?, ?)'", Err((1110, "Column 'a' specified twice")), &[]),
("PREPARE s FROM 'INSERT INTO i SELECT id FROM t WHERE id = ?'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("PREPARE s FROM 'INSERT INTO i SELECT * FROM t'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("PREPARE s FROM 'REPLACE INTO i SELECT * FROM t'", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("PREPARE s FROM 'INSERT INTO i (nocol) SELECT ?'", Err((1054, "")), &[]),
("PREPARE s FROM 'INSERT INTO ig SELECT ?, 2, 3'", Err((3105, "The value specified for generated column 'g' in table 'ig' is not allowed.")), &[]),
("PREPARE s FROM 'INSERT INTO i SELECT ?, 2'", Ok(&[]), &[]),
("SET @a = 5", Ok(&[]), &[]),
("EXECUTE s USING @a", Ok(&[]), &[]),
("SELECT * FROM i", Ok(&["5 2"]), &[]),
("WITH q (a) AS (SELECT * FROM e) SELECT * FROM q", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("SELECT * FROM (SELECT * FROM e) q (a, b, c)", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("WITH q (a, b) AS (SELECT 1) SELECT 1", Ok(&["1"]), &[]),
("INSERT INTO i WITH q (a, b) AS (SELECT 1) SELECT * FROM q", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("INSERT INTO i SELECT * FROM (SELECT 1) q (a, b)", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("INSERT INTO i VALUES (1, (SELECT 1, 2))", Err((1241, "Operand should contain 1 column(s)")), &[]),
("INSERT INTO i SELECT 1, (SELECT 1, 2)", Err((1241, "Operand should contain 1 column(s)")), &[]),
("UPDATE i SET a = (SELECT 1, 2)", Err((1241, "Operand should contain 1 column(s)")), &[]),
("DELETE FROM i WHERE a = (SELECT 1, 2)", Err((1241, "Operand should contain 1 column(s)")), &[]),
("DROP TABLE i, ig", Ok(&[]), &[]),
]).await;
}

/// 1353 for a view, a derived table and a common table expression.
#[tokio::test]
async fn a_list_of_columns_has_as_many_as_the_query() {
    in_order(&[
("CREATE TABLE i (a INT, b INT DEFAULT 7)", Ok(&[]), &[]),
("CREATE VIEW cv (a, b) AS SELECT * FROM e", Ok(&[]), &[]),
("SELECT * FROM cv", Ok(&[]), &[]),
("DROP VIEW cv", Ok(&[]), &[]),
("CREATE VIEW cv (a, b, c) AS SELECT * FROM e", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("CREATE VIEW cv (a) AS SELECT * FROM e", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("CREATE VIEW cv (a, b) AS SELECT 1, 2 UNION SELECT 3, 4", Ok(&[]), &[]),
("SELECT * FROM cv", Ok(&["1 2", "3 4"]), &[]),
("DROP VIEW cv", Ok(&[]), &[]),
("CREATE VIEW cv (a, b, c) AS SELECT 1, 2 UNION SELECT 3, 4", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("CREATE VIEW cv (a, a) AS SELECT 1, 2", Err((1060, "Duplicate column name 'a'")), &[]),
("WITH q (a) AS (SELECT * FROM e) SELECT * FROM q", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("SELECT * FROM (SELECT * FROM e) q (a, b, c)", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("WITH q (a, b) AS (SELECT 1) SELECT 1", Ok(&["1"]), &[]),
("INSERT INTO i WITH q (a, b) AS (SELECT 1) SELECT * FROM q", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("INSERT INTO i SELECT * FROM (SELECT 1) q (a, b)", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("INSERT INTO i WITH q AS (SELECT 1) SELECT * FROM q", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("INSERT INTO i (a) WITH q AS (SELECT 1,2) SELECT * FROM q", Err((1136, "Column count doesn't match value count at row 1")), &[]),
("WITH q AS (SELECT 1) SELECT * FROM q", Ok(&["1"]), &[]),
("CREATE VIEW cv (a, b) AS SELECT 1", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("WITH q (a, b) AS (SELECT 1) SELECT * FROM q", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("SELECT * FROM (SELECT 1) q (a, b)", Err((1353, "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts")), &[]),
("DROP TABLE i", Ok(&[]), &[]),
]).await;
}

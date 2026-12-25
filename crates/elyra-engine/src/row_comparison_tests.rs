//! Comparisons of rows: `(a, b) = (1, 1)`, `<=>`, the orderings, and with the
//! row a subquery has.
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
const NOT_FULL: &str = "STRICT_TRANS_TABLES";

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

/// Each case twice, the second time through the plan cache where it has one,
/// and prepared: refused by `PREPARE` or `EXECUTE`, or with the same rows.
async fn check(modes: &[&str], cases: &[Case]) {
    for mode in modes {
        let (e, s) = engine(mode).await;
        for (sql, want, warnings) in cases {
            let in_order = |mut rows: Vec<String>| {
                if !sql.contains("ORDER BY") {
                    rows.sort();
                }
                rows
            };
            for _ in 0..2 {
                let got = run(&e, &s, sql).await;
                match want {
                    Ok(rows) => {
                        let got = got.unwrap_or_else(|error| panic!("{mode}: {sql}: {error}"));
                        assert_eq!(in_order(got), *rows, "{mode}: {sql}");
                        let shown = run(&e, &s, "SHOW WARNINGS").await.unwrap();
                        assert_eq!(shown, *warnings, "{mode}: warnings of {sql}");
                    }
                    Err(error) => is_refusal(&got, *error, sql),
                }
            }
            let text = sql.replace('\'', "''");
            let mut got = run(&e, &s, &format!("PREPARE p FROM '{text}'")).await;
            if got.is_ok() {
                got = run(&e, &s, "EXECUTE p").await;
            }
            match want {
                Ok(rows) => {
                    let got = got.unwrap_or_else(|error| panic!("{mode}: prepared {sql}: {error}"));
                    assert_eq!(in_order(got), *rows, "{mode}: prepared {sql}");
                }
                Err(error) => is_refusal(&got, *error, sql),
            }
        }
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

/// `=`, `<>`, the orderings and `<=>` of two rows: column by column from the
/// left, and unknown where the column that decides is NULL.
#[tokio::test]
async fn a_row_compares_left_to_right_with_nulls_unknown() {
    check(&[FULL, NOT_FULL], &[
("SELECT id, (a,b) = (1,1) r FROM c ORDER BY id", Ok(&["1 1", "2 NULL", "3 NULL", "4 NULL", "5 0", "6 0"]), &[]),
("SELECT id, (a,b) <> (1,1) r FROM c ORDER BY id", Ok(&["1 0", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 1"]), &[]),
("SELECT id, (a,b) != (1,1) r FROM c ORDER BY id", Ok(&["1 0", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 1"]), &[]),
("SELECT id, (a,b) < (1,2) r FROM c ORDER BY id", Ok(&["1 1", "2 NULL", "3 NULL", "4 NULL", "5 0", "6 0"]), &[]),
("SELECT id, (a,b) <= (1,2) r FROM c ORDER BY id", Ok(&["1 1", "2 NULL", "3 NULL", "4 NULL", "5 0", "6 1"]), &[]),
("SELECT id, (a,b) > (1,1) r FROM c ORDER BY id", Ok(&["1 0", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 1"]), &[]),
("SELECT id, (a,b) >= (1,1) r FROM c ORDER BY id", Ok(&["1 1", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 1"]), &[]),
("SELECT id, (a,b) <=> (1,NULL) r FROM c ORDER BY id", Ok(&["1 0", "2 1", "3 0", "4 0", "5 0", "6 0"]), &[]),
("SELECT id, (a,b) = (1,NULL) r FROM c ORDER BY id", Ok(&["1 NULL", "2 NULL", "3 NULL", "4 NULL", "5 0", "6 NULL"]), &[]),
("SELECT id, (a,b) > (1,NULL) r FROM c ORDER BY id", Ok(&["1 NULL", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 NULL"]), &[]),
("SELECT id, (a,b) <> (1,NULL) r FROM c ORDER BY id", Ok(&["1 NULL", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 NULL"]), &[]),
("SELECT id, NOT (a,b) = (1,1) r FROM c ORDER BY id", Ok(&["1 0", "2 NULL", "3 NULL", "4 NULL", "5 1", "6 1"]), &[]),
("SELECT id FROM c WHERE (a,b) = (1,1) ORDER BY id", Ok(&["1"]), &[]),
("SELECT id FROM c WHERE NOT ((a,b) = (1,1)) ORDER BY id", Ok(&["5", "6"]), &[]),
("SELECT id FROM c WHERE (a,b) >= (1,1) ORDER BY id", Ok(&["1", "5", "6"]), &[]),
("SELECT id FROM c WHERE (a,b) <=> (NULL,NULL) ORDER BY id", Ok(&["4"]), &[]),
("SELECT (1,2) = (1,2), (1,2) = (1,3), (1,2)<(1,3), (2,1)<(1,3)", Ok(&["1 0 1 0"]), &[]),
("SELECT ROW(1,2) = (1,2), ROW(1,2) < ROW(1,3)", Ok(&["1 1"]), &[]),
("SELECT ((1,2),3) < ((1,2),4)", Ok(&["1"]), &[]),
("SELECT ((1,NULL),3) = ((1,2),4), ((1,NULL),3) = ((1,2),3), ((1,NULL),3) < ((1,2),4)", Ok(&["0 NULL NULL"]), &[]),
("SELECT (1,2) = (1,2) = 1", Ok(&["1"]), &[]),
("SELECT (1,2) = (1,2) IS TRUE", Ok(&["1"]), &[]),
("SELECT 1 WHERE (1,2) = (1,2)", Ok(&["1"]), &[]),
("SELECT id FROM c WHERE (a,b) = (1,1) ORDER BY id", Ok(&["1"]), &[]),
("SELECT COALESCE((1,2)=(1,NULL), 5)", Ok(&["5"]), &[]),
("SELECT IFNULL((1,2)<(1,NULL), 5)", Ok(&["5"]), &[]),
("SELECT (TRUE,FALSE) = (1,0), (NULL,1)=(NULL,1), (NULL,1)<=>(NULL,1)", Ok(&["1 NULL 1"]), &[]),
]).await;
}

/// 1241, and what a row is not allowed in at all.
#[tokio::test]
async fn a_row_of_another_number_of_columns_is_refused() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT id FROM c WHERE (a,b) = (1,1,1)",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (a,b) = 1",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT id FROM c WHERE 1 = (a,b)",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (a,b,id) = (1,2)",
                Err((1241, "Operand should contain 3 column(s)")),
                &[],
            ),
            (
                "SELECT ((1,2),3) = ((1,2,4),3)",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT ((1,2),3) = (1,3)",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2) = (SELECT 1)",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2) = (SELECT 1,2,3)",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT 1 = (SELECT 1,2)",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT (SELECT 1,2) = 1",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2,3) = (SELECT * FROM e)",
                Err((1241, "Operand should contain 3 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2) IN (SELECT 1)",
                Err((1241, "Operand should contain 2 column(s)")),
                &[],
            ),
            (
                "SELECT 1 IN (SELECT 1,2)",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2) IS NULL",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2) + 1",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT (1,2)",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT ABS((1,2))",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT COUNT((a,b)) FROM c",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            (
                "SELECT id FROM c ORDER BY (a,b)",
                Err((1241, "Operand should contain 1 column(s)")),
                &[],
            ),
            ("SELECT (SELECT 1,2) = (1,2)", Ok(&["1"]), &[]),
        ],
    )
    .await;
}

/// `s` is `utf8mb4_0900_ai_ci`, `k` is `utf8mb4_bin`.
#[tokio::test]
async fn a_row_compares_text_by_the_collation_of_each_column() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT id FROM c WHERE (s,id) = ('A',1) ORDER BY id",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (k,id) = ('A',1) ORDER BY id",
                Ok(&[]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s,1) = ('A',1) ORDER BY id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (k,1) = ('A',1) ORDER BY id",
                Ok(&["2"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s COLLATE utf8mb4_bin,1) = ('A',1) ORDER BY id",
                Ok(&["2"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (k,1) > ('A',1) ORDER BY id",
                Ok(&["1", "3", "5", "6"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s,1) > ('A',0) ORDER BY id",
                Ok(&["1", "2", "3", "5", "6"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (k,1) IN (('A',1),('z',1)) ORDER BY id",
                Ok(&["2", "6"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s,1) IN (('A',1),('z',1)) ORDER BY id",
                Ok(&["1", "2", "6"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s,1) IN (('E',1),('z',1)) ORDER BY id",
                Ok(&["5", "6"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s COLLATE utf8mb4_bin,1) IN (('A',1),('z',1)) ORDER BY id",
                Ok(&["2", "6"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (s,1) IN (SELECT 'e',1) ORDER BY id",
                Ok(&["5"]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (k,1) IN (SELECT 'e',1) ORDER BY id",
                Ok(&[]),
                &[],
            ),
            (
                "SELECT id FROM c WHERE (k,1) IN (SELECT 'É',1) ORDER BY id",
                Ok(&["5"]),
                &[],
            ),
            ("SELECT ('a','b') = ('A','B')", Ok(&["1"]), &[]),
            (
                "SELECT ('a' COLLATE utf8mb4_bin,'b') = ('A','B')",
                Ok(&["0"]),
                &[],
            ),
            (
                "SELECT id FROM t WHERE (d, id) = ('2024-01-31', 1)",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT id FROM t WHERE (d, id) >= ('2024-02-01', 2) ORDER BY id",
                Ok(&["2", "4"]),
                &[],
            ),
            (
                "SELECT ('a','B') < ('A','c'), ('a' COLLATE utf8mb4_bin, 1) < ('B', 0)",
                Ok(&["1 0"]),
                &[],
            ),
            (
                "SELECT (1.0,2) = (1,2.0), ('1',2) = (1,'2'), ('1',2) IN ((1,'2'))",
                Ok(&["1 1 1"]),
                &[],
            ),
        ],
    )
    .await;
}

/// NULL for a subquery of no row, 1242 for more than one.
#[tokio::test]
async fn a_row_compares_with_the_row_a_subquery_has() {
    check(&[FULL, NOT_FULL], &[
("SELECT (1,2) = (SELECT 1,2)", Ok(&["1"]), &[]),
("SELECT (1,2) < (SELECT 1,3), (1,2) <> (SELECT 1,3), (1,2) >= (SELECT 1,3), (1,2) <=> (SELECT 1,3)", Ok(&["1 1 0 0"]), &[]),
("SELECT (SELECT 1,2) = (1,2)", Ok(&["1"]), &[]),
("SELECT (SELECT 1,2) = (SELECT 1,2)", Ok(&["1"]), &[]),
("SELECT (SELECT 1,2) < (1,3)", Ok(&["1"]), &[]),
("SELECT (1,2) = (SELECT a, b FROM p)", Err((1242, "Subquery returns more than 1 row")), &[]),
("SELECT (1,2) = (SELECT a, b FROM e)", Ok(&["NULL"]), &[]),
("SELECT (1,2) <=> (SELECT a, b FROM e)", Ok(&["0"]), &[]),
("SELECT (NULL,NULL) <=> (SELECT a, b FROM e)", Ok(&["1"]), &[]),
("SELECT (1,2) < (SELECT a, b FROM e)", Ok(&["NULL"]), &[]),
("SELECT id FROM c WHERE (a,b) = (SELECT a, b FROM p WHERE x = 12) ORDER BY id", Ok(&["6"]), &[]),
("SELECT id FROM c WHERE (a,b) = (SELECT p.a, MAX(p.b) FROM p WHERE p.a = c.a GROUP BY p.a) ORDER BY id", Ok(&["6"]), &[]),
("SELECT id, (a,b) < (SELECT p.a, MAX(p.b) FROM p WHERE p.a = c.a GROUP BY p.a) r FROM c ORDER BY id", Ok(&["1 1", "2 NULL", "3 NULL", "4 NULL", "5 0", "6 0"]), &[]),
("SELECT id FROM c WHERE (a,b) > (SELECT MIN(a), MIN(b) FROM p) ORDER BY id", Ok(&["5", "6"]), &[]),
("SELECT id FROM c WHERE (a,b) = (SELECT a, b FROM p) ORDER BY id", Err((1242, "Subquery returns more than 1 row")), &[]),
("SELECT id FROM c WHERE (a,b) = ANY (SELECT a, b FROM p) ORDER BY id", Ok(&["1", "6"]), &[]),
("SELECT id FROM c WHERE (a,b) <> ALL (SELECT a, b FROM p) ORDER BY id", Ok(&["5"]), &[]),
("SELECT id FROM c WHERE (a, (SELECT 1)) < (2, 1) ORDER BY id", Ok(&["1", "2", "6"]), &[]),
("SELECT id FROM c WHERE EXISTS (SELECT 1 FROM p WHERE (p.a, p.b) > (c.a, c.b)) ORDER BY id", Ok(&["1", "2", "6"]), &[]),
("SELECT id, (SELECT COUNT(*) FROM p WHERE (p.a, p.b) <= (c.a, c.b)) n FROM c ORDER BY id", Ok(&["1 1", "2 0", "3 0", "4 0", "5 4", "6 2"]), &[]),
("SELECT id FROM c x WHERE (x.a, x.b) = (SELECT p.a, p.b FROM p WHERE (p.a, p.b) = (x.a, x.b)) ORDER BY id", Ok(&["1", "6"]), &[]),
("SELECT a, COUNT(*) FROM c GROUP BY a HAVING (a, COUNT(*)) < (SELECT 2, 3)", Ok(&["1 3", "2 1"]), &[]),
("SELECT a, b, COUNT(*) FROM c GROUP BY a, b HAVING (a, b) = (SELECT MAX(a), MAX(b) FROM c)", Ok(&["2 3 1"]), &[]),
]).await;
}

/// `ON`, `GROUP BY`, `HAVING`, `ORDER BY`, aggregates, derived tables.
#[tokio::test]
async fn a_row_comparison_stands_in_every_clause() {
    check(&[FULL, NOT_FULL], &[
("SELECT c.id, p.x FROM c JOIN p ON (c.a,c.b) = (p.a,p.b) ORDER BY 1", Ok(&["1 11", "6 12"]), &[]),
("SELECT c.id, p.x FROM c LEFT JOIN p ON (c.a,c.b) = (p.a,p.b) ORDER BY 1,2", Ok(&["1 11", "2 NULL", "3 NULL", "4 NULL", "5 NULL", "6 12"]), &[]),
("SELECT c.id, p.x FROM c JOIN p ON (c.a,c.b) < (p.a,p.b) ORDER BY 1,2", Ok(&["1 12", "1 21", "1 22", "2 21", "2 22", "6 21", "6 22"]), &[]),
("SELECT c.id, p.x FROM c JOIN p WHERE (c.a,c.b) = (p.a,p.b) ORDER BY 1", Ok(&["1 11", "6 12"]), &[]),
("SELECT a, COUNT(*) n FROM c GROUP BY a HAVING (a, COUNT(*)) = (1, 3)", Ok(&["1 3"]), &[]),
("SELECT a, COUNT(*) n FROM c GROUP BY a HAVING (a, n) >= (1, 2) ORDER BY a", Ok(&["1 3", "2 1"]), &[]),
("SELECT a, (a, COUNT(*)) > (1, 2) r FROM c GROUP BY a ORDER BY a", Ok(&["NULL NULL", "1 1", "2 1"]), &[]),
("SELECT a FROM c GROUP BY a HAVING (a, b) = (1, 3)", Err((1054, "Unknown column 'b' in 'having clause'")), &[]),
("SELECT (a, b) = (1, 1) r, COUNT(*) FROM c GROUP BY r ORDER BY r", Ok(&["NULL 3", "0 2", "1 1"]), &[]),
("SELECT (a, b) = (1, 1), COUNT(*) FROM c GROUP BY (a, b) = (1, 1) ORDER BY 1", Ok(&["NULL 3", "0 2", "1 1"]), &[]),
("SELECT (a, b) < (1, 2) r, COUNT(*) FROM c GROUP BY r ORDER BY r", Ok(&["NULL 3", "0 2", "1 1"]), &[]),
("SELECT SUM((a, b) < (1, 2)), SUM((a,b) = (1,1)) FROM c", Ok(&["1 1"]), &[]),
("SELECT id FROM c ORDER BY (a, b) > (1, 1), id", Ok(&["2", "3", "4", "1", "5", "6"]), &[]),
("SELECT id FROM c ORDER BY (a, b) = (1, 1) DESC, id", Ok(&["1", "5", "6", "2", "3", "4"]), &[]),
("SELECT IF((a,b) = (1,1), 'y', 'n') r FROM c ORDER BY id", Ok(&["y", "n", "n", "n", "n", "n"]), &[]),
("SELECT CASE WHEN (a,b) >= (1,2) THEN 'y' ELSE 'n' END r FROM c ORDER BY id", Ok(&["n", "n", "n", "n", "y", "y"]), &[]),
("SELECT id FROM (SELECT * FROM c WHERE (a,b) >= (1,1)) q WHERE (a,b) <> (1,2) ORDER BY id", Ok(&["1", "5"]), &[]),
("WITH q AS (SELECT * FROM c WHERE (a,b) >= (1,1)) SELECT id FROM q WHERE (a,b) <> (1,2) ORDER BY id", Ok(&["1", "5"]), &[]),
("SELECT (id, g) = (1,1) m, COUNT(*) FROM t GROUP BY (id, g) = (1,1)", Ok(&["0 3", "1 1"]), &[]),
("SELECT (id, g) <> (1,1) m, COUNT(*) FROM t GROUP BY (id, g) <> (1,1)", Ok(&["0 1", "1 3"]), &[]),
("SELECT (id, g) <=> (1,1) m, COUNT(*) FROM t GROUP BY (id, g) <=> (1,1)", Ok(&["0 3", "1 1"]), &[]),
("SELECT (id, g) > (1,1) m, COUNT(*) FROM t GROUP BY m", Ok(&["0 1", "1 3"]), &[]),
("SELECT (id, g) = (SELECT 1,1) m, COUNT(*) FROM t GROUP BY m", Ok(&["0 3", "1 1"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY (id, g) = (1,1)", Ok(&["1", "3"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY (id, g) > (1,1)", Ok(&["1", "3"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY g HAVING (g, COUNT(*)) = (1, 2)", Ok(&["2"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY g HAVING (g, id) = (1, 2)", Err((1054, "Unknown column 'id' in 'having clause'")), &[]),
("SELECT g FROM t GROUP BY g ORDER BY (g, MAX(id)) > (1, 2), g", Ok(&["1", "2"]), &[]),
("SELECT a, b, (a, b) = (1, 1) FROM c GROUP BY a, b ORDER BY a, b", Ok(&["NULL NULL NULL", "NULL 1 NULL", "1 NULL NULL", "1 1 1", "1 2 0", "2 3 0"]), &[]),
("SELECT b FROM c WHERE (a, b) = (1, 1) GROUP BY a", Ok(&["1"]), &[]),
]).await;
    check(&[FULL], &[
("SELECT (a, b) < (1, 2), COUNT(*) FROM c GROUP BY (a,b) < (1,2) ORDER BY 1", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.c.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (id, g) IN ((1,1)) m, COUNT(*) FROM t GROUP BY (id, g) IN ((1,1))", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (id, g) > (1,1) m, COUNT(*) FROM t GROUP BY (id, g) > (1,1)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT g FROM t GROUP BY g ORDER BY (g, id) > (1, 2)", Err((1055, "Expression #1 of ORDER BY clause is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT a, (a, b) = (1, 1) FROM c GROUP BY a", Err((1055, "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.c.b' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
]).await;
    check(
        &[NOT_FULL],
        &[
            (
                "SELECT (a, b) < (1, 2), COUNT(*) FROM c GROUP BY (a,b) < (1,2) ORDER BY 1",
                Ok(&["NULL 3", "0 2", "1 1"]),
                &[],
            ),
            (
                "SELECT (id, g) IN ((1,1)) m, COUNT(*) FROM t GROUP BY (id, g) IN ((1,1))",
                Ok(&["0 3", "1 1"]),
                &[],
            ),
            (
                "SELECT (id, g) > (1,1) m, COUNT(*) FROM t GROUP BY (id, g) > (1,1)",
                Ok(&["0 1", "1 3"]),
                &[],
            ),
            (
                "SELECT g FROM t GROUP BY g ORDER BY (g, id) > (1, 2)",
                Ok(&["1", "2"]),
                &[],
            ),
        ],
    )
    .await;
}

/// With the parameters on either side, and in the statements that write.
#[tokio::test]
async fn a_row_comparison_in_a_prepared_statement_and_in_dml() {
    in_order(&[
("UPDATE p SET x = 99 WHERE (a,b) = (1,2)", Ok(&[]), &[]),
("SELECT * FROM p ORDER BY a,b", Ok(&["1 1 11", "1 2 99", "2 1 21", "2 2 22"]), &[]),
("DELETE FROM p WHERE (a,b) > (2,1)", Ok(&[]), &[]),
("SELECT * FROM p ORDER BY a,b", Ok(&["1 1 11", "1 2 99", "2 1 21"]), &[]),
("INSERT INTO p VALUES (2,2,22)", Ok(&[]), &[]),
("UPDATE p SET x = 12 WHERE x = 99", Ok(&[]), &[]),
("PREPARE s FROM 'SELECT id FROM c WHERE (a,b) = (?,?) ORDER BY id'", Ok(&[]), &[]),
("SET @x = 1, @y = 1", Ok(&[]), &[]),
("EXECUTE s USING @x, @y", Ok(&["1"]), &[]),
("SET @y = NULL", Ok(&[]), &[]),
("EXECUTE s USING @x, @y", Ok(&[]), &[]),
("PREPARE s FROM 'SELECT id, (a,b) > (?,?) r FROM c WHERE (a,?) <= (?,b) ORDER BY id'", Ok(&[]), &[]),
("SET @y = 1", Ok(&[]), &[]),
("EXECUTE s USING @x, @y, @x, @x", Ok(&["1 0", "6 1"]), &[]),
("PREPARE s FROM 'SELECT id FROM c WHERE (a,b) = (?,?,?)'", Err((1241, "Operand should contain 2 column(s)")), &[]),
("PREPARE s FROM 'SELECT (?,?) < (?,?)'", Ok(&[]), &[]),
("EXECUTE s USING @x, @x, @x, @x", Ok(&["0"]), &[]),
("SET @r = (1,2) = (1,2)", Ok(&[]), &[]),
("SELECT @r", Ok(&["1"]), &[]),
("SET @r = (1,2)", Err((1241, "Operand should contain 1 column(s)")), &[]),
("CREATE VIEW vw AS SELECT id, (a,b) = (1,1) q, (a,b) < (1,2) w FROM c WHERE (a,b) >= (1,1)", Ok(&[]), &[]),
("SELECT * FROM vw ORDER BY id", Ok(&["1 1 1", "5 0 0", "6 0 0"]), &[]),
("DROP VIEW vw", Ok(&[]), &[]),
("CREATE TABLE ck (a INT, b INT, CHECK ((a,b) <> (1,1)), q INT AS ((a,b) < (1,2)))", Ok(&[]), &[]),
("INSERT INTO ck (a,b) VALUES (1,1)", Err((3819, "Check constraint 'ck_chk_1' is violated.")), &[]),
("INSERT INTO ck (a,b) VALUES (1,2),(0,5)", Ok(&[]), &[]),
("SELECT * FROM ck ORDER BY a", Ok(&["0 5 1", "1 2 0"]), &[]),
("DROP TABLE ck", Ok(&[]), &[]),
("UPDATE p, c SET p.x = 55 WHERE (p.a,p.b) = (c.a,c.b) AND c.id = 6", Ok(&[]), &[]),
("DELETE p FROM p JOIN c ON (p.a,p.b) = (c.a,c.b) WHERE c.id = 6", Ok(&[]), &[]),
("SELECT * FROM p ORDER BY a, b", Ok(&["1 1 11", "2 1 21", "2 2 22"]), &[]),
]).await;
}

/// An index and a primary key are used for the equality of two rows as for
/// the same written column by column (`ref` and `const` on MySQL too).
#[tokio::test]
async fn row_equality_uses_an_index() {
    let (e, s) = engine(FULL).await;
    for (row, columns, access) in [
        (
            "EXPLAIN SELECT id FROM c WHERE (a, b) = (1, 1)",
            "EXPLAIN SELECT id FROM c WHERE a = 1 AND b = 1",
            " ref ab ab ",
        ),
        (
            "EXPLAIN SELECT * FROM p WHERE (a, b) = (1, 1)",
            "EXPLAIN SELECT * FROM p WHERE a = 1 AND b = 1",
            " const PRIMARY PRIMARY ",
        ),
    ] {
        let plan = run(&e, &s, row).await.unwrap();
        assert!(plan[0].contains(access), "{row}: {plan:?}");
        assert_eq!(plan, run(&e, &s, columns).await.unwrap(), "{row}");
    }
}

/// A row as wide as a statement can be written is answered or refused, and
/// takes no stack for it.
#[tokio::test]
async fn a_very_wide_row_does_no_harm() {
    let (e, s) = engine(FULL).await;
    let row = vec!["1"; 20_000].join(",");
    for op in ["=", "<=>", "<>", "<", ">="] {
        let sql = format!("SELECT ({row}) {op} ({row})");
        if let Ok(rows) = run(&e, &s, &sql).await {
            let want = if matches!(op, "<>" | "<") { "0" } else { "1" };
            assert_eq!(rows, [want], "{op}");
        }
    }
}

/// The function an ordering of rows runs as is not one a client can call.
#[tokio::test]
async fn the_internal_function_is_not_callable() {
    let (e, s) = engine(FULL).await;
    for sql in [
        "SELECT `\0row`(1, 2)",
        "SELECT `\0row:0:1`(1, (SELECT 1))",
        "SELECT id FROM t WHERE `\0row`(1, 2) < 0",
    ] {
        let got = run(&e, &s, sql).await;
        assert_eq!(got.unwrap_err().mysql_code(), 1235, "{sql:?}");
    }
}

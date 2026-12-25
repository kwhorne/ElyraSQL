//! `GROUP BY` of a subquery, `ONLY_FULL_GROUP_BY` over it, and a subquery of
//! `HAVING` whose FROM has a table of the outer query's name.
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

/// Correlated or not, with one, several or no rows.
#[tokio::test]
async fn group_by_a_subquery_by_alias_position_and_itself() {
    check(&[FULL, NOT_FULL], &[
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m HAVING m > 5 ORDER BY m", Ok(&["7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY 1 ORDER BY 1", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["20 4"]), &[]),
("SELECT (SELECT 1) AS c, COUNT(*) FROM t GROUP BY c", Ok(&["1 4"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id) ORDER BY 1", Ok(&["1", "1", "1", "1"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY (SELECT 1)", Ok(&["4"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, SUM(id) s FROM t GROUP BY m ORDER BY s DESC", Ok(&["7 4", "NULL 3", "5 2", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, g, COUNT(*) FROM t GROUP BY m, g ORDER BY m, g", Ok(&["NULL 2 1", "5 1 1", "7 2 1", "20 1 1"]), &[]),
("SELECT g, (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY g, m ORDER BY g, m", Ok(&["1 5 1", "1 20 1", "2 NULL 1", "2 7 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) + 1 m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["NULL 1", "6 1", "8 1", "21 1"]), &[]),
("SELECT COALESCE((SELECT MAX(n) FROM u WHERE u.t_id=t.id), 0) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["0 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT IF((SELECT MAX(n) FROM u WHERE u.t_id=t.id) > 6, 'hi', 'lo') m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["hi 2", "lo 2"]), &[]),
("SELECT EXISTS (SELECT 1 FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["0 1", "1 3"]), &[]),
("SELECT id IN (SELECT t_id FROM u) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["0 1", "1 3"]), &[]),
("SELECT id IN (SELECT t_id FROM u WHERE u.n > t.g * 5) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["0 3", "1 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE t_id=t.id) m, COUNT(*) FROM t WHERE g = 1 GROUP BY m ORDER BY m", Ok(&["5 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE t_id=g) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["5 2", "20 2"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=x.id) m, COUNT(*) FROM t x GROUP BY m ORDER BY m", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=q.id) m, COUNT(*) FROM (SELECT * FROM t) q GROUP BY m ORDER BY m", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(p.x) FROM p WHERE p.a=u.t_id) m, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY m ORDER BY m", Ok(&["NULL 1", "12 2", "22 1"]), &[]),
("SELECT (SELECT MAX(p.x) FROM p WHERE p.a=t.g) m, SUM(u.n) FROM t LEFT JOIN u ON u.t_id=t.id GROUP BY m ORDER BY m", Ok(&["12 35", "22 7"]), &[]),
("SELECT (SELECT MAX(p.x) FROM p WHERE p.a=t.g) m, SUM(u.n) s FROM t LEFT JOIN u ON u.t_id=t.id GROUP BY m HAVING s > 20 ORDER BY s", Ok(&["12 35"]), &[]),
("SELECT (SELECT MAX(p.x) FROM p WHERE p.a=t.g) m, t.id, SUM(u.n) s FROM t LEFT JOIN u ON u.t_id=t.id GROUP BY m, t.id ORDER BY t.id", Ok(&["12 1 30", "12 2 5", "22 3 NULL", "22 4 7"]), &[]),
("SELECT (SELECT v FROM t t2 WHERE t2.id = t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["a 1", "b 1", "c 2"]), &[]),
("SELECT (SELECT d FROM t t2 WHERE t2.id = t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["NULL 1", "2024-01-31 1", "2024-02-01 1", "2024-05-05 1"]), &[]),
("SELECT (SELECT n FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m", Err((1242, "Subquery returns more than 1 row")), &[]),
("SELECT DISTINCT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m FROM t ORDER BY m", Ok(&["NULL", "5", "7", "20"]), &[]),
("SELECT DISTINCT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m WITH ROLLUP", Ok(&["20 1", "5 1", "7 1", "NULL 1", "NULL 4"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY COUNT(*) DESC, m", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m DESC LIMIT 2", Ok(&["20 1", "7 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) c FROM t GROUP BY m ORDER BY m + c", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT COUNT(*) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["0 1", "1 2", "2 1"]), &[]),
("SELECT (SELECT COUNT(*) FROM u WHERE u.t_id=t.id) m, GROUP_CONCAT(id ORDER BY id) FROM t GROUP BY m ORDER BY m", Ok(&["0 3", "1 2,4", "2 1"]), &[]),
("SELECT (SELECT COUNT(*) FROM u WHERE u.t_id=t.id) m, AVG(id), MIN(v), MAX(d) FROM t GROUP BY m ORDER BY m", Ok(&["0 3.0000 c NULL", "1 3.0000 b 2024-05-05", "2 1.0000 a 2024-01-31"]), &[]),
("SELECT (SELECT COUNT(*) FROM u WHERE u.t_id=t.id) m, SUM((SELECT COUNT(*) FROM u WHERE u.t_id=t.id)) FROM t GROUP BY m ORDER BY m", Ok(&["0 0", "1 2", "2 2"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id) HAVING COUNT(*) > 0", Ok(&["1", "1", "1", "1"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g, (SELECT MAX(n) FROM u WHERE u.t_id=t.id) ORDER BY 1,2", Ok(&["1 1", "1 1", "2 1", "2 1"]), &[]),
("SELECT COUNT(*) FROM t GROUP BY (SELECT 1,2)", Err((1241, "Operand should contain 1 column(s)")), &[]),
("SELECT SUM(id) FROM t GROUP BY (SELECT 1 FROM u WHERE u.t_id = 1)", Err((1242, "Subquery returns more than 1 row")), &[]),
("SELECT (SELECT SUM(t.id)) m, COUNT(*) FROM t GROUP BY g ORDER BY m", Ok(&["3 2", "7 2"]), &[]),
("SELECT (SELECT SUM(t.id)) m, COUNT(*) FROM t GROUP BY m", Err((1056, "Can't group on 'm'")), &[]),
("SELECT (SELECT g) m, COUNT(*) FROM t GROUP BY m", Ok(&["1 2", "2 2"]), &[]),
("SELECT (SELECT t.g) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["1 2", "2 2"]), &[]),
("SELECT 1 FROM e GROUP BY (SELECT MAX(n) FROM u)", Ok(&[]), &[]),
("SELECT (SELECT MAX(n) FROM u) m, COUNT(*) FROM e GROUP BY m", Ok(&[]), &[]),
("SELECT id, (SELECT COUNT(*) FROM t WHERE g=1 HAVING COUNT(*) > t.id) c FROM t ORDER BY id", Ok(&["1 2", "2 NULL", "3 NULL", "4 NULL"]), &[]),
("SELECT (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS g, 3 AS v FROM (SELECT id, g FROM t) t WHERE t.g = 3 GROUP BY v, 1", Ok(&[]), &[]),
("SELECT (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS g, 3 AS v FROM (SELECT id, g FROM t) t GROUP BY v, 1", Ok(&["20 3", "5 3"]), &[]),
("SELECT t.g, 3 AS v FROM (SELECT id, g FROM t) t GROUP BY v, 1", Ok(&["1 3", "2 3"]), &[]),
("SELECT t.g, 3 AS v FROM (SELECT id, g FROM t) t GROUP BY 1, 2", Ok(&["1 3", "2 3"]), &[]),
("SELECT t.g, 3 AS w FROM t JOIN u ON u.t_id = t.id GROUP BY w, 1", Ok(&["1 3", "2 3"]), &[]),
("SELECT t.g, 3 AS v, (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS k, id + 3 FROM (SELECT id, g FROM t) t GROUP BY v, k, g, id WITH ROLLUP HAVING id IS NOT NULL ORDER BY id", Ok(&["1 3 20 4", "1 3 20 5", "2 3 5 6", "2 3 5 7"]), &[]),
("SELECT t.id, elyra.t.g, t.g, (SELECT MAX(n) FROM u z WHERE z.t_id = g) AS m FROM (SELECT id, g FROM t) t", Ok(&["1 1 1 20", "2 1 1 20", "3 2 2 5", "4 2 2 5"]), &[]),
]).await;
    check(&[FULL], &[
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id), COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id) ORDER BY 1", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT g, (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.g' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, id FROM t GROUP BY m ORDER BY m", Err((1055, "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT id FROM t GROUP BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
]).await;
    check(&[NOT_FULL], &[
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id), COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id) ORDER BY 1", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT g, (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY m", Ok(&["2 NULL 1", "1 5 1", "2 7 1", "1 20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, id FROM t GROUP BY m ORDER BY m", Ok(&["NULL 3", "5 2", "7 4", "20 1"]), &[]),
("SELECT id FROM t GROUP BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id)", Ok(&["1", "2", "3", "4"]), &[]),
]).await;
}

/// A subquery, a row `IN` list and a row ordering written again are not the
/// group to MySQL; the alias and the position are.
#[tokio::test]
async fn only_full_group_by_over_a_group_that_is_a_subquery() {
    check(&[FULL, NOT_FULL], &[
("SELECT (SELECT MAX(n) FROM u) m, COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u)", Ok(&["20 4"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE t_id = id) m, COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE t_id = id)", Ok(&["10 4"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id = t.g) m, COUNT(*) FROM t GROUP BY g, (SELECT MAX(n) FROM u WHERE u.t_id = t.g)", Ok(&["20 2", "5 2"]), &[]),
("SELECT ABS((SELECT MAX(n) FROM u WHERE u.t_id = t.id)) m, COUNT(*) FROM t GROUP BY ABS((SELECT MAX(n) FROM u WHERE u.t_id = t.id))", Ok(&["20 1", "5 1", "7 1", "NULL 1"]), &[]),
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
("SELECT s FROM c WHERE (id, a) = (1, 1) GROUP BY b", Ok(&["a"]), &[]),
("SELECT x FROM p WHERE (a, b) = (1, 1) GROUP BY x > 1", Ok(&["11"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m HAVING id > 1", Err((1054, "Unknown column 'id' in 'having clause'")), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, (SELECT MIN(n) FROM u WHERE u.t_id=t.g) m2, g FROM t GROUP BY m, g ORDER BY m", Ok(&["NULL 5 2", "5 10 1", "7 5 2", "20 10 1"]), &[]),
]).await;
    check(&[FULL], &[
("SELECT (SELECT MAX(n) FROM u WHERE t_id = g) m, COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE t_id = g)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.g' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT EXISTS (SELECT 1 FROM u WHERE u.t_id = t.id) m, COUNT(*) FROM t GROUP BY EXISTS (SELECT 1 FROM u WHERE u.t_id = t.id)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT id IN (SELECT t_id FROM u) m, COUNT(*) FROM t GROUP BY id IN (SELECT t_id FROM u)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT id IN (SELECT t_id FROM u) FROM t GROUP BY id IN (SELECT t_id FROM u)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (id, g) IN ((1,1)) m, COUNT(*) FROM t GROUP BY (id, g) IN ((1,1))", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (id, g) > (1,1) m, COUNT(*) FROM t GROUP BY (id, g) > (1,1)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT g FROM t GROUP BY g ORDER BY (g, id) > (1, 2)", Err((1055, "Expression #1 of ORDER BY clause is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT a, (a, b) = (1, 1) FROM c GROUP BY a", Err((1055, "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.c.b' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT b FROM c WHERE (a, b) > (1, 1) GROUP BY a", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.c.b' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT a, b FROM c WHERE (a, b) = (SELECT 1, 1) GROUP BY a", Err((1055, "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.c.b' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY id", Err((1055, "Expression #1 of ORDER BY clause is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id)", Err((1055, "Expression #1 of ORDER BY clause is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, m2.id FROM t, t m2 GROUP BY m", Err((1055, "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.m2.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m2 FROM t GROUP BY m", Err((1055, "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT t.*, COUNT(*) FROM t GROUP BY g", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT t.*, g + 1 AS g FROM t GROUP BY g", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
]).await;
    check(&[NOT_FULL], &[
("SELECT (SELECT MAX(n) FROM u WHERE t_id = g) m, COUNT(*) FROM t GROUP BY (SELECT MAX(n) FROM u WHERE t_id = g)", Ok(&["20 2", "5 2"]), &[]),
("SELECT EXISTS (SELECT 1 FROM u WHERE u.t_id = t.id) m, COUNT(*) FROM t GROUP BY EXISTS (SELECT 1 FROM u WHERE u.t_id = t.id)", Ok(&["0 1", "1 3"]), &[]),
("SELECT id IN (SELECT t_id FROM u) m, COUNT(*) FROM t GROUP BY id IN (SELECT t_id FROM u)", Ok(&["0 1", "1 3"]), &[]),
("SELECT id IN (SELECT t_id FROM u) FROM t GROUP BY id IN (SELECT t_id FROM u)", Ok(&["0", "1"]), &[]),
("SELECT (id, g) IN ((1,1)) m, COUNT(*) FROM t GROUP BY (id, g) IN ((1,1))", Ok(&["0 3", "1 1"]), &[]),
("SELECT (id, g) > (1,1) m, COUNT(*) FROM t GROUP BY (id, g) > (1,1)", Ok(&["0 1", "1 3"]), &[]),
("SELECT g FROM t GROUP BY g ORDER BY (g, id) > (1, 2)", Ok(&["1", "2"]), &[]),
("SELECT b FROM c WHERE (a, b) > (1, 1) GROUP BY a", Ok(&["2", "3"]), &[]),
("SELECT a, b FROM c WHERE (a, b) = (SELECT 1, 1) GROUP BY a", Ok(&["1 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY id", Ok(&["20 1", "5 1", "NULL 1", "7 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, COUNT(*) FROM t GROUP BY m ORDER BY (SELECT MAX(n) FROM u WHERE u.t_id=t.id)", Ok(&["NULL 1", "5 1", "7 1", "20 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, m2.id FROM t, t m2 GROUP BY m", Ok(&["20 1", "5 1", "7 1", "NULL 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m2 FROM t GROUP BY m", Ok(&["20 20", "5 5", "7 7", "NULL NULL"]), &[]),
("SELECT t.*, COUNT(*) FROM t GROUP BY g", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 2", "3 2 c NULL 2024-03-01 00:00:00 2"]), &[]),
("SELECT t.*, g + 1 AS g FROM t GROUP BY g", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 2", "3 2 c NULL 2024-03-01 00:00:00 3"]), &["Warning 1052 Column 'g' in group statement is ambiguous"]),
]).await;
}

/// `FROM t ... HAVING (SELECT COUNT(*) FROM t ... HAVING COUNT(*) > t.id)`:
/// `t.id` is not in the inner select list, so it is the outer query's.
#[tokio::test]
async fn having_of_a_subquery_over_the_same_table_reads_the_outer_one() {
    check(&[FULL, NOT_FULL], &[
("SELECT id FROM t GROUP BY id HAVING (SELECT COUNT(*) FROM t WHERE g=1 HAVING COUNT(*) > t.id) ORDER BY id", Ok(&["1"]), &[]),
("SELECT id, (SELECT COUNT(*) FROM t WHERE g=1 HAVING COUNT(*) > t.id) c FROM t ORDER BY id", Ok(&["1 2", "2 NULL", "3 NULL", "4 NULL"]), &[]),
("SELECT id, (SELECT COUNT(*) FROM t WHERE g=1 HAVING COUNT(*) > id) c FROM t ORDER BY id", Ok(&["1 2", "2 NULL", "3 NULL", "4 NULL"]), &[]),
("SELECT id FROM t WHERE (SELECT COUNT(*) FROM t WHERE g=1 HAVING COUNT(*) > t.id) ORDER BY id", Ok(&["1"]), &[]),
("SELECT id FROM t WHERE (SELECT COUNT(*) FROM t i WHERE g=1 HAVING COUNT(*) > t.id) ORDER BY id", Ok(&["1"]), &[]),
("SELECT id FROM t WHERE (SELECT COUNT(*) FROM t WHERE t.g=1 HAVING COUNT(*) >= t.g) ORDER BY id", Ok(&["1", "2", "3", "4"]), &[]),
("SELECT id FROM t x WHERE (SELECT COUNT(*) FROM t x WHERE x.g=1 HAVING COUNT(*) > x.id) ORDER BY id", Ok(&["1"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g HAVING (SELECT COUNT(*) FROM t WHERE t.g=2 HAVING COUNT(*) > t.g)", Ok(&["1 2"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g HAVING (SELECT MAX(id) FROM t HAVING MAX(t.id) > t.g)", Ok(&["1 2", "2 2"]), &[]),
("SELECT id FROM t WHERE (SELECT g FROM t WHERE g=1 GROUP BY g HAVING t.g = 1) ORDER BY id", Ok(&["1", "2", "3", "4"]), &[]),
("SELECT id FROM t WHERE (SELECT g FROM t WHERE g=1 GROUP BY g HAVING t.id > 2) ORDER BY id", Ok(&["3", "4"]), &[]),
("SELECT id FROM t WHERE (SELECT id FROM t WHERE id=1 HAVING t.id = 1) ORDER BY id", Ok(&["1", "2", "3", "4"]), &[]),
("SELECT id FROM t WHERE (SELECT id FROM t WHERE id=1 HAVING t.g = 1) ORDER BY id", Ok(&["1", "2"]), &[]),
("SELECT id FROM t WHERE EXISTS (SELECT 1 FROM t GROUP BY g HAVING COUNT(*) > t.id) ORDER BY id", Ok(&["1"]), &[]),
("SELECT t.id FROM t JOIN u ON u.t_id = t.id WHERE (SELECT COUNT(*) FROM t WHERE g=1 HAVING COUNT(*) > t.id) ORDER BY 1", Ok(&["1", "1"]), &[]),
("SELECT t.id FROM t WHERE t.id IN (SELECT t_id FROM u, t GROUP BY t_id HAVING COUNT(*) > t.id) ORDER BY 1", Ok(&["1", "2"]), &[]),
("SELECT id + 1 AS w, COUNT(*) FROM t GROUP BY id ORDER BY SUM(w)", Ok(&["2 1", "3 1", "4 1", "5 1"]), &[]),
("SELECT id + 1 AS w FROM t GROUP BY w * 2, w", Ok(&["2", "3", "4", "5"]), &[]),
("SELECT COUNT(*) AS w FROM t GROUP BY w * 2", Err((1056, "Can't group on '???'")), &[]),
("SELECT id AS w, SUM(id) OVER (ORDER BY id) s FROM t ORDER BY s * -1", Ok(&["4 10", "3 6", "2 3", "1 1"]), &[]),
("SELECT g, SUM(id) s, SUM(SUM(id)) OVER (ORDER BY g) r FROM t GROUP BY g ORDER BY r * -1", Ok(&["2 7 10", "1 3 3"]), &[]),
("SELECT g, (SELECT MAX(n) FROM u WHERE t_id = g) s FROM t GROUP BY g ORDER BY s * -1", Ok(&["1 20", "2 5"]), &[]),
("SELECT t.g, (SELECT MAX(n) FROM u WHERE t_id = g) s FROM t JOIN u ON u.t_id = t.id GROUP BY t.g ORDER BY s * -1", Ok(&["1 20", "2 5"]), &[]),
("SELECT t.*, (SELECT MAX(n) FROM u WHERE t_id = t.id) AS id FROM t HAVING id > 5", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 20", "4 2 c 2024-05-05 2024-05-05 05:05:05 7"]), &[]),
]).await;
    check(&[FULL], &[
("SELECT id + 1 AS w FROM t GROUP BY w * 2", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
("SELECT v AS w, COUNT(*) FROM t GROUP BY UPPER(w)", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.v' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
]).await;
    check(
        &[NOT_FULL],
        &[
            (
                "SELECT id + 1 AS w FROM t GROUP BY w * 2",
                Ok(&["2", "3", "4", "5"]),
                &[],
            ),
            (
                "SELECT v AS w, COUNT(*) FROM t GROUP BY UPPER(w)",
                Ok(&["a 1", "b 1", "c 2"]),
                &[],
            ),
        ],
    )
    .await;
}

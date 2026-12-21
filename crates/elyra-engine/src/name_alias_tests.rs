//! Names of `ORDER BY`, `GROUP BY` and `HAVING` that are a select-list item's:
//! inside an expression, beside a `*`, behind an alias, and `WITH ROLLUP`.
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

/// Over a grouped JOIN, a plain one and a single table.
#[tokio::test]
async fn order_by_reads_an_alias_inside_an_expression() {
    check(&[FULL, NOT_FULL], &[
("SELECT t.id, SUM(u.n) s, COUNT(*) c FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s / COUNT(*) DESC, t.id", Ok(&["1 30 2", "4 7 1", "2 5 1"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s * -1", Ok(&["1 30", "4 7", "2 5"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY -s", Ok(&["1 30", "4 7", "2 5"]), &[]),
("SELECT t.id, SUM(u.n) s, COUNT(*) c FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s / c DESC, t.id", Ok(&["1 30 2", "4 7 1", "2 5 1"]), &[]),
("SELECT t.id, SUM(u.n) s, COUNT(*) c FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s + SUM(u.id)", Ok(&["2 5 1", "4 7 1", "1 30 2"]), &[]),
("SELECT t.id, SUM(u.n) s, COUNT(*) c FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY IF(c > 1, s, -s)", Ok(&["4 7 1", "2 5 1", "1 30 2"]), &[]),
("SELECT t.id, SUM(u.n) s, COUNT(*) c FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY CASE WHEN c > 1 THEN 0 ELSE s END, t.id", Ok(&["1 30 2", "2 5 1", "4 7 1"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s * -1 LIMIT 1", Ok(&["1 30"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s * -1 LIMIT 1 OFFSET 1", Ok(&["4 7"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t LEFT JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY COALESCE(s, 0) DESC, t.id", Ok(&["1 30", "4 7", "2 5", "3 NULL"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t LEFT JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY s IS NULL, s", Ok(&["2 5", "4 7", "1 30", "3 NULL"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t LEFT JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY ISNULL(s) DESC, s DESC", Ok(&["3 NULL", "1 30", "4 7", "2 5"]), &[]),
("SELECT id, SUM(n) s, COUNT(*) c FROM u GROUP BY id ORDER BY s * -1", Ok(&["2 20 1", "1 10 1", "4 7 1", "3 5 1"]), &[]),
("SELECT t_id, SUM(n) s FROM u GROUP BY t_id ORDER BY s / COUNT(*) DESC, t_id", Ok(&["1 30", "4 7", "2 5"]), &[]),
("SELECT t.v, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.v ORDER BY CONCAT(t.v, s)", Ok(&["a 30", "b 5", "c 7"]), &[]),
("SELECT t.v AS w, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY w ORDER BY CONCAT(w, s) DESC", Ok(&["c 7", "b 5", "a 30"]), &[]),
("SELECT t.v AS w, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY w ORDER BY UPPER(w) DESC", Ok(&["c 7", "b 5", "a 30"]), &[]),
("SELECT t.id + 1 AS w, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY w * -1", Ok(&["5 7", "3 5", "2 30"]), &[]),
("SELECT t.id AS w, u.n AS m FROM t JOIN u ON u.t_id=t.id ORDER BY m * -1", Ok(&["1 20", "1 10", "4 7", "2 5"]), &[]),
("SELECT t.id AS w, u.n AS m FROM t JOIN u ON u.t_id=t.id ORDER BY w * -1, m", Ok(&["4 7", "2 5", "1 10", "1 20"]), &[]),
("SELECT DISTINCT t.id AS w, u.n + 1 AS m FROM t JOIN u ON u.t_id=t.id ORDER BY m * -1", Ok(&["1 21", "1 11", "4 8", "2 6"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY SUM(s)", Err((1111, "")), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY nope * -1", Err((1054, "")), &[]),
("SELECT t.id, SUM(u.n) g FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY g * -1", Ok(&["4 7", "1 30", "2 5"]), &[]),
("SELECT q.id, SUM(u.n) s FROM (SELECT * FROM t) q JOIN u ON u.t_id=q.id GROUP BY q.id ORDER BY s * -1", Ok(&["1 30", "4 7", "2 5"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t JOIN u ON u.t_id=t.id GROUP BY t.id WITH ROLLUP ORDER BY s * -1", Ok(&["NULL 42", "1 30", "4 7", "2 5"]), &[]),
("SELECT SUM(u.n) s FROM t JOIN u ON u.t_id=t.id ORDER BY s * -1", Ok(&["42"]), &[]),
("SELECT t.id, SUM(u.n) s FROM t, u WHERE u.t_id=t.id GROUP BY t.id ORDER BY s * -1", Ok(&["1 30", "4 7", "2 5"]), &[]),
("SELECT t.id, (SELECT SUM(n) FROM u WHERE u.t_id = t.id) s FROM t ORDER BY s * -1, id", Ok(&["3 NULL", "1 30", "4 7", "2 5"]), &[]),
("SELECT t.id, (SELECT MAX(id) FROM u WHERE u.t_id = t.id) s, COUNT(*) FROM t GROUP BY t.id ORDER BY s * -1, id", Ok(&["3 NULL 1", "4 4 1", "2 3 1", "1 2 1"]), &[]),
]).await;
    check(&[FULL], &[
("SELECT t.id, SUM(u.n) n FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY n * -1", Err((1055, "Expression #1 of ORDER BY clause is not in GROUP BY clause and contains nonaggregated column 'elyra.u.n' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
]).await;
    check(
        &[NOT_FULL],
        &[(
            "SELECT t.id, SUM(u.n) n FROM t JOIN u ON u.t_id=t.id GROUP BY t.id ORDER BY n * -1",
            Ok(&["1 30", "4 7", "2 5"]),
            &[],
        )],
    )
    .await;
}

/// `ORDER BY` takes the item of the name, `GROUP BY` the column with warning
/// 1052.
#[tokio::test]
async fn an_alias_beside_a_star() {
    check(&[FULL, NOT_FULL], &[
("SELECT t.*, id + 1 AS id FROM t ORDER BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 2", "2 1 b 2024-02-01 NULL 3", "3 2 c NULL 2024-03-01 00:00:00 4", "4 2 c 2024-05-05 2024-05-05 05:05:05 5"]), &[]),
("SELECT t.*, id * -1 AS id FROM t ORDER BY id", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 -4", "3 2 c NULL 2024-03-01 00:00:00 -3", "2 1 b 2024-02-01 NULL -2", "1 1 a 2024-01-31 2024-01-31 10:00:00 -1"]), &[]),
("SELECT *, id * -1 AS id FROM t ORDER BY id", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 -4", "3 2 c NULL 2024-03-01 00:00:00 -3", "2 1 b 2024-02-01 NULL -2", "1 1 a 2024-01-31 2024-01-31 10:00:00 -1"]), &[]),
("SELECT id * -1 AS id, t.* FROM t ORDER BY id", Ok(&["-4 4 2 c 2024-05-05 2024-05-05 05:05:05", "-3 3 2 c NULL 2024-03-01 00:00:00", "-2 2 1 b 2024-02-01 NULL", "-1 1 1 a 2024-01-31 2024-01-31 10:00:00"]), &[]),
("SELECT t.*, g AS id FROM t ORDER BY id", Err((1052, "Column 'id' in order clause is ambiguous")), &[]),
("SELECT t.*, id AS id FROM t ORDER BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 2", "3 2 c NULL 2024-03-01 00:00:00 3", "4 2 c 2024-05-05 2024-05-05 05:05:05 4"]), &[]),
("SELECT t.*, id FROM t ORDER BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 2", "3 2 c NULL 2024-03-01 00:00:00 3", "4 2 c 2024-05-05 2024-05-05 05:05:05 4"]), &[]),
("SELECT t.*, 5 - id AS id FROM t ORDER BY id DESC", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 4", "2 1 b 2024-02-01 NULL 3", "3 2 c NULL 2024-03-01 00:00:00 2", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &[]),
("SELECT t.*, 5 - id AS id FROM t ORDER BY id LIMIT 2", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 1", "3 2 c NULL 2024-03-01 00:00:00 2"]), &[]),
("SELECT t.*, 5 - id AS id FROM t ORDER BY id + 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 4", "2 1 b 2024-02-01 NULL 3", "3 2 c NULL 2024-03-01 00:00:00 2", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &[]),
("SELECT t.*, 5 - id AS id FROM t ORDER BY -id", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 1", "3 2 c NULL 2024-03-01 00:00:00 2", "2 1 b 2024-02-01 NULL 3", "1 1 a 2024-01-31 2024-01-31 10:00:00 4"]), &[]),
("SELECT t.*, 5 - id AS id FROM t ORDER BY t.id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 4", "2 1 b 2024-02-01 NULL 3", "3 2 c NULL 2024-03-01 00:00:00 2", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &[]),
("SELECT t.*, 5 - t.id AS id FROM t ORDER BY id", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 1", "3 2 c NULL 2024-03-01 00:00:00 2", "2 1 b 2024-02-01 NULL 3", "1 1 a 2024-01-31 2024-01-31 10:00:00 4"]), &[]),
("SELECT t.*, u.n * -1 AS id FROM t JOIN u ON u.t_id = t.id ORDER BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 -20", "1 1 a 2024-01-31 2024-01-31 10:00:00 -10", "4 2 c 2024-05-05 2024-05-05 05:05:05 -7", "2 1 b 2024-02-01 NULL -5"]), &[]),
("SELECT t.*, u.* , u.n * -1 AS id FROM t JOIN u ON u.t_id = t.id ORDER BY id", Err((1052, "Column 'id' in order clause is ambiguous")), &[]),
("SELECT *, u.n * -1 AS id FROM t JOIN u ON u.t_id = t.id ORDER BY id", Err((1052, "Column 'id' in order clause is ambiguous")), &[]),
("SELECT t.*, t.id * -1 AS id FROM t JOIN u ON u.t_id = t.id ORDER BY id, u.n", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 -4", "2 1 b 2024-02-01 NULL -2", "1 1 a 2024-01-31 2024-01-31 10:00:00 -1", "1 1 a 2024-01-31 2024-01-31 10:00:00 -1"]), &[]),
("SELECT t.*, 5 - id AS id, id * 1 AS id FROM t ORDER BY id", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 1 4", "3 2 c NULL 2024-03-01 00:00:00 2 3", "2 1 b 2024-02-01 NULL 3 2", "1 1 a 2024-01-31 2024-01-31 10:00:00 4 1"]), &[]),
("SELECT t.*, id * 1 AS id, 5 - id AS id FROM t ORDER BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1 4", "2 1 b 2024-02-01 NULL 2 3", "3 2 c NULL 2024-03-01 00:00:00 3 2", "4 2 c 2024-05-05 2024-05-05 05:05:05 4 1"]), &[]),
("SELECT t.*, 5 - id AS id FROM t HAVING id > 2 ORDER BY id", Ok(&["2 1 b 2024-02-01 NULL 3", "1 1 a 2024-01-31 2024-01-31 10:00:00 4"]), &[]),
("SELECT t.*, 5 - id AS id FROM t WHERE id > 2 ORDER BY id", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 1", "3 2 c NULL 2024-03-01 00:00:00 2"]), &[]),
("SELECT t.*, (SELECT MAX(n) FROM u WHERE u.t_id = t.id) AS id FROM t ORDER BY id", Ok(&["3 2 c NULL 2024-03-01 00:00:00 NULL", "2 1 b 2024-02-01 NULL 5", "4 2 c 2024-05-05 2024-05-05 05:05:05 7", "1 1 a 2024-01-31 2024-01-31 10:00:00 20"]), &[]),
("SELECT t.*, COUNT(*) AS id FROM t GROUP BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 1", "3 2 c NULL 2024-03-01 00:00:00 1", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &["Warning 1052 Column 'id' in group statement is ambiguous"]),
("SELECT t.*, COUNT(*) AS id FROM t GROUP BY id ORDER BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 1", "3 2 c NULL 2024-03-01 00:00:00 1", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &["Warning 1052 Column 'id' in group statement is ambiguous"]),
("SELECT t.*, COUNT(*) AS id FROM t GROUP BY t.id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 1", "3 2 c NULL 2024-03-01 00:00:00 1", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &[]),
("SELECT t.*, COUNT(*) AS id FROM t GROUP BY t.id ORDER BY t.id DESC", Ok(&["4 2 c 2024-05-05 2024-05-05 05:05:05 1", "3 2 c NULL 2024-03-01 00:00:00 1", "2 1 b 2024-02-01 NULL 1", "1 1 a 2024-01-31 2024-01-31 10:00:00 1"]), &[]),
("SELECT t.*, COUNT(*) AS id FROM t GROUP BY id HAVING id = 1", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1"]), &["Warning 1052 Column 'id' in group statement is ambiguous", "Warning 1052 Column 'id' in having clause is ambiguous"]),
("SELECT t.*, id + 1 AS id FROM t GROUP BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 2", "2 1 b 2024-02-01 NULL 3", "3 2 c NULL 2024-03-01 00:00:00 4", "4 2 c 2024-05-05 2024-05-05 05:05:05 5"]), &["Warning 1052 Column 'id' in group statement is ambiguous"]),
("SELECT t.*, id AS id FROM t GROUP BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 2", "3 2 c NULL 2024-03-01 00:00:00 3", "4 2 c 2024-05-05 2024-05-05 05:05:05 4"]), &[]),
("SELECT t.*, g AS id FROM t GROUP BY id", Err((1052, "Column 'id' in group statement is ambiguous")), &[]),
("SELECT *, COUNT(*) AS id FROM t GROUP BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1", "2 1 b 2024-02-01 NULL 1", "3 2 c NULL 2024-03-01 00:00:00 1", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &["Warning 1052 Column 'id' in group statement is ambiguous"]),
("SELECT t.*, COUNT(u.n) AS id FROM t JOIN u ON u.t_id = t.id GROUP BY id", Err((1056, "Can't group on 'id'")), &[]),
("SELECT t.*, COUNT(u.n) AS n FROM t JOIN u ON u.t_id = t.id GROUP BY t.id ORDER BY n, t.id", Ok(&["2 1 b 2024-02-01 NULL 1", "4 2 c 2024-05-05 2024-05-05 05:05:05 1", "1 1 a 2024-01-31 2024-01-31 10:00:00 2"]), &[]),
("SELECT t.*, COUNT(u.n) AS cnt FROM t JOIN u ON u.t_id = t.id GROUP BY id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 2", "2 1 b 2024-02-01 NULL 1", "4 2 c 2024-05-05 2024-05-05 05:05:05 1"]), &[]),
("SELECT t.*, COUNT(*) AS c FROM t GROUP BY c", Err((1056, "Can't group on 'c'")), &[]),
("SELECT t.*, id + 1 AS k FROM t GROUP BY k, id", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 2", "2 1 b 2024-02-01 NULL 3", "3 2 c NULL 2024-03-01 00:00:00 4", "4 2 c 2024-05-05 2024-05-05 05:05:05 5"]), &[]),
]).await;
    check(&[FULL], &[
("SELECT t.*, COUNT(*) AS g FROM t GROUP BY g", Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")), &[]),
]).await;
    check(
        &[NOT_FULL],
        &[(
            "SELECT t.*, COUNT(*) AS g FROM t GROUP BY g",
            Ok(&[
                "1 1 a 2024-01-31 2024-01-31 10:00:00 2",
                "3 2 c NULL 2024-03-01 00:00:00 2",
            ]),
            &["Warning 1052 Column 'g' in group statement is ambiguous"],
        )],
    )
    .await;
}

/// The path of a plain scan returned the columns of the `*` alone.
#[tokio::test]
async fn every_item_beside_a_bare_star_is_returned() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT *, id FROM t",
                Ok(&[
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1",
                    "2 1 b 2024-02-01 NULL 2",
                    "3 2 c NULL 2024-03-01 00:00:00 3",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4",
                ]),
                &[],
            ),
            (
                "SELECT *, id AS x FROM t",
                Ok(&[
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1",
                    "2 1 b 2024-02-01 NULL 2",
                    "3 2 c NULL 2024-03-01 00:00:00 3",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4",
                ]),
                &[],
            ),
            (
                "SELECT t.*, id FROM t",
                Ok(&[
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1",
                    "2 1 b 2024-02-01 NULL 2",
                    "3 2 c NULL 2024-03-01 00:00:00 3",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4",
                ]),
                &[],
            ),
            (
                "SELECT t.*, t.id AS x, g FROM t ORDER BY id",
                Ok(&[
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1 1",
                    "2 1 b 2024-02-01 NULL 2 1",
                    "3 2 c NULL 2024-03-01 00:00:00 3 2",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4 2",
                ]),
                &[],
            ),
            (
                "SELECT *, id FROM t WHERE id = 2",
                Ok(&["2 1 b 2024-02-01 NULL 2"]),
                &[],
            ),
            (
                "SELECT *, id FROM t LIMIT 1",
                Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1"]),
                &[],
            ),
            (
                "SELECT *, id + 1 FROM t",
                Ok(&[
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 2",
                    "2 1 b 2024-02-01 NULL 3",
                    "3 2 c NULL 2024-03-01 00:00:00 4",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 5",
                ]),
                &[],
            ),
            (
                "SELECT *, t.id FROM t JOIN u ON u.t_id = t.id ORDER BY u.n",
                Ok(&[
                    "2 1 b 2024-02-01 NULL 3 2 5 2",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4 4 7 4",
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1 1 10 1",
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 2 1 20 1",
                ]),
                &[],
            ),
            (
                "SELECT *, a FROM (SELECT id a FROM t) x",
                Ok(&["1 1", "2 2", "3 3", "4 4"]),
                &[],
            ),
            (
                "SELECT *, id FROM t ORDER BY g DESC, t.id",
                Ok(&[
                    "3 2 c NULL 2024-03-01 00:00:00 3",
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4",
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1",
                    "2 1 b 2024-02-01 NULL 2",
                ]),
                &[],
            ),
            (
                "SELECT *, id AS x FROM t ORDER BY x DESC",
                Ok(&[
                    "4 2 c 2024-05-05 2024-05-05 05:05:05 4",
                    "3 2 c NULL 2024-03-01 00:00:00 3",
                    "2 1 b 2024-02-01 NULL 2",
                    "1 1 a 2024-01-31 2024-01-31 10:00:00 1",
                ]),
                &[],
            ),
        ],
    )
    .await;
}

/// By the bare name or qualified, and not another item that has its name.
#[tokio::test]
async fn having_reads_a_column_behind_its_alias() {
    check(&[FULL, NOT_FULL], &[
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING u.t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY 1 HAVING t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY 1 HAVING u.t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING tid > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY u.t_id HAVING t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM u GROUP BY tid HAVING t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM u GROUP BY tid HAVING u.t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT t_id AS tid, COUNT(*) FROM u GROUP BY 1 HAVING u.t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT t_id AS tid, COUNT(*) FROM u GROUP BY 1 HAVING t_id > 1", Ok(&["2 1", "4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING n > 1", Err((1054, "Unknown column 'n' in 'having clause'")), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING u.n > 1", Err((1054, "Unknown column 'u.n' in 'having clause'")), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING t.id > 1", Err((1054, "Unknown column 't.id' in 'having clause'")), &[]),
("SELECT u.t_id AS tid, t.id AS i, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid, i HAVING t.id > 1 AND t_id < 4", Ok(&["2 2 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) c FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING t_id + c > 3", Ok(&["4 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING t_id > 1 ORDER BY t_id DESC", Ok(&["4 1", "2 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid HAVING u.t_id > 1 ORDER BY u.t_id DESC", Ok(&["4 1", "2 1"]), &[]),
("SELECT u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY tid ORDER BY t_id * -1", Ok(&["4 1", "2 1", "1 2"]), &[]),
("SELECT u.t_id AS tid FROM t JOIN u ON u.t_id=t.id HAVING t_id > 1", Ok(&["2", "4"]), &[]),
("SELECT u.t_id AS tid FROM t JOIN u ON u.t_id=t.id HAVING u.t_id > 1", Ok(&["2", "4"]), &[]),
("SELECT u.t_id AS tid, SUM(u.n) FROM t JOIN u ON u.t_id=t.id GROUP BY tid WITH ROLLUP HAVING t_id > 1 ORDER BY 1", Ok(&["2 5", "4 7"]), &[]),
("SELECT v AS w, COUNT(*) FROM t GROUP BY w HAVING v = 'c'", Ok(&["c 2"]), &[]),
("SELECT t.v AS w, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY w HAVING v = 'c' ORDER BY v", Ok(&["c 1"]), &[]),
("SELECT u.id AS i, COUNT(*) FROM t JOIN u ON u.t_id=t.id GROUP BY i HAVING id > 2", Ok(&["3 1", "4 1"]), &[]),
("SELECT MAX(n) AS t_id, t_id AS m FROM u GROUP BY m HAVING u.t_id > 4", Ok(&[]), &[]),
("SELECT MAX(n) AS t_id, t_id AS m FROM u GROUP BY m HAVING u.t_id > 1", Ok(&["5 2", "7 4"]), &[]),
("SELECT MAX(n) AS t_id, t_id AS m FROM u GROUP BY u.t_id HAVING u.t_id > 1", Ok(&["5 2", "7 4"]), &[]),
("SELECT MAX(n) AS t_id FROM u GROUP BY u.t_id HAVING u.t_id > 4", Ok(&[]), &[]),
("SELECT MAX(n) AS t_id FROM u GROUP BY u.t_id HAVING u.t_id > 1", Ok(&["5", "7"]), &[]),
("SELECT n AS t_id, t_id AS n FROM u HAVING u.t_id > 3", Ok(&["7 4"]), &[]),
("SELECT n AS t_id, t_id AS n FROM u HAVING u.n > 9", Ok(&["10 1", "20 1"]), &[]),
("SELECT n + 1 AS t_id, t_id AS k FROM u HAVING u.t_id > 3", Ok(&["8 4"]), &[]),
("SELECT u.n AS t_id, u.t_id AS k FROM t JOIN u ON u.t_id = t.id HAVING u.t_id > 3", Ok(&["7 4"]), &[]),
("SELECT MAX(u.n) AS t_id, u.t_id AS k FROM t JOIN u ON u.t_id = t.id GROUP BY k HAVING u.t_id > 3", Ok(&["7 4"]), &[]),
("SELECT MAX(n) AS t_id, t_id AS m FROM u GROUP BY m WITH ROLLUP HAVING u.t_id > 1", Ok(&["5 2", "7 4"]), &[]),
("SELECT DISTINCT n AS t_id, t_id AS n FROM u HAVING u.t_id > 3", Ok(&["7 4"]), &[]),
("SELECT n AS t_id, t_id AS n FROM u HAVING u.t_id > 3 AND t_id > 1 ORDER BY t_id", Ok(&["7 4"]), &[]),
("SELECT *, t.id - (SELECT MAX(n) FROM u z WHERE z.t_id = g) * t.g AS t_id FROM (SELECT id, g FROM t) t HAVING t_id < 0", Ok(&["1 1 -19", "2 1 -18", "3 2 -7", "4 2 -6"]), &[]),
("SELECT *, (SELECT MAX(n) FROM u z WHERE z.t_id = g) AS t_id FROM (SELECT id, g FROM t) t HAVING t_id > 0", Ok(&["1 1 20", "2 1 20", "3 2 5", "4 2 5"]), &[]),
("SELECT *, (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS t_id FROM (SELECT id, g FROM t) t HAVING t_id > 0", Ok(&["1 1 20", "2 1 20", "3 2 5", "4 2 5"]), &[]),
("SELECT *, (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS t_id FROM t HAVING t_id > 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 20", "2 1 b 2024-02-01 NULL 20", "3 2 c NULL 2024-03-01 00:00:00 5", "4 2 c 2024-05-05 2024-05-05 05:05:05 5"]), &[]),
("SELECT *, (SELECT MAX(n) FROM u z WHERE z.t_id = g) AS t_id FROM t HAVING t_id > 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 20", "2 1 b 2024-02-01 NULL 20", "3 2 c NULL 2024-03-01 00:00:00 5", "4 2 c 2024-05-05 2024-05-05 05:05:05 5"]), &[]),
("SELECT id, (SELECT MAX(n) FROM u z WHERE z.t_id = g) AS t_id FROM t HAVING t_id > 0", Ok(&["1 20", "2 20", "3 5", "4 5"]), &[]),
("SELECT id, g, (SELECT MAX(n) FROM u z WHERE z.t_id = g) AS t_id FROM (SELECT id, g FROM t) t HAVING t_id > 0", Ok(&["1 1 20", "2 1 20", "3 2 5", "4 2 5"]), &[]),
("SELECT *, 1 + (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS t_id FROM t HAVING t_id > 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 21", "2 1 b 2024-02-01 NULL 21", "3 2 c NULL 2024-03-01 00:00:00 6", "4 2 c 2024-05-05 2024-05-05 05:05:05 6"]), &[]),
("SELECT DISTINCT *, 1 + (SELECT MAX(n) FROM u z WHERE z.t_id = t.g) AS t_id FROM t HAVING t_id > 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 21", "2 1 b 2024-02-01 NULL 21", "3 2 c NULL 2024-03-01 00:00:00 6", "4 2 c 2024-05-05 2024-05-05 05:05:05 6"]), &[]),
("SELECT *, u.id - u.n AS k FROM t JOIN u ON u.t_id = t.id HAVING k < 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 1 1 10 -9", "1 1 a 2024-01-31 2024-01-31 10:00:00 2 1 20 -18", "2 1 b 2024-02-01 NULL 3 2 5 -2", "4 2 c 2024-05-05 2024-05-05 05:05:05 4 4 7 -3"]), &[]),
("SELECT t.*, u.id - u.n AS k FROM t JOIN u ON u.t_id = t.id HAVING k < 0", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 -18", "1 1 a 2024-01-31 2024-01-31 10:00:00 -9", "2 1 b 2024-02-01 NULL -2", "4 2 c 2024-05-05 2024-05-05 05:05:05 -3"]), &[]),
("SELECT t.*, u.id - u.n AS k FROM t JOIN u ON u.t_id = t.id HAVING k < 0 ORDER BY k LIMIT 1", Ok(&["1 1 a 2024-01-31 2024-01-31 10:00:00 -18"]), &[]),
("SELECT t.*, (SELECT MAX(n) FROM u z WHERE z.t_id = u.n) - 2 * t_id AS id, u.t_id AS m FROM t JOIN u ON u.t_id = t.id WHERE u.id < 0 HAVING id < 4 ORDER BY 1 DESC, m DESC", Ok(&[]), &[]),
]).await;
}

/// `g` and `t.g` are one column, `*` has it too, and an aggregate reads the
/// rows, not the NULL.
#[tokio::test]
async fn with_rollup_makes_null_of_a_column_however_spelled() {
    check(&[FULL, NOT_FULL], &[
("SELECT t.g, 3 + t.g, g FROM (SELECT id, g FROM t) t GROUP BY g WITH ROLLUP", Ok(&["1 4 1", "2 5 2", "NULL NULL NULL"]), &[]),
("SELECT t.g, 3 + t.g, g FROM t GROUP BY g WITH ROLLUP", Ok(&["1 4 1", "2 5 2", "NULL NULL NULL"]), &[]),
("SELECT t.g, g FROM t GROUP BY t.g WITH ROLLUP", Ok(&["1 1", "2 2", "NULL NULL"]), &[]),
("SELECT g, g FROM t GROUP BY g WITH ROLLUP", Ok(&["1 1", "2 2", "NULL NULL"]), &[]),
("SELECT g AS a, g AS b FROM t GROUP BY g WITH ROLLUP", Ok(&["1 1", "2 2", "NULL NULL"]), &[]),
("SELECT g AS a, g AS b FROM t GROUP BY a WITH ROLLUP", Ok(&["1 1", "2 2", "NULL NULL"]), &[]),
("SELECT g AS a, g + 1 AS b FROM t GROUP BY a WITH ROLLUP", Ok(&["1 2", "2 3", "NULL NULL"]), &[]),
("SELECT t.g AS a, g + 1 AS b FROM t GROUP BY 1 WITH ROLLUP", Ok(&["1 2", "2 3", "NULL NULL"]), &[]),
("SELECT * FROM (SELECT id, g FROM t) t GROUP BY id, g WITH ROLLUP", Ok(&["1 1", "1 NULL", "2 1", "2 NULL", "3 2", "3 NULL", "4 2", "4 NULL", "NULL NULL"]), &[]),
("SELECT *, g FROM (SELECT id, g FROM t) t GROUP BY id, g WITH ROLLUP", Ok(&["1 1 1", "1 NULL NULL", "2 1 1", "2 NULL NULL", "3 2 2", "3 NULL NULL", "4 2 2", "4 NULL NULL", "NULL NULL NULL"]), &[]),
("SELECT t.*, g FROM (SELECT id, g FROM t) t GROUP BY id, g WITH ROLLUP", Ok(&["1 1 1", "1 NULL NULL", "2 1 1", "2 NULL NULL", "3 2 2", "3 NULL NULL", "4 2 2", "4 NULL NULL", "NULL NULL NULL"]), &[]),
("SELECT t.*, COUNT(*) FROM (SELECT id, g FROM t) t GROUP BY id, g WITH ROLLUP", Ok(&["1 1 1", "1 NULL 1", "2 1 1", "2 NULL 1", "3 2 1", "3 NULL 1", "4 2 1", "4 NULL 1", "NULL NULL 4"]), &[]),
("SELECT MIN(g) FROM t GROUP BY g WITH ROLLUP", Ok(&["1", "1", "2"]), &[]),
("SELECT g, MIN(g), MAX(g), SUM(g), COUNT(g) FROM t GROUP BY g WITH ROLLUP", Ok(&["1 1 1 2 2", "2 2 2 4 2", "NULL 1 2 6 4"]), &[]),
("SELECT MIN(g) AS g FROM t GROUP BY g WITH ROLLUP", Ok(&["1", "1", "2"]), &["Warning 1052 Column 'g' in group statement is ambiguous"]),
("SELECT g, SUM(t.g + 1), COUNT(DISTINCT g) FROM t GROUP BY g WITH ROLLUP", Ok(&["1 4 1", "2 6 1", "NULL 10 2"]), &[]),
("SELECT t.g, SUM(u.n), MIN(t.g) FROM t JOIN u ON u.t_id = t.id GROUP BY t.g WITH ROLLUP", Ok(&["1 35 1", "2 7 2", "NULL 42 1"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g, g WITH ROLLUP", Ok(&["1 2", "1 2", "2 2", "2 2", "NULL 4"]), &[]),
("SELECT g AS a, COUNT(*) FROM t GROUP BY a, a WITH ROLLUP", Ok(&["1 2", "1 2", "2 2", "2 2", "NULL 4"]), &[]),
("SELECT g, id, COUNT(*) FROM t GROUP BY g, id, g WITH ROLLUP", Ok(&["1 1 1", "1 1 1", "1 2 1", "1 2 1", "1 NULL 2", "2 3 1", "2 3 1", "2 4 1", "2 4 1", "2 NULL 2", "NULL NULL 4"]), &[]),
("SELECT COUNT(*) AS m, g, g FROM t WHERE t.id > 2 GROUP BY 2, 2 WITH ROLLUP HAVING 0 = 0", Ok(&["2 2 2", "2 2 2", "2 NULL NULL"]), &[]),
("SELECT x.id AS n FROM t x JOIN t y ON x.g = y.g GROUP BY 1, 1 WITH ROLLUP", Ok(&["1", "1", "2", "2", "3", "3", "4", "4", "NULL"]), &[]),
("SELECT g, GROUPING(g), COUNT(*) FROM t GROUP BY g, g WITH ROLLUP", Ok(&["1 0 2", "1 0 2", "2 0 2", "2 0 2", "NULL 1 4"]), &[]),
("SELECT t.g, u.t_id AS tid, COUNT(*) FROM t JOIN u ON u.t_id = t.id GROUP BY t.g, tid WITH ROLLUP", Ok(&["1 1 2", "1 2 1", "1 NULL 3", "2 4 1", "2 NULL 1", "NULL NULL 4"]), &[]),
("SELECT t.g, GROUPING(g), COUNT(*) FROM t GROUP BY t.g WITH ROLLUP", Ok(&["1 0 2", "2 0 2", "NULL 1 4"]), &[]),
("SELECT g, GROUPING(t.g), COUNT(*) FROM t GROUP BY g WITH ROLLUP", Ok(&["1 0 2", "2 0 2", "NULL 1 4"]), &[]),
("SELECT g AS a, GROUPING(a), GROUPING(g), COUNT(*) FROM t GROUP BY a WITH ROLLUP", Err((1054, "")), &[]),
("SELECT g, IFNULL(t.g, 'all'), COUNT(*) FROM t GROUP BY g WITH ROLLUP", Ok(&["1 1 2", "2 2 2", "NULL all 4"]), &[]),
("SELECT g + 1 AS k, t.g + 1, COUNT(*) FROM t GROUP BY g + 1 WITH ROLLUP", Ok(&["2 2 2", "3 3 2", "NULL NULL 4"]), &[]),
("SELECT g + 1 AS k, t.g + 1, COUNT(*) FROM t GROUP BY k WITH ROLLUP", Ok(&["2 2 2", "3 3 2", "NULL NULL 4"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g WITH ROLLUP HAVING t.g IS NULL", Ok(&["NULL 4"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g WITH ROLLUP HAVING MIN(g) = 1", Ok(&["1 2", "NULL 4"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g WITH ROLLUP ORDER BY t.g DESC", Ok(&["2 2", "1 2", "NULL 4"]), &[]),
("SELECT g, COUNT(*) FROM t GROUP BY g WITH ROLLUP ORDER BY MIN(t.g) DESC, 1", Ok(&["2 2", "NULL 4", "1 2"]), &[]),
("SELECT t.g, u.t_id, COUNT(*) FROM t JOIN u ON u.t_id = t.id GROUP BY g, t_id WITH ROLLUP ORDER BY 1, 2", Ok(&["NULL NULL 4", "1 NULL 3", "1 1 2", "1 2 1", "2 NULL 1", "2 4 1"]), &[]),
("SELECT x.g, y.g, COUNT(*) FROM t x JOIN t y ON x.g = y.g GROUP BY x.g, y.g WITH ROLLUP ORDER BY 1, 2", Ok(&["NULL NULL 8", "1 NULL 4", "1 1 4", "2 NULL 4", "2 2 4"]), &[]),
("SELECT g, id, COUNT(*) FROM t GROUP BY g, id WITH ROLLUP HAVING t.id IS NULL ORDER BY g, id", Ok(&["NULL NULL 4", "1 NULL 2", "2 NULL 2"]), &[]),
("SELECT GROUP_CONCAT(g ORDER BY id), g FROM t GROUP BY g WITH ROLLUP", Ok(&["1,1 1", "2,2 2", "1,1,2,2 NULL"]), &[]),
("SELECT g, SUM(g) / COUNT(*) AS r FROM t GROUP BY g WITH ROLLUP", Ok(&["1 1.0000", "2 2.0000", "NULL 1.5000"]), &[]),
("SELECT t_id AS g, SUM(n) FROM u GROUP BY g WITH ROLLUP", Ok(&["1 30", "2 5", "4 7", "NULL 42"]), &[]),
("SELECT MAX(n) AS t_id, t_id AS m FROM u GROUP BY m WITH ROLLUP HAVING u.t_id > 1", Ok(&["5 2", "7 4"]), &[]),
("SELECT id + g, g, COUNT(*) FROM t GROUP BY id + g, g WITH ROLLUP ORDER BY 1, 2", Ok(&["NULL NULL 4", "2 NULL 1", "2 1 1", "3 NULL 1", "3 1 1", "5 NULL 1", "5 2 1", "6 NULL 1", "6 2 1"]), &[]),
("SELECT id + t.g, g, COUNT(*) FROM t GROUP BY id + g, g WITH ROLLUP ORDER BY 1, 2", Ok(&["NULL NULL 4", "2 NULL 1", "2 1 1", "3 NULL 1", "3 1 1", "5 NULL 1", "5 2 1", "6 NULL 1", "6 2 1"]), &[]),
("SELECT x.a AS m, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP", Ok(&["1 1", "2 1", "3 1", "4 1", "NULL 4"]), &[]),
("SELECT x.a AS m, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY m WITH ROLLUP", Ok(&["1 1", "2 1", "3 1", "4 1", "NULL 4"]), &[]),
("SELECT x.a AS m, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY 1 WITH ROLLUP", Ok(&["1 1", "2 1", "3 1", "4 1", "NULL 4"]), &[]),
("SELECT x.a, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP", Ok(&["1 1", "2 1", "3 1", "4 1", "NULL 4"]), &[]),
("SELECT t.g AS m, COUNT(*) FROM t GROUP BY t.g WITH ROLLUP", Ok(&["1 2", "2 2", "NULL 4"]), &[]),
("SELECT t.g AS m, COUNT(*) FROM t JOIN u ON t.id=u.t_id GROUP BY t.g WITH ROLLUP", Ok(&["1 3", "2 1", "NULL 4"]), &[]),
("SELECT x.a, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP ORDER BY x.a", Ok(&["NULL 4", "1 1", "2 1", "3 1", "4 1"]), &[]),
("SELECT x.a, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP ORDER BY x.a DESC", Ok(&["4 1", "3 1", "2 1", "1 1", "NULL 4"]), &[]),
("SELECT x.a, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP ORDER BY COUNT(*) DESC, x.a", Ok(&["NULL 4", "1 1", "2 1", "3 1", "4 1"]), &[]),
("SELECT x.a, COUNT(*) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP HAVING x.a > 1", Ok(&["2 1", "3 1", "4 1"]), &[]),
("SELECT x.a, GROUPING(x.a) FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP", Ok(&["1 0", "2 0", "3 0", "4 0", "NULL 1"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE u.t_id=t.id) m, GROUPING(m), COUNT(*) FROM t GROUP BY m WITH ROLLUP ORDER BY GROUPING(m), m", Err((1054, "")), &[]),
("SELECT g, GROUPING(g) FROM t GROUP BY g WITH ROLLUP", Ok(&["1 0", "2 0", "NULL 1"]), &[]),
("SELECT g FROM t GROUP BY g WITH ROLLUP", Ok(&["1", "2", "NULL"]), &[]),
("SELECT x.a FROM (SELECT id a FROM t) x GROUP BY x.a WITH ROLLUP", Ok(&["1", "2", "3", "4", "NULL"]), &[]),
("SELECT GROUPING(g) FROM t GROUP BY g WITH ROLLUP", Ok(&["0", "0", "1"]), &[]),
("SELECT a, COUNT(*) FROM e GROUP BY a WITH ROLLUP", Ok(&[]), &[]),
("SELECT a FROM e GROUP BY a WITH ROLLUP", Ok(&[]), &[]),
("SELECT g FROM t GROUP BY g WITH ROLLUP ORDER BY g DESC", Ok(&["2", "1", "NULL"]), &[]),
("SELECT g, id FROM t GROUP BY g, id WITH ROLLUP", Ok(&["1 1", "1 2", "1 NULL", "2 3", "2 4", "2 NULL", "NULL NULL"]), &[]),
("SELECT g FROM t GROUP BY g WITH ROLLUP HAVING g IS NULL", Ok(&["NULL"]), &[]),
("SELECT g FROM t GROUP BY g WITH ROLLUP HAVING COUNT(*) > 2", Ok(&["NULL"]), &[]),
("SELECT DISTINCT g FROM t GROUP BY g, id WITH ROLLUP", Ok(&["1", "2", "NULL"]), &[]),
("SELECT (SELECT MAX(n) FROM u WHERE t_id=g) m FROM t GROUP BY m WITH ROLLUP ORDER BY m", Ok(&["NULL", "5", "20"]), &[]),
("SELECT * FROM (SELECT a FROM e GROUP BY a WITH ROLLUP) x", Ok(&[]), &[]),
]).await;
}

/// `GROUPING(k)` where `k` is an item's alias, in `HAVING` and `ORDER BY`.
#[tokio::test]
async fn grouping_reads_an_alias_of_an_expression() {
    check(&[FULL, NOT_FULL], &[
("SELECT id > 1 AS one, COUNT(*) FROM t GROUP BY one WITH ROLLUP ORDER BY GROUPING(one), one", Ok(&["0 1", "1 3", "NULL 4"]), &[]),
("SELECT t.id > 1 AS one, COUNT(*) FROM t JOIN u ON u.t_id = t.id GROUP BY one WITH ROLLUP ORDER BY GROUPING(one), one", Ok(&["0 2", "1 2", "NULL 4"]), &[]),
("SELECT g + 1 AS k, COUNT(*) FROM t GROUP BY g + 1 WITH ROLLUP ORDER BY GROUPING(g + 1), k", Ok(&["2 2", "3 2", "NULL 4"]), &[]),
("SELECT g + 1 AS k, COUNT(*) FROM t GROUP BY k WITH ROLLUP HAVING GROUPING(k) = 1", Ok(&["NULL 4"]), &[]),
("SELECT g AS k, COUNT(*) FROM t GROUP BY k WITH ROLLUP ORDER BY GROUPING(k) DESC, k", Ok(&["NULL 4", "1 2", "2 2"]), &[]),
("SELECT g + 1 AS k, id AS i, COUNT(*) FROM t GROUP BY k, i WITH ROLLUP ORDER BY GROUPING(k, i), k, i", Ok(&["2 1 1", "2 2 1", "3 3 1", "3 4 1", "2 NULL 2", "3 NULL 2", "NULL NULL 4"]), &[]),
("SELECT t.*, g + 1 AS k FROM (SELECT g FROM t) t GROUP BY g, k WITH ROLLUP ORDER BY GROUPING(k), 1, 2", Ok(&["1 2", "2 3", "NULL NULL", "1 NULL", "2 NULL"]), &[]),
("SELECT g + 1 AS k, COUNT(*) FROM t GROUP BY k WITH ROLLUP ORDER BY IF(GROUPING(k), 99, k) DESC", Ok(&["NULL 4", "3 2", "2 2"]), &[]),
("SELECT DISTINCT g + 1 AS k FROM t GROUP BY k, id WITH ROLLUP ORDER BY k", Ok(&["NULL", "2", "3"]), &[]),
]).await;
}

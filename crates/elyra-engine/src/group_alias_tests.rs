//! A name in `GROUP BY`, `HAVING` or `ORDER BY` that is a select-list item's
//! name and a column of more than one relation of the FROM, read as MySQL
//! reads it. Every expected value -- rows, error code and text, and the
//! warnings `SHOW WARNINGS` lists after the statement -- is one MySQL 8.4.3
//! returned for the same statement over the same tables, with
//! `ONLY_FULL_GROUP_BY` on, off, or either where the two agree. A query
//! without `ORDER BY` is compared as a set of rows: MySQL returns its groups
//! in no defined order.

use super::{Engine, Privilege, QueryResult, Session};

const SETUP: &[&str] = &[
    "CREATE TABLE t1 (id INT PRIMARY KEY, c INT, a INT)",
    "CREATE TABLE t2 (id INT PRIMARY KEY, c INT, b INT)",
    "INSERT INTO t1 VALUES (1,1,30),(2,1,20),(3,2,10)",
    "INSERT INTO t2 VALUES (1,5,100),(2,6,300),(3,5,200)",
    "CREATE VIEW v1 AS SELECT id, c, a FROM t1",
];

const FULL: &str = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES";
const NOT_FULL: &str = "STRICT_TRANS_TABLES";

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        e.execute_text(sql, Privilege::Admin, "", &s).await.unwrap();
    }
    (e, s)
}

/// The rows of the result set `sql` gives.
async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let results = e.execute_text(sql, Privilege::Admin, "", s).await?;
    let mut out = Vec::new();
    for result in results {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(1024).await?;
                if batch.is_empty() {
                    return Ok(out);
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

type Want = Result<&'static [&'static str], (u16, &'static str)>;

/// A statement, what it returns, and the warnings it leaves.
type Case = (&'static str, Want, &'static [&'static str]);

async fn check(modes: &[&str], cases: &[Case]) {
    let (e, s) = engine().await;
    for mode in modes {
        run(&e, &s, &format!("SET sql_mode = '{mode}'"))
            .await
            .unwrap();
        for (sql, want, warnings) in cases {
            // Twice: the second time through the plan cache, where it has one.
            for _ in 0..2 {
                match (run(&e, &s, sql).await, want) {
                    (Ok(mut got), Ok(rows)) => {
                        if !sql.contains("ORDER BY") {
                            got.sort();
                        }
                        assert_eq!(got, *rows, "{mode}: {sql}");
                        let shown = run(&e, &s, "SHOW WARNINGS").await.unwrap();
                        assert_eq!(shown, *warnings, "{mode}: warnings of {sql}");
                    }
                    (Err(err), Err((code, message))) => {
                        assert_eq!(err.mysql_code(), *code, "{mode}: {sql}: {err}");
                        assert!(err.to_string().ends_with(message), "{mode}: {sql}: {err}");
                    }
                    (got, _) => panic!("{mode}: {sql}: {got:?}, want {want:?}"),
                }
            }
        }
    }
}

/// `GROUP BY name`: the item by that name when two relations have a column
/// by it (1056 for an aggregate); the one relation's column, with warning
/// 1052, when only one has it and the item is something else; 1052 when no
/// item goes by the name itself. Inside an expression the name is read
/// against the FROM first, unless the whole expression is an item's.
#[tokio::test]
async fn group_by_reads_a_name_two_relations_have_as_the_item() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t2.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["5 2", "6 1"]),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["2 2", "3 1"]),
                &[],
            ),
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS C, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY `c`",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY (c)",
                Ok(&["2 2", "3 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1, t2 WHERE t1.id = t2.id GROUP BY c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 LEFT JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN (SELECT id, c FROM t2) d ON t1.id = d.id GROUP BY c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c, t1.a",
                Ok(&["1 1", "1 1", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, t2.c AS d, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c, d",
                Ok(&["1 5 1", "1 6 1", "2 5 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c WITH ROLLUP",
                Ok(&["1 2", "2 1", "NULL 3"]),
                &[],
            ),
            (
                "SELECT 1 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["1 3"]),
                &[],
            ),
            (
                "SELECT 'x' AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Ok(&["x 3"]),
                &[],
            ),
            (
                "SELECT COUNT(*) AS c FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Err((1056, "Can't group on 'c'")),
                &[],
            ),
            (
                "SELECT MAX(t1.a) AS c FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Err((1056, "Can't group on 'c'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c AS x, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c AS c, t2.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a AS c, t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.a AS z, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY z",
                Ok(&["10 1", "20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT t1.a AS a, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY a",
                Ok(&["10 1", "20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT 'c', c FROM t1 GROUP BY c",
                Ok(&["c 1", "c 2"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c + 1",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c + 1",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c * 2",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY 1 + c",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c + 1",
                Ok(&["2 2", "3 1"]),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS x, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c + 1",
                Ok(&["2 2", "3 1"]),
                &[],
            ),
        ],
    )
    .await;
}

/// `HAVING name`: the column `GROUP BY` names by it (two different ones are
/// 1052; one that is not the item warns 1052), else the item; neither is
/// 1054, the FROM's columns not being read. Inside an aggregate the name is
/// the FROM's: two relations with it are 1052.
#[tokio::test]
async fn having_reads_a_name_against_the_select_list_and_group_by() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.c AS c, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING c > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c, t2.c HAVING c > 1",
                Err((1052, "Column 'c' in having clause is ambiguous")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c, t2.c HAVING c > 1",
                Err((1052, "Column 'c' in having clause is ambiguous")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.a HAVING c > 1",
                Err((1054, "Unknown column 'c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id HAVING c > 1",
                Err((1054, "Unknown column 'c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT t2.b AS a, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t2.b, t1.a HAVING a > 10",
                Ok(&["100 1", "300 1"]),
                &["Warning 1052 Column 'a' in having clause is ambiguous"],
            ),
            (
                "SELECT t2.b AS a, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t2.b, t1.a HAVING a + 0 > 10",
                Ok(&["100 1", "300 1"]),
                &["Warning 1052 Column 'a' in having clause is ambiguous"],
            ),
            (
                "SELECT t1.a + 0 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c > 10",
                Ok(&["20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT t1.a + 0 AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c + 1 > 11",
                Ok(&["20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c + 1 > 2",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING COUNT(*) > 1",
                Ok(&["1 2"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c IN (SELECT 2)",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING SUM(c) > 1",
                Err((1052, "Column 'c' in having clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING t1.c > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c FROM t1 JOIN t2 ON t1.id = t2.id HAVING c > 1",
                Ok(&["2"]),
                &[],
            ),
        ],
    )
    .await;
}

/// `ORDER BY name` prefers the item; inside an expression the name is the
/// FROM's first -- two relations with it are 1052 -- unless the whole
/// expression is an item's. A name in parentheses is the name.
#[tokio::test]
async fn order_by_reads_a_name_in_an_expression_against_the_from_first() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.a AS c FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c",
                Ok(&["10", "20", "30"]),
                &[],
            ),
            (
                "SELECT t1.a AS c FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY (c)",
                Ok(&["10", "20", "30"]),
                &[],
            ),
            (
                "SELECT a AS c FROM t1 ORDER BY (c)",
                Ok(&["10", "20", "30"]),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a AS c FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c + 1",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c + 1",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a AS c FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY -c",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c ORDER BY SUM(c)",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c ORDER BY c + 0",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS x FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c + 1, t1.a",
                Ok(&["2", "2", "3"]),
                &[],
            ),
            (
                "SELECT t1.c + 1 AS x, t1.a FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c + 1 DESC, t1.a",
                Ok(&["3 10", "2 20", "2 30"]),
                &[],
            ),
            (
                "SELECT t2.b AS a FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY a",
                Ok(&["100", "200", "300"]),
                &[],
            ),
            (
                "SELECT t2.b AS a, t1.a AS z FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY a + 0",
                Ok(&["200 10", "300 20", "100 30"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c ORDER BY c DESC",
                Ok(&["2 1", "1 2"]),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c > 10 ORDER BY c DESC",
                Ok(&["30 1", "20 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS c, t2.c AS c FROM t1 JOIN t2 ON t1.id = t2.id ORDER BY c",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT id FROM t1 JOIN t2 USING (id) ORDER BY -id",
                Ok(&["3", "2", "1"]),
                &[],
            ),
        ],
    )
    .await;
}

/// Where `ONLY_FULL_GROUP_BY` decides: the column `GROUP BY` takes is not
/// what the select list shows.
#[tokio::test]
async fn with_only_full_group_by() {
    check(
        &[FULL],
        &[
            (
                "SELECT t2.b AS a, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY a",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t2.b' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT t1.c AS a, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY a ORDER BY a",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.c' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 GROUP BY c",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT a AS c, COUNT(*) FROM t1 GROUP BY (c)",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c + 1",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.c' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT id, COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY id + 0",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.id' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 GROUP BY c HAVING c > 10",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
        ],
    )
    .await;
}

/// The same statements without `ONLY_FULL_GROUP_BY`: rows, and the warning
/// that the table's column was taken over the item.
#[tokio::test]
async fn without_only_full_group_by() {
    check(
        &[NOT_FULL],
        &[
            (
                "SELECT t2.b AS a, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY a",
                Ok(&["100 1", "200 1", "300 1"]),
                &["Warning 1052 Column 'a' in group statement is ambiguous"],
            ),
            (
                "SELECT t1.c AS a, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY a ORDER BY a",
                Ok(&["1 1", "1 1", "2 1"]),
                &["Warning 1052 Column 'a' in group statement is ambiguous"],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 GROUP BY c",
                Ok(&["10 1", "30 2"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "SELECT a AS c, COUNT(*) FROM t1 GROUP BY (c)",
                Ok(&["10 1", "30 2"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c + 1",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT id, COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY id + 0",
                Ok(&["1 1", "2 1", "3 1"]),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 GROUP BY c HAVING c > 10",
                Ok(&[]),
                &[
                    "Warning 1052 Column 'c' in group statement is ambiguous",
                    "Warning 1052 Column 'c' in having clause is ambiguous",
                ],
            ),
        ],
    )
    .await;
}

/// The one column a `USING` or `NATURAL` join makes of two is, to `GROUP BY
/// name`, like two: the item by the name. A view, CTE or derived table
/// MySQL merges groups by the item too, and warns as for a table's column; a
/// name in a subquery is read against the subquery's FROM.
#[tokio::test]
async fn joined_columns_views_and_derived_tables() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.c AS id, COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY id",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS id, COUNT(*) FROM t1 NATURAL JOIN (SELECT id, b FROM t2) x GROUP BY id",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c AS id, COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY id HAVING id > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t2.b AS id FROM t1 JOIN t2 USING (id) ORDER BY id",
                Ok(&["100", "200", "300"]),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 JOIN t2 USING (c) GROUP BY c",
                Ok(&[]),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 NATURAL JOIN t2 GROUP BY c",
                Ok(&[]),
                &[],
            ),
            (
                "SELECT a AS c, COUNT(*) FROM v1 GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "SELECT a AS c, COUNT(*) FROM v1 GROUP BY c HAVING c > 10",
                Ok(&["20 1", "30 1"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "SELECT v1.a AS c, COUNT(*) FROM v1 JOIN t2 ON v1.id = t2.id GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT v1.a FROM v1 JOIN t2 ON v1.id = t2.id ORDER BY c + 1",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "WITH d AS (SELECT * FROM t1) SELECT a AS c, COUNT(*) FROM d GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "WITH d AS (SELECT * FROM t1) SELECT d.a AS c, COUNT(*) FROM d JOIN t2 ON d.id = t2.id GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT a AS c, COUNT(*) FROM (SELECT * FROM t1) d GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &["Warning 1052 Column 'c' in group statement is ambiguous"],
            ),
            (
                "SELECT x.a AS c, COUNT(*) FROM t1 x JOIN t1 y ON x.id = y.id GROUP BY c",
                Ok(&["10 1", "20 1", "30 1"]),
                &[],
            ),
            (
                "SELECT t1.id, (SELECT COUNT(*) FROM t1 x JOIN t2 y ON x.id = y.id GROUP BY c HAVING MIN(x.a) > 0 LIMIT 1) AS s FROM t1 ORDER BY t1.id",
                Err((1052, "Column 'c' in group statement is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c HAVING c > 10 ORDER BY c + 0",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
        ],
    )
    .await;
}

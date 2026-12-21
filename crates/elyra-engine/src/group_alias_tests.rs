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
    "CREATE TABLE t (id INT PRIMARY KEY, name VARCHAR(20), status INT, c INT)",
    "CREATE TABLE x (id INT PRIMARY KEY, t_id INT, v INT, c INT, name VARCHAR(20))",
    "INSERT INTO t VALUES (1,'a',1,10),(2,'b',0,20),(3,'c',1,30)",
    "INSERT INTO x VALUES (1,1,5,100,'p'),(2,1,7,200,'q'),(3,2,9,300,'r'),(4,1,1,100,'s')",
    "CREATE VIEW vt AS SELECT id, name, status, c FROM t",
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
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING c > 1",
                Ok(&["1"]),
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

/// `HAVING t.name` of a column `GROUP BY` names, which the select list
/// does not have (or has under an alias): that column, over one table, a
/// join, a view or a derived table. And `HAVING name` where two relations
/// have the name and `GROUP BY` names one of the columns: that one.
#[tokio::test]
async fn having_reads_a_grouped_column_by_its_qualified_name() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT COUNT(*) FROM t1 GROUP BY t1.c HAVING t1.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 AS x GROUP BY x.c HAVING x.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY c HAVING t1.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY t1.c HAVING c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t1.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c, t2.b HAVING t2.b > 100 AND t1.c = 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM v1 GROUP BY v1.c HAVING v1.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM (SELECT * FROM t1) d GROUP BY d.c HAVING d.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN (SELECT id, b FROM t2) d ON t1.id = d.id GROUP BY d.b HAVING d.b > 100",
                Ok(&["1", "1"]),
                &[],
            ),
            (
                "SELECT SUM(t1.a) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t1.c + 1 > 2",
                Ok(&["10"]),
                &[],
            ),
            (
                "SELECT t1.id, (SELECT COUNT(*) FROM t2 GROUP BY t2.c HAVING t2.c > t1.c LIMIT 1) AS s FROM t1 ORDER BY t1.id",
                Ok(&["1 2", "2 2", "3 2"]),
                &[],
            ),
            (
                "SELECT t1.c AS x, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t1.c > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT * FROM t1 GROUP BY id HAVING t1.a > 15",
                Ok(&["1 1 30", "2 1 20"]),
                &[],
            ),
            (
                "SELECT t1.*, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.id HAVING t1.a > 15",
                Ok(&["1 1 30 1", "2 1 20 1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t2.c HAVING c > 5",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) AS n FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING c + n > 2",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM v1 JOIN t2 ON v1.id = t2.id GROUP BY v1.c HAVING c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM (SELECT id, c FROM t1) d JOIN t2 ON d.id = t2.id GROUP BY d.c HAVING c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t1.c > 1 AND c < 5",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t1.id FROM t1 WHERE EXISTS (SELECT 1 FROM t2 GROUP BY t2.c HAVING t2.c > t1.c) ORDER BY t1.id",
                Ok(&["1", "2", "3"]),
                &[],
            ),
            (
                "SELECT t1.id, (SELECT COUNT(*) FROM t2 GROUP BY t2.c HAVING t1.a > 15 LIMIT 1) AS s FROM t1 ORDER BY t1.id",
                Ok(&["1 2", "2 2", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t1.c AS x FROM t1 HAVING t1.c > 1",
                Ok(&["2"]),
                &[],
            ),
            (
                "SELECT c FROM t1 HAVING t1.c > 1",
                Ok(&["2"]),
                &[],
            ),
            (
                "SELECT t1.c FROM t1 HAVING c > 1",
                Ok(&["2"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 AS x GROUP BY c HAVING x.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY c HAVING c > 1 AND t1.c < 5",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t1.c, COUNT(*) FROM t1 GROUP BY t1.c WITH ROLLUP HAVING t1.c > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY t1.c WITH ROLLUP HAVING t1.c > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY t1.c HAVING t1.c > 1 ORDER BY t1.c",
                Ok(&["1"]),
                &[],
            ),
        ],
    )
    .await;
}

/// An aggregate in `HAVING` that the select list does not have, over a
/// join as over one table: computed over the group.
#[tokio::test]
async fn having_computes_aggregates_the_select_list_does_not_have() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING MAX(t2.b) > 150",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING MAX(t1.c) > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING SUM(t1.a + t2.b) > 200",
                Ok(&["1 2", "2 1"]),
                &[],
            ),
            (
                "SELECT t1.c FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING MAX(t1.a) > 15",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t1.c FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING COUNT(t2.b) > 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t1.c FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING MIN(b) < 150",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT c FROM t1 GROUP BY c HAVING MAX(t1.a) > 15",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT c FROM t1 GROUP BY c HAVING MAX(a) > 15",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT c FROM v1 GROUP BY c HAVING MAX(v1.a) > 15",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT d.c FROM (SELECT * FROM t1) d JOIN t2 ON d.id = t2.id GROUP BY d.c HAVING MAX(t2.b) > 150",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id HAVING MAX(t2.b) > 150",
                Ok(&["3"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING MAX(c) > 1",
                Err((1052, "Column 'c' in having clause is ambiguous")),
                &[],
            ),
        ],
    )
    .await;
}

/// A column in `HAVING`, outside an aggregate, that neither the select list
/// nor `GROUP BY` has, qualified or not: 1054, with `ONLY_FULL_GROUP_BY` or
/// without, where a relation of the query has it. A column the select list
/// has, by any of its names, is read; whether the select list may have it
/// is `ONLY_FULL_GROUP_BY`'s to say (1055).
#[tokio::test]
async fn having_refuses_a_column_neither_selected_nor_grouped() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t2.c > 1",
                Err((1054, "Unknown column 't2.c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING c > 1",
                Ok(&["2 1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY c HAVING a > 1",
                Err((1054, "Unknown column 'a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT c, COUNT(*) FROM t1 GROUP BY c HAVING t1.a > 1",
                Err((1054, "Unknown column 't1.a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY id HAVING t1.a > 1",
                Err((1054, "Unknown column 't1.a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY id HAVING a > 1",
                Err((1054, "Unknown column 'a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 HAVING a > 1",
                Err((1054, "Unknown column 'a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT a FROM t1 HAVING a > 15",
                Ok(&["20", "30"]),
                &[],
            ),
            (
                "SELECT t1.c FROM t1 JOIN t2 ON t1.id = t2.id HAVING t2.c > 5",
                Err((1054, "Unknown column 't2.c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM v1 GROUP BY c HAVING v1.a > 1",
                Err((1054, "Unknown column 'v1.a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM (SELECT * FROM t1) d GROUP BY d.c HAVING d.a > 1",
                Err((1054, "Unknown column 'd.a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT t1.c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t1.a > 1",
                Err((1054, "Unknown column 't1.a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY c + 1 HAVING c > 1",
                Err((1054, "Unknown column 'c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY c + 1 HAVING t1.c > 1",
                Err((1054, "Unknown column 't1.c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 GROUP BY c HAVING SUM(a) > 1 AND a > 0",
                Err((1054, "Unknown column 'a' in 'having clause'")),
                &[],
            ),
            (
                "SELECT * FROM t1 GROUP BY id HAVING a > 15",
                Ok(&["1 1 30", "2 1 20"]),
                &[],
            ),
            (
                "SELECT t1.*, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.id HAVING t2.c > 1",
                Err((1054, "Unknown column 't2.c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY t1.c HAVING t2.c > 1",
                Err((1054, "Unknown column 't2.c' in 'having clause'")),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 USING (c) GROUP BY c HAVING c > 0",
                Ok(&[]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY t1.id HAVING id > 1",
                Ok(&["1", "1"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM t1 JOIN t2 USING (id) GROUP BY id HAVING t1.id > 1",
                Ok(&["1", "1"]),
                &[],
            ),
        ],
    )
    .await;
    // The select-list columns `GROUP BY` does not name: 1055 with
    // `ONLY_FULL_GROUP_BY`, read by `HAVING` without it.
    check(
        &[FULL],
        &[
            (
                "SELECT t1.a AS x, COUNT(*) FROM t1 GROUP BY t1.c HAVING t1.a > 15",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT a, COUNT(*) FROM t1 GROUP BY c HAVING t1.a > 15",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT t1.a, COUNT(*) FROM t1 GROUP BY c HAVING a > 15",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
            (
                "SELECT a AS x, COUNT(*) FROM t1 GROUP BY c HAVING a > 15",
                Err((1055, "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated column 'elyra.t1.a' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by")),
                &[],
            ),
        ],
    )
    .await;
    check(
        &[NOT_FULL],
        &[
            (
                "SELECT t1.a AS x, COUNT(*) FROM t1 GROUP BY t1.c HAVING t1.a > 15",
                Ok(&["30 2"]),
                &[],
            ),
            (
                "SELECT a, COUNT(*) FROM t1 GROUP BY c HAVING t1.a > 15",
                Ok(&["30 2"]),
                &[],
            ),
            (
                "SELECT t1.a, COUNT(*) FROM t1 GROUP BY c HAVING a > 15",
                Ok(&["30 2"]),
                &[],
            ),
            (
                "SELECT a AS x, COUNT(*) FROM t1 GROUP BY c HAVING a > 15",
                Ok(&["30 2"]),
                &[],
            ),
        ],
    )
    .await;
}

/// A name two relations have, in the select list, `WHERE` or `ON`: 1052
/// for that clause, as for `GROUP BY`, `HAVING` and `ORDER BY`; in multi-table
/// `UPDATE` and `DELETE` too. A subquery reads the name against its own FROM
/// first.
#[tokio::test]
async fn where_on_and_the_select_list_name_the_clause_of_an_ambiguous_name() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id WHERE c > 0",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1, t2 WHERE t1.id = t2.id AND c > 0",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN (SELECT id, c FROM t2) d ON t1.id = d.id WHERE c > 0",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN v1 ON t1.id = v1.id WHERE c > 0",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON c = 1",
                Err((1052, "Column 'c' in on clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 USING (id) WHERE c > 0",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 USING (c) WHERE c > 0",
                Ok(&[]),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id WHERE t1.id IN (SELECT id FROM t2 WHERE c > 0)",
                Ok(&["10", "20", "30"]),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 WHERE EXISTS (SELECT 1 FROM t2 WHERE c > 0)",
                Ok(&["10", "20", "30"]),
                &[],
            ),
            (
                "SELECT c FROM t1 JOIN t2 ON t1.id = t2.id",
                Err((1052, "Column 'c' in field list is ambiguous")),
                &[],
            ),
            (
                "SELECT c FROM t1 JOIN t2 ON t1.id = t2.id WHERE c > 0",
                Err((1052, "Column 'c' in field list is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id JOIN t1 AS t3 ON t3.id = t1.id WHERE a > 0",
                Err((1052, "Column 'a' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t2.id = c JOIN (SELECT 1 AS z) q ON 1 = 1",
                Err((1052, "Column 'c' in on clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id WHERE c IS NOT NULL AND t1.a > 0",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a + c FROM t1 JOIN t2 ON t1.id = t2.id",
                Err((1052, "Column 'c' in field list is ambiguous")),
                &[],
            ),
            (
                "SELECT COUNT(c) FROM t1 JOIN t2 ON t1.id = t2.id",
                Err((1052, "Column 'c' in field list is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id WHERE t1.a IN (SELECT a FROM t1 x WHERE x.id = id)",
                Ok(&["10", "20", "30"]),
                &[],
            ),
            (
                "SELECT (SELECT c FROM t1 JOIN t2 ON t1.id = t2.id LIMIT 1)",
                Err((1052, "Column 'c' in field list is ambiguous")),
                &[],
            ),
            (
                "UPDATE t1 JOIN t2 ON t1.id = t2.id SET t1.a = t1.a WHERE c > 100",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "DELETE t1 FROM t1 JOIN t2 ON t1.id = t2.id WHERE c > 100",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t1.a FROM t1 JOIN t2 ON t1.id = t2.id WHERE c > 0 UNION SELECT 1",
                Err((1052, "Column 'c' in where clause is ambiguous")),
                &[],
            ),
        ],
    )
    .await;
}

/// A subquery's `HAVING name` that neither its select list nor its `GROUP
/// BY` has: the column of the query around it, even where the subquery's
/// own FROM has a column by the name (MySQL reads that one only through
/// the select list or `GROUP BY`); 1054 where no query around has it. Also
/// in a view and a prepared statement. Tables `t` and `x`.
#[tokio::test]
async fn subquery_having_reads_a_name_of_the_query_around_it() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT COUNT(*) FROM (SELECT * FROM t) a JOIN x ON x.t_id = a.id GROUP BY a.c HAVING c > 5 ORDER BY 1",
                Ok(&["1", "3"]),
                &[],
            ),
            (
                "SELECT COUNT(*) FROM (SELECT * FROM t) a JOIN x ON x.t_id = a.id GROUP BY a.c HAVING a.c > 5 ORDER BY 1",
                Ok(&["1", "3"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING MAX(x.v + t.c) > 15) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x JOIN t t2 ON t2.id = x.t_id WHERE x.t_id = t.id HAVING MAX(x.v + t.c) > 15) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING MAX(x.v) > (SELECT MIN(v) FROM x)) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING SUM(x.v) > 10 ORDER BY MAX(x.v) LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT DISTINCT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.c HAVING MAX(x.v) > 0 ORDER BY 1 LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 1", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING MIN(x.v) < 2) = 3 ORDER BY 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x GROUP BY x.t_id HAVING x.t_id = t.id) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x GROUP BY x.t_id HAVING x.t_id = id) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x GROUP BY x.t_id HAVING x.t_id = status) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 NULL", "3 3"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > status) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > t.c / 10) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING MAX(x.v) > t.status) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x JOIN t t2 ON t2.id = x.t_id WHERE x.t_id = t.id HAVING MAX(x.v) > t.status) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x JOIN t t2 ON t2.id = x.t_id WHERE x.t_id = t.id HAVING MAX(x.v) > name) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &["Warning 1292 Truncated incorrect DOUBLE value: 'a'", "Warning 1292 Truncated incorrect DOUBLE value: 'b'"],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(x.v) > t.status) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(x.v) > status) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x JOIN t t2 ON t2.id = x.t_id WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(x.v) > t.status) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x JOIN t t2 ON t2.id = x.t_id WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(x.v) > t.c / 10) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT x.t_id FROM x JOIN vt ON vt.id = x.t_id WHERE x.t_id = t.id GROUP BY x.t_id HAVING COUNT(*) > t.status) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE t.id IN (SELECT x.t_id FROM x JOIN t t2 ON t2.id = x.t_id GROUP BY x.t_id HAVING MAX(x.v) > 6) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(x.v) > t.status) > 0 ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT SUM(x.v) FROM x JOIN t AS tt ON tt.id = x.t_id WHERE x.t_id = t.id GROUP BY tt.id HAVING tt.id = t.id) AS k FROM t ORDER BY t.id",
                Ok(&["1 13", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT SUM(x.v) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(x.v) > 1 AND t.status = 1) AS k FROM t ORDER BY t.id",
                Ok(&["1 13", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > c / 10) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT MAX(v) FROM x GROUP BY t_id HAVING t_id = id) AS k FROM t ORDER BY t.id",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT MAX(v) FROM x GROUP BY t_id HAVING t_id = t.id) AS k FROM t ORDER BY t.id",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT MAX(v) FROM x WHERE x.t_id = t.id HAVING MAX(v) > status) AS k FROM t ORDER BY t.id",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT MAX(v) FROM x WHERE x.t_id = t.id HAVING MAX(v) > name) AS k FROM t ORDER BY t.id",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &["Warning 1292 Truncated incorrect DOUBLE value: 'a'", "Warning 1292 Truncated incorrect DOUBLE value: 'b'"],
            ),
            (
                "SELECT t.id, (SELECT MAX(v) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING MAX(v) > name) AS k FROM t ORDER BY t.id",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &["Warning 1292 Truncated incorrect DOUBLE value: 'a'", "Warning 1292 Truncated incorrect DOUBLE value: 'b'"],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = t.id HAVING MAX(x.v) > c / 100) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = t.id GROUP BY t_id HAVING MAX(x.v) > c / 100) ORDER BY t.id",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT d.id, COUNT(*) n FROM (SELECT t.id, x.v FROM t JOIN x ON x.t_id = t.id) d GROUP BY d.id HAVING MAX(d.v) > 6 ORDER BY d.id",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT d.id, n FROM (SELECT t.id, COUNT(*) n FROM t JOIN x ON x.t_id = t.id GROUP BY t.id HAVING MAX(x.v) > 6) d ORDER BY d.id",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT * FROM (SELECT t.id, COUNT(*) n FROM t JOIN x ON x.t_id = t.id GROUP BY t.id HAVING MAX(x.v) > 6) d ORDER BY d.id",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT * FROM (SELECT t.id, COUNT(*) n FROM t JOIN x ON x.t_id = t.id GROUP BY t.id HAVING MAX(x.v) > 6 ORDER BY t.id LIMIT 5) d ORDER BY d.id",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT * FROM (SELECT t.id, COUNT(*) n FROM t JOIN x ON x.t_id = t.id WHERE x.t_id = t.id GROUP BY t.id HAVING MAX(x.v) > 6 AND MIN(t.c) > 0) d ORDER BY d.id",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x x2 WHERE x2.t_id = t.id) AS sub, COUNT(*) n FROM t JOIN x ON x.t_id = t.id GROUP BY t.id HAVING MAX(x.v) > 6 ORDER BY 1",
                Ok(&["1 3 3", "2 1 1"]),
                &[],
            ),
            (
                "SELECT t.id, COUNT(*) n FROM t JOIN x ON x.t_id = t.id WHERE EXISTS (SELECT 1 FROM x x2 WHERE x2.t_id = t.id) GROUP BY t.id HAVING MAX(x.v) > 6 ORDER BY 1",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT t.id, COUNT(*) n FROM t JOIN x ON x.t_id = t.id WHERE x.v > (SELECT MIN(v) FROM x x2 WHERE x2.t_id = t.id) - 10 GROUP BY t.id HAVING MAX(x.v) > 6 ORDER BY 1",
                Ok(&["1 3", "2 1"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT SUM(x2.v) FROM x x2 WHERE x2.t_id = t.id GROUP BY x2.t_id HAVING MAX(x2.c) > 150) AS s FROM t ORDER BY 1",
                Ok(&["1 13", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT SUM(x2.v) FROM x x2 JOIN t t2 ON t2.id = x2.t_id WHERE x2.t_id = t.id GROUP BY x2.t_id HAVING MAX(t2.c) > 15) AS s FROM t ORDER BY 1",
                Ok(&["1 NULL", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > id) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) >= t.id) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING SUM(v) > c / 10) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING SUM(v) > c) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING SUM(v) > t.c / 2) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT o.id FROM t o WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = o.id GROUP BY x.t_id HAVING COUNT(*) > status) ORDER BY 1",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT o.id FROM t o WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = o.id GROUP BY x.t_id HAVING COUNT(*) > o.status) ORDER BY 1",
                Ok(&["1", "2"]),
                &[],
            ),
            (
                "SELECT o.id FROM t o WHERE (SELECT COUNT(*) FROM x WHERE x.t_id = o.id HAVING MIN(x.id) <= id) > 0 ORDER BY 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT o.id, (SELECT MAX(x.v) FROM x WHERE x.t_id = o.id HAVING MAX(x.v) > name) FROM t o ORDER BY 1",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &["Warning 1292 Truncated incorrect DOUBLE value: 'a'", "Warning 1292 Truncated incorrect DOUBLE value: 'b'"],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x GROUP BY x.c HAVING x.c > t.c * 10 LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 1", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x GROUP BY c HAVING t.c > 15 LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 NULL", "2 2", "3 2"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY c HAVING t.c > 15 LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 NULL", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.c HAVING t.c > 15 LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 NULL", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT x.c FROM x WHERE x.t_id = t.id GROUP BY x.c HAVING t.c > 5 ORDER BY 1 LIMIT 1) AS k FROM t ORDER BY 1",
                Ok(&["1 100", "2 300", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = t.id GROUP BY c HAVING t.c > 15) ORDER BY 1",
                Ok(&["2"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE EXISTS (SELECT 1 FROM x WHERE x.t_id = t.id GROUP BY x.name HAVING t.name = 'a') ORDER BY 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > v) AS k FROM t ORDER BY 1",
                Err((1054, "Unknown column 'v' in 'having clause'")),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id GROUP BY x.t_id HAVING x.t_id = v) AS k FROM t ORDER BY 1",
                Err((1054, "Unknown column 'v' in 'having clause'")),
                &[],
            ),
            (
                "SELECT t.id, (SELECT MAX(v) FROM x GROUP BY t_id HAVING t_id = id AND MAX(v) > 0) AS k FROM t ORDER BY t.id",
                Ok(&["1 7", "2 9", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT t_id FROM x GROUP BY t_id HAVING t_id = id) AS k FROM t ORDER BY t.id",
                Ok(&["1 1", "2 2", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT x.id FROM x GROUP BY x.id HAVING id = 2) AS k FROM t ORDER BY t.id",
                Ok(&["1 2", "2 2", "3 2"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x GROUP BY t_id HAVING t_id = t.id) AS k FROM t ORDER BY t.id",
                Ok(&["1 3", "2 1", "3 NULL"]),
                &[],
            ),
            (
                "SELECT t.status, (SELECT COUNT(*) FROM x WHERE x.t_id = 1 HAVING COUNT(*) > status) AS k FROM t GROUP BY t.status ORDER BY 1",
                Ok(&["0 3", "1 3"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*), (SELECT COUNT(*) FROM x HAVING COUNT(*) > status) AS k FROM t GROUP BY t.status ORDER BY 1",
                Ok(&["0 1 4", "1 2 4"]),
                &[],
            ),
            (
                "SELECT t.id FROM t WHERE t.id IN (SELECT t_id FROM x GROUP BY t_id HAVING COUNT(*) > id) ORDER BY 1",
                Ok(&["1"]),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > id + c / 100) AS k FROM t ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "SELECT (SELECT COUNT(*) FROM x HAVING COUNT(*) > id)",
                Err((1054, "Unknown column 'id' in 'having clause'")),
                &[],
            ),
            (
                "SELECT t.id, (SELECT COUNT(*) FROM t AS u WHERE u.status = 1 HAVING COUNT(*) > t.id) AS k FROM t ORDER BY 1",
                Ok(&["1 2", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "DROP VIEW IF EXISTS sv; CREATE VIEW sv AS SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > id) AS k FROM t; SELECT * FROM sv ORDER BY 1",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
            (
                "PREPARE s FROM 'SELECT t.id, (SELECT COUNT(*) FROM x WHERE x.t_id = t.id HAVING COUNT(*) > id - ?) k FROM t ORDER BY 1'; SET @a = 0; EXECUTE s USING @a",
                Ok(&["1 3", "2 NULL", "3 NULL"]),
                &[],
            ),
        ],
    )
    .await;
}

/// `ORDER BY` beside `t.*`: a name, qualified or not, is the output column it
/// is, counted past the columns the `*` stands for; an item that is not a
/// column goes by its alias over a column of the `*` (`SELECT t.*, COUNT(*)
/// AS c ... ORDER BY c`).
#[tokio::test]
async fn order_by_beside_a_star_reads_the_right_output_column() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY t.id",
                Ok(&["1 a 1 10 3", "2 b 0 20 1", "3 c 1 30 0"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY t.id DESC",
                Ok(&["3 c 1 30 0", "2 b 0 20 1", "1 a 1 10 3"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id HAVING n > 0 ORDER BY t.id",
                Ok(&["1 a 1 10 3", "2 b 0 20 1"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY t.name DESC",
                Ok(&["3 c 1 30 0", "2 b 0 20 1", "1 a 1 10 3"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY n, t.id",
                Ok(&["3 c 1 30 0", "2 b 0 20 1", "1 a 1 10 3"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY MAX(x.v) DESC, t.id",
                Ok(&["2 b 0 20 1", "1 a 1 10 3", "3 c 1 30 0"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY t.c DESC",
                Ok(&["3 c 1 30 0", "2 b 0 20 1", "1 a 1 10 3"]),
                &[],
            ),
            (
                "SELECT t.*, MAX(x.v) AS m FROM t JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY MIN(x.c), t.id",
                Ok(&["1 a 1 10 7", "2 b 0 20 9"]),
                &[],
            ),
            (
                "SELECT t.id AS k, t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY t.status, t.id",
                Ok(&["2 2 b 0 20 1", "1 1 a 1 10 3", "3 3 c 1 30 0"]),
                &[],
            ),
            (
                "SELECT t.*, x.v FROM t JOIN x ON x.t_id = t.id ORDER BY x.v",
                Ok(&["1 a 1 10 1", "1 a 1 10 5", "1 a 1 10 7", "2 b 0 20 9"]),
                &[],
            ),
            (
                "SELECT t.*, x.v FROM t JOIN x ON x.t_id = t.id ORDER BY x.c DESC, x.v",
                Ok(&["2 b 0 20 9", "1 a 1 10 7", "1 a 1 10 1", "1 a 1 10 5"]),
                &[],
            ),
            (
                "SELECT t.*, x.v AS name FROM t JOIN x ON x.t_id = t.id ORDER BY name",
                Err((1052, "Column 'name' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t.*, x.v AS name FROM t JOIN x ON x.t_id = t.id ORDER BY t.name, x.v",
                Ok(&["1 a 1 10 1", "1 a 1 10 5", "1 a 1 10 7", "2 b 0 20 9"]),
                &[],
            ),
            (
                "SELECT t.*, x.* FROM t JOIN x ON x.t_id = t.id ORDER BY x.v",
                Ok(&["1 a 1 10 4 1 1 100 s", "1 a 1 10 1 1 5 100 p", "1 a 1 10 2 1 7 200 q", "2 b 0 20 3 2 9 300 r"]),
                &[],
            ),
            (
                "SELECT *, COUNT(*) AS n FROM t GROUP BY id ORDER BY t.id DESC",
                Ok(&["3 c 1 30 1", "2 b 0 20 1", "1 a 1 10 1"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(*) AS n FROM t GROUP BY id ORDER BY id DESC",
                Ok(&["3 c 1 30 1", "2 b 0 20 1", "1 a 1 10 1"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(*) AS c FROM t GROUP BY id ORDER BY c DESC, id",
                Ok(&["1 a 1 10 1", "2 b 0 20 1", "3 c 1 30 1"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS status FROM t LEFT JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY status, t.id",
                Ok(&["3 c 1 30 0", "2 b 0 20 1", "1 a 1 10 3"]),
                &[],
            ),
            (
                "SELECT t.*, COUNT(x.id) AS n FROM t LEFT JOIN x ON x.t_id = t.id WHERE t.id < 3 GROUP BY t.id ORDER BY t.id DESC LIMIT 1",
                Ok(&["2 b 0 20 1"]),
                &[],
            ),
            (
                "SELECT x.*, t.name FROM x JOIN t ON t.id = x.t_id ORDER BY t.name DESC, x.id",
                Ok(&["3 2 9 300 r b", "1 1 5 100 p a", "2 1 7 200 q a", "4 1 1 100 s a"]),
                &[],
            ),
            (
                "SELECT *, COUNT(*) AS c FROM t GROUP BY id ORDER BY c DESC, id",
                Ok(&["1 a 1 10 1", "2 b 0 20 1", "3 c 1 30 1"]),
                &[],
            ),
            (
                "SELECT t.*, t.c * 2 AS c FROM t ORDER BY c DESC",
                Ok(&["3 c 1 30 60", "2 b 0 20 40", "1 a 1 10 20"]),
                &[],
            ),
            (
                "SELECT t.*, -t.c AS c FROM t ORDER BY c",
                Ok(&["3 c 1 30 -30", "2 b 0 20 -20", "1 a 1 10 -10"]),
                &[],
            ),
            (
                "SELECT t.*, SUM(x.v) AS c FROM t JOIN x ON x.t_id = t.id GROUP BY t.id ORDER BY c",
                Ok(&["2 b 0 20 9", "1 a 1 10 13"]),
                &[],
            ),
            (
                "SELECT t.*, x.v AS c FROM t JOIN x ON x.t_id = t.id ORDER BY c, x.id",
                Err((1052, "Column 'c' in order clause is ambiguous")),
                &[],
            ),
            (
                "SELECT t.*, COUNT(*) AS c FROM t GROUP BY id HAVING c > 0 ORDER BY c DESC, id",
                Ok(&["1 a 1 10 1", "2 b 0 20 1", "3 c 1 30 1"]),
                &[],
            ),
            (
                "SELECT t.*, ROW_NUMBER() OVER (ORDER BY t.id DESC) AS c FROM t ORDER BY c",
                Ok(&["3 c 1 30 1", "2 b 0 20 2", "1 a 1 10 3"]),
                &[],
            ),
        ],
    )
    .await;
}

/// `WITH ROLLUP` and `HAVING name` of a grouped column the select list has
/// qualified (`SELECT t.status ... GROUP BY t.status WITH ROLLUP HAVING
/// status = 1`): the column, NULL on the rows that roll it away.
#[tokio::test]
async fn with_rollup_having_reads_a_grouped_column_by_name() {
    check(
        &[FULL, NOT_FULL],
        &[
            (
                "SELECT status, COUNT(*) FROM t GROUP BY status WITH ROLLUP HAVING status = 1",
                Ok(&["1 2"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) FROM t GROUP BY t.status WITH ROLLUP HAVING status = 1",
                Ok(&["1 2"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) FROM t GROUP BY t.status WITH ROLLUP HAVING t.status = 1",
                Ok(&["1 2"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) FROM t JOIN x ON t.id = x.t_id GROUP BY t.status WITH ROLLUP HAVING t.status = 1",
                Ok(&["1 3"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) FROM t JOIN x ON t.id = x.t_id GROUP BY t.status WITH ROLLUP HAVING status = 1",
                Ok(&["1 3"]),
                &[],
            ),
            (
                "SELECT t.status AS s, COUNT(*) FROM t JOIN x ON t.id = x.t_id GROUP BY t.status WITH ROLLUP HAVING s = 1",
                Ok(&["1 3"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) AS n FROM t JOIN x ON t.id = x.t_id GROUP BY t.status WITH ROLLUP HAVING n > 1",
                Ok(&["1 3", "NULL 4"]),
                &[],
            ),
            (
                "SELECT t.status, t.id, COUNT(*) FROM t GROUP BY t.status, t.id WITH ROLLUP HAVING status = 1 OR id IS NULL",
                Ok(&["0 NULL 1", "1 1 1", "1 3 1", "1 NULL 2", "NULL NULL 3"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) FROM t GROUP BY t.status WITH ROLLUP",
                Ok(&["0 1", "1 2", "NULL 3"]),
                &[],
            ),
            (
                "SELECT t.status, COUNT(*) FROM t GROUP BY t.status WITH ROLLUP HAVING status IS NULL",
                Ok(&["NULL 3"]),
                &[],
            ),
        ],
    )
    .await;
}

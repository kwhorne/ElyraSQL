//! The names of a query without a FROM, and those of the queries INSERT and
//! CREATE TABLE read, are checked as any other's.
//! What MySQL 8.4.3 returned for the same statements.

use super::measured::check;

const SETUP: &[&str] = &[
    "CREATE TABLE r1 (id INT PRIMARY KEY, a INT)",
    "INSERT INTO r1 VALUES (1, 3), (2, 1)",
    "CREATE TABLE nf (a INT);",
];

#[tokio::test(flavor = "multi_thread")]
async fn names_are_checked_without_a_from() {
    check(SETUP, &[
        ("SELECT 1 ORDER BY nope", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT 1 FROM DUAL ORDER BY nope", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT DISTINCT 1 a ORDER BY nope", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT 1 a ORDER BY ABS(nope)", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT 1 ORDER BY nope LIMIT 0", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT 1 ORDER BY x.y", "!1109 Unknown table 'x' in order clause"),
        ("SELECT 1 ORDER BY (SELECT nope)", "!1054 Unknown column 'nope' in 'field list'"),
        ("SELECT 1 ORDER BY 2", "!1054 Unknown column '2' in 'order clause'"),
        ("SELECT 1 GROUP BY nope", "!1054 Unknown column 'nope' in 'group statement'"),
        ("SELECT 1 FROM DUAL GROUP BY nope", "!1054 Unknown column 'nope' in 'group statement'"),
        ("SELECT 1 a GROUP BY nope + 1", "!1054 Unknown column 'nope' in 'group statement'"),
        ("SELECT 1 GROUP BY x.y", "!1109 Unknown table 'x' in group statement"),
        ("SELECT 1 a GROUP BY nope WITH ROLLUP", "!1054 Unknown column 'nope' in 'group statement'"),
        ("SELECT 1 a ORDER BY COUNT(*)", "!3029 Expression #1 of ORDER BY contains aggregate function and applies to the result of a non-aggregated query"),
        ("SELECT ROW_NUMBER() OVER (ORDER BY nope)", "!1054 Unknown column 'nope' in 'window order by'"),
        ("INSERT INTO nf SELECT 1 ORDER BY nope", "!1054 Unknown column 'nope' in 'order clause'"),
        ("CREATE TABLE nf2 AS SELECT 1 a ORDER BY nope", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT 1 a ORDER BY a", "1"),
        ("SELECT 1 a ORDER BY a + 1 DESC", "1"),
        ("SELECT 1 a ORDER BY (SELECT a)", "1"),
        ("SELECT 1 a ORDER BY (SELECT 1 UNION SELECT 2)", "1"),
        ("SELECT 1 a ORDER BY RAND()", "1"),
        ("SELECT 1 a GROUP BY a", "1"),
        ("SELECT 1 a GROUP BY a HAVING a = 2", ""),
        ("SELECT 1 a GROUP BY a HAVING COUNT(*) = 1", "1"),
        ("SELECT COUNT(*) c ORDER BY c", "1"),
        ("SELECT id FROM r1 WHERE EXISTS (SELECT 1 GROUP BY id)", "1 2"),
        ("SELECT id FROM r1 ORDER BY COUNT(*)", "!3029 Expression #1 of ORDER BY contains aggregate function and applies to the result of a non-aggregated query"),
        ("SELECT id, ROW_NUMBER() OVER (PARTITION BY nope) FROM r1", "!1054 Unknown column 'nope' in 'window partition by'"),
        ("INSERT INTO nf SELECT id FROM r1 WHERE nope = 1", "!1054 Unknown column 'nope' in 'where clause'"),
        ("INSERT INTO nf SELECT id FROM r1 GROUP BY nope", "!1054 Unknown column 'nope' in 'group statement'"),
        ("CREATE TABLE nf2 AS SELECT id FROM r1 ORDER BY nope", "!1054 Unknown column 'nope' in 'order clause'"),
        ("SELECT COUNT(*) FROM nf", "0"),
    ]).await;
}

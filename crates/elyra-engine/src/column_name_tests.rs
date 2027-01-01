//! The names of a result's columns. Every expected name is MySQL 8.4's.

use super::{Engine, Privilege, QueryResult, Session};

async fn names(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    let results = e.execute_text(sql, Privilege::Admin, "root", s).await;
    match results.unwrap_or_else(|e| panic!("{sql}: {e}")).pop() {
        Some(QueryResult::Rows(rows)) => {
            let columns = rows.schema.columns.iter();
            columns.map(|c| c.name.clone()).collect()
        }
        _ => Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_is_named_by_its_text() {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, b VARCHAR(9))",
        "INSERT INTO t VALUES (1, 10, 'x')",
        "CREATE VIEW vn AS SELECT concat(a,'x'), a+1, count(*) FROM t GROUP BY a",
        "CREATE TABLE cn AS SELECT concat(a,'x'), a+1 FROM t",
        "SET @v = 5",
        "PREPARE p FROM 'SELECT concat(?,1), ?+1, -?, ?'",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    let recorded: &[(&str, &[&str])] = &[
        (
            "SELECT concat(a,'x'), a+1 , a  +  2 FROM t",
            &["concat(a,'x')", "a+1", "a  +  2"],
        ),
        // Again, from the plan cache, with other values.
        (
            "SELECT concat(a,'y'), a+3 , a  +  4 FROM t",
            &["concat(a,'y')", "a+3", "a  +  4"],
        ),
        (
            "SELECT (SELECT  1), (select max( a ) from t), EXISTS(SELECT 1), a IN(SELECT 1) FROM t",
            &[
                "(SELECT  1)",
                "(select max( a ) from t)",
                "EXISTS(SELECT 1)",
                "a IN(SELECT 1)",
            ],
        ),
        (
            "SELECT (a), ((t.a)), (1), ('x'), + a, - a, t.`a`+1 FROM t",
            &["a", "a", "1", "x", "a", "- a", "t.`a`+1"],
        ),
        (
            "SELECT count(*), COUNT( * ), count(distinct a), a!=1, a<>1, a is null FROM t GROUP BY a",
            &[
                "count(*)",
                "COUNT( * )",
                "count(distinct a)",
                "a!=1",
                "a<>1",
                "a is null",
            ],
        ),
        (
            "SELECT TRUE, null, x'41', 0x41, 'a' 'b', 'it''s', \"q\"",
            &["TRUE", "NULL", "x'41'", "0x41", "a", "it's", "q"],
        ),
        (
            "SELECT @@autocommit, @@SESSION.sql_mode, @v, @v+1, @w:=7, DATABASE()",
            &[
                "@@autocommit",
                "@@SESSION.sql_mode",
                "@v",
                "@v+1",
                "@w:=7",
                "DATABASE()",
            ],
        ),
        ("SELECT DATABASE()", &["DATABASE()"]),
        (
            "SELECT 1 /* c */, 1 + /* d */ 2, 1+1 -- x",
            &["1", "1 + /* d */ 2", "1+1"],
        ),
        (
            "SELECT * FROM (SELECT concat(a,'x'), a+1, 'q' FROM t) x",
            &["concat(a,'x')", "a+1", "q"],
        ),
        ("SELECT `a+1` FROM (SELECT a+1 FROM t) x", &["a+1"]),
        (
            "WITH c AS (SELECT a+1, max(id) FROM t GROUP BY a) SELECT *, id+0 FROM c, t",
            &["a+1", "max(id)", "id", "a", "b", "id+0"],
        ),
        (
            "SELECT concat(a,'x') FROM t UNION SELECT concat(a,'y') FROM t",
            &["concat(a,'x')"],
        ),
        (
            "SELECT a+1 FROM t HAVING `a+1` > 1 ORDER BY `a+1`",
            &["a+1"],
        ),
        (
            "SELECT row_number() over(order by a), case when a=1 then 1 end FROM t",
            &["row_number() over(order by a)", "case when a=1 then 1 end"],
        ),
        (
            "SELECT date'2024-01-01', char(77,121 using utf8mb4), a+interval 1 day FROM t",
            &[
                "date'2024-01-01'",
                "char(77,121 using utf8mb4)",
                "a+interval 1 day",
            ],
        ),
        ("SELECT a+1 AS `x y`, a+2 'q', a+3 z FROM t", &["x y", "q", "z"]),
        ("SELECT * FROM vn", &["concat(a,'x')", "a+1", "count(*)"]),
        ("SELECT * FROM cn", &["concat(a,'x')", "a+1"]),
        (
            "EXECUTE p USING @v, @v, @v, @v",
            &["concat(?,1)", "?+1", "-?", "?"],
        ),
    ];
    for (sql, want) in recorded {
        assert_eq!(names(&e, &s, sql).await, *want, "{sql}");
    }
    // 255 bytes at most.
    let long = format!("SELECT concat(1,'{}')", "x".repeat(300));
    for _ in 0..2 {
        assert_eq!(names(&e, &s, &long).await, [&long[7..7 + 255]]);
    }
}

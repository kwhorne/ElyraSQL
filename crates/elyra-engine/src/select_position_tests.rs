//! Select-list positions: `GROUP BY 1`, `ORDER BY 2` over a `*`, the errors
//! MySQL gives for a position past the list, on an aggregate or in a window,
//! and parameters, which are values there, not positions. Every expected
//! value is one MySQL 8.4.3 returned for the same statement (with
//! `ONLY_FULL_GROUP_BY` off where MySQL's default would refuse it).

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        // Measured on MySQL with ONLY_FULL_GROUP_BY off: these group by a
        // constant or read columns the groups do not determine (1055 with it).
        "SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
        "CREATE TABLE g (id INT PRIMARY KEY, c VARCHAR(5), n INT)",
        "INSERT INTO g VALUES (1,'a',1),(2,'b',2),(3,'a',3),(4,'b',4),(5,'a',5)",
        "CREATE TABLE h (id INT PRIMARY KEY, c VARCHAR(5), w INT)",
        "INSERT INTO h VALUES (1,'x',10),(2,'y',20),(3,'x',30),(4,'y',40),(5,'x',50)",
        "CREATE TABLE iw (c VARCHAR(5), k INT)",
        "INSERT INTO iw VALUES ('b',1),('a',2),('c',0)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

async fn collect(results: Vec<QueryResult>) -> elyra_core::Result<Vec<String>> {
    // The first result with rows: a `CALL` ends with its own OK.
    let Some(mut stream) = results.into_iter().find_map(|result| match result {
        QueryResult::Rows(stream) => Some(stream),
        _ => None,
    }) else {
        panic!("no rows");
    };
    let mut out = Vec::new();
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

/// The rows of the first result of `sql` that has rows, each its values joined by a space.
async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    collect(e.execute(sql, Privilege::Admin, s).await?).await
}

async fn check(e: &Engine, s: &Session, cases: &[(&str, &[&str])]) {
    for (sql, want) in cases {
        // Twice: the second time the plan cache has the query's shape, with
        // its numbers taken out as values and put back in.
        for _ in 0..2 {
            let got = rows(e, s, sql)
                .await
                .unwrap_or_else(|err| panic!("{sql}: {err}"));
            assert_eq!(got, *want, "{sql}");
        }
    }
}

async fn check_errors(e: &Engine, s: &Session, cases: &[(&str, u16, &str)]) {
    for (sql, code, message) in cases {
        for _ in 0..2 {
            let err = match e.execute(sql, Privilege::Admin, s).await {
                Ok(results) => match collect(results).await {
                    Ok(rows) => panic!("{sql}: rows {rows:?}, not {code}"),
                    Err(err) => err,
                },
                Err(err) => err,
            };
            assert_eq!(err.mysql_code(), *code, "{sql}: {err}");
            assert_eq!(err.to_string(), *message, "{sql}");
        }
    }
}

#[tokio::test]
async fn group_by_a_position_groups_by_the_item() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[
            // Each was one group, by the constant.
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 1 ORDER BY 1",
                &["a 3", "b 2"],
            ),
            (
                "SELECT n % 2, COUNT(*) FROM g GROUP BY 1 ORDER BY 1",
                &["0 2", "1 3"],
            ),
            (
                "SELECT n % 2 AS p, COUNT(*) FROM g GROUP BY 1 ORDER BY 1",
                &["0 2", "1 3"],
            ),
            (
                "SELECT c AS k, SUM(n) FROM g GROUP BY 1 ORDER BY 1",
                &["a 9", "b 6"],
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY (1) ORDER BY 1",
                &["a 3", "b 2"],
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 01 ORDER BY 1",
                &["a 3", "b 2"],
            ),
            (
                "SELECT c, n % 2, COUNT(*) FROM g GROUP BY c, 2 ORDER BY 1, 2",
                &["a 1 3", "b 0 2"],
            ),
            (
                "SELECT c, n % 2 AS p, COUNT(*) FROM g GROUP BY 1, p ORDER BY 1, 2",
                &["a 1 3", "b 0 2"],
            ),
            (
                "SELECT COUNT(*) AS k, c FROM g GROUP BY 2 ORDER BY 1",
                &["2 b", "3 a"],
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 1 ORDER BY 2 DESC, 1",
                &["a 3", "b 2"],
            ),
            // The item is the column, not the literal by its name.
            (
                "SELECT 'c', c, COUNT(*) FROM g GROUP BY 2 ORDER BY 2",
                &["c a 3", "c b 2"],
            ),
            (
                "SELECT n % 2 AS n, COUNT(*) FROM g GROUP BY 1 ORDER BY 1",
                &["0 2", "1 3"],
            ),
            // A constant item is one group.
            ("SELECT 'z', COUNT(*) FROM g GROUP BY 1", &["z 5"]),
            ("SELECT 5 AS k, COUNT(*) FROM g GROUP BY 1", &["5 5"]),
            // Not positions: constants.
            ("SELECT COUNT(*) FROM g GROUP BY -1", &["5"]),
            ("SELECT COUNT(*) FROM g GROUP BY 1.0", &["5"]),
            ("SELECT COUNT(*) FROM g GROUP BY '1'", &["5"]),
            ("SELECT COUNT(*) FROM g GROUP BY 1+0", &["5"]),
            (
                "SELECT COUNT(*) FROM g GROUP BY 18446744073709551617",
                &["5"],
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn group_by_a_position_with_rollup_having_distinct_and_joins() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 1 WITH ROLLUP ORDER BY 2, 1",
                &["b 2", "a 3", "NULL 5"],
            ),
            (
                "SELECT n % 2, SUM(n) FROM g GROUP BY 1 WITH ROLLUP ORDER BY 2",
                &["0 6", "1 9", "NULL 15"],
            ),
            ("SELECT c, COUNT(*) FROM g GROUP BY 1 HAVING COUNT(*) > 2", &["a 3"]),
            ("SELECT c, COUNT(*) FROM g GROUP BY 1 HAVING c = 'b'", &["b 2"]),
            ("SELECT n % 2 AS p, COUNT(*) FROM g GROUP BY 1 HAVING p = 1", &["1 3"]),
            ("SELECT DISTINCT c, COUNT(*) FROM g GROUP BY 1 ORDER BY 1", &["a 3", "b 2"]),
            (
                "SELECT COUNT(DISTINCT n % 2), c FROM g GROUP BY 2 ORDER BY 2",
                &["1 a", "1 b"],
            ),
            (
                "SELECT h.c, SUM(g.n) FROM g JOIN h ON g.id = h.id GROUP BY 1 ORDER BY 1",
                &["x 9", "y 6"],
            ),
            (
                "SELECT g.c, h.c, COUNT(*) FROM g JOIN h ON g.id = h.id GROUP BY 1, 2 ORDER BY 1, 2",
                &["a x 3", "b y 2"],
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn group_by_a_position_in_subqueries_unions_views_and_writes() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[
            (
                "SELECT * FROM (SELECT c, COUNT(*) AS k FROM g GROUP BY 1) d ORDER BY 1",
                &["a 3", "b 2"],
            ),
            (
                "SELECT x, COUNT(*) FROM (SELECT n % 3 AS x FROM g) d GROUP BY 1 ORDER BY 1",
                &["0 1", "1 2", "2 2"],
            ),
            (
                "SELECT (SELECT c FROM g GROUP BY 1 ORDER BY 1 LIMIT 1)",
                &["a"],
            ),
            (
                "WITH t AS (SELECT c, COUNT(*) AS k FROM g GROUP BY 1) SELECT * FROM t ORDER BY 1",
                &["a 3", "b 2"],
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 1 UNION ALL \
                 SELECT c, COUNT(*) FROM h GROUP BY 1 ORDER BY 1",
                &["a 3", "b 2", "x 3", "y 2"],
            ),
            (
                "(SELECT c, COUNT(*) FROM g GROUP BY 1) UNION \
                 (SELECT c, COUNT(*) FROM h GROUP BY 1) ORDER BY 1",
                &["a 3", "b 2", "x 3", "y 2"],
            ),
        ],
    )
    .await;
    for sql in [
        "CREATE VIEW vg AS SELECT c, COUNT(*) AS k FROM g GROUP BY 1",
        "CREATE TABLE ig (c VARCHAR(5), k INT)",
        "INSERT INTO ig SELECT c, COUNT(*) FROM g GROUP BY 1",
        "CREATE TABLE cg AS SELECT n % 2 AS p, COUNT(*) AS k FROM g GROUP BY 1",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    check(
        &e,
        &s,
        &[
            ("SELECT * FROM vg ORDER BY 1", &["a 3", "b 2"]),
            ("SELECT c, k FROM ig ORDER BY c", &["a 3", "b 2"]),
            ("SELECT p, k FROM cg ORDER BY p", &["0 2", "1 3"]),
        ],
    )
    .await;
}

#[tokio::test]
async fn order_by_a_position_counts_the_columns_of_a_star() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[
            // These were not sorted: the position read the select list's
            // items, and there was no second one.
            ("SELECT * FROM iw ORDER BY 1", &["a 2", "b 1", "c 0"]),
            ("SELECT * FROM iw ORDER BY 2", &["c 0", "b 1", "a 2"]),
            ("SELECT iw.* FROM iw ORDER BY 1", &["a 2", "b 1", "c 0"]),
            (
                "SELECT *, k FROM iw ORDER BY 3 DESC",
                &["a 2 2", "b 1 1", "c 0 0"],
            ),
            ("SELECT * FROM iw ORDER BY 1 LIMIT 2", &["a 2", "b 1"]),
            (
                "SELECT x.*, y.k FROM iw x JOIN iw y ON x.c = y.c ORDER BY 2",
                &["c 0 0", "b 1 1", "a 2 2"],
            ),
            (
                "SELECT * FROM (SELECT * FROM iw) d ORDER BY 2",
                &["c 0", "b 1", "a 2"],
            ),
            ("SELECT id FROM g ORDER BY (2 - 1) DESC LIMIT 1", &["1"]),
            (
                "SELECT c, n FROM g ORDER BY (2) DESC, 1 LIMIT 2",
                &["a 5", "b 4"],
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn positions_mysql_refuses() {
    let (e, s) = engine().await;
    let window = "ORDER BY or PARTITION BY uses legacy position indication which is not \
                  supported, use expression.";
    let unnamed = format!("Window '<unnamed window>': {window}");
    let named = format!("Window 'w': {window}");
    check_errors(
        &e,
        &s,
        &[
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 2",
                1056,
                "Can't group on 'COUNT(*)'",
            ),
            (
                "SELECT c, COUNT(*) AS cnt FROM g GROUP BY 2",
                1056,
                "Can't group on 'cnt'",
            ),
            (
                "SELECT c, COUNT(*) + 1 FROM g GROUP BY 2",
                1056,
                "Can't group on 'COUNT(*) + 1'",
            ),
            (
                "SELECT c FROM g WHERE n IN (SELECT MAX(n) FROM g GROUP BY 1)",
                1056,
                "Can't group on 'MAX(n)'",
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 3",
                1054,
                "Unknown column '3' in 'group statement'",
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY 0",
                1054,
                "Unknown column '0' in 'group statement'",
            ),
            (
                "SELECT COUNT(*) FROM g GROUP BY 07",
                1054,
                "Unknown column '07' in 'group statement'",
            ),
            (
                "SELECT COUNT(*) FROM g GROUP BY 18446744073709551615",
                1054,
                "Unknown column '18446744073709551615' in 'group statement'",
            ),
            (
                "SELECT c, COUNT(*) FROM g GROUP BY c ORDER BY 3",
                1054,
                "Unknown column '3' in 'order clause'",
            ),
            (
                "SELECT c FROM g ORDER BY 0",
                1054,
                "Unknown column '0' in 'order clause'",
            ),
            (
                "SELECT id FROM g ORDER BY (2)",
                1054,
                "Unknown column '2' in 'order clause'",
            ),
            (
                "SELECT c FROM g UNION SELECT c FROM h ORDER BY 2",
                1054,
                "Unknown column '2' in 'order clause'",
            ),
            (
                "(SELECT c FROM g ORDER BY 2) UNION (SELECT c FROM h)",
                1054,
                "Unknown column '2' in 'order clause'",
            ),
            (
                "SELECT id, SUM(n) OVER (PARTITION BY 1) FROM g",
                3592,
                &unnamed,
            ),
            (
                "SELECT id, ROW_NUMBER() OVER (ORDER BY 1) FROM g",
                3592,
                &unnamed,
            ),
            (
                "SELECT id, SUM(n) OVER (PARTITION BY c, (1)) FROM g",
                3592,
                &unnamed,
            ),
            (
                "SELECT id, RANK() OVER w FROM g WINDOW w AS (ORDER BY 1)",
                3592,
                &named,
            ),
        ],
    )
    .await;
    // Not positions: a window orders by these constants.
    check(
        &e,
        &s,
        &[
            (
                "SELECT SUM(n) OVER (PARTITION BY 1.0) FROM g LIMIT 1",
                &["15"],
            ),
            (
                "SELECT SUM(n) OVER (PARTITION BY '1') FROM g LIMIT 1",
                &["15"],
            ),
            (
                "SELECT SUM(n) OVER (PARTITION BY -1) FROM g LIMIT 1",
                &["15"],
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn a_parameter_where_a_position_goes_is_a_value() {
    let (e, s) = engine().await;
    let run = |sql: &'static str, literals: &'static [&'static str]| {
        let (e, s) = (&e, &s);
        async move {
            let plan = e
                .prepare_plan(sql, literals.len(), s)
                .unwrap_or_else(|| panic!("{sql}: a plan"));
            let results = e
                .execute_plan(&plan, literals, Privilege::Admin, "", s)
                .await
                .expect("the plan runs")
                .unwrap_or_else(|err| panic!("{sql}: {err}"));
            collect(results).await.unwrap()
        }
    };
    // MySQL: one group, by the value 1 or 'c'.
    assert_eq!(
        run("SELECT COUNT(*) FROM g GROUP BY ?1", &["1"]).await,
        ["5"]
    );
    assert_eq!(
        run("SELECT COUNT(*) FROM g GROUP BY ?1", &["'c'"]).await,
        ["5"]
    );
    assert_eq!(
        run("SELECT COUNT(*) FROM g GROUP BY (?1)", &["2"]).await,
        ["5"]
    );
    // A value to sort by, not the second column, which is not there.
    assert_eq!(
        run("SELECT id FROM g ORDER BY ?1, id", &["2"]).await,
        ["1", "2", "3", "4", "5"]
    );
    assert_eq!(
        run(
            "SELECT id, SUM(n) OVER (ORDER BY ?1) FROM g ORDER BY id LIMIT 1",
            &["1"]
        )
        .await,
        ["1 15"]
    );
    // The query's own positions stay positions, and its HAVING a parameter.
    assert_eq!(
        run(
            "SELECT n % 2, COUNT(*) FROM g GROUP BY 1 HAVING COUNT(*) > ?1",
            &["2"]
        )
        .await,
        ["1 3"]
    );
    // SQL-level PREPARE takes the same plan.
    for sql in [
        "PREPARE s1 FROM 'SELECT c, COUNT(*) FROM g GROUP BY ? ORDER BY 1'",
        "SET @p = 1",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    assert_eq!(rows(&e, &s, "EXECUTE s1 USING @p").await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_position_counts_the_columns_of_a_star_in_group_by() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[
            (
                "SELECT *, COUNT(*) FROM g GROUP BY 2 ORDER BY 2",
                &["1 a 1 3", "2 b 2 2"],
            ),
            (
                "SELECT g.*, COUNT(*) FROM g GROUP BY 2 ORDER BY 2",
                &["1 a 1 3", "2 b 2 2"],
            ),
            (
                "SELECT COUNT(*), g.* FROM g GROUP BY 3 ORDER BY 3",
                &["3 1 a 1", "2 2 b 2"],
            ),
            (
                "SELECT h.*, SUM(g.n) FROM g JOIN h ON g.id = h.id GROUP BY 2 ORDER BY 2",
                &["1 x 10 9", "2 y 20 6"],
            ),
            (
                "SELECT d.*, COUNT(*) FROM (SELECT c, n % 2 AS p FROM g) d \
                 GROUP BY 1, 2 ORDER BY 1, 2",
                &["a 1 3", "b 0 2"],
            ),
            ("SELECT * FROM g GROUP BY 2 HAVING COUNT(*) > 2", &["1 a 1"]),
        ],
    )
    .await;
    check_errors(
        &e,
        &s,
        &[
            (
                "SELECT *, COUNT(*) FROM g GROUP BY 4",
                1056,
                "Can't group on 'COUNT(*)'",
            ),
            (
                "SELECT *, COUNT(*) AS k FROM g GROUP BY 4",
                1056,
                "Can't group on 'k'",
            ),
            (
                "SELECT *, COUNT(*) FROM g GROUP BY 5",
                1054,
                "Unknown column '5' in 'group statement'",
            ),
            (
                "SELECT * FROM g ORDER BY 4",
                1054,
                "Unknown column '4' in 'order clause'",
            ),
            (
                "SELECT *, n FROM g ORDER BY 5",
                1054,
                "Unknown column '5' in 'order clause'",
            ),
            (
                "SELECT * FROM g JOIN h ON g.id = h.id ORDER BY 7",
                1054,
                "Unknown column '7' in 'order clause'",
            ),
        ],
    )
    .await;
    e.execute(
        "CREATE VIEW vs AS SELECT *, COUNT(*) AS k FROM g GROUP BY 2",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap();
    check(
        &e,
        &s,
        &[("SELECT c, k FROM vs ORDER BY c", &["a 3", "b 2"])],
    )
    .await;
}

#[tokio::test]
async fn a_variable_or_a_value_put_into_the_text_is_a_value() {
    let (e, s) = engine().await;
    e.execute("SET @v = 2, @one = 1", Privilege::Admin, &s)
        .await
        .unwrap();
    check(
        &e,
        &s,
        &[
            // MySQL reads a variable as a value: one group, no sort.
            ("SELECT COUNT(*) FROM g GROUP BY @v", &["5"]),
            ("SELECT c, COUNT(*) FROM g GROUP BY @one", &["a 5"]),
            ("SELECT id FROM g ORDER BY @v", &["1", "2", "3", "4", "5"]),
            (
                "SELECT id FROM g ORDER BY (@v), id DESC LIMIT 2",
                &["5", "4"],
            ),
            (
                "SELECT id, SUM(n) OVER (ORDER BY @one) FROM g ORDER BY id LIMIT 1",
                &["1 15"],
            ),
            // Everywhere else it is the number it was.
            ("SELECT @v, @one + 1, @v * 3, -@v, 10-@v", &["2 2 6 -2 8"]),
            (
                "SELECT id FROM g WHERE id IN (@one, @v) ORDER BY id",
                &["1", "2"],
            ),
            ("SELECT id FROM g ORDER BY @v + 0, id LIMIT 2", &["1", "2"]),
            ("SELECT SUBSTRING('abcdef', @v, @v)", &["bc"]),
            (
                "SELECT DATE_ADD('2024-01-01', INTERVAL @v DAY)",
                &["2024-01-03"],
            ),
        ],
    )
    .await;
    // A prepared statement that runs from its text (it reads `@v`).
    for sql in [
        "PREPARE s1 FROM 'SELECT c, COUNT(*) FROM g WHERE @v IS NOT NULL GROUP BY ? ORDER BY 1'",
        "PREPARE s2 FROM 'SELECT id FROM g WHERE @v IS NOT NULL ORDER BY ?, id LIMIT 2'",
        "PREPARE s3 FROM 'SELECT ?, ? + 1, id FROM g WHERE id = ? AND @v IS NOT NULL'",
        "SET @p = 1, @q = 2, @a = 7, @b = 3",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    check(
        &e,
        &s,
        &[
            ("EXECUTE s1 USING @p", &["a 5"]),
            ("EXECUTE s2 USING @q", &["1", "2"]),
            ("EXECUTE s3 USING @a, @a, @b", &["7 8 3"]),
        ],
    )
    .await;
    // A routine's variables and parameters.
    e.execute(
        "CREATE PROCEDURE pg(k INT) BEGIN DECLARE x INT DEFAULT 1; \
         SELECT c, COUNT(*) FROM g GROUP BY x; END",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap();
    check(&e, &s, &[("CALL pg(2)", &["a 5"])]).await;
}

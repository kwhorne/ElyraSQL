//! `ONLY_FULL_GROUP_BY` and SQL-level prepared statements: MySQL checks a
//! statement when it is prepared, under the sql_mode of then, and again only
//! when it prepares the statement again (a table or view it reads was
//! changed), under the sql_mode of that `EXECUTE`. Every case was run on
//! MySQL 8.4.3 with the same tables and statements, and every expected error
//! (code and text) and row is the one MySQL gave (its database name in a
//! 1055 column is `elyra` here).

use super::{Engine, Privilege, QueryResult, Session};

const DEFAULT: &str = crate::session::DEFAULT_SQL_MODE;

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT, b INT, c INT PRIMARY KEY)",
        "INSERT INTO t VALUES (1,2,1),(1,3,2),(2,4,3)",
    ] {
        ok(&e, &s, sql).await;
    }
    (e, s)
}

async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for result in e.execute(sql, Privilege::Admin, s).await? {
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
                        .join("|")
                }));
            }
        }
    }
    Ok(out)
}

async fn ok(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    run(e, s, sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"))
}

async fn error(e: &Engine, s: &Session, sql: &str) -> (u16, String) {
    match run(e, s, sql).await {
        Ok(rows) => panic!("{sql}: ran ({rows:?})"),
        Err(err) => (err.mysql_code(), err.to_string()),
    }
}

/// MySQL's 1055 for the select list.
fn not_grouped(n: usize, column: &str) -> (u16, String) {
    (
        1055,
        format!(
            "Expression #{n} of SELECT list is not in GROUP BY clause and contains \
             nonaggregated column 'elyra.t.{column}' which is not functionally dependent on \
             columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by"
        ),
    )
}

/// `PREPARE` refuses what the check refuses, with MySQL's error, and makes
/// no statement. A `?` is no constant there: `WHERE b = ?` (or `c = ?`, the
/// key) determines nothing, `GROUP BY ?` groups by no column, and two `?` are
/// two values.
#[tokio::test]
async fn prepare_refuses_as_mysql_does() {
    let (e, s) = engine().await;
    let order_by = (
        1055,
        "Expression #1 of ORDER BY clause is not in GROUP BY clause and contains \
         nonaggregated column 'elyra.t.b' which is not functionally dependent on columns in \
         GROUP BY clause; this is incompatible with sql_mode=only_full_group_by"
            .to_string(),
    );
    let cases = [
        ("SELECT a, b FROM t GROUP BY a", not_grouped(2, "b")),
        (
            "SELECT SUM(a), b FROM t",
            (
                1140,
                "In aggregated query without GROUP BY, expression #2 of SELECT list contains \
                 nonaggregated column 'elyra.t.b'; this is incompatible with \
                 sql_mode=only_full_group_by"
                    .into(),
            ),
        ),
        (
            "SELECT DISTINCT a FROM t ORDER BY b",
            (
                3065,
                "Expression #1 of ORDER BY clause is not in SELECT list, references column \
                 'elyra.t.b' which is not in SELECT list; this is incompatible with DISTINCT"
                    .into(),
            ),
        ),
        ("SELECT a FROM t GROUP BY a ORDER BY b", order_by),
        ("SELECT a, b FROM t GROUP BY ?", not_grouped(1, "a")),
        ("SELECT ?, b FROM t GROUP BY a", not_grouped(2, "b")),
        ("SELECT a+?, b FROM t GROUP BY a+?", not_grouped(1, "a")),
        ("SELECT a+1 FROM t GROUP BY a+?", not_grouped(1, "a")),
        (
            "SELECT a, b FROM t GROUP BY a HAVING b > ?",
            not_grouped(2, "b"),
        ),
        (
            "SELECT a, b FROM t WHERE b = ? GROUP BY a",
            not_grouped(2, "b"),
        ),
        (
            "SELECT a, b FROM t WHERE c = ? GROUP BY a",
            not_grouped(2, "b"),
        ),
        (
            "SELECT a, b FROM t WHERE b = ?+0 GROUP BY a",
            not_grouped(2, "b"),
        ),
        (
            "SELECT a, b FROM t WHERE b = (SELECT ?) GROUP BY a",
            not_grouped(2, "b"),
        ),
        ("SELECT a, b FROM t GROUP BY a LIMIT ?", not_grouped(2, "b")),
        (
            "SELECT * FROM (SELECT a, b FROM t GROUP BY a) d",
            not_grouped(2, "b"),
        ),
        (
            "SELECT a, (SELECT b) FROM t GROUP BY a",
            not_grouped(2, "b"),
        ),
        (
            "INSERT INTO t (a,b,c) SELECT a, b, 100 FROM t GROUP BY a",
            not_grouped(2, "b"),
        ),
        (
            "UPDATE t SET b = 1 WHERE a IN (SELECT a FROM (SELECT a, b FROM t GROUP BY a) d)",
            not_grouped(2, "b"),
        ),
        (
            "CREATE TABLE tx AS SELECT a, b FROM t GROUP BY a",
            not_grouped(2, "b"),
        ),
    ];
    for (text, want) in cases {
        let sql = format!("PREPARE p FROM '{text}'");
        assert_eq!(error(&e, &s, &sql).await, want, "{text}");
        assert_eq!(
            error(&e, &s, "EXECUTE p").await,
            (
                1243,
                "Unknown prepared statement handler (p) given to EXECUTE".into()
            ),
            "{text}"
        );
    }
    // Nothing ran: no row was written, no table created.
    assert_eq!(ok(&e, &s, "SELECT COUNT(*) FROM t").await, ["3"]);
    assert_eq!(error(&e, &s, "SELECT * FROM tx").await.0, 1146);
}

/// What MySQL prepares: a `?` where it reads no column, a key that
/// determines the rest, a literal constant.
#[tokio::test]
async fn prepare_takes_what_mysql_takes() {
    let (e, s) = engine().await;
    ok(&e, &s, "SET @x = 1").await;
    for (text, using, want) in [
        (
            "SELECT a, ? FROM t GROUP BY a",
            " USING @x",
            &["1|1", "2|1"][..],
        ),
        ("SELECT c, b FROM t GROUP BY c", "", &["1|2", "2|3", "3|4"]),
        ("SELECT a FROM t GROUP BY a, ?", " USING @x", &["1", "2"]),
        ("SELECT a+? FROM t GROUP BY a", " USING @x", &["2", "3"]),
        (
            "SELECT DISTINCT a FROM t ORDER BY ?",
            " USING @x",
            &["1", "2"],
        ),
        ("SELECT a, b FROM t WHERE b = 4 GROUP BY a", "", &["2|4"]),
        ("SELECT a, COUNT(*) FROM t GROUP BY 1", "", &["1|2", "2|1"]),
        (
            "SELECT a FROM t GROUP BY a ORDER BY SUM(b) + ?",
            " USING @x",
            &["2", "1"],
        ),
        (
            "SELECT ? AS k, COUNT(*) FROM t GROUP BY k",
            " USING @x",
            &["1|3"],
        ),
        (
            "SELECT a, SUM(b) FROM t GROUP BY a ORDER BY ?",
            " USING @x",
            &["1|5", "2|4"],
        ),
    ] {
        ok(&e, &s, &format!("PREPARE p FROM '{text}'")).await;
        let mut got = ok(&e, &s, &format!("EXECUTE p{using}")).await;
        let mut want: Vec<String> = want.iter().map(|r| r.to_string()).collect();
        if !text.contains("SUM(b) + ?") {
            got.sort();
            want.sort();
        }
        assert_eq!(got, want, "{text}");
    }
}

/// A statement keeps the sql_mode it was prepared under: prepared without
/// `ONLY_FULL_GROUP_BY` it runs with it set, prepared with it it runs with
/// it unset -- on every execution, through the plan and the text path both.
#[tokio::test]
async fn the_mode_of_the_prepare_holds_at_execute() {
    let (e, s) = engine().await;
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(&e, &s, "PREPARE p1 FROM 'SELECT a, b FROM t GROUP BY a'").await;
    ok(&e, &s, "PREPARE p2 FROM 'SELECT SUM(a), b FROM t'").await;
    ok(
        &e,
        &s,
        "PREPARE p3 FROM 'SELECT DISTINCT a FROM t ORDER BY b'",
    )
    .await;
    // `@@` keeps a statement off the plan: the text path.
    ok(
        &e,
        &s,
        "PREPARE p4 FROM 'SELECT a, b, @@max_allowed_packet > 0 FROM t GROUP BY a'",
    )
    .await;
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    for _ in 0..2 {
        assert_eq!(ok(&e, &s, "EXECUTE p1").await, ["1|2", "2|4"]);
        assert_eq!(ok(&e, &s, "EXECUTE p2").await, ["4|2"]);
        assert_eq!(ok(&e, &s, "EXECUTE p3").await, ["1", "2"]);
        assert_eq!(ok(&e, &s, "EXECUTE p4").await, ["1|2|1", "2|4|1"]);
    }
    // The same text, run as a query, is checked under the mode of now.
    assert_eq!(
        error(&e, &s, "SELECT a, b FROM t GROUP BY a").await,
        not_grouped(2, "b")
    );
    // Prepared with the mode, run without it.
    ok(&e, &s, "PREPARE q FROM 'SELECT a FROM t GROUP BY a'").await;
    ok(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(ok(&e, &s, "EXECUTE q").await, ["1", "2"]);
    assert_eq!(ok(&e, &s, "EXECUTE p1").await, ["1|2", "2|4"]);
}

/// A `PREPARE` that fails drops the statement of the same name, as in MySQL.
#[tokio::test]
async fn a_refused_prepare_drops_the_statement_of_its_name() {
    let (e, s) = engine().await;
    ok(&e, &s, "PREPARE p FROM 'SELECT a FROM t GROUP BY a'").await;
    assert_eq!(
        error(&e, &s, "PREPARE p FROM 'SELECT a, b FROM t GROUP BY a'").await,
        not_grouped(2, "b")
    );
    assert_eq!(error(&e, &s, "EXECUTE p").await.0, 1243);
}

/// MySQL prepares a statement again when a table it reads was changed
/// (`ALTER TABLE`, `CREATE INDEX`) or a view it reads was replaced, under the
/// sql_mode of that `EXECUTE`; a change to another table leaves it as it was.
#[tokio::test]
async fn a_changed_definition_prepares_the_statement_again() {
    let (e, s) = engine().await;
    ok(&e, &s, "SET sql_mode = ''").await;
    for name in ["q7", "q8", "q9"] {
        ok(
            &e,
            &s,
            &format!("PREPARE {name} FROM 'SELECT a, b FROM t GROUP BY a'"),
        )
        .await;
    }
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    ok(&e, &s, "CREATE TABLE other (x INT)").await;
    assert_eq!(ok(&e, &s, "EXECUTE q9").await, ["1|2", "2|4"]);
    ok(&e, &s, "ALTER TABLE t ADD COLUMN z INT").await;
    assert_eq!(error(&e, &s, "EXECUTE q7").await, not_grouped(2, "b"));
    assert_eq!(error(&e, &s, "EXECUTE q7").await, not_grouped(2, "b"));
    // Prepared again without the mode: it runs, and keeps running with it.
    ok(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(ok(&e, &s, "EXECUTE q7").await, ["1|2", "2|4"]);
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    assert_eq!(ok(&e, &s, "EXECUTE q7").await, ["1|2", "2|4"]);
    ok(&e, &s, "CREATE INDEX ib ON t(b)").await;
    assert_eq!(error(&e, &s, "EXECUTE q8").await, not_grouped(2, "b"));

    // A view: checked where it is used, under the mode of the prepare.
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(&e, &s, "CREATE VIEW v AS SELECT a, b FROM t GROUP BY a").await;
    ok(&e, &s, "PREPARE vs FROM 'SELECT * FROM v'").await;
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    assert_eq!(ok(&e, &s, "EXECUTE vs").await, ["1|2", "2|4"]);
    assert_eq!(
        error(&e, &s, "PREPARE vs2 FROM 'SELECT a FROM v'").await,
        not_grouped(2, "b")
    );
    ok(
        &e,
        &s,
        "CREATE OR REPLACE VIEW v AS SELECT a, b FROM t GROUP BY a, b",
    )
    .await;
    assert_eq!(ok(&e, &s, "EXECUTE vs").await, ["1|2", "1|3", "2|4"]);
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(
        &e,
        &s,
        "CREATE OR REPLACE VIEW v AS SELECT a, b FROM t GROUP BY a",
    )
    .await;
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    assert_eq!(error(&e, &s, "EXECUTE vs").await, not_grouped(2, "b"));
}

/// A statement that does not group, over a table that is then dropped and
/// replaced by a view that groups: MySQL prepares it again and refuses it
/// (1055), under the sql_mode of that `EXECUTE`. So for a name that did not
/// exist at `PREPARE` and is created as such a view (MySQL refuses that
/// `PREPARE` with 1146; ElyraSQL prepares it, and refuses the `EXECUTE` once
/// the view is there, as before).
#[tokio::test]
async fn a_table_replaced_by_a_view_that_groups() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE TABLE w (a INT, b INT)").await;
    ok(&e, &s, "PREPARE s FROM 'SELECT * FROM w'").await;
    ok(&e, &s, "CREATE TABLE v1 (a INT, b INT)").await;
    ok(&e, &s, "PREPARE m FROM 'SELECT a, b FROM v1'").await;
    ok(&e, &s, "DROP TABLE v1").await;
    assert_eq!(ok(&e, &s, "EXECUTE s").await, Vec::<String>::new());
    ok(&e, &s, "DROP TABLE w").await;
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(&e, &s, "CREATE VIEW w AS SELECT a, b FROM t GROUP BY a").await;
    ok(&e, &s, "CREATE VIEW v1 AS SELECT a, b FROM t GROUP BY a").await;
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    for _ in 0..2 {
        assert_eq!(error(&e, &s, "EXECUTE s").await, not_grouped(2, "b"));
        assert_eq!(error(&e, &s, "EXECUTE m").await, not_grouped(2, "b"));
    }
    // Without the mode it runs, and is prepared under that mode.
    ok(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(ok(&e, &s, "EXECUTE s").await, ["1|2", "2|4"]);
}

/// Temporary tables, as MySQL 8.4.3 measured: another temporary table
/// leaves a statement as prepared; an `ALTER TABLE` of the one it reads
/// prepares it again; so does dropping a temporary table that hid the
/// table of the same name.
#[tokio::test]
async fn temporary_tables() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE TEMPORARY TABLE tt (a INT, b INT)").await;
    ok(&e, &s, "INSERT INTO tt VALUES (1,2),(1,3)").await;
    ok(&e, &s, "CREATE TEMPORARY TABLE t (a INT, b INT)").await;
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(&e, &s, "PREPARE ts FROM 'SELECT a, b FROM tt GROUP BY a'").await;
    ok(&e, &s, "PREPARE ts3 FROM 'SELECT a, b FROM t GROUP BY a'").await;
    ok(&e, &s, &format!("SET sql_mode = '{DEFAULT}'")).await;
    assert_eq!(ok(&e, &s, "EXECUTE ts").await, ["1|2"]);
    ok(&e, &s, "CREATE TEMPORARY TABLE tt2 (x INT)").await;
    assert_eq!(ok(&e, &s, "EXECUTE ts").await, ["1|2"]);
    assert_eq!(ok(&e, &s, "EXECUTE ts3").await, Vec::<String>::new());
    ok(&e, &s, "ALTER TABLE tt ADD COLUMN z INT").await;
    let tt_b = (
        1055,
        "Expression #2 of SELECT list is not in GROUP BY clause and contains nonaggregated \
         column 'elyra.tt.b' which is not functionally dependent on columns in GROUP BY \
         clause; this is incompatible with sql_mode=only_full_group_by"
            .to_string(),
    );
    assert_eq!(error(&e, &s, "EXECUTE ts").await, tt_b);
    ok(&e, &s, "DROP TEMPORARY TABLE t").await;
    assert_eq!(error(&e, &s, "EXECUTE ts3").await, not_grouped(2, "b"));
}

/// A `PREPARE` in a routine is checked under the routine's sql_mode, and
/// its 1055 is one a handler catches; a prepared `CALL` is checked when the
/// routine's statement runs.
#[tokio::test]
async fn in_a_routine() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE p_prep() BEGIN PREPARE ps FROM 'SELECT a, b FROM t GROUP BY a'; \
         SELECT 'after' AS x; END",
    )
    .await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE p_handled() BEGIN DECLARE CONTINUE HANDLER FOR 1055 \
         SELECT 'handled' AS h; PREPARE ps2 FROM 'SELECT a, b FROM t GROUP BY a'; \
         SELECT 'after' AS x; END",
    )
    .await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE p_on() BEGIN SELECT a, b FROM t GROUP BY a; END",
    )
    .await;
    assert_eq!(error(&e, &s, "CALL p_prep()").await, not_grouped(2, "b"));
    assert_eq!(ok(&e, &s, "CALL p_handled()").await, ["handled", "after"]);
    ok(&e, &s, "PREPARE cs FROM 'CALL p_on()'").await;
    assert_eq!(error(&e, &s, "EXECUTE cs").await, not_grouped(2, "b"));
    // The routine's mode, not the caller's.
    ok(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(error(&e, &s, "CALL p_prep()").await, not_grouped(2, "b"));
    assert_eq!(error(&e, &s, "EXECUTE ps").await.0, 1243);
}

/// `GROUP BY c` is the select item `c`, where two tables have a column `c`:
/// the statement ran, and could not be prepared (1055).
#[tokio::test]
async fn a_select_alias_groups_a_prepared_join() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE TABLE t1 (id INT, a INT, c INT)").await;
    ok(&e, &s, "CREATE TABLE t2 (id INT, c INT)").await;
    ok(&e, &s, "INSERT INTO t1 VALUES (1,7,3),(2,7,4)").await;
    ok(&e, &s, "INSERT INTO t2 VALUES (1,5),(2,5)").await;
    for (sql, rows) in [
        (
            "SELECT t1.c AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
            ["3|1", "4|1"].as_slice(),
        ),
        (
            "SELECT t1.a AS c, COUNT(*) FROM t1 JOIN t2 ON t1.id = t2.id GROUP BY c",
            &["7|2"],
        ),
    ] {
        ok(&e, &s, &format!("PREPARE g FROM '{sql}'")).await;
        assert_eq!(ok(&e, &s, "EXECUTE g").await, rows, "{sql}");
        // Prepared again: a table it reads was changed.
        ok(&e, &s, "ALTER TABLE t2 ADD COLUMN z INT").await;
        assert_eq!(ok(&e, &s, "EXECUTE g").await, rows, "{sql}");
        ok(&e, &s, "ALTER TABLE t2 DROP COLUMN z").await;
    }
}

/// An account that may not read the table learns nothing of its columns at
/// `PREPARE`: its privilege error (1142) comes before any 1055, at `PREPARE`,
/// as in MySQL.
#[tokio::test]
async fn a_statement_the_account_may_not_read_names_no_column() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE USER u IDENTIFIED BY 'u-secret-1'").await;
    let u = e.session();
    let err = e
        .execute_as(
            "PREPARE p FROM 'SELECT a, b FROM t GROUP BY a'",
            Privilege::Read,
            "u",
            &u,
        )
        .await
        .err()
        .expect("PREPARE was let through");
    assert_eq!(err.mysql_code(), 1142, "{err}");
}

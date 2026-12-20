//! A stored procedure or trigger runs under the sql_mode it was created
//! with, as in MySQL, and the caller's mode comes back when it ends, after an
//! error too. Every expected value and error was measured on MySQL 8.4.3 with
//! the same statements (its database name in a 1055 column is `elyra` here).

use super::{catalog, Engine, Privilege, QueryResult, Session};

const DEFAULT: &str = crate::session::DEFAULT_SQL_MODE;
const LEGACY: &str = "STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION";

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE t (a INT, b INT)",
        "INSERT INTO t VALUES (1,10),(1,20),(2,30)",
        "CREATE TABLE log (m VARCHAR(200))",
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

/// The second column of each row: `sql_mode` in `SHOW CREATE`.
async fn second_column(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    ok(e, s, sql)
        .await
        .into_iter()
        .map(|row| row.split('|').nth(1).unwrap().to_string())
        .collect()
}

async fn mode(e: &Engine, s: &Session) -> String {
    ok(e, s, "SELECT @@sql_mode").await.remove(0)
}

const NOT_GROUPED_B: &str = "Expression #2 of SELECT list is not in GROUP BY clause and \
     contains nonaggregated column 'elyra.t.b' which is not functionally dependent on columns \
     in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by";

#[tokio::test]
async fn a_procedure_runs_under_the_mode_it_was_created_with() {
    let (e, s) = engine().await;
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE p_loose() BEGIN SELECT @@sql_mode AS inside; \
         SELECT a, b FROM t GROUP BY a ORDER BY a; END",
    )
    .await;
    ok(
        &e,
        &s,
        "SET sql_mode = 'strict_trans_tables,only_full_group_by'",
    )
    .await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE p_strict() BEGIN SELECT @@sql_mode AS inside; \
         SELECT a, b FROM t GROUP BY a; END",
    )
    .await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE p_setmode() BEGIN SET sql_mode = 'ANSI_QUOTES'; \
         SELECT @@sql_mode AS inside; END",
    )
    .await;

    // Created without ONLY_FULL_GROUP_BY, it runs its loose GROUP BY under
    // the default mode, which refuses it outside the procedure.
    ok(&e, &s, "SET sql_mode = DEFAULT").await;
    assert_eq!(ok(&e, &s, "CALL p_loose()").await, ["", "1|10", "2|30"]);
    assert_eq!(mode(&e, &s).await, DEFAULT);

    // Created with it, it refuses one when called without it; the caller's
    // mode comes back after the error.
    ok(&e, &s, "SET sql_mode = ''").await;
    let err = run(&e, &s, "CALL p_strict()").await.unwrap_err();
    assert_eq!(err.mysql_code(), 1055);
    assert_eq!(err.to_string(), NOT_GROUPED_B);
    assert_eq!(mode(&e, &s).await, "");

    // A SET sql_mode in the body lasts until the body ends.
    ok(&e, &s, "SET sql_mode = DEFAULT").await;
    assert_eq!(ok(&e, &s, "CALL p_setmode()").await, ["ANSI_QUOTES"]);
    assert_eq!(mode(&e, &s).await, DEFAULT);

    // A procedure called from one runs under its own mode, and the outer one's
    // comes back -- and the caller's after the error.
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE outer_p() BEGIN SET @o1 = @@sql_mode; CALL p_strict(); END",
    )
    .await;
    ok(&e, &s, "SET sql_mode = DEFAULT").await;
    let err = run(&e, &s, "CALL outer_p()").await.unwrap_err();
    assert_eq!(err.to_string(), NOT_GROUPED_B);
    assert_eq!(ok(&e, &s, "SELECT @o1").await, [""]);
    assert_eq!(mode(&e, &s).await, DEFAULT);
}

#[tokio::test]
async fn a_set_sql_mode_in_a_body_sets_the_session_mode() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE PROCEDURE q3() BEGIN SET sql_mode = ''; SELECT @@sql_mode AS inside; \
         SELECT a, b FROM t GROUP BY a ORDER BY a; END",
        "CREATE PROCEDURE q5() BEGIN SET @@session.sql_mode = 'ANSI_QUOTES'; \
         SELECT @@sql_mode AS inside; SELECT 1/0 AS d; END",
        "CREATE PROCEDURE q6() BEGIN DECLARE sql_mode INT DEFAULT 1; SET sql_mode = 5; \
         SELECT sql_mode; END",
        "CREATE PROCEDURE q4(sql_mode INT) BEGIN SET sql_mode = 5; \
         SELECT sql_mode AS p, @@sql_mode AS s; END",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "CALL q3()").await, ["", "1|10", "2|30"]);
    assert_eq!(mode(&e, &s).await, DEFAULT);
    assert_eq!(ok(&e, &s, "CALL q5()").await, ["ANSI_QUOTES", "NULL"]);
    assert_eq!(mode(&e, &s).await, DEFAULT);
    // A local variable of that name is the local variable.
    assert_eq!(ok(&e, &s, "CALL q6()").await, ["5"]);
    assert_eq!(ok(&e, &s, "CALL q4(1)").await, [format!("5|{DEFAULT}")]);
    assert_eq!(mode(&e, &s).await, DEFAULT);
}

#[tokio::test]
async fn a_trigger_runs_under_the_mode_it_was_created_with() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE u (a INT)",
        "CREATE TABLE u2 (a INT)",
        "CREATE TABLE w (x INT)",
        "CREATE TABLE z (i INT)",
        "CREATE TABLE z2 (i INT)",
        "SET sql_mode = ''",
        "CREATE TRIGGER tr_loose AFTER INSERT ON t FOR EACH ROW BEGIN \
         INSERT INTO log VALUES (@@sql_mode); END",
        "CREATE TRIGGER tr_bef BEFORE INSERT ON z FOR EACH ROW SET NEW.i = 'abc'",
        "SET sql_mode = 'STRICT_TRANS_TABLES'",
        "CREATE TRIGGER tr_err AFTER INSERT ON u FOR EACH ROW BEGIN \
         INSERT INTO w SELECT a FROM t GROUP BY b HAVING b > 0 AND a > 0 ORDER BY b LIMIT 1; END",
        "SET sql_mode = DEFAULT",
        "CREATE TRIGGER tr_err2 AFTER INSERT ON u2 FOR EACH ROW BEGIN \
         INSERT INTO w SELECT b FROM t GROUP BY a LIMIT 1; END",
        "CREATE TRIGGER tr_bef2 BEFORE INSERT ON z2 FOR EACH ROW SET NEW.i = 'abc'",
    ] {
        ok(&e, &s, sql).await;
    }
    ok(&e, &s, "INSERT INTO t VALUES (3,40)").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM log").await, [""]);
    assert_eq!(mode(&e, &s).await, DEFAULT);

    ok(&e, &s, "INSERT INTO u VALUES (1)").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM w").await, ["1"]);

    // Outside strict mode the trigger's 'abc' is 0, from a strict statement.
    ok(&e, &s, "INSERT INTO z VALUES (1)").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM z").await, ["0"]);

    // From a session without the modes, the default-mode triggers refuse
    // what their mode refuses, and the session's mode comes back.
    ok(&e, &s, "SET sql_mode = ''").await;
    let err = run(&e, &s, "INSERT INTO u2 VALUES (1)").await.unwrap_err();
    assert_eq!(err.mysql_code(), 1055);
    assert_eq!(
        err.to_string(),
        "Expression #1 of SELECT list is not in GROUP BY clause and contains nonaggregated \
         column 'elyra.t.b' which is not functionally dependent on columns in GROUP BY \
         clause; this is incompatible with sql_mode=only_full_group_by"
    );
    assert_eq!(mode(&e, &s).await, "");
    let err = run(&e, &s, "INSERT INTO z2 VALUES (1)").await.unwrap_err();
    assert_eq!(err.mysql_code(), 1366);
    assert_eq!(mode(&e, &s).await, "");
    assert_eq!(ok(&e, &s, "SELECT COUNT(*) FROM z2").await, ["0"]);
}

#[tokio::test]
async fn the_recorded_mode_is_shown_as_mysql_shows_it() {
    let (e, s) = engine().await;
    for sql in [
        "SET sql_mode = ''",
        "CREATE PROCEDURE p_loose() BEGIN SELECT 1; END",
        "CREATE TRIGGER tr_loose AFTER INSERT ON t FOR EACH ROW BEGIN \
         INSERT INTO log VALUES (1); END",
        "SET sql_mode = 'strict_trans_tables,only_full_group_by'",
        "CREATE PROCEDURE p_strict() BEGIN SELECT 1; END",
        "CREATE TRIGGER tr_strict BEFORE INSERT ON log FOR EACH ROW SET NEW.m = 'x'",
        "SET sql_mode = DEFAULT",
    ] {
        ok(&e, &s, sql).await;
    }
    let strict = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES";
    assert_eq!(
        second_column(&e, &s, "SHOW CREATE PROCEDURE p_loose").await,
        [""]
    );
    assert_eq!(
        second_column(&e, &s, "SHOW CREATE PROCEDURE p_strict").await,
        [strict]
    );
    assert_eq!(
        second_column(&e, &s, "SHOW CREATE TRIGGER tr_loose").await,
        [""]
    );
    assert_eq!(
        second_column(&e, &s, "SHOW CREATE TRIGGER tr_strict").await,
        [strict]
    );
    let triggers: Vec<String> = ok(&e, &s, "SHOW TRIGGERS")
        .await
        .into_iter()
        .map(|row| {
            let cols: Vec<&str> = row.split('|').collect();
            format!("{}|{}", cols[0], cols[6])
        })
        .collect();
    assert_eq!(
        triggers,
        [
            "tr_strict|ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES",
            "tr_loose|"
        ]
    );
    assert_eq!(
        ok(
            &e,
            &s,
            "SELECT ROUTINE_NAME, SQL_MODE FROM information_schema.ROUTINES ORDER BY 1"
        )
        .await,
        [
            "p_loose|",
            "p_strict|ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"
        ]
    );
    assert_eq!(
        ok(
            &e,
            &s,
            "SELECT TRIGGER_NAME, SQL_MODE FROM information_schema.TRIGGERS ORDER BY 1"
        )
        .await,
        [
            "tr_loose|",
            "tr_strict|ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"
        ]
    );
}

/// MySQL's spelling of a recorded mode: upper case, once each, in its order.
#[test]
fn a_mode_is_recorded_in_mysqls_spelling() {
    use crate::session::canonical_sql_mode;
    for (set, recorded) in [
        ("", ""),
        (
            "strict_trans_tables,only_full_group_by",
            "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES",
        ),
        (
            "no_engine_substitution,strict_trans_tables,only_full_group_by",
            "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION",
        ),
        (
            "time_truncate_fractional,pad_char_to_full_length,no_engine_substitution,\
             high_not_precedence,allow_invalid_dates,no_backslash_escapes,no_auto_value_on_zero,\
             no_dir_in_create,no_unsigned_subtraction,only_full_group_by,ignore_space,\
             ansi_quotes,pipes_as_concat,real_as_float,strict_all_tables,strict_trans_tables",
            "REAL_AS_FLOAT,PIPES_AS_CONCAT,ANSI_QUOTES,IGNORE_SPACE,ONLY_FULL_GROUP_BY,\
             NO_UNSIGNED_SUBTRACTION,NO_DIR_IN_CREATE,NO_AUTO_VALUE_ON_ZERO,NO_BACKSLASH_ESCAPES,\
             STRICT_TRANS_TABLES,STRICT_ALL_TABLES,ALLOW_INVALID_DATES,HIGH_NOT_PRECEDENCE,\
             NO_ENGINE_SUBSTITUTION,PAD_CHAR_TO_FULL_LENGTH,TIME_TRUNCATE_FRACTIONAL",
        ),
        (
            "no_zero_date,no_zero_in_date,error_for_division_by_zero,Strict_Trans_Tables",
            "STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO",
        ),
    ] {
        assert_eq!(canonical_sql_mode(set), recorded, "{set}");
    }
}

/// [`catalog::TriggerDef`] as ElyraSQL 1.13.34 wrote it, without a mode.
#[derive(serde::Serialize)]
struct TriggerV1<'a> {
    name: &'a str,
    table: &'a str,
    before: bool,
    event: catalog::TrigEvent,
    body: &'a str,
}

/// [`catalog::ProcSource`] as ElyraSQL 1.13.34 wrote it, without a mode.
#[derive(serde::Serialize)]
struct ProcSourceV1<'a> {
    name: &'a str,
    definition: &'a str,
    created: i64,
}

/// A procedure or trigger stored by 1.13.34 or older has no recorded mode. It
/// runs under that version's default, which it always ran under -- a loose
/// GROUP BY in it keeps working after the upgrade -- and shows that mode.
#[tokio::test]
async fn one_stored_before_modes_were_recorded_keeps_the_old_default() {
    let (e, s) = engine().await;
    let body = "SELECT @@sql_mode AS inside; SELECT a, b FROM t GROUP BY a ORDER BY a;";
    for sql in [
        "CREATE TABLE u (a INT)".to_string(),
        format!("CREATE PROCEDURE p_old() BEGIN {body} END"),
        format!("CREATE PROCEDURE p_older() BEGIN {body} END"),
    ] {
        ok(&e, &s, &sql).await;
    }
    let trigger = TriggerV1 {
        name: "tr_old",
        table: "u",
        before: false,
        event: catalog::TrigEvent::Insert,
        body: "BEGIN INSERT INTO log SELECT @@sql_mode FROM t GROUP BY a ORDER BY b LIMIT 1; END",
    };
    let source = ProcSourceV1 {
        name: "p_old",
        definition: &format!("() BEGIN {body} END"),
        created: 1_700_000_000_000_000,
    };
    s.commit_write(
        vec![
            (
                catalog::trigger_key("u", "tr_old"),
                bincode::serialize(&trigger).unwrap(),
            ),
            (catalog::trigname_key("tr_old"), b"u".to_vec()),
            (
                catalog::procsrc_key("p_old"),
                bincode::serialize(&source).unwrap(),
            ),
        ],
        // Older still: a procedure from before its source was recorded.
        vec![catalog::procsrc_key("p_older")],
    )
    .await
    .unwrap();

    for procedure in ["p_old", "p_older"] {
        assert_eq!(
            ok(&e, &s, &format!("CALL {procedure}()")).await,
            [LEGACY, "1|10", "2|30"],
            "{procedure}"
        );
        assert_eq!(mode(&e, &s).await, DEFAULT);
    }
    ok(&e, &s, "INSERT INTO u VALUES (1)").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM log").await, [LEGACY]);
    assert_eq!(mode(&e, &s).await, DEFAULT);

    assert_eq!(
        ok(
            &e,
            &s,
            "SELECT ROUTINE_NAME, SQL_MODE FROM information_schema.ROUTINES ORDER BY 1"
        )
        .await,
        [format!("p_old|{LEGACY}"), format!("p_older|{LEGACY}")]
    );
    assert_eq!(
        ok(
            &e,
            &s,
            "SELECT TRIGGER_NAME, SQL_MODE FROM information_schema.TRIGGERS"
        )
        .await,
        [format!("tr_old|{LEGACY}")]
    );
    // The records written now still read in the older layout: a downgrade
    // keeps them, without their mode.
    let current = catalog::find_trigger(&s, "tr_old").await.unwrap().unwrap();
    let mut recorded = current.clone();
    recorded.sql_mode = Some(String::new());
    let bytes = bincode::serialize(&recorded).unwrap();
    #[derive(serde::Deserialize)]
    struct ReadV1 {
        name: String,
        _table: String,
        _before: bool,
        _event: catalog::TrigEvent,
        body: String,
    }
    let old: ReadV1 = bincode::deserialize(&bytes).unwrap();
    assert_eq!((old.name, old.body), (current.name, current.body));
}

/// A materialized view refreshes -- explicitly, or when read stale -- under
/// the sql_mode it was created with, whoever reads it; one stored by 1.13.34
/// or older, under that version's default. Its loose `GROUP BY` failed every
/// read and refresh from a default session after the upgrade. (MySQL has no
/// materialized views; the rows are the ones MySQL's loose `GROUP BY` gives.)
#[tokio::test]
async fn a_materialized_view_refreshes_under_the_mode_it_was_created_with() {
    let (e, s) = engine().await;
    ok(&e, &s, "SET sql_mode = ''").await;
    ok(
        &e,
        &s,
        "CREATE MATERIALIZED VIEW mv_loose AS SELECT a, b, COUNT(*) AS n FROM t GROUP BY a",
    )
    .await;
    ok(
        &e,
        &s,
        "CREATE MATERIALIZED VIEW mv_old AS SELECT a, b FROM t GROUP BY a",
    )
    .await;
    // As 1.13.34 stored it: no mode.
    s.commit_write(vec![], vec![catalog::matview_mode_key("mv_old")])
        .await
        .unwrap();
    ok(&e, &s, "SET sql_mode = DEFAULT").await;

    ok(&e, &s, "INSERT INTO t VALUES (3,40)").await;
    assert_eq!(
        ok(&e, &s, "SELECT * FROM mv_loose ORDER BY a").await,
        ["1|10|2", "2|30|1", "3|40|1"]
    );
    assert_eq!(
        ok(&e, &s, "SELECT * FROM mv_old ORDER BY a").await,
        ["1|10", "2|30", "3|40"]
    );
    ok(&e, &s, "REFRESH MATERIALIZED VIEW mv_loose").await;
    ok(&e, &s, "REFRESH MATERIALIZED VIEW mv_old").await;
    assert_eq!(mode(&e, &s).await, DEFAULT);

    // Created in a default session, it is checked as the query is.
    let err = run(
        &e,
        &s,
        "CREATE MATERIALIZED VIEW mv_new AS SELECT a, b FROM t GROUP BY a",
    )
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), NOT_GROUPED_B);
    ok(&e, &s, "DROP MATERIALIZED VIEW mv_loose").await;
    assert_eq!(
        s.get(catalog::matview_mode_key("mv_loose")).await.unwrap(),
        None
    );
}

/// The date and division modes switch with the rest: a routine or trigger
/// created without them (as under 1.13.34's default) runs without them from
/// a default session, and one created with them keeps them from a session
/// without -- with no 3135 warning for the switch. Measured on MySQL 8.4.3.
#[tokio::test]
async fn the_date_and_division_modes_switch_with_the_routine() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE d (dt DATE)",
        "CREATE TABLE d2 (dt DATE)",
        "CREATE TABLE logd (v INT)",
        "SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
        "CREATE PROCEDURE p_old() BEGIN SELECT 1/0 AS d, @@sql_mode AS m; END",
        "CREATE PROCEDURE p_ins() BEGIN INSERT INTO logd VALUES (1/0); END",
        "CREATE TRIGGER tr_d BEFORE INSERT ON d FOR EACH ROW SET NEW.dt = '0000-00-00'",
        "SET sql_mode = DEFAULT",
        "CREATE PROCEDURE p_new() BEGIN INSERT INTO logd VALUES (1/0); END",
        "CREATE TRIGGER tr_d3 BEFORE INSERT ON d2 FOR EACH ROW SET NEW.dt = '0000-00-00'",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "CALL p_old()").await, [format!("NULL|{LEGACY}")]);
    assert_eq!(ok(&e, &s, "SHOW WARNINGS").await, Vec::<String>::new());
    ok(&e, &s, "CALL p_ins()").await;
    assert_eq!(ok(&e, &s, "SHOW WARNINGS").await, Vec::<String>::new());
    assert_eq!(ok(&e, &s, "SELECT * FROM logd").await, ["NULL"]);
    assert_eq!(mode(&e, &s).await, DEFAULT);

    ok(&e, &s, "INSERT INTO d VALUES ('2024-01-01')").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM d").await, ["0000-00-00"]);
    let err = run(&e, &s, "INSERT INTO d VALUES ('0000-00-00')")
        .await
        .unwrap_err();
    assert_eq!(err.mysql_code(), 1292);

    ok(&e, &s, "SET sql_mode = ''").await;
    let err = run(&e, &s, "CALL p_new()").await.unwrap_err();
    assert_eq!(
        (err.mysql_code(), err.to_string()),
        (1365, "Division by 0".to_string())
    );
    let err = run(&e, &s, "INSERT INTO d2 VALUES ('2024-01-01')")
        .await
        .unwrap_err();
    assert_eq!(
        (err.mysql_code(), err.to_string()),
        (
            1292,
            "Incorrect date value: '0000-00-00' for column 'dt' at row 1".to_string()
        )
    );
    assert_eq!(mode(&e, &s).await, "");
    assert_eq!(ok(&e, &s, "SELECT COUNT(*) FROM d2").await, ["0"]);
}

//! The conditions MySQL raises converting a value: a string read as a
//! number or a date, a CAST, a comparison, STR_TO_DATE, and the zero date
//! under the default `sql_mode`. Every expected value and condition is one
//! MySQL 8.4.3 gave for the same statements.

use super::{Engine, Privilege, QueryResult};

async fn engine() -> (Engine, crate::Session) {
    let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let session = engine.session();
    (engine, session)
}

async fn run(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let results = e
        .execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"));
    for result in results {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(256).await.unwrap();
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
    out
}

/// `sql`'s rows and the conditions `SHOW WARNINGS` lists after it.
async fn answer(e: &Engine, s: &crate::Session, sql: &str) -> (Vec<String>, Vec<String>) {
    let rows = run(e, s, sql).await;
    (rows, run(e, s, "SHOW WARNINGS").await)
}

/// The error `sql` fails with, and the conditions listed after it.
async fn fails(e: &Engine, s: &crate::Session, sql: &str) -> (u16, String, Vec<String>) {
    let error = match e.execute(sql, Privilege::Admin, s).await {
        Err(error) => error,
        // A query fails as its rows are read.
        Ok(results) => {
            let mut failed = None;
            for result in results {
                if let QueryResult::Rows(mut stream) = result {
                    loop {
                        match stream.next_batch(256).await {
                            Ok(batch) if batch.is_empty() => break,
                            Ok(_) => {}
                            Err(error) => {
                                failed = Some(error);
                                break;
                            }
                        }
                    }
                }
            }
            failed.unwrap_or_else(|| panic!("expected an error: {sql}"))
        }
    };
    let shown = run(e, s, "SHOW WARNINGS").await;
    (error.mysql_code(), error.to_string(), shown)
}

fn w(code: u16, text: &str) -> String {
    format!("Warning {code} {text}")
}

fn truncated(kind: &str, value: &str) -> String {
    w(
        1292,
        &format!("Truncated incorrect {kind} value: '{value}'"),
    )
}

#[tokio::test]
async fn the_default_sql_mode_is_mysqls() {
    let (e, s) = engine().await;
    let mode = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,\
                ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";
    assert_eq!(run(&e, &s, "SELECT @@sql_mode").await, [mode]);
    assert_eq!(run(&e, &s, "SELECT @@GLOBAL.sql_mode").await, [mode]);
    // 1/0 is NULL with 1365 now, and a strict INSERT refuses it.
    assert_eq!(
        answer(&e, &s, "SELECT 1 / 0, 1 DIV 0, MOD(5, 0)").await,
        (
            vec!["NULL NULL NULL".to_string()],
            vec![w(1365, "Division by 0"); 3]
        )
    );
    run(&e, &s, "CREATE TABLE dz (a INT)").await;
    assert_eq!(fails(&e, &s, "INSERT INTO dz VALUES (1 / 0)").await.0, 1365);
    assert_eq!(
        fails(&e, &s, "INSERT INTO dz (a) VALUES (5 MOD 0)").await.0,
        1365
    );
    run(&e, &s, "INSERT INTO dz VALUES (12)").await;
    assert_eq!(fails(&e, &s, "UPDATE dz SET a = a / 0").await.0, 1365);
    assert_eq!(
        fails(&e, &s, "DELETE FROM dz WHERE a / 0 = 1").await.0,
        1365
    );
    assert_eq!(
        answer(&e, &s, "INSERT IGNORE INTO dz (a) VALUES (1 / 0)")
            .await
            .1,
        [w(1365, "Division by 0")]
    );
    // SET sql_mode = DEFAULT is the same list.
    run(&e, &s, "SET sql_mode = ''").await;
    run(&e, &s, "SET sql_mode = DEFAULT").await;
    assert_eq!(run(&e, &s, "SELECT @@sql_mode").await, [mode]);
}

#[tokio::test]
async fn a_strict_mode_without_the_three_date_modes_warns_3135() {
    let (e, s) = engine().await;
    let warning = w(
        3135,
        "'NO_ZERO_DATE', 'NO_ZERO_IN_DATE' and 'ERROR_FOR_DIVISION_BY_ZERO' sql modes should \
         be used with strict mode. They will be merged with strict mode in a future release.",
    );
    for mode in [
        "STRICT_TRANS_TABLES",
        "STRICT_ALL_TABLES,NO_ZERO_DATE",
        "NO_ZERO_DATE",
        "NO_ZERO_IN_DATE",
        "ERROR_FOR_DIVISION_BY_ZERO",
        "NO_ENGINE_SUBSTITUTION,NO_ZERO_DATE,NO_ZERO_IN_DATE,ERROR_FOR_DIVISION_BY_ZERO",
    ] {
        let sql = format!("SET sql_mode = '{mode}'");
        assert_eq!(
            answer(&e, &s, &sql).await.1,
            std::slice::from_ref(&warning),
            "{mode}"
        );
    }
    for mode in [
        "",
        "NO_ENGINE_SUBSTITUTION",
        "STRICT_ALL_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO",
        "TRADITIONAL",
    ] {
        let sql = format!("SET sql_mode = '{mode}'");
        assert!(answer(&e, &s, &sql).await.1.is_empty(), "{mode}");
    }
    // TRADITIONAL is listed as MySQL lists it.
    assert_eq!(
        run(&e, &s, "SELECT @@sql_mode").await,
        [
            "STRICT_TRANS_TABLES,STRICT_ALL_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,\
          ERROR_FOR_DIVISION_BY_ZERO,TRADITIONAL,NO_ENGINE_SUBSTITUTION"
        ]
    );
}

#[tokio::test]
async fn zero_dates_follow_no_zero_date_and_no_zero_in_date() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE z (id INT, d DATE, dt DATETIME)").await;
    // Strict, with both modes: refused, the row named.
    for (sql, text) in [
        (
            "INSERT INTO z VALUES (1, '0000-00-00', NULL)",
            "Incorrect date value: '0000-00-00' for column 'd' at row 1",
        ),
        (
            "INSERT INTO z VALUES (2, NULL, '0000-00-00 00:00:00')",
            "Incorrect datetime value: '0000-00-00 00:00:00' for column 'dt' at row 1",
        ),
        (
            "INSERT INTO z VALUES (3, '2024-00-10', NULL)",
            "Incorrect date value: '2024-00-10' for column 'd' at row 1",
        ),
        (
            "INSERT INTO z VALUES (4, 0, NULL)",
            "Incorrect date value: '0' for column 'd' at row 1",
        ),
    ] {
        let (code, message, _) = fails(&e, &s, sql).await;
        assert_eq!((code, message.as_str()), (1292, text), "{sql}");
    }
    // IGNORE: the zero date, with 1264 -- not 1265.
    let out_of_range = |c: &str| {
        w(
            1264,
            &format!("Out of range value for column '{c}' at row 1"),
        )
    };
    assert_eq!(
        answer(
            &e,
            &s,
            "INSERT IGNORE INTO z VALUES (10, '0000-00-00', '2024-01-00 01:02:03')"
        )
        .await
        .1,
        [out_of_range("d"), out_of_range("dt")]
    );
    // A day beyond its month is 1264 too; text that is no date 1265.
    assert_eq!(
        answer(
            &e,
            &s,
            "INSERT IGNORE INTO z VALUES (11, '2024-02-30', 'abc')"
        )
        .await
        .1,
        [
            out_of_range("d"),
            w(1265, "Data truncated for column 'dt' at row 1")
        ]
    );
    // Without NO_ZERO_DATE the zero date is stored as it is, in strict mode
    // too, without a warning.
    run(
        &e,
        &s,
        "SET sql_mode = 'STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,ERROR_FOR_DIVISION_BY_ZERO'",
    )
    .await;
    assert!(answer(
        &e,
        &s,
        "INSERT INTO z VALUES (20, '0000-00-00', '0000-00-00 00:00:00')"
    )
    .await
    .1
    .is_empty());
    run(&e, &s, "SET sql_mode = 'NO_ENGINE_SUBSTITUTION'").await;
    assert!(answer(&e, &s, "INSERT INTO z VALUES (21, 0, '0000-00-00')")
        .await
        .1
        .is_empty());
    assert_eq!(
        run(&e, &s, "SELECT d, dt FROM z WHERE id >= 20 ORDER BY id").await,
        [
            "0000-00-00 0000-00-00 00:00:00",
            "0000-00-00 0000-00-00 00:00:00"
        ]
    );
    // CAST and DATE give the zero date then.
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT CAST('0000-00-00' AS DATE), DATE('0000-00-00'), CAST(0 AS DATE), \
             CAST('0000-00-00 00:00:00' AS DATETIME), YEAR('0000-00-00')"
        )
        .await,
        (
            vec!["0000-00-00 0000-00-00 0000-00-00 0000-00-00 00:00:00 0".to_string()],
            vec![]
        )
    );
}

#[tokio::test]
async fn a_zero_date_default_is_1067_in_strict_mode() {
    let (e, s) = engine().await;
    let (code, message, shown) =
        fails(&e, &s, "CREATE TABLE y1 (d DATE DEFAULT '0000-00-00')").await;
    assert_eq!(
        (code, message.as_str()),
        (1067, "Invalid default value for 'd'")
    );
    assert_eq!(
        shown,
        [
            "Error 1292 Incorrect date value: '0000-00-00' for column 'd' at row 1",
            "Error 1067 Invalid default value for 'd'"
        ]
    );
    for sql in [
        "CREATE TABLE y2 (d DATE DEFAULT '2024-00-01')",
        "CREATE TABLE y3 (d DATE DEFAULT 'garbage')",
        "CREATE TABLE y4 (d DATETIME DEFAULT 0)",
        "CREATE TABLE y5 (d TIMESTAMP DEFAULT '0000-00-00 00:00:00')",
    ] {
        assert_eq!(fails(&e, &s, sql).await.0, 1067, "{sql}");
    }
    run(&e, &s, "CREATE TABLE y6 (a INT)").await;
    assert_eq!(
        fails(
            &e,
            &s,
            "ALTER TABLE y6 ADD COLUMN d DATE DEFAULT '0000-00-00'"
        )
        .await
        .0,
        1067
    );
    // Without strict mode it is the warning a stored value raises.
    run(&e, &s, "SET sql_mode = 'NO_ZERO_DATE,NO_ZERO_IN_DATE'").await;
    assert_eq!(
        answer(&e, &s, "CREATE TABLE y7 (d DATE DEFAULT '0000-00-00')")
            .await
            .1,
        [w(1264, "Out of range value for column 'd' at row 1")]
    );
    // And a strict mode without NO_ZERO_DATE takes it.
    run(&e, &s, "SET sql_mode = 'STRICT_TRANS_TABLES'").await;
    run(&e, &s, "CREATE TABLE y8 (d DATE DEFAULT '0000-00-00')").await;
}

#[tokio::test]
async fn cast_to_an_integer_warns_as_my_strtoll10_reads() {
    let (e, s) = engine().await;
    let integer = |v: &str| truncated("INTEGER", v);
    for (sql, value, shown) in [
        (
            "SELECT CAST('12abc' AS SIGNED)",
            "12",
            vec![integer("12abc")],
        ),
        ("SELECT CAST('abc' AS SIGNED)", "0", vec![integer("abc")]),
        ("SELECT CAST('' AS SIGNED)", "0", vec![integer("")]),
        ("SELECT CAST(' 12 ' AS SIGNED)", "12", vec![]),
        ("SELECT CAST('+5' AS SIGNED)", "5", vec![]),
        ("SELECT CAST('12.5' AS SIGNED)", "12", vec![integer("12.5")]),
        ("SELECT CAST('1e3' AS SIGNED)", "1", vec![integer("1e3")]),
        ("SELECT CAST('0x10' AS SIGNED)", "0", vec![integer("0x10")]),
        ("SELECT CAST('1 2' AS SIGNED)", "1", vec![integer("1 2")]),
        (
            "SELECT CAST('99999999999999999999' AS SIGNED)",
            "-1",
            vec![integer("99999999999999999999")],
        ),
        (
            "SELECT CAST('-9223372036854775809' AS SIGNED)",
            "-9223372036854775808",
            vec![integer("-9223372036854775809")],
        ),
        (
            "SELECT CAST('9223372036854775808' AS SIGNED)",
            "-9223372036854775808",
            vec![w(
                1105,
                "Cast to signed converted positive out-of-range integer to its negative complement",
            )],
        ),
        (
            "SELECT CAST('-12' AS UNSIGNED)",
            "18446744073709551604",
            vec![w(
                1105,
                "Cast to unsigned converted negative integer to its positive complement",
            )],
        ),
        (
            "SELECT CAST('-12abc' AS UNSIGNED)",
            "18446744073709551604",
            vec![
                integer("-12abc"),
                w(
                    1105,
                    "Cast to unsigned converted negative integer to its positive complement",
                ),
            ],
        ),
        (
            "SELECT CAST('18446744073709551616' AS UNSIGNED)",
            "18446744073709551615",
            vec![integer("18446744073709551616")],
        ),
        ("SELECT CONVERT('7z', UNSIGNED)", "7", vec![integer("7z")]),
        (
            "SELECT CAST('2024-01-15' AS SIGNED)",
            "2024",
            vec![integer("2024-01-15")],
        ),
        (
            "SELECT CAST(-5 AS UNSIGNED)",
            "18446744073709551611",
            vec![],
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], shown),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn cast_to_decimal_and_double_reads_and_clamps_as_mysql() {
    let (e, s) = engine().await;
    let decimal = |v: &str| truncated("DECIMAL", v);
    let range = |sql: &str| {
        w(
            1264,
            &format!("Out of range value for column '{}' at row 1", &sql[7..]),
        )
    };
    for (sql, value, shown) in [
        (
            "SELECT CAST('12abc' AS DECIMAL(10,2))",
            "12.00",
            vec![decimal("12abc")],
        ),
        (
            "SELECT CAST('abc' AS DECIMAL(10,2))",
            "0.00",
            vec![decimal("abc")],
        ),
        ("SELECT CAST('' AS DECIMAL(5,2))", "0.00", vec![decimal("")]),
        ("SELECT CAST('1.005' AS DECIMAL(5,2))", "1.01", vec![]),
        ("SELECT CAST('1e2' AS DECIMAL(5,2))", "100.00", vec![]),
        (
            "SELECT CAST('1e' AS DECIMAL(5,2))",
            "1.00",
            vec![decimal("1e")],
        ),
        (
            "SELECT CAST('12.5.6' AS DECIMAL(5,2))",
            "12.50",
            vec![decimal("12.5.6")],
        ),
        ("SELECT CAST(' 12 ' AS DECIMAL(5,2))", "12.00", vec![]),
        ("SELECT CAST('abc' AS DECIMAL)", "0", vec![decimal("abc")]),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], shown),
            "{sql}"
        );
    }
    for (sql, value) in [
        ("SELECT CAST('1e9' AS DECIMAL(5,2))", "999.99"),
        ("SELECT CAST('-1e9' AS DECIMAL(5,2))", "-999.99"),
        ("SELECT CAST(1000 AS DECIMAL(5,2))", "999.99"),
        ("SELECT CAST(-1000.5 AS DECIMAL(5,2))", "-999.99"),
        ("SELECT CAST(123.456 AS DECIMAL(4,2))", "99.99"),
        ("SELECT CAST(9.96 AS DECIMAL(2,1))", "9.9"),
        ("SELECT CAST('123456789012' AS DECIMAL)", "9999999999"),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], vec![range(sql)]),
            "{sql}"
        );
    }
    let double = |v: &str| truncated("DOUBLE", v);
    assert_eq!(
        answer(&e, &s, "SELECT CAST('12abc' AS DOUBLE)").await,
        (vec!["12".to_string()], vec![double("12abc")])
    );
    assert_eq!(
        answer(&e, &s, "SELECT CAST('abc' AS FLOAT), CAST('' AS DOUBLE)").await,
        (vec!["0 0".to_string()], vec![double("abc")])
    );
}

#[tokio::test]
async fn a_string_compared_with_a_number_is_read_as_a_double() {
    let (e, s) = engine().await;
    let double = |v: &str| truncated("DOUBLE", v);
    for (sql, value, shown) in [
        ("SELECT '12abc' = 12", "1", vec![double("12abc")]),
        ("SELECT 'abc' = 0", "1", vec![double("abc")]),
        (
            "SELECT 1 = '1e', 1 = '-'",
            "1 0",
            vec![double("1e"), double("-")],
        ),
        ("SELECT 1 = '1.0', 1 = ' 1 '", "1 1", vec![]),
        ("SELECT '1x' = '1'", "0", vec![]),
        ("SELECT 1 IN ('1x', 2)", "1", vec![double("1x")]),
        (
            "SELECT 5 IN ('a', 'b')",
            "0",
            vec![double("a"), double("b")],
        ),
        ("SELECT 'a' BETWEEN 0 AND 1", "1", vec![double("a")]),
        (
            "SELECT 5 BETWEEN '1x' AND '9y'",
            "1",
            vec![double("1x"), double("9y")],
        ),
        (
            "SELECT CASE '1x' WHEN 1 THEN 'y' ELSE 'n' END",
            "y",
            vec![double("1x")],
        ),
        ("SELECT IF('1x', 'y', 'n')", "y", vec![double("1x")]),
        ("SELECT NOT 'abc'", "1", vec![double("abc")]),
        ("SELECT -'5x'", "-5", vec![double("5x")]),
        ("SELECT ABS('-3q')", "3", vec![double("-3q")]),
        (
            "SELECT CEIL('2.5x'), SQRT('4x'), POW('2x', 2)",
            "3 2 4",
            vec![double("2.5x"), double("4x"), double("2x")],
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], shown),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn a_constant_compared_with_a_column_is_read_once() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, s VARCHAR(10))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO t VALUES (1, 1, 'a'), (2, 2, '1x'), (3, 3, '2')",
    )
    .await;
    let double = |v: &str| truncated("DOUBLE", v);
    for (sql, rows, shown) in [
        (
            "SELECT id FROM t WHERE a = '1x'",
            vec!["1"],
            vec![double("1x")],
        ),
        (
            "SELECT id FROM t WHERE a = 'abc'",
            vec![],
            vec![double("abc")],
        ),
        (
            "SELECT id FROM t WHERE a IN ('1x', '3') ORDER BY id",
            vec!["1", "3"],
            vec![double("1x")],
        ),
        ("SELECT id FROM t WHERE a = '2.0'", vec!["2"], vec![]),
        // A string column is read for each row.
        (
            "SELECT id FROM t WHERE s = 1",
            vec!["2"],
            vec![double("a"), double("1x")],
        ),
        (
            "SELECT id, CAST(s AS SIGNED) FROM t ORDER BY id",
            vec!["1 0", "2 1", "3 2"],
            vec![truncated("INTEGER", "a"), truncated("INTEGER", "1x")],
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (rows.into_iter().map(String::from).collect(), shown),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn strict_writes_fail_on_a_conversion_warning() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE w (a INT, s VARCHAR(10), d DATE, n DECIMAL(5,2))",
    )
    .await;
    run(&e, &s, "INSERT INTO w VALUES (1, 'x', NULL, NULL)").await;
    for (sql, code, text) in [
        (
            "INSERT INTO w (a) VALUES (CAST('12abc' AS SIGNED))",
            1292,
            "Truncated incorrect INTEGER value: '12abc'",
        ),
        (
            "INSERT INTO w (a) VALUES ('1x' + 0)",
            1292,
            "Truncated incorrect DOUBLE value: '1x'",
        ),
        (
            "INSERT INTO w (n) VALUES (CAST('1x' AS DECIMAL(5,2)))",
            1292,
            "Truncated incorrect DECIMAL value: '1x'",
        ),
        (
            "INSERT INTO w (a) SELECT a FROM w WHERE s = 1",
            1292,
            "Truncated incorrect DOUBLE value: 'x'",
        ),
        (
            "INSERT INTO w (d) VALUES (DATE('garbage'))",
            1292,
            "Incorrect datetime value: 'garbage'",
        ),
        (
            "INSERT INTO w (d) VALUES (STR_TO_DATE('garbage', '%Y'))",
            1411,
            "Incorrect datetime value: 'garbage' for function str_to_date",
        ),
        (
            "UPDATE w SET a = 1 WHERE CAST(s AS SIGNED) = 7",
            1292,
            "Truncated incorrect INTEGER value: 'x'",
        ),
        (
            "DELETE FROM w WHERE s = 7",
            1292,
            "Truncated incorrect DOUBLE value: 'x'",
        ),
        (
            "UPDATE w SET a = s + 0",
            1292,
            "Truncated incorrect DOUBLE value: 'x'",
        ),
        (
            "CREATE TABLE w2 AS SELECT CAST('3x' AS SIGNED) AS c",
            1292,
            "Truncated incorrect INTEGER value: '3x'",
        ),
    ] {
        let (got, message, _) = fails(&e, &s, sql).await;
        assert_eq!((got, message.as_str()), (code, text), "{sql}");
    }
    // A 1105 stays a warning.
    assert_eq!(
        answer(
            &e,
            &s,
            "INSERT INTO w (a) VALUES (CAST('-1' AS UNSIGNED) > 0)"
        )
        .await
        .1,
        [w(
            1105,
            "Cast to unsigned converted negative integer to its positive complement"
        )]
    );
    // IGNORE, and no strict mode, keep the warning.
    assert_eq!(
        answer(
            &e,
            &s,
            "INSERT IGNORE INTO w (a) VALUES (CAST('12abc' AS SIGNED))"
        )
        .await
        .1,
        [truncated("INTEGER", "12abc")]
    );
    run(&e, &s, "SET sql_mode = 'NO_ENGINE_SUBSTITUTION'").await;
    assert_eq!(
        answer(&e, &s, "DELETE FROM w WHERE s = 7").await.1,
        [truncated("DOUBLE", "x")]
    );
}

#[tokio::test]
async fn strings_read_as_dates_warn_1292() {
    let (e, s) = engine().await;
    let incorrect = |v: &str| w(1292, &format!("Incorrect datetime value: '{v}'"));
    let time = |v: &str| truncated("time", v);
    for (sql, value, shown) in [
        (
            "SELECT CAST('2024-13-01' AS DATE)",
            "NULL",
            vec![incorrect("2024-13-01")],
        ),
        (
            "SELECT CAST('2024-02-30' AS DATE)",
            "NULL",
            vec![incorrect("2024-02-30")],
        ),
        (
            "SELECT CAST('garbage' AS DATE)",
            "NULL",
            vec![incorrect("garbage")],
        ),
        ("SELECT CAST('' AS DATE)", "NULL", vec![incorrect("")]),
        (
            "SELECT CAST('0000-00-00' AS DATE)",
            "NULL",
            vec![incorrect("0000-00-00")],
        ),
        (
            "SELECT CAST('2024-00-10' AS DATE)",
            "NULL",
            vec![incorrect("2024-00-10")],
        ),
        (
            "SELECT CAST(20241301 AS DATE)",
            "NULL",
            vec![incorrect("20241301")],
        ),
        (
            "SELECT CAST('2024-01-01 25:00:00' AS DATETIME)",
            "NULL",
            vec![incorrect("2024-01-01 25:00:00")],
        ),
        (
            "SELECT CAST('2024-01-01x' AS DATE)",
            "2024-01-01",
            vec![truncated("date", "2024-01-01x")],
        ),
        (
            "SELECT CAST('2024-01-01 10:00:00x' AS DATETIME)",
            "2024-01-01 10:00:00",
            vec![truncated("datetime", "2024-01-01 10:00:00x")],
        ),
        (
            "SELECT CAST('25:61:00' AS TIME)",
            "NULL",
            vec![time("25:61:00")],
        ),
        (
            "SELECT CAST('10:00x' AS TIME)",
            "10:00:00",
            vec![time("10:00x")],
        ),
        ("SELECT TIME('garbage')", "NULL", vec![time("garbage")]),
        ("SELECT HOUR('99:99:99')", "NULL", vec![time("99:99:99")]),
        (
            "SELECT DATE('2024-13-01')",
            "NULL",
            vec![incorrect("2024-13-01")],
        ),
        (
            "SELECT DATE('10:30:00')",
            "NULL",
            vec![incorrect("10:30:00")],
        ),
        ("SELECT YEAR('garbage')", "NULL", vec![incorrect("garbage")]),
        (
            "SELECT YEAR('2024-01-01x')",
            "2024",
            vec![truncated("date", "2024-01-01x")],
        ),
        (
            "SELECT DAYOFWEEK('2024-02-30')",
            "NULL",
            vec![incorrect("2024-02-30")],
        ),
        (
            "SELECT TIMESTAMP('2024-13-01')",
            "NULL",
            vec![incorrect("2024-13-01")],
        ),
        (
            "SELECT DATEDIFF('x', 'y')",
            "NULL",
            vec![incorrect("x"), incorrect("y")],
        ),
        (
            "SELECT DATE_ADD('garbage', INTERVAL 1 DAY)",
            "NULL",
            vec![incorrect("garbage")],
        ),
        (
            "SELECT DATE_ADD('2024-01-01x', INTERVAL 1 DAY)",
            "2024-01-02",
            vec![truncated("date", "2024-01-01x")],
        ),
        (
            "SELECT TO_DAYS('2024-13-01')",
            "NULL",
            vec![incorrect("2024-13-01")],
        ),
        (
            "SELECT DATE_FORMAT('garbage', '%Y')",
            "NULL",
            vec![incorrect("garbage")],
        ),
        (
            "SELECT TIMESTAMPDIFF(DAY, 'x', '2024-01-01')",
            "NULL",
            vec![incorrect("x")],
        ),
        // YEAR, MONTH and DAY read a zero part without a warning.
        (
            "SELECT YEAR(0), YEAR(20240000), MONTH('2024-00-15'), DAY('2024-00-15')",
            "0 2024 0 15",
            vec![],
        ),
        (
            "SELECT QUARTER('0000-00-00')",
            "NULL",
            vec![incorrect("0000-00-00")],
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], shown),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn str_to_date_reads_its_format_as_mysql_does() {
    let (e, s) = engine().await;
    let incorrect = |v: &str| {
        w(
            1411,
            &format!("Incorrect datetime value: '{v}' for function str_to_date"),
        )
    };
    for (sql, value, shown) in [
        (
            "SELECT STR_TO_DATE('garbage', '%Y-%m-%d')",
            "NULL",
            vec![incorrect("garbage")],
        ),
        (
            "SELECT STR_TO_DATE('2024-13-01', '%Y-%m-%d')",
            "NULL",
            vec![incorrect("2024-13-01")],
        ),
        (
            "SELECT STR_TO_DATE('2024-02-30', '%Y-%m-%d')",
            "NULL",
            vec![incorrect("2024-02-30")],
        ),
        (
            "SELECT STR_TO_DATE('0000-00-00', '%Y-%m-%d')",
            "NULL",
            vec![incorrect("0000-00-00")],
        ),
        (
            "SELECT STR_TO_DATE('2024', '%Y')",
            "NULL",
            vec![incorrect("2024")],
        ),
        (
            "SELECT STR_TO_DATE('2024/01/15', '%Y-%m-%d')",
            "NULL",
            vec![incorrect("2024/01/15")],
        ),
        (
            "SELECT STR_TO_DATE('25:00', '%H:%i')",
            "NULL",
            vec![incorrect("25:00")],
        ),
        (
            "SELECT STR_TO_DATE('13:00 PM', '%h:%i %p')",
            "NULL",
            vec![incorrect("13:00 PM")],
        ),
        (
            "SELECT STR_TO_DATE('2024-01-15', '%Y-%m-%q')",
            "NULL",
            vec![incorrect("2024-01-15")],
        ),
        (
            "SELECT STR_TO_DATE('2024-01-15', '')",
            "NULL",
            vec![incorrect("2024-01-15")],
        ),
        ("SELECT STR_TO_DATE('', '%Y')", "NULL", vec![incorrect("")]),
        (
            "SELECT STR_TO_DATE('2024-01-01x', '%Y-%m-%d')",
            "2024-01-01",
            vec![truncated("date", "2024-01-01x")],
        ),
        (
            "SELECT STR_TO_DATE('2024-01-01 10:00', '%Y-%m-%d')",
            "2024-01-01",
            vec![truncated("date", "2024-01-01 10:00")],
        ),
        ("SELECT STR_TO_DATE('10:30', '%H:%i')", "10:30:00", vec![]),
        ("SELECT STR_TO_DATE('10', '%i')", "00:10:00", vec![]),
        (
            "SELECT STR_TO_DATE('10:30:15 PM', '%r')",
            "22:30:15",
            vec![],
        ),
        ("SELECT STR_TO_DATE('22:30:15', '%T')", "22:30:15", vec![]),
        ("SELECT STR_TO_DATE('12 AM', '%h %p')", "00:00:00", vec![]),
        (
            "SELECT STR_TO_DATE('20240115', '%Y%m%d')",
            "2024-01-15",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('2024-1-5', '%Y-%m-%d')",
            "2024-01-05",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('2024 032', '%Y %j')",
            "2024-02-01",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('Jan 5 2024', '%b %e %Y')",
            "2024-01-05",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('January 5, 2024', '%M %e, %Y')",
            "2024-01-05",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('Monday 2024-01-15', '%W %Y-%m-%d')",
            "2024-01-15",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('2024 - 01 - 15', '%Y - %m - %d')",
            "2024-01-15",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('  2024-01-15', '%Y-%m-%d')",
            "2024-01-15",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('15.01.24', '%d.%m.%y')",
            "2024-01-15",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('2024-01-15T10:00', '%Y-%m-%dT%H:%i')",
            "2024-01-15 10:00:00",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('2024-01-15', '%Y-%m-%d %H')",
            "2024-01-15 00:00:00",
            vec![],
        ),
        (
            "SELECT STR_TO_DATE('2024-01-15 10:30:00.123', '%Y-%m-%d %H:%i:%s.%f')",
            "2024-01-15 10:30:00.123000",
            vec![],
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], shown),
            "{sql}"
        );
    }
    // Without NO_ZERO_DATE, the zero date is itself.
    run(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(
        answer(&e, &s, "SELECT STR_TO_DATE('0000-00-00', '%Y-%m-%d')").await,
        (vec!["0000-00-00".to_string()], vec![])
    );
}

#[tokio::test]
async fn a_date_compared_with_a_string_that_is_no_date_is_1525() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE dd (id INT, d DATE, dt DATETIME, s VARCHAR(20))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO dd VALUES (1, '2024-01-01', '2024-01-01 10:00:00', 'garbage'), \
         (2, '2024-01-02', '2024-01-02 10:00:00', '2024-01-02')",
    )
    .await;
    for (sql, text, shown) in [
        (
            "SELECT id FROM dd WHERE d = 'garbage'",
            "Incorrect DATE value: 'garbage'",
            "Warning 1292 Incorrect date value: 'garbage' for column 'd' at row 1",
        ),
        (
            "SELECT COUNT(*) FROM dd WHERE d = 'garbage'",
            "Incorrect DATE value: 'garbage'",
            "Warning 1292 Incorrect date value: 'garbage' for column 'd' at row 1",
        ),
        (
            "SELECT id FROM dd WHERE 'garbage' = d",
            "Incorrect DATE value: 'garbage'",
            "Warning 1292 Incorrect date value: 'garbage' for column 'd' at row 1",
        ),
        (
            "SELECT id FROM dd WHERE d IN ('garbage')",
            "Incorrect DATE value: 'garbage'",
            "Warning 1292 Incorrect date value: 'garbage' for column 'd' at row 1",
        ),
        (
            "SELECT id FROM dd WHERE d = '2024-02-30'",
            "Incorrect DATE value: '2024-02-30'",
            "Warning 1292 Incorrect date value: '2024-02-30' for column 'd' at row 1",
        ),
        (
            "SELECT id FROM dd WHERE d = '0000-00-00'",
            "Incorrect DATE value: '0000-00-00'",
            "Warning 1292 Incorrect date value: '0000-00-00' for column 'd' at row 1",
        ),
        (
            "SELECT id FROM dd WHERE dt > '2024-13-01'",
            "Incorrect DATETIME value: '2024-13-01'",
            "Warning 1292 Incorrect datetime value: '2024-13-01' for column 'dt' at row 1",
        ),
        (
            "SELECT DATE('2024-01-01') = 'garbage'",
            "Incorrect DATE value: 'garbage'",
            "Warning 1292 Truncated incorrect date value: 'garbage'",
        ),
    ] {
        let (code, message, conditions) = fails(&e, &s, sql).await;
        assert_eq!((code, message.as_str()), (1525, text), "{sql}");
        // An error a query's rows raise the server adds as it sends it.
        let warnings: Vec<_> = conditions
            .iter()
            .filter(|c| c.starts_with("Warning"))
            .collect();
        assert_eq!(warnings, [shown], "{sql}");
    }
    // Text after a date is read as the date, with one warning.
    assert_eq!(
        answer(&e, &s, "SELECT id FROM dd WHERE d = '2024-01-01x'").await,
        (
            vec!["1".to_string()],
            vec![w(
                1292,
                "Incorrect date value: '2024-01-01x' for column 'd' at row 1"
            )]
        )
    );
    // A string column is read for each row.
    assert_eq!(
        answer(&e, &s, "SELECT id FROM dd WHERE d = s").await,
        (
            vec!["2".to_string()],
            vec![w(1292, "Incorrect datetime value: 'garbage'")]
        )
    );
    // Read once, however the rows are read.
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT id FROM dd WHERE d = '2024-01-01x' ORDER BY id"
        )
        .await,
        (
            vec!["1".to_string()],
            vec![w(
                1292,
                "Incorrect date value: '2024-01-01x' for column 'd' at row 1"
            )]
        )
    );
    // A number that is no date warns, and is compared as it is; 0 does not.
    for (sql, rows, shown) in [
        (
            "SELECT id FROM dd WHERE d = 20241301",
            vec![],
            vec!["Incorrect date value: '20241301' for column 'd' at row 1"],
        ),
        (
            "SELECT id FROM dd WHERE d = 20240100",
            vec![],
            vec!["Incorrect date value: '20240100' for column 'd' at row 1"],
        ),
        (
            "SELECT id FROM dd WHERE dt = 20241301",
            vec![],
            vec!["Incorrect datetime value: '20241301' for column 'dt' at row 1"],
        ),
        (
            "SELECT id FROM dd WHERE d = 2024.5",
            vec![],
            vec!["Incorrect date value: '2024.5' for column 'd' at row 1"],
        ),
        (
            "SELECT id FROM dd WHERE d < 99999999 ORDER BY id",
            vec!["1", "2"],
            vec!["Incorrect date value: '99999999' for column 'd' at row 1"],
        ),
        ("SELECT id FROM dd WHERE d = 20240102", vec!["2"], vec![]),
        ("SELECT id FROM dd WHERE d = 0", vec![], vec![]),
        ("SELECT id FROM dd WHERE d = 123", vec![], vec![]),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (
                rows.into_iter().map(String::from).collect(),
                shown.into_iter().map(|t| w(1292, t)).collect()
            ),
            "{sql}"
        );
    }
    // In a strict write the warning is the error.
    assert_eq!(
        fails(&e, &s, "DELETE FROM dd WHERE d = '2024-01-01x'")
            .await
            .0,
        1292
    );
}

#[tokio::test]
async fn a_comparison_stops_at_a_null_operand_as_mysqls_does() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE nn (id INT, a INT, d DATE, n DECIMAL(10,2), s VARCHAR(10))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO nn VALUES (1, NULL, NULL, NULL, NULL), (2, NULL, NULL, NULL, NULL)",
    )
    .await;
    // The other operand is not read: no warning, and a strict UPDATE runs.
    for sql in [
        "UPDATE nn SET id = 5 WHERE d = DATE('garbage')",
        "UPDATE nn SET id = 5 WHERE DATE('garbage') = d",
        "UPDATE nn SET id = 5 WHERE d IN (DATE('garbage'))",
        "UPDATE nn SET id = 5 WHERE a = '1x' + 0",
        "UPDATE nn SET id = 5 WHERE a BETWEEN '1x' AND 2",
        "UPDATE nn SET id = 5 WHERE a < CAST('1x' AS SIGNED)",
        "UPDATE nn SET id = 5 WHERE a = 1 / 0",
        "DELETE FROM nn WHERE d = DATE('garbage')",
    ] {
        assert!(answer(&e, &s, sql).await.1.is_empty(), "{sql}");
    }
    for sql in [
        "SELECT id FROM nn WHERE d = DATE('garbage')",
        "SELECT id FROM nn WHERE DATE('garbage') = d",
        "SELECT id FROM nn WHERE a = '1x' + 0",
    ] {
        assert_eq!(answer(&e, &s, sql).await, (vec![], vec![]), "{sql}");
    }
    // `<=>` reads both; a constant on the left of a number is read first.
    let (code, message, _) =
        fails(&e, &s, "UPDATE nn SET id = 5 WHERE d <=> DATE('garbage')").await;
    assert_eq!(
        (code, message.as_str()),
        (1292, "Incorrect datetime value: 'garbage'")
    );
    let (code, message, _) = fails(&e, &s, "UPDATE nn SET id = 5 WHERE '1x' + 0 = a").await;
    assert_eq!(
        (code, message.as_str()),
        (1292, "Truncated incorrect DOUBLE value: '1x'")
    );
    assert_eq!(
        run(&e, &s, "SELECT COUNT(*) FROM nn WHERE id = 5").await,
        ["0"]
    );
}

#[tokio::test]
async fn coalesce_and_ifnull_give_a_string_read_as_a_number_quietly() {
    let (e, s) = engine().await;
    for (sql, value) in [
        (
            "SELECT COALESCE('1x') + 1, IFNULL('1x', 0) + 1, GREATEST('1x', '0') + 1, \
             LEAST('1x', '2') + 1, COALESCE('1x', 2) + 1",
            "2 2 2 2 2",
        ),
        (
            "SELECT COALESCE(NULL, '2x') * 2, IFNULL(NULL, '3x') - 1, COALESCE('1x') = 1",
            "4 2 1",
        ),
        (
            "SELECT COALESCE('abc') * 1, COALESCE('') + 0, IFNULL(NULL, 'q') + 0",
            "0 0 0",
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], vec![]),
            "{sql}"
        );
    }
    // CONCAT and IF warn, and a CAST of COALESCE does.
    assert_eq!(
        answer(&e, &s, "SELECT CONCAT('1x') + 1, IF(0, 1, '1x') + 1").await,
        (
            vec!["2 2".to_string()],
            vec![truncated("DOUBLE", "1x"), truncated("DOUBLE", "1x")]
        )
    );
    assert_eq!(
        answer(&e, &s, "SELECT CAST(COALESCE('1x') AS SIGNED)").await,
        (vec!["1".to_string()], vec![truncated("INTEGER", "1x")])
    );
    // So a strict write takes it.
    run(&e, &s, "CREATE TABLE cw (id INT, n DECIMAL(10,2))").await;
    run(&e, &s, "INSERT INTO cw VALUES (1, 1.5)").await;
    assert!(
        answer(&e, &s, "UPDATE cw SET n = COALESCE('1x') + 1 WHERE id = 1")
            .await
            .1
            .is_empty()
    );
    assert!(answer(
        &e,
        &s,
        "INSERT INTO cw (id, n) VALUES (2, IFNULL('1x', 0) + 1)"
    )
    .await
    .1
    .is_empty());
    assert_eq!(
        run(&e, &s, "SELECT id, n FROM cw ORDER BY id").await,
        ["1 2.00", "2 2.00"]
    );
    assert_eq!(
        fails(&e, &s, "UPDATE cw SET n = CONCAT('3', 'x') + 1")
            .await
            .0,
        1292
    );
}

#[tokio::test]
async fn a_zero_date_default_is_written_without_naming_the_column() {
    let (e, s) = engine().await;
    run(&e, &s, "SET sql_mode = 'STRICT_TRANS_TABLES'").await;
    run(
        &e,
        &s,
        "CREATE TABLE sz0 (id INT, d DATE DEFAULT '0000-00-00', \
         dt DATETIME DEFAULT '0000-00-00 00:00:00')",
    )
    .await;
    run(&e, &s, "SET sql_mode = DEFAULT").await;
    for sql in [
        "INSERT INTO sz0 VALUES ()",
        "INSERT INTO sz0 (id) VALUES (2)",
        "INSERT INTO sz0 SET id = 3",
        "INSERT INTO sz0 (id) SELECT 4",
    ] {
        assert!(answer(&e, &s, sql).await.1.is_empty(), "{sql}");
    }
    assert_eq!(
        run(&e, &s, "SELECT id, d, dt FROM sz0 ORDER BY id").await,
        [
            "NULL 0000-00-00 0000-00-00 00:00:00",
            "2 0000-00-00 0000-00-00 00:00:00",
            "3 0000-00-00 0000-00-00 00:00:00",
            "4 0000-00-00 0000-00-00 00:00:00",
        ]
    );
    // Written out, it is refused.
    let (code, message, _) =
        fails(&e, &s, "INSERT INTO sz0 (id, d) VALUES (5, '0000-00-00')").await;
    assert_eq!(
        (code, message.as_str()),
        (
            1292,
            "Incorrect date value: '0000-00-00' for column 'd' at row 1"
        )
    );
}

#[tokio::test]
async fn true_and_false_are_written_to_decimal_and_double_columns() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE nb (n DECIMAL(10,2), f DOUBLE, a INT)").await;
    run(&e, &s, "INSERT INTO nb VALUES (1 > 0, 1 > 0, 1 > 0)").await;
    assert_eq!(run(&e, &s, "SELECT n, f, a FROM nb").await, ["1.00 1 1"]);
    run(&e, &s, "UPDATE nb SET n = TRUE, f = FALSE").await;
    assert_eq!(run(&e, &s, "SELECT n, f, a FROM nb").await, ["1.00 0 1"]);
}

#[tokio::test]
async fn an_ordered_limit_walk_reads_the_sessions_sql_mode() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE r1 (id INT PRIMARY KEY, d DATE, k INT, KEY(k))",
    )
    .await;
    run(&e, &s, "SET sql_mode = ''").await;
    run(
        &e,
        &s,
        "INSERT INTO r1 VALUES (1, '0000-00-00', 1), (2, '2024-01-01', 2)",
    )
    .await;
    for sql in [
        "SELECT * FROM r1 WHERE d = '0000-00-00'",
        "SELECT * FROM r1 WHERE d = '0000-00-00' ORDER BY id DESC LIMIT 1",
        "SELECT * FROM r1 WHERE d = '0000-00-00' ORDER BY k LIMIT 1",
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec!["1 0000-00-00 1".to_string()], vec![]),
            "{sql}"
        );
    }
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT * FROM r1 WHERE d = '2024-01-01x' ORDER BY id DESC LIMIT 1"
        )
        .await,
        (
            vec!["2 2024-01-01 2".to_string()],
            vec![w(
                1292,
                "Incorrect date value: '2024-01-01x' for column 'd' at row 1"
            )]
        )
    );
}

#[tokio::test]
async fn each_run_of_a_procedures_statement_reads_its_constants_afresh() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE t2 (id INT, a INT, x INT)").await;
    run(&e, &s, "INSERT INTO t2 VALUES (1, 1, 0), (2, 2, 0)").await;
    run(&e, &s, "CREATE TABLE t2log (n INT)").await;
    run(
        &e,
        &s,
        "CREATE PROCEDURE p2() BEGIN DECLARE i INT DEFAULT 0; \
         DECLARE CONTINUE HANDLER FOR SQLEXCEPTION INSERT INTO t2log VALUES (i); \
         WHILE i < 3 DO SET i = i + 1; UPDATE t2 SET x = 1 WHERE a = '1x'; END WHILE; END",
    )
    .await;
    run(&e, &s, "CALL p2()").await;
    // Every run of the UPDATE fails, as in MySQL.
    assert_eq!(
        run(&e, &s, "SELECT n FROM t2log ORDER BY n").await,
        ["1", "2", "3"]
    );
    assert_eq!(
        run(&e, &s, "SELECT id, x FROM t2 ORDER BY id").await,
        ["1 0", "2 0"]
    );
}

#[tokio::test]
async fn an_enum_or_set_meets_a_number_by_its_index() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE r3 (id INT, e ENUM('a','b'), st SET('x','y'))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO r3 VALUES (1, 'a', 'x'), (2, 'b', 'x,y')",
    )
    .await;
    for (sql, rows) in [
        ("SELECT id FROM r3 WHERE e = 1", vec!["1"]),
        ("SELECT id FROM r3 WHERE e = 2", vec!["2"]),
        ("SELECT id FROM r3 WHERE e = 'b'", vec!["2"]),
        ("SELECT id FROM r3 WHERE st = 3", vec!["2"]),
        ("SELECT id FROM r3 WHERE e IN (1, 5)", vec!["1"]),
        ("SELECT id FROM r3 WHERE e > 1", vec!["2"]),
        ("SELECT id FROM r3 WHERE e BETWEEN 2 AND 3", vec!["2"]),
        ("SELECT id FROM r3 WHERE e = '1'", vec![]),
        (
            "SELECT e + 0, st + 0 FROM r3 ORDER BY id",
            vec!["1 1", "2 3"],
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (rows.into_iter().map(String::from).collect(), vec![]),
            "{sql}"
        );
    }
    // A strict DELETE by index runs.
    assert!(answer(&e, &s, "DELETE FROM r3 WHERE e = 1")
        .await
        .1
        .is_empty());
    assert_eq!(run(&e, &s, "SELECT id FROM r3").await, ["2"]);
}

#[tokio::test]
async fn year_month_and_day_of_a_number_that_is_no_date_warn() {
    let (e, s) = engine().await;
    let incorrect = |v: &str| w(1292, &format!("Incorrect datetime value: '{v}'"));
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT MONTH(20241301), YEAR(123), DAY(20241301), QUARTER(20241301), YEAR(0), \
             MONTH(20240015), DAY(20240100), YEAR(99999999)"
        )
        .await,
        (
            vec!["NULL 2000 NULL NULL 0 0 0 NULL".to_string()],
            vec![
                incorrect("20241301"),
                incorrect("20241301"),
                incorrect("20241301"),
                incorrect("99999999")
            ]
        )
    );
    assert_eq!(
        answer(&e, &s, "SELECT MONTH(-1), DAYOFMONTH(20241301)").await,
        (
            vec!["NULL NULL".to_string()],
            vec![incorrect("-1"), incorrect("20241301")]
        )
    );
    run(&e, &s, "CREATE TABLE r4 (a INT)").await;
    let (code, message, _) = fails(&e, &s, "INSERT INTO r4 (a) VALUES (MONTH(20241301))").await;
    assert_eq!(
        (code, message.as_str()),
        (1292, "Incorrect datetime value: '20241301'")
    );
    for sql in [
        "INSERT INTO r4 (a) VALUES (YEAR(0))",
        "INSERT INTO r4 (a) VALUES (MONTH(20240015))",
    ] {
        assert!(answer(&e, &s, sql).await.1.is_empty(), "{sql}");
    }
}

#[tokio::test]
async fn str_to_date_reads_a_week_and_its_day() {
    let (e, s) = engine().await;
    for (sql, value) in [
        (
            "SELECT STR_TO_DATE('202401 Monday', '%X%V %W')",
            "2024-01-08",
        ),
        (
            "SELECT STR_TO_DATE('2024 01 Monday', '%x %v %W')",
            "2024-01-01",
        ),
        (
            "SELECT STR_TO_DATE('2024 00 Sunday', '%Y %U %W')",
            "2023-12-31",
        ),
        ("SELECT STR_TO_DATE('2024 01 1', '%Y %u %w')", "2024-01-01"),
        ("SELECT STR_TO_DATE('2024 10 3', '%Y %U %w')", "2024-03-13"),
        (
            "SELECT STR_TO_DATE('2024 53 Sunday', '%X %V %W')",
            "2025-01-05",
        ),
        (
            "SELECT STR_TO_DATE('2023 52 Sun', '%x %v %a')",
            "2023-12-31",
        ),
        ("SELECT STR_TO_DATE('2024 5 Mon', '%Y %u %a')", "2024-01-29"),
        ("SELECT STR_TO_DATE('2024 0 Mon', '%Y %u %a')", "2023-12-25"),
        ("SELECT STR_TO_DATE('2024 1 Sun', '%Y %U %a')", "2024-01-07"),
        ("SELECT STR_TO_DATE('2021 1 Mon', '%x %v %a')", "2021-01-04"),
        (
            "SELECT STR_TO_DATE('2024 53 Mon', '%Y %u %a')",
            "2024-12-30",
        ),
        (
            "SELECT STR_TO_DATE('2024 1 Mon 10:30', '%Y %u %a %H:%i')",
            "2024-01-01 10:30:00",
        ),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (vec![value.to_string()], vec![]),
            "{sql}"
        );
    }
    // A week without its day, `%V` without `%X`, `%X` with `%u`, week 0 of
    // `%v` or week 54: no date.
    for (sql, input) in [
        ("SELECT STR_TO_DATE('2024 05', '%X %V')", "2024 05"),
        ("SELECT STR_TO_DATE('2024 1 Mon', '%Y %V %a')", "2024 1 Mon"),
        ("SELECT STR_TO_DATE('2024 1 Mon', '%X %u %a')", "2024 1 Mon"),
        ("SELECT STR_TO_DATE('2021 0 Mon', '%x %v %a')", "2021 0 Mon"),
        (
            "SELECT STR_TO_DATE('2024 54 Mon', '%Y %u %a')",
            "2024 54 Mon",
        ),
        ("SELECT STR_TO_DATE('2024 7', '%Y %w')", "2024 7"),
        ("SELECT STR_TO_DATE('Monday', '%W')", "Monday"),
    ] {
        assert_eq!(
            answer(&e, &s, sql).await,
            (
                vec!["NULL".to_string()],
                vec![w(
                    1411,
                    &format!("Incorrect datetime value: '{input}' for function str_to_date")
                )]
            ),
            "{sql}"
        );
    }
    run(&e, &s, "CREATE TABLE r5 (d DATE)").await;
    run(
        &e,
        &s,
        "INSERT INTO r5 VALUES (STR_TO_DATE('202401 Monday', '%X%V %W'))",
    )
    .await;
    assert_eq!(run(&e, &s, "SELECT d FROM r5").await, ["2024-01-08"]);
}

#[tokio::test]
async fn decimal_precision_and_scale_are_read_and_refused_as_mysql_does() {
    let (e, s) = engine().await;
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT CAST(5 AS DECIMAL(0)), CAST(5.5 AS DECIMAL(0)), CAST(123 AS DECIMAL(0,0)), \
             CAST(5 AS DECIMAL), CAST(5 AS DECIMAL(65,30))"
        )
        .await,
        (
            vec!["5 6 123 5 5.000000000000000000000000000000".to_string()],
            vec![]
        )
    );
    for (sql, code, text) in [
        (
            "SELECT CAST(5 AS DECIMAL(66))",
            1426,
            "Too-big precision 66 specified for '5'. Maximum is 65.",
        ),
        (
            "SELECT CAST(5 AS DECIMAL(256))",
            1426,
            "Too-big precision 256 specified for '5'. Maximum is 65.",
        ),
        (
            "SELECT CAST(5 AS DECIMAL(66,31))",
            1426,
            "Too-big precision 66 specified for '5'. Maximum is 65.",
        ),
        (
            "SELECT CAST(5 AS DECIMAL(5,6))",
            1427,
            "For float(M,D), double(M,D) or decimal(M,D), M must be >= D (column '').",
        ),
        (
            "SELECT CAST(5 AS DECIMAL(65,31))",
            1425,
            "Too big scale 31 specified for column '5'. Maximum is 30.",
        ),
        (
            "SELECT CONVERT(5, DECIMAL(66))",
            1426,
            "Too-big precision 66 specified for '5'. Maximum is 65.",
        ),
        (
            "CREATE TABLE r6b (n DECIMAL(66))",
            1426,
            "Too-big precision 66 specified for 'n'. Maximum is 65.",
        ),
        (
            "CREATE TABLE r6c (n DECIMAL(5,6))",
            1427,
            "For float(M,D), double(M,D) or decimal(M,D), M must be >= D (column 'n').",
        ),
        (
            "CREATE TABLE r6d (n DECIMAL(65,31))",
            1425,
            "Too big scale 31 specified for column 'n'. Maximum is 30.",
        ),
        (
            "CREATE TABLE r6f (n DECIMAL(66,31))",
            1425,
            "Too big scale 31 specified for column 'n'. Maximum is 30.",
        ),
    ] {
        let (got, message, _) = fails(&e, &s, sql).await;
        assert_eq!((got, message.as_str()), (code, text), "{sql}");
    }
    // A DECIMAL(0) column is DECIMAL(10,0).
    run(&e, &s, "CREATE TABLE r6 (n DECIMAL(0), m NUMERIC(0,0))").await;
    run(&e, &s, "INSERT INTO r6 VALUES (12345, 678)").await;
    assert_eq!(run(&e, &s, "SELECT n, m FROM r6").await, ["12345 678"]);
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT COLUMN_TYPE FROM information_schema.COLUMNS WHERE TABLE_NAME = 'r6' \
             ORDER BY ORDINAL_POSITION"
        )
        .await,
        ["decimal(10,0)", "decimal(10,0)"]
    );
    run(&e, &s, "CREATE TABLE r7 (a INT)").await;
    assert_eq!(
        fails(&e, &s, "ALTER TABLE r7 ADD COLUMN n DECIMAL(70)")
            .await
            .0,
        1426
    );
    assert_eq!(
        fails(&e, &s, "ALTER TABLE r7 MODIFY a DECIMAL(5,6)")
            .await
            .0,
        1427
    );
}

#[tokio::test]
async fn intervals_and_extract_read_text_as_mysql_does() {
    let (e, s) = engine().await;
    let incorrect = |v: &str| w(1292, &format!("Incorrect datetime value: '{v}'"));
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT EXTRACT(YEAR_MONTH FROM 'garbage'), EXTRACT(HOUR_MINUTE FROM 'garbage'), \
             EXTRACT(MICROSECOND FROM 'x')"
        )
        .await,
        (
            vec!["NULL NULL NULL".to_string()],
            vec![
                incorrect("garbage"),
                truncated("time", "garbage"),
                truncated("time", "x")
            ]
        )
    );
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT EXTRACT(YEAR_MONTH FROM '2024-01-15x'), EXTRACT(HOUR_MINUTE FROM '10:30x'), \
             EXTRACT(DAY_HOUR FROM '2024-01-15 10:30x'), EXTRACT(YEAR_MONTH FROM 20240115), \
             EXTRACT(YEAR_MONTH FROM 123)"
        )
        .await,
        (
            vec!["202401 1030 1510 202401 200001".to_string()],
            vec![
                truncated("date", "2024-01-15x"),
                truncated("time", "10:30x"),
                truncated("time", "2024-01-15 10:30x")
            ]
        )
    );
    // YEAR_MONTH takes a zero month as QUARTER does, and the zero date only
    // without NO_ZERO_DATE.
    assert_eq!(
        answer(
            &e,
            &s,
            "SELECT EXTRACT(YEAR_MONTH FROM '0000-00-00'), EXTRACT(YEAR_MONTH FROM '2024-00-01')"
        )
        .await,
        (
            vec!["NULL 202400".to_string()],
            vec![incorrect("0000-00-00")]
        )
    );
    run(&e, &s, "SET sql_mode = ''").await;
    assert_eq!(
        answer(&e, &s, "SELECT EXTRACT(YEAR_MONTH FROM '0000-00-00')").await,
        (vec!["0".to_string()], vec![])
    );
    run(&e, &s, "SET sql_mode = DEFAULT").await;
    // A TIME read as a date is on today's date.
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT YEAR(TIME '10:00') = YEAR(CURDATE()), \
             DATE(TIME '30:00:00') = CURDATE() + INTERVAL 1 DAY"
        )
        .await,
        vec!["1 1".to_string()]
    );
    // An interval's value or a date that is not all one is an error in a
    // strict write, and a warning with IGNORE.
    run(
        &e,
        &s,
        "CREATE TABLE r6 (id INT PRIMARY KEY, d DATE, v VARCHAR(20))",
    )
    .await;
    for (sql, message) in [
        (
            "INSERT INTO r6 VALUES (1, DATE_ADD('2024-01-01', INTERVAL '1x' DAY), NULL)",
            "Truncated incorrect INTEGER value: '1x'",
        ),
        (
            "INSERT INTO r6 VALUES (2, DATE_ADD('2024-01-01', INTERVAL '1.5x' SECOND), NULL)",
            "Truncated incorrect DECIMAL value: '1.5x'",
        ),
        (
            "INSERT INTO r6 VALUES (3, DATE_ADD('garbage', INTERVAL 1 DAY), NULL)",
            "Incorrect datetime value: 'garbage'",
        ),
        (
            "INSERT INTO r6 VALUES (4, NULL, EXTRACT(YEAR_MONTH FROM 'garbage'))",
            "Incorrect datetime value: 'garbage'",
        ),
        (
            "INSERT INTO r6 VALUES (5, NULL, EXTRACT(HOUR_MINUTE FROM 'garbage'))",
            "Truncated incorrect time value: 'garbage'",
        ),
        (
            "INSERT INTO r6 VALUES (6, NULL, TIMESTAMPADD(DAY, '2x', '2024-01-01'))",
            "Truncated incorrect INTEGER value: '2x'",
        ),
        (
            "INSERT INTO r6 VALUES (7, NULL, ADDDATE('2024-01-01', '3x'))",
            "Truncated incorrect INTEGER value: '3x'",
        ),
    ] {
        let (code, error, _) = fails(&e, &s, sql).await;
        assert_eq!((code, error.as_str()), (1292, message), "{sql}");
    }
    assert_eq!(
        answer(
            &e,
            &s,
            "INSERT IGNORE INTO r6 VALUES (8, DATE_ADD('2024-01-01', INTERVAL '1x' DAY), NULL)"
        )
        .await
        .1,
        vec![truncated("INTEGER", "1x")]
    );
    assert_eq!(
        run(&e, &s, "SELECT id, d FROM r6").await,
        vec!["8 2024-01-02".to_string()]
    );
}

/// `v + 1`, `v = 7` and the like over a VARBINARY or BINARY column read it as
/// they read text, with 1292 where it is not all a number, which fails a
/// strict write.
#[tokio::test(flavor = "multi_thread")]
async fn a_binary_string_is_read_as_a_number_with_the_same_warnings() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE wb (id INT PRIMARY KEY, v VARBINARY(5), b BINARY(3), n INT)",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO wb VALUES (1,'a','a',NULL),(2,'5x','5',NULL),(3,'7','777',NULL)",
    )
    .await;
    let (a, five) = (truncated("DOUBLE", "a"), truncated("DOUBLE", "5x"));
    let padded = |c: &str| truncated("DOUBLE", &format!("{c}\\x00\\x00"));
    let both = vec![a.clone(), five.clone()];
    for (sql, want, warnings) in [
        (
            "SELECT id, v + 1, b + 1 FROM wb ORDER BY id",
            vec!["1 1 1", "2 6 6", "3 8 778"],
            vec![a.clone(), padded("a"), five.clone(), padded("5")],
        ),
        (
            "SELECT id, v = 7 FROM wb ORDER BY id",
            vec!["1 0", "2 0", "3 1"],
            both.clone(),
        ),
        ("SELECT id FROM wb WHERE v = 7", vec!["3"], both.clone()),
        (
            "SELECT id FROM wb WHERE v ORDER BY id",
            vec!["2", "3"],
            both.clone(),
        ),
        (
            "SELECT SQRT(v) FROM wb WHERE id = 1",
            vec!["0"],
            vec![a.clone()],
        ),
    ] {
        let (rows, noted) = answer(&e, &s, sql).await;
        assert_eq!(rows, want, "{sql}");
        assert_eq!(noted, warnings, "{sql}");
    }
    assert_eq!(run(&e, &s, "SELECT SUM(v) FROM wb").await, vec!["12"]);
    for sql in [
        "UPDATE wb SET n = v + 1 WHERE id = 1",
        "UPDATE wb SET n = 1 WHERE v = 7",
        "DELETE FROM wb WHERE v = 7",
        "INSERT INTO wb (id, n) SELECT 9, v + 1 FROM wb WHERE id = 1",
    ] {
        let (code, error, _) = fails(&e, &s, sql).await;
        assert_eq!(
            (code, error.as_str()),
            (1292, "Truncated incorrect DOUBLE value: 'a'"),
            "{sql}"
        );
    }
    run(&e, &s, "UPDATE wb SET n = v + 1 WHERE id = 3").await;
    assert_eq!(
        run(&e, &s, "SELECT id, n FROM wb WHERE n IS NOT NULL").await,
        vec!["3 8"]
    );
}

//! Intervals on a TIME, an interval value with a fraction, a TIME read as a
//! date, and `TIMESTAMPADD` / `TIMESTAMPDIFF`. Every expected value is one
//! MySQL 8.4.3 returned for the same statement; where MySQL's answer depends
//! on today's date, the test works it out from the clock, as MySQL does.
//! Values are the engine's text, which writes a fraction with six digits
//! when it has one; the digits MySQL sends (`10:00:01.5`, `…10.000000`) are
//! the result column's, checked over the wire in `interval_results_match_mysql`.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE ti (id INT PRIMARY KEY, d DATE, dt DATETIME, dt3 DATETIME(3), t TIME, \
         t2 TIME(2), f DOUBLE, n DECIMAL(5,2), s VARCHAR(20), i INT)",
        "INSERT INTO ti VALUES (1, '2024-01-31', '2024-01-31 10:00:00', \
         '2024-01-31 10:00:00.125', '10:00:00', '-01:30:00.25', 1.5, 2.5, '1.6', 3), \
         (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

/// The rows of the last result of `sql`, each its values joined by a space.
async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut results = e.execute(sql, Privilege::Admin, s).await?;
    let Some(QueryResult::Rows(mut stream)) = results.pop() else {
        panic!("{sql}: no rows");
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

async fn one(e: &Engine, s: &Session, sql: &str) -> String {
    let mut all = rows(e, s, sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
    assert_eq!(all.len(), 1, "{sql}");
    all.remove(0)
}

async fn warnings(e: &Engine, s: &Session) -> Vec<String> {
    rows(e, s, "SHOW WARNINGS").await.unwrap()
}

/// Today's date, UTC, `days` from now, as `YYYY-MM-DD`: the date MySQL
/// puts a TIME on (the engine's time zone is UTC).
fn today(days: i64) -> String {
    let now = crate::predicate::wall_micros().div_euclid(86_400_000_000);
    elyra_core::datetime::format_date((now + days) as i32)
}

#[tokio::test]
async fn a_time_moved_by_a_time_unit_is_a_time() {
    let (e, s) = engine().await;
    for (sql, want) in [
        ("SELECT TIME '10:00' + INTERVAL 1 HOUR", "11:00:00"),
        (
            "SELECT DATE_ADD(TIME '10:00:00', INTERVAL 90 MINUTE)",
            "11:30:00",
        ),
        ("SELECT TIME '10:00:00' - INTERVAL 11 HOUR", "-01:00:00"),
        ("SELECT TIME '-10:00:00' + INTERVAL 1 HOUR", "-09:00:00"),
        ("SELECT TIME '00:30:00' - INTERVAL 1 HOUR", "-00:30:00"),
        ("SELECT TIME '10:00:00' + INTERVAL -48 HOUR", "-38:00:00"),
        (
            "SELECT TIME '10:00:00' + INTERVAL '1:30' MINUTE_SECOND",
            "10:01:30",
        ),
        (
            "SELECT TIME '10:00:00' + INTERVAL '-1:30' HOUR_MINUTE",
            "08:30:00",
        ),
        (
            "SELECT TIME '10:00:00' + INTERVAL 1 MICROSECOND",
            "10:00:00.000001",
        ),
        ("SELECT TIME '10:00:00' + INTERVAL 1.5 MINUTE", "10:02:00"),
        ("SELECT TIME '10:00:00' + INTERVAL 1.4 MINUTE", "10:01:00"),
        (
            "SELECT TIME '00:00:00' - INTERVAL 1.5 SECOND",
            "-00:00:01.500000",
        ),
        (
            "SELECT DATE_SUB(TIME '10:00:00', INTERVAL 1 HOUR)",
            "09:00:00",
        ),
        ("SELECT INTERVAL 1 HOUR + TIME '10:00:00'", "11:00:00"),
        (
            "SELECT TIMESTAMPADD(MINUTE, 90, TIME '10:00:00')",
            "11:30:00",
        ),
        (
            "SELECT ADDDATE(TIME '10:00:00', INTERVAL 2 HOUR)",
            "12:00:00",
        ),
        ("SELECT TIME '838:59:58' + INTERVAL 1 SECOND", "838:59:59"),
        ("SELECT TIME '-838:59:58' - INTERVAL 1 SECOND", "-838:59:59"),
        (
            "SELECT TIME '838:59:58' + INTERVAL 1000000 MICROSECOND",
            "838:59:59",
        ),
        ("SELECT TIME '10:00:00' + INTERVAL NULL HOUR", "NULL"),
        (
            "SELECT TIME '10:00:00' + INTERVAL '1:2:3:4' HOUR_SECOND",
            "NULL",
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
    }
    // Past ±838:59:59 is NULL with MySQL's warning; 838:59:59.5 is past it.
    for sql in [
        "SELECT TIME '838:00:00' + INTERVAL 1 HOUR",
        "SELECT TIME '838:59:59' + INTERVAL 1 SECOND",
        "SELECT TIME '-838:59:59' - INTERVAL 1 SECOND",
        "SELECT TIME '10:00:00' + INTERVAL 1000 HOUR",
        "SELECT TIME '838:59:58' + INTERVAL 1.5 SECOND",
        "SELECT TIME '838:59:58' + INTERVAL 1000001 MICROSECOND",
    ] {
        assert_eq!(one(&e, &s, sql).await, "NULL", "{sql}");
        assert_eq!(
            warnings(&e, &s).await,
            ["Warning 1441 Datetime function: time field overflow"],
            "{sql}"
        );
    }
    // A TIME column, NULL included.
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT t + INTERVAL 1 HOUR, t2 + INTERVAL 1 HOUR, t + INTERVAL n SECOND, \
             t2 + INTERVAL i SECOND, DATE_SUB(t, INTERVAL 30 MINUTE) FROM ti ORDER BY id"
        )
        .await
        .unwrap(),
        [
            "11:00:00 -00:30:00.250000 10:00:02.500000 -01:29:57.250000 09:30:00",
            "NULL NULL NULL NULL NULL"
        ]
    );
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT COUNT(*) FROM ti WHERE t + INTERVAL 1 HOUR = '11:00:00'"
        )
        .await,
        "1"
    );
}

#[tokio::test]
async fn a_time_moved_by_a_date_unit_is_today_at_that_time() {
    let (e, s) = engine().await;
    let at = |days: i64, time: &str| format!("{} {time}", today(days));
    for (sql, want) in [
        ("SELECT TIME '10:00:00' + INTERVAL 1 DAY", at(1, "10:00:00")),
        (
            "SELECT TIME '10:00:00' + INTERVAL 1 WEEK",
            at(7, "10:00:00"),
        ),
        (
            "SELECT TIME '10:00:00' + INTERVAL '1 2' DAY_HOUR",
            at(1, "12:00:00"),
        ),
        ("SELECT TIME '30:00:00' + INTERVAL 1 DAY", at(2, "06:00:00")),
        (
            "SELECT TIME '-30:00:00' + INTERVAL 1 DAY",
            at(-1, "18:00:00"),
        ),
        ("SELECT ADDDATE(TIME '10:00:00', 1)", at(1, "10:00:00")),
        ("SELECT SUBDATE(TIME '10:00:00', 1)", at(-1, "10:00:00")),
        (
            "SELECT TIMESTAMPADD(DAY, 1, TIME '-30:00:00')",
            at(-1, "18:00:00"),
        ),
        (
            "SELECT TIMESTAMPADD(DAY, 1.5, TIME '10:00:00')",
            at(2, "10:00:00"),
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
    }
    // A month or a year moves today's date by the calendar.
    let month = one(&e, &s, "SELECT TIME '10:00:00' + INTERVAL 1 MONTH").await;
    let want = one(
        &e,
        &s,
        &format!("SELECT DATE_ADD('{}', INTERVAL 1 MONTH)", at(0, "10:00:00")),
    )
    .await;
    assert_eq!(month, want);
    assert_eq!(
        one(&e, &s, "SELECT t + INTERVAL 1 DAY FROM ti WHERE id = 1").await,
        at(1, "10:00:00")
    );
}

#[tokio::test]
async fn a_time_read_as_a_date_is_today() {
    let (e, s) = engine().await;
    let (year, month, day) = elyra_core::datetime::civil_from_days(
        crate::predicate::wall_micros().div_euclid(86_400_000_000),
    );
    for (sql, want) in [
        (
            "SELECT EXTRACT(YEAR_MONTH FROM TIME '10:00:00')",
            format!("{year}{month:02}"),
        ),
        (
            "SELECT EXTRACT(YEAR FROM TIME '10:00:00')",
            year.to_string(),
        ),
        (
            "SELECT EXTRACT(MONTH FROM TIME '10:00:00')",
            month.to_string(),
        ),
        ("SELECT EXTRACT(DAY FROM TIME '10:00:00')", day.to_string()),
        ("SELECT YEAR(TIME '10:00:00')", year.to_string()),
        ("SELECT DATE(TIME '10:00:00')", today(0)),
        ("SELECT DATE(TIME '30:00:00')", today(1)),
        ("SELECT DATE(TIME '-10:00:00')", today(-1)),
        ("SELECT DATE(TIME '838:59:59')", today(34)),
        (
            "SELECT DATE_FORMAT(TIME '30:00:00', '%Y-%m-%d %H:%i:%s')",
            format!("{} 06:00:00", today(1)),
        ),
        (
            "SELECT TO_DAYS(TIME '10:00:00') = TO_DAYS(CURDATE())",
            "1".into(),
        ),
        (
            "SELECT TO_SECONDS(TIME '10:00:00') - TO_SECONDS(CURDATE())",
            "36000".into(),
        ),
        (
            "SELECT TIMESTAMPDIFF(DAY, TIME '10:00:00', TIMESTAMP(CURDATE() + INTERVAL 5 DAY, \
             '10:00:00'))",
            "5".into(),
        ),
        (
            "SELECT TIMESTAMPDIFF(HOUR, TIME '10:00:00', TIME '12:30:00')",
            "2".into(),
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
    }
    // EXTRACT of a TIME's own fields keeps its sign, where HOUR() and the
    // like do not.
    for (sql, want) in [
        (
            "SELECT EXTRACT(HOUR FROM TIME '-10:00:00'), EXTRACT(SECOND FROM TIME '-10:05:07.5'), \
             EXTRACT(MICROSECOND FROM TIME '-10:05:07.5'), HOUR(TIME '-10:00:00'), \
             MINUTE(TIME '-10:05:00')",
            "-10 -7 -500000 10 5",
        ),
        (
            "SELECT EXTRACT(MICROSECOND FROM TIME '10:00:00.5'), \
             EXTRACT(MICROSECOND FROM '2024-01-01 10:00:00.25'), \
             EXTRACT(MICROSECOND FROM TIMESTAMP '2024-01-01 10:00:00.25')",
            "500000 250000 250000",
        ),
        (
            "SELECT MICROSECOND(TIME '-10:00:00.5'), MICROSECOND('2024-01-01 10:00:00.25'), \
             MICROSECOND(NULL), MICROSECOND('abc'), MICROSECOND(10.5), \
             MICROSECOND(DATE '2024-01-01')",
            "500000 250000 NULL NULL 500000 0",
        ),
        (
            "SELECT EXTRACT(DAY_HOUR FROM TIME '-30:00:00'), EXTRACT(HOUR FROM TIME '30:00:00')",
            "-30 30",
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
    }
}

#[tokio::test]
async fn week_follows_mysqls_week_modes() {
    let (e, s) = engine().await;
    // WEEK(d) with an even mode counts weeks from the first Sunday; it was
    // one too many where the year starts late in the week.
    for (date, want) in [
        ("2024-01-01", "0 1 53 1 1 1 1 1 0 202353 202401 1 0"),
        ("2024-01-07", "1 1 1 1 2 1 2 1 1 202401 202401 1 1"),
        ("2023-01-01", "1 0 1 52 1 0 1 52 1 202301 202252 52 1"),
        ("2021-01-03", "1 0 1 53 1 0 1 52 1 202101 202053 53 1"),
        ("2024-12-30", "52 53 52 1 53 53 1 53 52 202452 202501 1 52"),
        (
            "2024-06-01",
            "21 22 21 22 22 22 22 22 21 202421 202422 22 21",
        ),
    ] {
        let sql = format!(
            "SELECT WEEK('{date}', 0), WEEK('{date}', 1), WEEK('{date}', 2), WEEK('{date}', 3), \
             WEEK('{date}', 4), WEEK('{date}', 5), WEEK('{date}', 6), WEEK('{date}', 7), \
             WEEK('{date}'), YEARWEEK('{date}'), YEARWEEK('{date}', 1), YEARWEEK('{date}', 3) \
             - YEARWEEK('{date}', 3) DIV 100 * 100, EXTRACT(WEEK FROM '{date}')"
        );
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
    }
}

#[tokio::test]
async fn a_single_unit_rounds_its_value_as_mysql_does() {
    let (e, s) = engine().await;
    let ts = "TIMESTAMP '2024-01-01 00:00:00'";
    for (value, unit, want) in [
        // A DECIMAL rounds half away from zero.
        ("1.4", "DAY", "2024-01-02 00:00:00"),
        ("1.5", "DAY", "2024-01-03 00:00:00"),
        ("1.6", "DAY", "2024-01-03 00:00:00"),
        ("-1.5", "DAY", "2023-12-30 00:00:00"),
        ("2.5", "DAY", "2024-01-04 00:00:00"),
        ("-0.5", "DAY", "2023-12-31 00:00:00"),
        ("3/2", "DAY", "2024-01-03 00:00:00"),
        ("1.5", "HOUR", "2024-01-01 02:00:00"),
        ("-1.6", "MINUTE", "2023-12-31 23:58:00"),
        ("1.5", "MONTH", "2024-03-01 00:00:00"),
        ("1.5", "WEEK", "2024-01-15 00:00:00"),
        ("1.5", "YEAR", "2026-01-01 00:00:00"),
        ("1.5", "QUARTER", "2024-07-01 00:00:00"),
        ("1.5", "MICROSECOND", "2024-01-01 00:00:00.000002"),
        ("-1.5", "MICROSECOND", "2023-12-31 23:59:59.999998"),
        // A DOUBLE rounds to the nearest even.
        ("1.5e0", "DAY", "2024-01-03 00:00:00"),
        ("2.5e0", "DAY", "2024-01-03 00:00:00"),
        ("3.5e0", "DAY", "2024-01-05 00:00:00"),
        ("0.5e0", "DAY", "2024-01-01 00:00:00"),
        ("-1.5e0", "DAY", "2023-12-30 00:00:00"),
        // Text is read by its leading digits.
        ("'1.6'", "DAY", "2024-01-02 00:00:00"),
        ("'-1.5'", "DAY", "2023-12-31 00:00:00"),
        ("' 2 '", "DAY", "2024-01-03 00:00:00"),
        ("'+3'", "DAY", "2024-01-04 00:00:00"),
        ("'1e1'", "DAY", "2024-01-02 00:00:00"),
        ("'abc'", "DAY", "2024-01-01 00:00:00"),
        ("'18446744073709551614'", "DAY", "2023-12-30 00:00:00"),
        ("18446744073709551614", "DAY", "2023-12-30 00:00:00"),
        ("'99999999999999999999'", "DAY", "2023-12-31 00:00:00"),
        // SECOND takes a fraction, to the microsecond, cut toward zero.
        ("1.5", "SECOND", "2024-01-01 00:00:01.500000"),
        ("-1.6", "SECOND", "2023-12-31 23:59:58.400000"),
        ("'1.6'", "SECOND", "2024-01-01 00:00:01.600000"),
        ("' 1.6x'", "SECOND", "2024-01-01 00:00:01.600000"),
        ("'1e1'", "SECOND", "2024-01-01 00:00:10"),
        ("'.5'", "SECOND", "2024-01-01 00:00:00.500000"),
        ("'-0.5'", "SECOND", "2023-12-31 23:59:59.500000"),
        ("'1.5e1'", "SECOND", "2024-01-01 00:00:15"),
        ("'1e-6'", "SECOND", "2024-01-01 00:00:00.000001"),
        ("1.5e0", "SECOND", "2024-01-01 00:00:01.500000"),
        ("0.1e0 + 0.2e0", "SECOND", "2024-01-01 00:00:00.300000"),
        ("1.0000005", "SECOND", "2024-01-01 00:00:01"),
        ("-1.0000015", "SECOND", "2023-12-31 23:59:58.999999"),
        ("3/2", "SECOND", "2024-01-01 00:00:01.500000"),
        ("1e10", "SECOND", "2340-11-20 17:46:40"),
        ("TIME '00:00:01.5'", "SECOND", "2024-01-01 00:00:01.500000"),
        ("TIME '00:00:01.5'", "DAY", "2024-01-03 00:00:00"),
        ("TIME '01:00:00'", "SECOND", "2024-01-01 02:46:40"),
    ] {
        let sql = format!("SELECT {ts} + INTERVAL {value} {unit}");
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
    }
    // The same for DATE_ADD, ADDDATE and TIMESTAMPADD, which read their
    // value as an interval's; a NULL value is NULL.
    for (sql, want) in [
        (
            "SELECT DATE_ADD(DATE '2024-01-01', INTERVAL 1.5 DAY)",
            "2024-01-03",
        ),
        ("SELECT ADDDATE(DATE '2024-01-01', 1.5)", "2024-01-03"),
        ("SELECT ADDDATE(DATE '2024-01-01', '1.5')", "2024-01-02"),
        ("SELECT SUBDATE(DATE '2024-01-01', 1.5)", "2023-12-30"),
        ("SELECT ADDDATE('2024-01-01', 1.5e0)", "2024-01-03"),
        ("SELECT ADDDATE(DATE '2024-01-01', NULL)", "NULL"),
        (
            "SELECT TIMESTAMPADD(DAY, 1.5, TIMESTAMP '2024-01-01 00:00:00')",
            "2024-01-03 00:00:00",
        ),
        (
            "SELECT TIMESTAMPADD(SECOND, '1.5', TIMESTAMP '2024-01-01 00:00:00')",
            "2024-01-01 00:00:01.500000",
        ),
        (
            "SELECT TIMESTAMPADD(MICROSECOND, 1.5, TIMESTAMP '2024-01-01 00:00:00')",
            "2024-01-01 00:00:00.000002",
        ),
        (
            "SELECT TIMESTAMPADD(DAY, NULL, TIMESTAMP '2024-01-01 00:00:00')",
            "NULL",
        ),
        (
            "SELECT '2024-01-01' + INTERVAL '1.5' SECOND",
            "2024-01-01 00:00:01.500000",
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
    }
    // Columns: a DOUBLE, a DECIMAL, text and an integer.
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT d + INTERVAL f DAY, d + INTERVAL n DAY, d + INTERVAL s DAY, \
             d + INTERVAL i DAY, dt + INTERVAL f SECOND, dt + INTERVAL s SECOND, \
             TIMESTAMPADD(SECOND, n, dt), ADDDATE(d, f), SUBDATE(d, n) FROM ti ORDER BY id"
        )
        .await
        .unwrap(),
        [
            "2024-02-02 2024-02-03 2024-02-01 2024-02-03 2024-01-31 10:00:01.500000 \
             2024-01-31 10:00:01.600000 2024-01-31 10:00:02.500000 2024-02-02 2024-01-28",
            "NULL NULL NULL NULL NULL NULL NULL NULL NULL"
        ]
    );
}

#[tokio::test]
async fn an_unreadable_interval_value_warns_as_in_mysql() {
    let (e, s) = engine().await;
    let ts = "TIMESTAMP '2024-01-01 00:00:00'";
    let integer = |v: &str| format!("Warning 1292 Truncated incorrect INTEGER value: '{v}'");
    let decimal = |v: &str| format!("Warning 1292 Truncated incorrect DECIMAL value: '{v}'");
    let overflow = "Warning 1441 Datetime function: date_add_interval field overflow".to_string();
    for (value, unit, want, conditions) in [
        ("'2x'", "DAY", "2024-01-03 00:00:00", vec![integer("2x")]),
        ("''", "DAY", "2024-01-01 00:00:00", vec![integer("")]),
        ("'1.6'", "DAY", "2024-01-02 00:00:00", vec![integer("1.6")]),
        (
            "'99999999999999999999'",
            "DAY",
            "2023-12-31 00:00:00",
            vec![integer("99999999999999999999")],
        ),
        (
            "'-99999999999999999999'",
            "DAY",
            "NULL",
            vec![integer("-99999999999999999999"), overflow.clone()],
        ),
        (
            "'9223372036854775808'",
            "DAY",
            "NULL",
            vec![overflow.clone()],
        ),
        (
            "-9223372036854775808",
            "DAY",
            "NULL",
            vec![overflow.clone()],
        ),
        ("' 2 '", "DAY", "2024-01-03 00:00:00", vec![]),
        (
            "'2.5x'",
            "SECOND",
            "2024-01-01 00:00:02.500000",
            vec![decimal("2.5x")],
        ),
        (
            "'abc'",
            "SECOND",
            "2024-01-01 00:00:00",
            vec![decimal("abc")],
        ),
        (
            "1e30",
            "SECOND",
            "NULL",
            vec![decimal("1000000000000000000000000000000"), overflow.clone()],
        ),
        (
            "1000000000000000000.5",
            "SECOND",
            "NULL",
            vec![decimal("1000000000000000000.5"), overflow.clone()],
        ),
        (
            "1e30",
            "DAY",
            "NULL",
            vec!["Warning 1441 Datetime function: datetime field overflow".to_string()],
        ),
        // A compound value with too many numbers, or one too large.
        ("'1:2:3'", "MINUTE_SECOND", "NULL", vec![overflow.clone()]),
        (
            "'99999999999999999999:1'",
            "MINUTE_SECOND",
            "NULL",
            vec![overflow.clone()],
        ),
        ("NULL", "MINUTE_SECOND", "NULL", vec![]),
    ] {
        let sql = format!("SELECT {ts} + INTERVAL {value} {unit}");
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
        assert_eq!(warnings(&e, &s).await, conditions, "{sql}");
    }
}

#[tokio::test]
async fn timestampadd_and_timestampdiff_take_units_not_columns() {
    let (e, s) = engine().await;
    // The unit was read as a column over a table: 1054 `unknown column:
    // SECOND`.
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT TIMESTAMPADD(SECOND, n, dt), TIMESTAMPADD(MINUTE, f, t), \
             TIMESTAMPDIFF(MICROSECOND, dt, dt3) FROM ti ORDER BY id"
        )
        .await
        .unwrap(),
        [
            "2024-01-31 10:00:02.500000 10:02:00 125000",
            "NULL NULL NULL"
        ]
    );
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT id FROM ti WHERE TIMESTAMPADD(DAY, 1, d) = '2024-02-01'"
        )
        .await,
        "1"
    );
    // MySQL's `SQL_TSI_` names; any other unit is a syntax error.
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT TIMESTAMPADD(SQL_TSI_YEAR, 1, DATE '2024-02-29'), \
             TIMESTAMPADD(SQL_TSI_QUARTER, 1, DATE '2024-02-29'), \
             TIMESTAMPDIFF(SQL_TSI_MONTH, '2024-01-01', '2024-05-01'), \
             TIMESTAMPADD(SQL_TSI_MINUTE, 1, DATE '2024-02-29')"
        )
        .await,
        "2025-02-28 2024-05-29 4 2024-02-29 00:01:00"
    );
    for sql in [
        "SELECT TIMESTAMPADD(SQL_TSI_MICROSECOND, 1, '2024-01-01')",
        "SELECT TIMESTAMPADD(DAY_HOUR, 1, DATE '2024-02-29')",
        "SELECT TIMESTAMPDIFF(FOO, DATE '2024-02-29', DATE '2024-02-29')",
        "SELECT TIMESTAMPADD(FOO, 1, d) FROM ti",
    ] {
        let err = rows(&e, &s, sql).await.expect_err(sql);
        assert_eq!(err.mysql_code(), 1064, "{sql}");
    }
}

#[tokio::test]
async fn to_days_and_to_seconds_count_mysqls_days() {
    let (e, s) = engine().await;
    for (date, want) in [
        ("0000-01-01", "1 90123"),
        ("0000-02-28", "59 5101323"),
        ("0000-03-01", "60 5187723"),
        ("0001-01-01", "366 31626123"),
        ("1970-01-01", "719528 62167222923"),
        ("9999-12-31", "3652424 315569437323"),
    ] {
        let sql = format!("SELECT TO_DAYS('{date}'), TO_SECONDS('{date} 01:02:03')");
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
    }
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT TO_SECONDS('2024-01-01 10:00:00.9'), TO_SECONDS(20240101), \
             TO_SECONDS(950101), TO_SECONDS('abc'), TO_SECONDS(NULL)"
        )
        .await,
        "63871322400 63871286400 62956137600 NULL NULL"
    );
}

#[test]
fn interval_values_read_as_mysql_reads_them() {
    use crate::interval::{interval_int, single_step, Step, UnitKind};
    use elyra_core::Value;
    assert_eq!(interval_int(&Value::Decimal(15, 1)).unwrap(), Some(2));
    assert_eq!(interval_int(&Value::Decimal(-15, 1)).unwrap(), Some(-2));
    assert_eq!(interval_int(&Value::Decimal(14, 1)).unwrap(), Some(1));
    assert_eq!(interval_int(&Value::Float(2.5)).unwrap(), Some(2));
    assert_eq!(interval_int(&Value::Float(-3.5)).unwrap(), Some(-4));
    assert_eq!(interval_int(&Value::Text("  7 ".into())).unwrap(), Some(7));
    assert_eq!(interval_int(&Value::UInt(u64::MAX)).unwrap(), Some(-1));
    assert_eq!(interval_int(&Value::Null).unwrap(), None);
    assert_eq!(
        single_step("second", &Value::Decimal(-25, 1)).unwrap(),
        Some(Step {
            n: -2_500_000,
            unit: "MICROSECOND",
            kind: UnitKind::Time
        })
    );
    assert_eq!(
        single_step("DAY", &Value::Int(3)).unwrap(),
        Some(Step {
            n: 3,
            unit: "DAY",
            kind: UnitKind::Date
        })
    );
    assert_eq!(single_step("DAY", &Value::Null).unwrap(), None);
}

#[test]
fn a_long_chain_of_intervals_is_typed_in_linear_time() {
    // 40 nested calls need more stack than a test thread's 2 MiB in a debug
    // build, as on main; the server's threads have more.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(a_long_chain_of_intervals())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn a_long_chain_of_intervals() {
    // Typing an interval over an operand with no type looked at the chain
    // below it twice per level: 30 levels hung the connection while the
    // query was planned.
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE tv (s VARCHAR(20))",
        "INSERT INTO tv VALUES ('2024-01-01')",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    let days = " + INTERVAL 1 DAY".repeat(40);
    let mut nested = "'2024-01-01 00:00:00'".to_string();
    for _ in 0..40 {
        nested = format!("ADDTIME({nested} + INTERVAL 1 SECOND, '00:00:01')");
    }
    for (sql, want) in [
        (format!("SELECT '2024-01-01'{days}"), "2024-02-10"),
        (format!("SELECT s{days} FROM tv"), "2024-02-10"),
        (format!("SELECT {nested}"), "2024-01-01 00:01:20"),
    ] {
        let started = std::time::Instant::now();
        assert_eq!(one(&e, &s, &sql).await, want, "{sql}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{sql} took {:?}",
            started.elapsed()
        );
    }
}

#[tokio::test]
async fn a_time_is_on_the_statements_date_in_the_session_zone() {
    // MySQL puts a TIME on CURDATE()'s date, the session time zone's; it
    // was UTC's, from the clock at each read.
    let (e, s) = engine().await;
    for zone in ["+10:00", "-11:00", "+00:00"] {
        e.execute(&format!("SET time_zone = '{zone}'"), Privilege::Admin, &s)
            .await
            .unwrap();
        assert_eq!(
            one(
                &e,
                &s,
                "SELECT DATE(TIME '10:00') = CURDATE(), \
                 TIME '10:00' + INTERVAL 1 DAY = TIMESTAMP(CURDATE() + INTERVAL 1 DAY, '10:00'), \
                 TIMESTAMP(TIME '10:00:00') = TIMESTAMP(CURDATE(), '10:00'), \
                 EXTRACT(DAY FROM TIME '01:00') = DAY(CURDATE())"
            )
            .await,
            "1 1 1 1",
            "{zone}"
        );
    }
}

/// A result column's type, what interval's text it is, and its width.
type Typed = (
    elyra_core::ColumnType,
    Option<elyra_core::IntervalText>,
    Option<u32>,
);

/// The type and metadata of each column of the last result of `sql`, and
/// its rows as [`rows`] gives them.
async fn typed(e: &Engine, s: &Session, sql: &str) -> (Vec<Typed>, Vec<String>) {
    let results = e
        .execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
    // The last result set: a `CALL`'s ends with its OK.
    let Some(mut stream) = results.into_iter().rev().find_map(|r| match r {
        QueryResult::Rows(stream) => Some(stream),
        _ => None,
    }) else {
        panic!("{sql}: no rows");
    };
    let columns = stream
        .schema
        .columns
        .iter()
        .map(|c| {
            (
                c.ty.clone(),
                c.result_metadata.interval_text,
                c.result_metadata.character_max_length,
            )
        })
        .collect();
    let mut out = Vec::new();
    loop {
        let batch = stream.next_batch(1024).await.unwrap();
        if batch.is_empty() {
            return (columns, out);
        }
        out.extend(batch.into_iter().map(|row| {
            row.iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(" ")
        }));
    }
}

#[tokio::test]
async fn an_interval_over_text_is_text() {
    // MySQL 8.4.3 types an interval over an operand that is neither a date
    // nor a time -- text, a VARCHAR, a number, NULL, a user variable, MAX()
    // of a VARCHAR -- as a VARCHAR(29), sent as a STRING, whose text is a
    // date's or a datetime's as the value and unit make it. Over a DATE,
    // DATETIME or TIME it keeps that type. It was a DATE or DATETIME here.
    use elyra_core::ColumnType as T;
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE tx (id INT PRIMARY KEY, v VARCHAR(30), vd VARCHAR(30), n INT, d DATE)",
        "INSERT INTO tx VALUES (1, '2024-01-31', '2024-01-31 10:00:00', 20240131, '2024-01-31')",
        "SET @u = '2024-01-31'",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    use elyra_core::IntervalText::{Item, Stored};
    let text = (T::Text, Some(Item), Some(29));
    let cases: &[(&str, &str, Vec<Typed>)] = &[
        (
            "SELECT '2024-01-31' + INTERVAL 1 DAY, '2024-01-31' + INTERVAL 1 HOUR, \
             INTERVAL 1 MONTH + '2024-01-31', '2024-01-31' + INTERVAL 1.5 SECOND, \
             20240131 + INTERVAL 1 DAY, NULL + INTERVAL 1 DAY, 'abc' + INTERVAL 1 DAY, \
             @u - INTERVAL 1 DAY, ('2024-01-31' + INTERVAL 1 DAY) + INTERVAL 1 HOUR",
            "2024-02-01 2024-01-31 01:00:00 2024-02-29 2024-01-31 00:00:01.500000 2024-02-01 \
             NULL NULL 2024-01-30 2024-02-01 01:00:00",
            vec![text.clone(); 9],
        ),
        (
            "SELECT v + INTERVAL 1 DAY, DATE_ADD(vd, INTERVAL 1 HOUR), DATE_SUB(v, INTERVAL 1 \
             MICROSECOND), ADDDATE(n, 1), SUBDATE(v, INTERVAL '1:1' MINUTE_SECOND), \
             TIMESTAMPADD(MONTH, 1, v), d + INTERVAL 1 DAY, DATE_ADD(d, INTERVAL 1 HOUR) \
             FROM tx",
            "2024-02-01 2024-01-31 11:00:00 2024-01-30 23:59:59.999999 2024-02-01 \
             2024-01-30 23:58:59 2024-02-29 2024-02-01 2024-01-31 01:00:00",
            [
                vec![text.clone(); 6],
                vec![(T::Date, None, None), (T::DateTime, None, None)],
            ]
            .concat(),
        ),
        // Grouped: `MAX(v) + INTERVAL 1 DAY` was a DOUBLE, and its date
        // could not be sent as one; `MAX(d) + ...` is a DATE.
        (
            "SELECT MAX(v) + INTERVAL 1 DAY, MAX(d) + INTERVAL 1 DAY, MAX(v + INTERVAL 1 HOUR) \
             FROM tx",
            "2024-02-01 2024-02-01 2024-01-31 01:00:00",
            vec![text.clone(), (T::Date, None, None), text],
        ),
        // Through a temporary table, as MySQL groups an unindexed column, it
        // is a VARCHAR(29): no longer the STRING.
        (
            "SELECT v + INTERVAL 1 DAY FROM tx GROUP BY v",
            "2024-02-01",
            vec![(T::Text, Some(Stored), Some(29))],
        ),
        (
            "SELECT DISTINCT v + INTERVAL 1 DAY FROM tx",
            "2024-02-01",
            vec![(T::Text, Some(Stored), Some(29))],
        ),
    ];
    for (sql, want, columns) in cases {
        let (got_columns, got) = typed(&e, &s, sql).await;
        assert_eq!(got.join(";"), *want, "{sql}");
        assert_eq!(&got_columns, columns, "{sql}");
    }
    // The value is still the date: in arithmetic it is its number, as in
    // MySQL (`+ 0` of the text would be 2024).
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT ('2024-01-31' + INTERVAL 1 DAY) + 0, (vd + INTERVAL 1 HOUR) + 0 FROM tx"
        )
        .await,
        "20240201 20240131110000"
    );
    // `CREATE TABLE ... AS SELECT` declares it `varchar(29)`, as MySQL does.
    e.execute(
        "CREATE TABLE tcx AS SELECT v + INTERVAL 1 DAY AS a, '2024-01-31' + INTERVAL 1 HOUR AS b, \
         d + INTERVAL 1 DAY AS c, TIME '10:00:00' + INTERVAL '1 1:1:1.5' DAY_MICROSECOND AS t \
         FROM tx",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap();
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT COLUMN_NAME, COLUMN_TYPE FROM information_schema.COLUMNS \
             WHERE TABLE_NAME = 'tcx' ORDER BY ORDINAL_POSITION"
        )
        .await
        .unwrap(),
        ["a varchar(29)", "b varchar(29)", "c date", "t time(6)"]
    );
    assert_eq!(
        one(&e, &s, "SELECT a, b, c, t FROM tcx").await,
        "2024-02-01 2024-01-31 01:00:00 2024-02-01 35:01:01.500000"
    );
}

#[tokio::test]
async fn a_time_moved_by_day_microsecond_is_a_time() {
    // MySQL keeps a TIME a TIME for `DAY_MICROSECOND`, which sits among the
    // time units in its `interval_type`; `DAY_SECOND` and the other `DAY_*`
    // units make it a DATETIME today. It was a DATETIME today.
    let (e, s) = engine().await;
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT TIME '10:00:00' + INTERVAL '1 1:1:1.5' DAY_MICROSECOND, \
             TIME '10:00:00' - INTERVAL '1 1:1:1.5' DAY_MICROSECOND, \
             DATE_ADD(TIME '10:00:00', INTERVAL '-1 0:0:0.000001' DAY_MICROSECOND)"
        )
        .await,
        "35:01:01.500000 -15:01:01.500000 -14:00:00.000001"
    );
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT TIME '10:00:00' + INTERVAL '1 1:1:1' DAY_SECOND"
        )
        .await,
        format!("{} 11:01:01", today(1))
    );
}

#[tokio::test]
async fn a_hex_literal_interval_is_its_number() {
    // `INTERVAL 0x10 DAY` moves 16 days in MySQL, which reads a hex literal
    // as the number its bytes make; it moved none. A compound unit reads it
    // as its text, as before.
    let (e, s) = engine().await;
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT DATE '2024-01-31' + INTERVAL 0x10 DAY, ADDDATE(DATE '2024-01-31', 0x10), \
             TIMESTAMPADD(DAY, 0x10, DATE '2024-01-31'), DATE '2024-01-31' + INTERVAL -0x10 DAY, \
             DATE '2024-01-31' + INTERVAL X'10' SECOND, '2024-01-31' + INTERVAL 0x10 DAY, \
             DATE '2024-01-31' + INTERVAL 0xFFFFFFFFFFFFFFFF DAY, \
             DATE '2024-01-31' + INTERVAL 0x313a32 MINUTE_SECOND"
        )
        .await,
        "2024-02-16 2024-02-16 2024-02-16 2024-01-15 2024-01-31 00:00:16 2024-02-16 \
         2024-01-30 2024-01-31 00:01:02"
    );
    // Leading zero bytes count for nothing; more than eight bytes after them
    // are no number: 0, with warning 1292 (its digits in lower case), so
    // the date does not move. Taking the last eight bytes moved it 16 days.
    for (sql, want, warned) in [
        (
            "SELECT DATE '2024-01-01' + INTERVAL 0x010000000000000010 DAY",
            "2024-01-01",
            vec!["Warning 1292 Truncated incorrect BINARY value: 'x'010000000000000010''"],
        ),
        (
            "SELECT DATE '2024-01-01' - INTERVAL 0x0102030405060708090A DAY",
            "2024-01-01",
            vec!["Warning 1292 Truncated incorrect BINARY value: 'x'0102030405060708090a''"],
        ),
        (
            "SELECT DATE '2024-01-01' + INTERVAL 0x000000000000000010 DAY",
            "2024-01-17",
            vec![],
        ),
        (
            "SELECT ADDDATE(DATE '2024-01-01', 0x00000000000000000000000010)",
            "2024-01-17",
            vec![],
        ),
    ] {
        assert_eq!(one(&e, &s, sql).await, want, "{sql}");
        assert_eq!(warnings(&e, &s).await, warned, "{sql}");
    }
    // A binary string is read as its text: `CAST(0x10 AS BINARY)` is
    // `'\x10'`, no number.
    assert_eq!(
        one(
            &e,
            &s,
            "SELECT DATE '2024-01-31' + INTERVAL CAST(0x10 AS BINARY) DAY, \
             DATE '2024-01-31' + INTERVAL CAST('2' AS BINARY) DAY"
        )
        .await,
        "2024-01-31 2024-02-02"
    );
}

/// An engine with the tables the tests of an interval's text in a query's
/// rows use: `it`, whose `v` is a VARCHAR holding a date, a datetime and
/// NULL, and `s` and `s2`, of text that is and is not that text.
async fn text_engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE it (id INT PRIMARY KEY, v VARCHAR(30), d DATE, dt DATETIME, g INT)",
        "INSERT INTO it VALUES (1, '2024-01-31', '2024-01-31', '2024-01-31 10:00:00', 1), \
         (2, '2024-02-28 05:06:07', '2024-02-28', '2024-02-28 23:59:59', 1), \
         (3, NULL, NULL, NULL, 2)",
        "CREATE TABLE s (id INT PRIMARY KEY, t VARCHAR(30))",
        "INSERT INTO s VALUES (1, '2024-02-01'), (2, '2024-02-29 05:06:07'), \
         (3, '2024-02-01 00:00:00')",
        "CREATE TABLE s2 (id INT PRIMARY KEY, t VARCHAR(30))",
        "INSERT INTO s2 VALUES (1, '2024-02-01'), (2, '2024-2-1'), \
         (3, '2024-02-01 00:00:00'), (4, '2024-01-31')",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

#[tokio::test]
async fn an_interval_over_text_is_its_text_where_rows_meet() {
    // MySQL 8.4.3 writes an interval over a VARCHAR to a temporary table as
    // its text: a set operation's rows, a derived table's, a subquery's are
    // that text, which compares, groups and de-duplicates as text does --
    // the date 2024-02-01 and the text '2024-02-01' are one value. Here the
    // value was the date: `UNION` kept both, `INTERSECT` found neither, a
    // join on the text found no row. Compared with text, the interval is
    // compared as text: `'2024-02-01 00:00:00' + INTERVAL 0 DAY` is not
    // `'2024-02-01'`.
    let (e, s) = text_engine().await;
    let union = "SELECT v + INTERVAL 1 DAY AS x FROM it UNION ALL SELECT '2024-02-01'";
    let cases: &[(String, &str)] = &[
        (
            "SELECT v + INTERVAL 1 DAY FROM it WHERE id = 1 UNION SELECT '2024-02-01'".into(),
            "2024-02-01",
        ),
        (
            "SELECT v + INTERVAL 1 DAY FROM it WHERE id = 1 INTERSECT SELECT '2024-02-01'".into(),
            "2024-02-01",
        ),
        (
            "SELECT v + INTERVAL 1 DAY FROM it WHERE id = 1 EXCEPT SELECT '2024-02-01'".into(),
            "",
        ),
        (
            "SELECT v + INTERVAL 1 DAY FROM it EXCEPT SELECT '2024-02-01'".into(),
            "2024-02-29 05:06:07;NULL",
        ),
        (
            format!("SELECT x, COUNT(*) FROM ({union}) q GROUP BY x ORDER BY x"),
            "NULL 1;2024-02-01 2;2024-02-29 05:06:07 1",
        ),
        (format!("SELECT COUNT(DISTINCT x) FROM ({union}) q"), "2"),
        (
            format!("SELECT DISTINCT x FROM ({union}) q ORDER BY x"),
            "NULL;2024-02-01;2024-02-29 05:06:07",
        ),
        (
            "SELECT x, o FROM (SELECT v + INTERVAL 1 DAY AS x, 2 AS o FROM it WHERE id = 1 \
             UNION ALL SELECT '2024-02-01', 1) q ORDER BY x, o"
                .into(),
            "2024-02-01 1;2024-02-01 2",
        ),
        (
            "SELECT a.id, b.id FROM (SELECT id, v + INTERVAL 1 DAY AS x FROM it) a \
             JOIN (SELECT 7 AS id, '2024-02-01' AS y) b ON a.x = b.y"
                .into(),
            "1 7",
        ),
        (
            "SELECT id FROM s WHERE t IN (SELECT v + INTERVAL 1 DAY FROM it) ORDER BY id".into(),
            "1;2",
        ),
        (
            "SELECT s.id FROM s JOIN it ON s.t = it.v + INTERVAL 1 DAY ORDER BY s.id".into(),
            "1;2",
        ),
        (
            "SELECT t + INTERVAL 0 DAY = '2024-02-01', t + INTERVAL 0 DAY > '2024-02-01', \
             t + INTERVAL 0 DAY BETWEEN '2024-02-01' AND '2024-02-01', \
             t + INTERVAL 0 DAY IN ('2024-02-01', 'x') FROM s ORDER BY id"
                .into(),
            "1 0 1 1;0 1 0 0;0 1 0 0",
        ),
        (
            "SELECT id, COUNT(*) OVER (PARTITION BY t + INTERVAL 0 DAY) FROM s2 ORDER BY id".into(),
            "1 2;2 2;3 1;4 1",
        ),
        (
            "SELECT t + INTERVAL 0 DAY AS k, COUNT(*) FROM s2 GROUP BY k ORDER BY k".into(),
            "2024-01-31 1;2024-02-01 2;2024-02-01 00:00:00 1",
        ),
        // It sorts by its text: `2024-02-01 00:00:00` after `2024-02-01`,
        // where as dates they tied.
        (
            "SELECT id FROM s2 ORDER BY t + INTERVAL 0 DAY DESC, id".into(),
            "3;1;2;4",
        ),
        (
            "SELECT id FROM s2 ORDER BY t + INTERVAL 0 DAY DESC, id LIMIT 2".into(),
            "3;1",
        ),
        (
            "SELECT id, t + INTERVAL 0 DAY AS k FROM s2 ORDER BY k DESC, id".into(),
            "3 2024-02-01 00:00:00;1 2024-02-01;2 2024-02-01;4 2024-01-31",
        ),
        (
            "SELECT id, ROW_NUMBER() OVER (ORDER BY id) FROM s2 \
             ORDER BY t + INTERVAL 0 DAY DESC, id"
                .into(),
            "3 3;1 1;2 2;4 4",
        ),
        // A number made of it is the date's, as MySQL makes one of the
        // interval a derived table merges into the query; of the text it
        // wrote to a temporary table (a LIMIT, a scalar subquery), the
        // text's.
        (
            "SELECT x + 0, -x, x = 20240201 FROM \
             (SELECT v + INTERVAL 1 DAY AS x FROM it WHERE id = 1) q"
                .into(),
            "20240201 -20240201 1",
        ),
        (
            "SELECT x + 0 FROM (SELECT v + INTERVAL 1 DAY AS x FROM it WHERE id = 1 LIMIT 1) q"
                .into(),
            "2024",
        ),
        (
            "SELECT (SELECT v + INTERVAL 1 DAY FROM it WHERE id = 1) + 0".into(),
            "2024",
        ),
    ];
    for (sql, want) in cases {
        let got = rows(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
        assert_eq!(got.join(";"), *want, "{sql}");
    }
    // `CREATE TABLE ... AS SELECT` grouped or de-duplicated declares it
    // `varchar(29)` too; it was `text`.
    for sql in [
        "CREATE TABLE s1 AS SELECT v + INTERVAL 1 DAY AS x FROM it GROUP BY v",
        "CREATE TABLE ct2 AS SELECT DISTINCT v + INTERVAL 1 DAY AS x FROM it",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT TABLE_NAME, COLUMN_TYPE FROM information_schema.COLUMNS \
             WHERE TABLE_NAME IN ('s1', 'ct2') ORDER BY TABLE_NAME"
        )
        .await
        .unwrap(),
        ["ct2 varchar(29)", "s1 varchar(29)"]
    );
    assert_eq!(
        rows(&e, &s, "SELECT x FROM ct2 ORDER BY x").await.unwrap(),
        ["NULL", "2024-02-01", "2024-02-29 05:06:07"]
    );
}

#[tokio::test]
async fn an_interval_over_a_grouped_date_is_a_date() {
    // MySQL 8.4.3 types an interval over `LAST_DAY()`, `DATE()` or a
    // `COALESCE()` of dates as a DATE, aggregated or grouped too. A grouped
    // query types its columns before it runs, and typed every interval
    // there as text.
    use elyra_core::ColumnType as T;
    let (e, s) = text_engine().await;
    let date = (T::Date, None, None);
    let cases: &[(&str, &str, Vec<Typed>)] = &[
        (
            "SELECT LAST_DAY(MAX(d)) + INTERVAL 1 DAY, DATE(MAX(dt)) + INTERVAL 1 DAY, \
             COALESCE(MAX(d), MIN(d)) + INTERVAL 1 DAY, MAX(d) + INTERVAL 1 HOUR FROM it",
            "2024-03-01 2024-02-29 2024-02-29 2024-02-28 01:00:00",
            vec![
                date.clone(),
                date.clone(),
                date.clone(),
                (T::DateTime, None, None),
            ],
        ),
        (
            "SELECT DATE(dt) + INTERVAL 1 DAY FROM it WHERE id < 3 GROUP BY dt ORDER BY dt",
            "2024-02-01;2024-02-29",
            vec![date.clone()],
        ),
        (
            "SELECT DATE(MAX(dt)) + INTERVAL 1 DAY FROM it GROUP BY g ORDER BY g",
            "2024-02-29;NULL",
            vec![date],
        ),
    ];
    for (sql, want, columns) in cases {
        let (got_columns, got) = typed(&e, &s, sql).await;
        assert_eq!(got.join(";"), *want, "{sql}");
        assert_eq!(&got_columns, columns, "{sql}");
    }
}

#[tokio::test]
async fn a_procedures_dates_keep_their_type() {
    // MySQL 8.4.3 keeps a DATE, DATETIME or TIME parameter or local variable
    // that type, and a trigger's NEW.col its column's: an interval over one
    // is that type, and `d + 0` its number. Their values were put into the
    // statement as quoted text, so the interval was the text MySQL makes of
    // one over a VARCHAR (`CREATE TABLE ... AS SELECT` declared varchar(29)),
    // `d + 0` was 2024, and a TIME moved by an hour was NULL.
    use elyra_core::ColumnType as T;
    let (e, s) = text_engine().await;
    for sql in [
        "CREATE PROCEDURE pd(IN p DATE, IN q DATETIME, IN r TIME, IN w VARCHAR(20)) BEGIN \
         DECLARE d DATE DEFAULT '2024-01-31'; \
         SELECT d + INTERVAL 1 DAY AS a, p + INTERVAL 1 DAY AS b, q + INTERVAL 1 HOUR AS c, \
         r + INTERVAL 1 HOUR AS f, w + INTERVAL 1 DAY AS g, DATE_ADD(p, INTERVAL 1 MONTH) AS m, \
         p + 0 AS j; END",
        "CREATE PROCEDURE pc(IN p DATETIME, IN w VARCHAR(20)) BEGIN \
         CREATE TABLE pct AS SELECT p + INTERVAL 1 DAY AS a, w + INTERVAL 1 DAY AS b, p AS c; END",
        "CALL pc('2024-03-31 10:00:00', '2024-03-31')",
        "CREATE TABLE tg (id INT, d DATE, t TIME)",
        "CREATE TABLE tglog (a BIGINT, b VARCHAR(40), c VARCHAR(40))",
        "CREATE TRIGGER tgi AFTER INSERT ON tg FOR EACH ROW INSERT INTO tglog VALUES \
         (NEW.d + 0, NEW.t + INTERVAL 1 HOUR, NEW.d + INTERVAL 1 DAY)",
        "INSERT INTO tg VALUES (1, '2024-01-31', '10:00:00')",
    ] {
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    let (columns, got) = typed(
        &e,
        &s,
        "CALL pd('2024-03-31', '2024-03-31 10:00:00', '10:00:00', '2024-03-31')",
    )
    .await;
    assert_eq!(
        got,
        ["2024-02-01 2024-04-01 2024-03-31 11:00:00 11:00:00 2024-04-01 2024-04-30 20240331"]
    );
    assert_eq!(
        columns[..6],
        [
            (T::Date, None, None),
            (T::Date, None, None),
            (T::DateTime, None, None),
            (T::Time, None, None),
            (T::Text, Some(elyra_core::IntervalText::Item), Some(29)),
            (T::Date, None, None),
        ]
    );
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT COLUMN_NAME, COLUMN_TYPE FROM information_schema.COLUMNS \
             WHERE TABLE_NAME = 'pct' ORDER BY ORDINAL_POSITION"
        )
        .await
        .unwrap(),
        ["a datetime", "b varchar(29)", "c datetime"]
    );
    assert_eq!(
        one(&e, &s, "SELECT a, b, c FROM tglog").await,
        "20240131 11:00:00 2024-02-01"
    );
}

#[tokio::test]
async fn an_aggregate_reads_a_derived_intervals_date() {
    // MySQL 8.4.3's SUM, AVG, STD, VAR_* and BIT_* read an interval over text
    // that a derived table, view or CTE merges into the query as the
    // interval: its date's number (20240201 and 20240229050607), summed as a
    // DOUBLE. Its text's number was summed: 4048, sent as a string. Written
    // to a temporary table first (`LIMIT`, a derived table without `FROM`,
    // `DISTINCT`) it is the text, and its number 2024, as before.
    use elyra_core::ColumnType as T;
    let (e, s) = text_engine().await;
    for sql in [
        "CREATE VIEW itv AS SELECT id, v + INTERVAL 1 DAY AS x FROM it",
        "CREATE TABLE it2 (id INT PRIMARY KEY, v VARCHAR(30))",
        "INSERT INTO it2 VALUES (1, '2024-01-31'), (2, '2024-02-28 05:06:07'), (3, NULL)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    let derived = "(SELECT v + INTERVAL 1 DAY AS x FROM it) q";
    let cases: &[(String, &str)] = &[
        (
            format!("SELECT SUM(x), MAX(x) + 0, AVG(x) FROM {derived}"),
            "20240249290808 2024 10120124645404",
        ),
        (
            format!("SELECT BIT_OR(x), BIT_AND(x), BIT_XOR(x), ROUND(STD(x)) FROM {derived}"),
            "20240230383599 18907209 20240211476390 10120104405203",
        ),
        (
            "SELECT SUM(x), AVG(x) FROM itv".into(),
            "20240249290808 10120124645404",
        ),
        (
            "WITH c AS (SELECT v + INTERVAL 1 DAY AS x FROM it) SELECT SUM(x), AVG(x) FROM c"
                .into(),
            "20240249290808 10120124645404",
        ),
        (
            "SELECT SUM(x), AVG(x) FROM (SELECT v + INTERVAL 1 DAY AS x FROM it LIMIT 5) q".into(),
            "4048 2024",
        ),
        (
            "SELECT SUM(x), x + 0 FROM (SELECT '2024-01-31' + INTERVAL 1 HOUR AS x) q".into(),
            "2024 2024",
        ),
        (format!("SELECT AVG(DISTINCT x) FROM {derived}"), "2024"),
    ];
    for (sql, want) in cases {
        let (columns, got) = typed(&e, &s, sql).await;
        assert_eq!(got.join(";"), *want, "{sql}");
        assert!(
            columns.iter().all(|(ty, ..)| *ty != T::Text),
            "{sql}: {columns:?}"
        );
    }
    // `SUM(v)` over a VARCHAR is a DOUBLE in MySQL; it was text.
    let (columns, got) = typed(&e, &s, "SELECT SUM(v) FROM it2").await;
    assert_eq!(
        (columns[0].0.clone(), got.join(";")),
        (T::Float, "4048".into())
    );
}

#[tokio::test]
async fn a_procedure_keeps_zero_in_date_and_digits() {
    // MySQL 8.4.3, with a procedure created under sql_mode '': a DATE
    // variable keeps a zero month or day ('2024-00-10', '2024-01-00'), and an
    // interval over one is NULL. The zero date took its place. A
    // DATETIME(3) and a TIME(2) parameter keep their digits: the value is
    // rounded to them and the column has 3 and 2 decimals. It had 6.
    let (e, s) = engine().await;
    for sql in [
        "SET sql_mode = ''",
        "CREATE PROCEDURE zq(IN q DATETIME(3), IN r TIME(2)) BEGIN \
         DECLARE e DATE DEFAULT '2024-00-10'; DECLARE f DATE DEFAULT '2024-01-00'; \
         SELECT e, f, e + INTERVAL 1 DAY AS g, q, r, q + INTERVAL 1 SECOND AS h; END",
        "SET sql_mode = DEFAULT",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    let mut results = e
        .execute(
            "CALL zq('2024-01-31 10:00:00.1234', '10:00:00.555')",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
    let Some(QueryResult::Rows(mut stream)) = results
        .drain(..)
        .find(|r| matches!(r, QueryResult::Rows(_)))
    else {
        panic!("no rows");
    };
    let digits: Vec<Option<u8>> = stream.schema.columns[3..]
        .iter()
        .map(|c| c.result_metadata.fractional_digits)
        .collect();
    let row: Vec<String> = stream.next_batch(1).await.unwrap()[0]
        .iter()
        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
        .collect();
    assert_eq!(
        row,
        [
            "2024-00-10",
            "2024-01-00",
            "NULL",
            // The values, which the server sends with the column's digits.
            "2024-01-31 10:00:00.123000",
            "10:00:00.560000",
            "2024-01-31 10:00:01.123000"
        ]
    );
    assert_eq!(digits, [Some(3), Some(2), Some(3)]);
}

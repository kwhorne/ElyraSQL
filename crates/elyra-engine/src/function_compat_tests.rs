//! `COLLATION()`, `CHARSET()` and `COERCIBILITY()`, the ODBC forms `{d '...'}`,
//! and calls of a function that does not exist. Every expected value is what
//! MySQL 8.4.3 gave for the same statement, with the database `elyra` for its
//! own, but where a comment says that ElyraSQL differs.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    (e, s)
}

/// The rows `sql` gives, a row's values joined with ` | `, or its error.
async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for result in e.execute(sql, Privilege::Admin, s).await? {
        if let QueryResult::Rows(mut stream) = result {
            loop {
                let batch = stream.next_batch(256).await?;
                if batch.is_empty() {
                    break;
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(" | ")
                }));
            }
        }
    }
    Ok(out)
}

async fn ok(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    run(e, s, sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
}

async fn error(e: &Engine, s: &Session, sql: &str) -> (u16, String) {
    match run(e, s, sql).await {
        Err(err) => (err.mysql_code(), err.to_string()),
        Ok(rows) => panic!("{sql}: succeeded with {rows:?}"),
    }
}

const CT: &str = "CREATE TABLE ct(i int, v varchar(10), g varchar(10) collate utf8mb4_general_ci, \
     b varchar(10) collate utf8mb4_bin, bl blob, tx text, bi binary(3), d date, dt datetime, \
     tm time, j json, dc decimal(5,2), f double, e enum('a','b'), st set('a','b'), y year)";

/// An expression over `ct`, its collation and its coercibility.
const COLLATIONS: &[(&str, &str, u8)] = &[
    ("i", "binary", 5),
    ("v", "utf8mb4_0900_ai_ci", 2),
    ("b", "utf8mb4_bin", 2),
    ("bl", "binary", 2),
    ("tx", "utf8mb4_0900_ai_ci", 2),
    ("bi", "binary", 2),
    ("d", "binary", 5),
    ("dt", "binary", 5),
    ("tm", "binary", 5),
    ("j", "binary", 2),
    ("dc", "binary", 5),
    ("f", "binary", 5),
    ("e", "utf8mb4_0900_ai_ci", 2),
    ("st", "utf8mb4_0900_ai_ci", 2),
    ("y", "binary", 5),
    ("ct.v", "utf8mb4_0900_ai_ci", 2),
    ("concat(v,'x')", "utf8mb4_0900_ai_ci", 2),
    ("concat(i)", "utf8mb4_0900_ai_ci", 4),
    ("concat(i,'x')", "utf8mb4_0900_ai_ci", 4),
    ("v collate utf8mb4_bin", "utf8mb4_bin", 0),
    ("concat(v,bl)", "binary", 2),
    ("i+1", "binary", 5),
    ("count(*)", "binary", 5),
    ("g like 'a'", "binary", 5),
    ("cast(g as char)", "utf8mb4_0900_ai_ci", 2),
    ("cast(g as binary)", "binary", 2),
    ("date(d)", "binary", 5),
    ("date_format(d,'%Y')", "utf8mb4_0900_ai_ci", 4),
    ("j->'$.a'", "utf8mb4_bin", 2),
    ("j->>'$.a'", "utf8mb4_bin", 4),
    ("json_unquote(j)", "utf8mb4_bin", 4),
    ("lower('x')", "utf8mb4_0900_ai_ci", 4),
    ("left(b,1)", "utf8mb4_bin", 2),
    ("hex(g)", "utf8mb4_0900_ai_ci", 4),
    ("length(g)", "binary", 5),
    ("binary g", "binary", 2),
    ("'a'", "utf8mb4_0900_ai_ci", 4),
    ("1", "binary", 5),
    ("1.5", "binary", 5),
    ("1e3", "binary", 5),
    ("null", "binary", 6),
    ("x'41'", "binary", 4),
    ("0x41", "binary", 4),
    ("b'1'", "binary", 4),
    ("n'a'", "utf8mb3_general_ci", 4),
    ("_binary'a'", "binary", 4),
    ("_utf8mb4'a' collate utf8mb4_bin", "utf8mb4_bin", 0),
    ("'a' collate utf8mb4_general_ci", "utf8mb4_general_ci", 0),
    ("user()", "utf8mb3_general_ci", 3),
    ("current_user()", "utf8mb3_general_ci", 3),
    ("current_user", "utf8mb3_general_ci", 3),
    ("database()", "utf8mb3_general_ci", 3),
    ("version()", "utf8mb3_general_ci", 3),
    ("@@max_connections", "binary", 5),
    ("now()", "binary", 5),
    ("curtime()", "binary", 5),
    ("true", "binary", 5),
    ("1=1", "binary", 5),
    ("md5('a')", "utf8mb4_0900_ai_ci", 4),
    ("concat('a','b')", "utf8mb4_0900_ai_ci", 4),
    ("concat('a',1)", "utf8mb4_0900_ai_ci", 4),
    ("concat(user(),'a')", "utf8mb3_general_ci", 3),
    ("convert('a' using utf8mb4)", "utf8mb4_0900_ai_ci", 2),
    ("convert('a' using binary)", "binary", 2),
    ("cast('a' as char)", "utf8mb4_0900_ai_ci", 2),
    ("cast(1 as char)", "utf8mb4_0900_ai_ci", 2),
    ("cast('a' as date)", "binary", 5),
    ("date '2024-01-01'", "binary", 5),
    ("char(65)", "binary", 4),
    ("unhex('41')", "binary", 4),
    ("hex('a')", "utf8mb4_0900_ai_ci", 4),
    ("aes_encrypt('a','b')", "binary", 4),
    ("compress('a')", "binary", 4),
    ("date_format(now(),'%Y')", "utf8mb4_0900_ai_ci", 4),
    (
        "date_add('2024-01-01',interval 1 day)",
        "utf8mb4_0900_ai_ci",
        4,
    ),
    ("date_add(date '2024-01-01',interval 1 day)", "binary", 5),
    ("json_object()", "utf8mb4_bin", 2),
    ("json_extract('{}','$')", "utf8mb4_bin", 2),
    ("str_to_date('1','%d')", "binary", 5),
    ("coalesce(null,'a')", "utf8mb4_0900_ai_ci", 4),
    ("coalesce(1,'a')", "utf8mb4_0900_ai_ci", 4),
    ("if(1,'a',2)", "utf8mb4_0900_ai_ci", 4),
    ("format(1,2)", "utf8mb4_0900_ai_ci", 4),
    ("space(2)", "utf8mb4_0900_ai_ci", 4),
    ("repeat('a',2)", "utf8mb4_0900_ai_ci", 4),
    ("inet_ntoa(1)", "utf8mb4_0900_ai_ci", 4),
    ("inet6_aton('::1')", "binary", 4),
    ("bin(1)", "utf8mb4_0900_ai_ci", 4),
    ("dayname(now())", "utf8mb4_0900_ai_ci", 4),
    ("collation('a')", "utf8mb3_general_ci", 4),
    ("charset('a')", "utf8mb3_general_ci", 4),
    ("last_insert_id()", "binary", 5),
    ("to_base64('a')", "utf8mb4_0900_ai_ci", 4),
    ("sha2('a',256)", "utf8mb4_0900_ai_ci", 4),
    ("rand()", "binary", 5),
    ("elt(1,'a','b')", "utf8mb4_0900_ai_ci", 4),
    ("quote('a')", "utf8mb4_0900_ai_ci", 4),
    ("export_set(1,'a','b')", "utf8mb4_0900_ai_ci", 4),
    ("make_set(1,'a')", "utf8mb4_0900_ai_ci", 4),
    ("rpad(b,3,v)", "utf8mb4_bin", 2),
    ("elt(1,g,b)", "utf8mb4_bin", 2),
    ("elt(1,'a',b)", "utf8mb4_bin", 2),
    ("repeat(b,2)", "utf8mb4_bin", 2),
    ("substring_index(b,'a',1)", "utf8mb4_bin", 2),
    ("mid(b,1)", "utf8mb4_bin", 2),
    ("any_value(b)", "utf8mb4_bin", 2),
    ("least(b,'a')", "utf8mb4_bin", 2),
    ("concat(v,b)", "utf8mb4_bin", 2),
    ("concat(g,b)", "utf8mb4_bin", 2),
    ("concat(b,bl)", "binary", 2),
    (
        "concat(b,'x' collate utf8mb4_0900_ai_ci)",
        "utf8mb4_0900_ai_ci",
        0,
    ),
    ("concat(b,i)", "utf8mb4_bin", 2),
    ("concat(bl,'x')", "binary", 2),
    ("concat(j,'x')", "utf8mb4_bin", 2),
    ("concat(j,v)", "utf8mb4_bin", 2),
    ("cast(j as json)", "utf8mb4_bin", 2),
    ("cast('{}' as json)", "utf8mb4_bin", 2),
    ("cast(1 as signed)", "binary", 5),
    ("cast('a' as decimal)", "binary", 5),
    ("cast('a' as time)", "binary", 5),
    ("coalesce(j,'a')", "utf8mb4_bin", 2),
    ("ifnull(j,j)", "utf8mb4_bin", 2),
    ("md5(b)", "utf8mb4_0900_ai_ci", 4),
    ("date_format(d,b)", "utf8mb4_0900_ai_ci", 2),
    ("conv(b,10,16)", "utf8mb4_0900_ai_ci", 4),
    ("aes_decrypt(bl,'x')", "binary", 4),
    ("uncompress(bl)", "binary", 4),
    ("from_base64(b)", "binary", 4),
    ("inet6_ntoa(bl)", "utf8mb4_0900_ai_ci", 4),
    ("random_bytes(3)", "binary", 4),
    ("json_type(j)", "utf8mb4_bin", 4),
    ("json_quote(b)", "utf8mb4_bin", 4),
    ("json_pretty(j)", "utf8mb4_bin", 4),
    ("json_keys(j)", "utf8mb4_bin", 2),
    ("json_array()", "utf8mb4_bin", 2),
    ("json_length(j)", "binary", 5),
    ("json_valid(b)", "binary", 5),
    ("json_search(j,'one','a')", "utf8mb4_bin", 2),
    ("concat(d,'x')", "utf8mb4_0900_ai_ci", 4),
    ("if(1,b,1)", "utf8mb4_bin", 2),
    ("if(1,d,b)", "utf8mb4_bin", 2),
    ("case i when 1 then 'x' when 2 then b end", "utf8mb4_bin", 2),
    ("coalesce(i,1)", "binary", 5),
    ("greatest(d,'a')", "utf8mb4_0900_ai_ci", 4),
    ("adddate(b,1)", "utf8mb4_0900_ai_ci", 4),
    ("timestampadd(day,1,b)", "utf8mb4_0900_ai_ci", 4),
    ("timestamp(d)", "binary", 5),
    ("addtime(b,'1:0:0')", "utf8mb4_0900_ai_ci", 4),
    ("addtime(tm,'1:0:0')", "binary", 5),
    ("str_to_date(b,'%Y')", "binary", 5),
    ("monthname(d)", "utf8mb4_0900_ai_ci", 4),
    ("convert_tz(dt,'+00:00','+01:00')", "binary", 5),
    ("concat(null)", "binary", 6),
    ("concat(null,b)", "utf8mb4_bin", 2),
    ("coalesce(null)", "binary", 6),
    ("null+1", "binary", 5),
    ("not b", "binary", 5),
    ("b is null", "binary", 5),
    ("b in ('a')", "binary", 5),
    ("b between 'a' and 'b'", "binary", 5),
    ("b regexp 'a'", "binary", 2),
    ("-b", "binary", 5),
    ("b||'a'", "binary", 5),
    ("regexp_replace(b,'a','b')", "utf8mb4_bin", 2),
    ("regexp_substr(b,'a')", "utf8mb4_bin", 2),
    ("st_astext(point(1,2))", "utf8mb4_0900_ai_ci", 4),
    ("point(1,2)", "binary", 4),
    ("sum(i)", "binary", 5),
    ("avg(i)", "binary", 5),
    ("std(i)", "binary", 5),
    ("extract(day from d)", "binary", 5),
    ("current_role()", "utf8mb3_general_ci", 3),
    ("schema()", "utf8mb3_general_ci", 3),
    ("session_user()", "utf8mb3_general_ci", 3),
    ("connection_id()", "binary", 5),
    ("found_rows()", "binary", 5),
    ("row_count()", "binary", 5),
    ("trim(both 'a' from b)", "utf8mb4_bin", 2),
    ("substring(b from 1 for 1)", "utf8mb4_bin", 2),
    ("substr(b,1,1)", "utf8mb4_bin", 2),
    ("position('a' in b)", "binary", 2),
    ("ceil(1.5)", "binary", 5),
    ("nullif(1,2)", "binary", 5),
    ("greatest(1,2)", "binary", 5),
    ("sec_to_time(1)", "binary", 5),
    ("maketime(1,2,3)", "binary", 5),
    ("makedate(2024,1)", "binary", 5),
    ("from_unixtime(1)", "binary", 5),
    ("from_unixtime(1,'%Y')", "utf8mb4_0900_ai_ci", 4),
    ("last_day(d)", "binary", 5),
    ("utc_date()", "binary", 5),
    ("to_days(d)", "binary", 5),
    ("crc32('a')", "binary", 5),
    ("ucase(b)", "utf8mb4_bin", 2),
    ("lcase(b)", "utf8mb4_bin", 2),
    ("sha(b)", "utf8mb4_0900_ai_ci", 4),
    ("hex(b)", "utf8mb4_0900_ai_ci", 4),
    ("oct(1)", "utf8mb4_0900_ai_ci", 4),
    ("_utf8mb4 x'41'", "utf8mb4_0900_ai_ci", 4),
    ("upper(1)", "utf8mb4_0900_ai_ci", 4),
    ("upper(null)", "binary", 6),
    ("left(1,1)", "utf8mb4_0900_ai_ci", 4),
    ("ifnull(null,null)", "binary", 6),
    ("v collate utf8mb4_0900_ai_ci", "utf8mb4_0900_ai_ci", 0),
    ("dayname(d)", "utf8mb4_0900_ai_ci", 4),
    ("strcmp(b,'a')", "binary", 5),
    ("least(1,'a')", "utf8mb4_0900_ai_ci", 4),
    ("nullif('a',1)", "utf8mb4_0900_ai_ci", 4),
    ("nullif(1,'a')", "binary", 5),
    ("y+0", "binary", 5),
    ("date_sub(dt,interval 1 day)", "binary", 5),
    ("d + interval 1 day", "binary", 5),
    ("'2024-01-01' + interval 1 day", "utf8mb4_0900_ai_ci", 4),
    ("b + interval 1 day", "utf8mb4_0900_ai_ci", 4),
    ("period_add(1,2)", "binary", 5),
    ("ct.b", "utf8mb4_bin", 2),
    ("coalesce(st,'x')", "utf8mb4_0900_ai_ci", 2),
    ("concat(e)", "utf8mb4_0900_ai_ci", 2),
];

/// The character set is the collation's name up to its first `_`.
#[tokio::test]
async fn collation_functions_answer_as_mysql() {
    let (e, s) = engine().await;
    ok(&e, &s, CT).await;
    let insert = "INSERT INTO ct VALUES(1,'a','a','a','a','a','a','2024-01-01','2024-01-01',\
                  '10:00:00','{}',1.5,1.5,'a','a',2024)";
    let mut wrong = Vec::new();
    for rows in ["", insert] {
        if !rows.is_empty() {
            ok(&e, &s, rows).await;
        }
        for (arg, collation, coercibility) in COLLATIONS {
            let charset = collation.split('_').next().unwrap();
            let want = format!("{collation} | {charset} | {coercibility}");
            let sql = format!(
                "SELECT COLLATION({arg}), CHARSET({arg}), COERCIBILITY({arg}) FROM ct LIMIT 1"
            );
            match run(&e, &s, &sql).await {
                Ok(got) if rows.is_empty() && got.is_empty() => {}
                Ok(got) if got == [want.as_str()] => {}
                got => wrong.push(format!("{arg}: {got:?}, want {want}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The static answer is no position: `ORDER BY COERCIBILITY(v)` is not
/// `ORDER BY 2`, and an aggregate's collation leaves the query aggregated.
#[tokio::test]
async fn collation_functions_leave_the_query_as_it_is() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY, a INT, v VARCHAR(5))",
    )
    .await;
    ok(&e, &s, "INSERT INTO t VALUES (1, 9, 'x'), (2, 8, 'y')").await;
    for (sql, want) in [
        (
            "SELECT id, a FROM t ORDER BY COERCIBILITY(v), id",
            vec!["1 | 9", "2 | 8"],
        ),
        ("SELECT COUNT(*) FROM t GROUP BY COERCIBILITY(v)", vec!["2"]),
        ("SELECT COLLATION(COUNT(*)) FROM t", vec!["binary"]),
        (
            "SELECT COLLATION(SUM(a)) FROM t WHERE id > 9",
            vec!["binary"],
        ),
        (
            "SELECT COLLATION(v), COUNT(*) FROM t GROUP BY v",
            vec!["utf8mb4_0900_ai_ci | 1"; 2],
        ),
        (
            "SELECT id FROM t WHERE CHARSET(v) = 'utf8mb4' ORDER BY id",
            vec!["1", "2"],
        ),
    ] {
        assert_eq!(ok(&e, &s, sql).await, want, "{sql}");
    }
    assert_eq!(error(&e, &s, "SELECT COLLATION()").await.0, 1064);
    assert_eq!(error(&e, &s, "SELECT CHARSET('a','b')").await.0, 1064);
}

/// ElyraSQL's own: MySQL answers these, by the argument's static type; here
/// they are refused, not answered from the value.
#[tokio::test]
async fn collation_functions_refuse_what_they_cannot_type() {
    let (e, s) = engine().await;
    ok(&e, &s, CT).await;
    for sql in [
        "SELECT COLLATION((SELECT g FROM ct))",
        "SELECT COLLATION(MAX(b)) FROM ct",
        "SELECT CHARSET(GROUP_CONCAT(b)) FROM ct",
        "SELECT COLLATION(FIRST_VALUE(b) OVER (ORDER BY i)) FROM ct",
    ] {
        assert_eq!(error(&e, &s, sql).await.0, 1235, "{sql}");
    }
}

#[tokio::test]
async fn odbc_forms_are_literals() {
    let (e, s) = engine().await;
    for (sql, want) in [
        ("SELECT {d '2024-01-01'}", "2024-01-01"),
        ("SELECT {D \"2024-01-01\"}", "2024-01-01"),
        ("SELECT { d '20240101' }", "2024-01-01"),
        ("SELECT {d '24-1-1'}", "2024-01-01"),
        ("SELECT {t '10:00:00'}", "10:00:00"),
        ("SELECT {t '1 10:00'}", "34:00:00"),
        ("SELECT {t '-10:00:00'}", "-10:00:00"),
        ("SELECT {t '10:00:00.5'} = TIME '10:00:00.5'", "1"),
        (
            "SELECT {ts '2024-01-01 10:00:00.123456'}",
            "2024-01-01 10:00:00.123456",
        ),
        ("SELECT {ts '20240101100000'}", "2024-01-01 10:00:00"),
        ("SELECT {d '2024-01-01'} + INTERVAL 1 DAY", "2024-01-02"),
        ("SELECT {d '2024-01-01'} = '2024-01-01'", "1"),
        // What is no date is the string, without an error.
        ("SELECT {d '2024-13-01'}", "2024-13-01"),
        ("SELECT {ts '2024-01-01'}", "2024-01-01"),
        ("SELECT {t 'x'}", "x"),
        ("SELECT {d ''}", ""),
        ("SELECT {d 20240101}", "20240101"),
        ("SELECT {ts NULL}", "NULL"),
        // Any other name leaves its expression.
        ("SELECT {fn CONCAT('a','b')}", "ab"),
        ("SELECT {fn 1} + 1", "2"),
        ("SELECT {i 1+2}", "3"),
        ("SELECT '{d ''2024-01-01''}'", "{d '2024-01-01'}"),
        ("SELECT COLLATION({d '2024-01-01'})", "binary"),
    ] {
        assert_eq!(ok(&e, &s, sql).await, [want], "{sql}");
        // A second time: from the plan cache.
        assert_eq!(ok(&e, &s, sql).await, [want], "{sql}");
    }
    ok(&e, &s, "CREATE TABLE odb (d DATE, x INT)").await;
    ok(&e, &s, "INSERT INTO odb VALUES ({d '2024-05-06'}, 1)").await;
    ok(
        &e,
        &s,
        "UPDATE odb SET d = {d '2025-01-01'} WHERE d = {d '2024-05-06'}",
    )
    .await;
    assert_eq!(ok(&e, &s, "SELECT * FROM odb").await, ["2025-01-01 | 1"]);
}

/// 1305 for a function MySQL has not, 1235 for one that only ElyraSQL lacks.
#[tokio::test]
async fn a_function_that_does_not_exist_is_1305() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY, a INT)").await;
    for rows in [false, true] {
        if rows {
            ok(&e, &s, "INSERT INTO t VALUES (1, 2)").await;
        }
        for (sql, name) in [
            ("SELECT nofunc()", "elyra.nofunc"),
            ("SELECT NoFunc(1)", "elyra.NoFunc"),
            ("SELECT `no func`(1)", "elyra.no func"),
            ("SELECT nodb.nofunc(1)", "nodb.nofunc"),
            ("SELECT mysql.nofunc()", "mysql.nofunc"),
            // Before the unknown column in its arguments.
            ("SELECT nofunc(nope) FROM t", "elyra.nofunc"),
            ("SELECT id FROM t WHERE nofunc(id) = 1", "elyra.nofunc"),
            ("SELECT id FROM t ORDER BY nofunc(id)", "elyra.nofunc"),
            ("SELECT id FROM t GROUP BY nofunc(id)", "elyra.nofunc"),
            ("SELECT 1 FROM t WHERE FALSE AND nofunc(1)", "elyra.nofunc"),
            ("SELECT (SELECT nofunc(1))", "elyra.nofunc"),
            ("SELECT SUM(nofunc(1))", "elyra.nofunc"),
            ("INSERT INTO t VALUES (nofunc(1), 1)", "elyra.nofunc"),
            ("CREATE TABLE tx AS SELECT nofunc(1) a", "elyra.nofunc"),
            ("CREATE VIEW vx AS SELECT nofunc(1)", "elyra.nofunc"),
        ] {
            assert_eq!(
                error(&e, &s, sql).await,
                (1305, format!("FUNCTION {name} does not exist")),
                "{sql}"
            );
        }
    }
    // A table that does not exist comes first.
    assert_eq!(error(&e, &s, "SELECT nofunc(1) FROM nope").await.0, 1146);
    // MySQL has it, ElyraSQL does not.
    for sql in [
        "SELECT ST_Buffer('a', 1)",
        "SELECT INET6_ATON('::1')",
        "SELECT WEIGHT_STRING('a')",
        "SELECT ROW_NUMBER() OVER () FROM t a JOIN t b ON a.id = b.id",
        "SELECT DEFAULT(a) FROM t",
    ] {
        assert_eq!(error(&e, &s, sql).await.0, 1235, "{sql}");
    }
}

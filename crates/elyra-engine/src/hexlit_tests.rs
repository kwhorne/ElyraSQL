//! Hex and bit literals read as numbers, and `HEX`, `BIN`, `OCT` and `CONV`
//! of numbers. Every expected value is one MySQL 8.4.3 returned for the same
//! statement.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE q (i INT, u BIGINT UNSIGNED, d DECIMAL(5,2), f DOUBLE, s VARCHAR(10), \
         v VARBINARY(10), KEY(i), KEY(v))",
        "INSERT INTO q VALUES (5,5,5,5,'A','A'),(6,6,6,6,'a','a'),(7,7,7,7,'5','5')",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

/// The rows of the last result of `sql`, each its values joined by a space.
async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let results = e.execute(sql, Privilege::Admin, s).await?;
    // A CALL's own OK comes after its result sets.
    let last = results.into_iter().rev().find_map(|result| match result {
        QueryResult::Rows(stream) => Some(stream),
        _ => None,
    });
    let Some(mut stream) = last else {
        return Ok(Vec::new());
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

async fn check(e: &Engine, s: &Session, sql: &str, want: &[&str]) {
    let got = rows(e, s, sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
    assert_eq!(got, want, "{sql}");
}

async fn code(e: &Engine, s: &Session, sql: &str) -> u16 {
    match rows(e, s, sql).await {
        Ok(rows) => panic!("{sql}: {rows:?}"),
        Err(error) => error.mysql_code(),
    }
}

#[tokio::test]
async fn hex_bin_oct_and_conv_of_numbers() {
    let (e, s) = engine().await;
    let ones = "1".repeat(64);
    let high = format!("1{}", "0".repeat(63));
    let conv = format!("{ones} {high} 1 1100 0 NULL NULL 10 101 {ones} 0");
    for (sql, want) in [
        (
            "SELECT HEX(255), HEX(CAST(255 AS UNSIGNED)), HEX(18446744073709551615), HEX(-1), \
             HEX(TRUE), HEX(0), HEX(NULL), HEX('255')",
            "FF FF FFFFFFFFFFFFFFFF FFFFFFFFFFFFFFFF 1 0 NULL 323535",
        ),
        // A DECIMAL rounds half away from zero, a DOUBLE half to even.
        (
            "SELECT HEX(12.5), HEX(12.4), HEX(-1.5), HEX(-0.4), HEX(0.5), HEX(-0.5), HEX(2.5)",
            "D C FFFFFFFFFFFFFFFE 0 1 FFFFFFFFFFFFFFFF 3",
        ),
        (
            "SELECT HEX(0.5e0), HEX(1.5e0), HEX(2.5e0), HEX(3.5e0), HEX(-2.5e0), HEX(5/2)",
            "0 2 2 4 FFFFFFFFFFFFFFFE 3",
        ),
        (
            "SELECT HEX(1e30), HEX(99999999999999999999.0), HEX(9223372036854775808)",
            "7FFFFFFFFFFFFFFF 7FFFFFFFFFFFFFFF 8000000000000000",
        ),
        (
            "SELECT BIN(18446744073709551615), BIN(9223372036854775808), BIN(1e30), \
             BIN('12abc'), BIN('abc'), BIN(''), BIN(NULL), BIN(2.9e0), BIN(' 5'), \
             BIN('99999999999999999999'), BIN('-99999999999999999999')",
            conv.as_str(),
        ),
        (
            "SELECT OCT(18446744073709551615), OCT(12.5), OCT('9223372036854775808')",
            "1777777777777777777777 14 1000000000000000000000",
        ),
        (
            "SELECT CONV('18446744073709551616',10,16), CONV('',10,2), CONV(b'101',10,2), \
             CONV('9999999999999999999',-10,10), CONV('-9999999999999999999',-10,-10), \
             CONV('-ff',16,-10)",
            "FFFFFFFFFFFFFFFF NULL 101 9223372036854775807 -9223372036854775808 -255",
        ),
        ("SELECT CHAR(0x4142), CHAR(77,121), CHAR(16706)", "AB My AB"),
    ] {
        check(&e, &s, sql, &[want]).await;
    }
}

#[tokio::test]
async fn a_hex_or_bit_literal_is_a_number_where_one_is_computed_with() {
    let (e, s) = engine().await;
    for (sql, want) in [
        (
            "SELECT b'101'+0, 0b101*2, x'05'+1, 0x05 DIV 2, b'101' | 2, b'11' & b'01', -x'05', \
             ~x'0F', HEX(~0b11), b''+0",
            "5 10 6 2 7 1 -5 18446744073709551600 FFFFFFFFFFFFFFFC 0",
        ),
        (
            "SELECT CAST(x'FFFFFFFFFFFFFFFF' AS SIGNED), CAST(b'101' AS UNSIGNED), \
             CAST(x'41' AS CHAR), x'010000000000000000'+0",
            "-1 5 A 0",
        ),
        (
            "SELECT IF(x'00','t','f'), NOT x'05', x'05' AND 1, x'35' IS TRUE, x'00' IS FALSE",
            "f 0 1 1 1",
        ),
        (
            "SELECT ABS(x'05'), ROUND(x'05'), MOD(x'05',3), SUM(x'05'), BIT_COUNT(x'FF'), \
             LEFT('abc',x'02'), SUBSTRING('abcdef',x'02',x'03'), BIN(b'101')",
            "5 5 2 5 8 ab bcd 101",
        ),
        // Against a number it is one, against anything else its bytes.
        (
            "SELECT x'05'=5, 5 IN (x'05'), x'05' BETWEEN 1 AND 6, x'35'='5', x'35'=5, \
             x'0005'=x'05', x'0005'=5, CASE 5 WHEN x'05' THEN 'y' ELSE 'n' END",
            "1 1 1 1 0 0 1 y",
        ),
        // A string to a function that takes either, and to the operator after.
        (
            "SELECT COALESCE(x'05',1)+0, HEX(b'100000001'), LENGTH(b'100000001'), HEX(b''), \
             CONCAT(b'01000001','x'), HEX(LEAST(x'05',3))",
            "0 0101 2  Ax 05",
        ),
        // Bytes that are not a literal are text.
        (
            "SELECT _binary x'35'=5, _binary '5'+0, CAST(x'35' AS BINARY)+0, _binary x'05'+0",
            "1 5 5 0",
        ),
    ] {
        check(&e, &s, sql, &[want]).await;
    }
    rows(&e, &s, "SET @a = x'05', @b = x'35'").await.unwrap();
    check(&e, &s, "SELECT @a+0, @a=5, @b=5, HEX(@a)", &["0 0 1 05"]).await;
}

#[tokio::test]
async fn a_hex_literal_is_compared_with_a_column_by_its_type() {
    let (e, s) = engine().await;
    for (sql, want) in [
        ("SELECT i FROM q WHERE i = x'05'", &["5"][..]),
        ("SELECT i FROM q WHERE i = 0b110", &["6"]),
        ("SELECT i FROM q WHERE x'05' < i ORDER BY i", &["6", "7"]),
        (
            "SELECT i FROM q WHERE u=x'05' OR d=x'06' OR f=x'07' ORDER BY i",
            &["5", "6", "7"],
        ),
        (
            "SELECT i FROM q WHERE i IN (x'05', 7) ORDER BY i",
            &["5", "7"],
        ),
        ("SELECT i FROM q WHERE (i,u) = (x'05',x'05')", &["5"]),
        ("SELECT i FROM q WHERE i+0 = x'05'", &["5"]),
        // Bytes against text and bytes.
        ("SELECT i FROM q WHERE v = x'41'", &["5"]),
        ("SELECT i FROM q WHERE v = x'05'", &[]),
        (
            "SELECT i FROM q WHERE v IN (x'35', x'61') ORDER BY i",
            &["6", "7"],
        ),
        // The column's type, wherever its query gets it from.
        (
            "SELECT k FROM (SELECT i k FROM q) t WHERE k = x'05'",
            &["5"],
        ),
        (
            "WITH c AS (SELECT i k FROM q) SELECT k FROM c WHERE k = x'05'",
            &["5"],
        ),
        (
            "SELECT i FROM q a WHERE EXISTS (SELECT 1 FROM q b WHERE a.i=x'05' AND b.i=x'06')",
            &["5"],
        ),
        (
            "SELECT i FROM q WHERE i=x'05' UNION SELECT i FROM q WHERE i=x'06' ORDER BY i",
            &["5", "6"],
        ),
        ("SELECT COUNT(*) c FROM q HAVING c = x'03'", &["3"]),
        ("SELECT i FROM q ORDER BY i=x'06' DESC, i", &["6", "5", "7"]),
        // A subquery's bytes are no literal: '5' read as text.
        (
            "SELECT i FROM q WHERE i = (SELECT v FROM q WHERE i=7)",
            &["5"],
        ),
    ] {
        check(&e, &s, sql, want).await;
    }
}

#[tokio::test]
async fn a_hex_or_bit_literal_is_stored_as_the_columns_type_reads_it() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE w (i INT PRIMARY KEY, n INT DEFAULT 0x0A, t TINYINT DEFAULT b'11', \
         d DECIMAL(4,1), s VARCHAR(5) DEFAULT x'41', v VARBINARY(5), g INT AS (i + x'01'), \
         CHECK (n <> x'07'))",
        "INSERT INTO w (i,d,v) VALUES (x'01', b'11', b'1000010')",
        "INSERT INTO w (i,n) VALUES (1, 8) ON DUPLICATE KEY UPDATE n = x'0B'",
        "INSERT INTO w (i,n) SELECT 0x02, x'0C'",
        "REPLACE INTO w (i,n,s) VALUES (3, x'0D', x'42')",
        "UPDATE w SET d = x'09', s = x'43' WHERE i = x'03'",
        "ALTER TABLE w ADD z INT DEFAULT x'0F'",
    ] {
        rows(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    let want = [
        "1 11 3 3.0 A B 2 15",
        "2 12 3 NULL A NULL 3 15",
        "3 13 3 9.0 C NULL 4 15",
    ];
    check(&e, &s, "SELECT i,n,t,d,s,v,g,z FROM w ORDER BY i", &want).await;
    assert_eq!(
        code(&e, &s, "INSERT INTO w (i,n) VALUES (4, 7)").await,
        3819
    );
    let too_large = "INSERT INTO w (i) VALUES (x'FFFFFFFFFF')";
    assert_eq!(code(&e, &s, too_large).await, 1264);
    rows(
        &e,
        &s,
        "CREATE PROCEDURE hp(a INT) BEGIN DECLARE v INT DEFAULT x'0A'; DECLARE r VARCHAR(9) \
         DEFAULT 'no'; IF a = x'05' AND v = 0b1010 THEN SET r = 'yes'; END IF; SET v = x'0B'; \
         SELECT r, v; END",
    )
    .await
    .unwrap();
    check(&e, &s, "CALL hp(5)", &["yes 11"]).await;
}

#[tokio::test]
async fn what_is_no_literal_is_refused() {
    let (e, s) = engine().await;
    for (sql, want) in [
        ("SELECT b'102'", 1064),
        ("SELECT x'abc'", 1064),
        ("SELECT 1 UNION SELECT x'abc'", 1064),
        ("SELECT 1 + x'abc'", 1064),
        ("UPDATE q SET i = x'3E8'", 1064),
        // Words, as any other.
        ("SELECT 0b2", 1054),
        ("SELECT 0B11", 1054),
        ("SELECT 0b", 1054),
    ] {
        assert_eq!(code(&e, &s, sql).await, want, "{sql}");
    }
}

#[tokio::test]
async fn alter_table_keeps_a_columns_check() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE ck (i INT)",
        "INSERT INTO ck VALUES (3)",
        "ALTER TABLE ck ADD k INT DEFAULT 5 CHECK (k <> 7), ADD z INT",
        "ALTER TABLE ck MODIFY i INT CHECK (i <> x'09')",
        "ALTER TABLE ck CHANGE z y INT CHECK (y < 5)",
        "INSERT INTO ck VALUES (1,8,1)",
    ] {
        rows(&e, &s, sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    for sql in [
        "INSERT INTO ck VALUES (1,7,1)",
        "INSERT INTO ck VALUES (9,1,1)",
        "INSERT INTO ck VALUES (1,1,6)",
        // A row there is fails it: the column is not added.
        "ALTER TABLE ck ADD m INT DEFAULT 7 CHECK (m <> 7)",
    ] {
        assert_eq!(code(&e, &s, sql).await, 3819, "{sql}");
    }
    check(
        &e,
        &s,
        "SELECT * FROM ck ORDER BY i",
        &["1 8 1", "3 5 NULL"],
    )
    .await;
}

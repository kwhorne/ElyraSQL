//! DECIMAL, FLOAT and DOUBLE columns: their range, and `UNSIGNED`, `ZEROFILL`
//! and `(M,D)`.
//!
//! Every expected row and condition is one MySQL 8.4.3 gave for the same
//! statements in the same order, but for its warnings that a declaration is
//! deprecated (1681), which are not given here.

use super::{Engine, Privilege, QueryResult, Session};

/// What `sql` answers: its rows, its error, and what `SHOW WARNINGS` lists.
async fn answer(e: &Engine, s: &Session, sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    match rows(e, s, sql).await {
        Ok(rows) => out = rows,
        Err(error) => {
            let text = match error.mysql_code() {
                1067 | 1264 | 1265 | 1366 => format!(": {error}"),
                _ => String::new(),
            };
            out.push(format!("ERROR {}{text}", error.mysql_code()));
            return out;
        }
    }
    out.extend(rows(e, s, "SHOW WARNINGS").await.unwrap());
    out
}

async fn rows(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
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
                        .join("|")
                }));
            }
        }
    }
    Ok(out)
}

async fn check(statements: &[(&str, &[&str])]) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for (sql, expected) in statements {
        assert_eq!(answer(&e, &s, sql).await, *expected, "{sql}");
    }
}

/// What each way to write a DECIMAL column makes of a value out of its range,
/// of one with too many decimals, and of text.
#[tokio::test]
async fn a_decimal_outside_its_range_is_refused_or_clipped() {
    check(&[
        ("CREATE TABLE d (a DECIMAL(5,2))", &[]),
        ("INSERT INTO d VALUES (1234.5)", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT INTO d VALUES (1), (-1000)", &["ERROR 1264: Out of range value for column 'a' at row 2"]),
        ("INSERT INTO d VALUES (999.995)", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT INTO d VALUES ('1234.5')", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT INTO d VALUES (1e10)", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT INTO d VALUES (999.994), ('1.005'), (-999.99)", &["Note|1265|Data truncated for column 'a' at row 1", "Note|1265|Data truncated for column 'a' at row 2"]),
        ("INSERT INTO d VALUES ('9x')", &["ERROR 1366: Incorrect decimal value: '9x' for column 'a' at row 1"]),
        ("INSERT INTO d VALUES ('abc')", &["ERROR 1366: Incorrect decimal value: 'abc' for column 'a' at row 1"]),
        ("SELECT a FROM d", &["999.99", "1.01", "-999.99"]),
        ("UPDATE d SET a = a * 10", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("UPDATE IGNORE d SET a = a * 10", &["Warning|1264|Out of range value for column 'a' at row 1", "Warning|1264|Out of range value for column 'a' at row 3"]),
        ("SELECT a FROM d", &["999.99", "10.10", "-999.99"]),
        ("DELETE FROM d", &[]),
        ("INSERT IGNORE INTO d VALUES (1234.5), (-1234.5), ('9999x'), ('9x'), ('abc'), (1.239)", &["Warning|1264|Out of range value for column 'a' at row 1", "Warning|1264|Out of range value for column 'a' at row 2", "Note|1265|Data truncated for column 'a' at row 3", "Warning|1264|Out of range value for column 'a' at row 3", "Note|1265|Data truncated for column 'a' at row 4", "Warning|1366|Incorrect decimal value: 'abc' for column 'a' at row 5", "Note|1265|Data truncated for column 'a' at row 6"]),
        ("SELECT a FROM d", &["999.99", "-999.99", "999.99", "9.00", "0.00", "1.24"]),
        ("SET sql_mode = ''", &[]),
        ("INSERT INTO d VALUES (1234.5)", &["Warning|1264|Out of range value for column 'a' at row 1"]),
        ("UPDATE d SET a = -5000", &["Warning|1264|Out of range value for column 'a' at row 1", "Warning|1264|Out of range value for column 'a' at row 2", "Warning|1264|Out of range value for column 'a' at row 3", "Warning|1264|Out of range value for column 'a' at row 4", "Warning|1264|Out of range value for column 'a' at row 5", "Warning|1264|Out of range value for column 'a' at row 6", "Warning|1264|Out of range value for column 'a' at row 7"]),
        ("SET sql_mode = DEFAULT", &[]),
        ("SELECT a FROM d", &["-999.99", "-999.99", "-999.99", "-999.99", "-999.99", "-999.99", "-999.99"]),
        ("CREATE TABLE s (a INT)", &[]),
        ("INSERT INTO s VALUES (5), (1000)", &[]),
        ("INSERT INTO d SELECT a FROM s", &["ERROR 1264: Out of range value for column 'a' at row 2"]),
        ("PREPARE p FROM 'INSERT INTO d VALUES (?)'", &[]),
        ("SET @v = 1000", &[]),
        ("EXECUTE p USING @v", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("CREATE TABLE q (a DECIMAL(5,2)) SELECT 1234 a", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("CREATE TABLE k (id INT PRIMARY KEY, a DECIMAL(5,2), g DECIMAL(4,2) AS (a * 10) STORED)", &[]),
        ("INSERT INTO k (id, a) VALUES (1, 5), (2, 6)", &[]),
        ("INSERT INTO k (id, a) VALUES (3, 10)", &["ERROR 1264: Out of range value for column 'g' at row 1"]),
        ("UPDATE k SET a = 10", &["ERROR 1264: Out of range value for column 'g' at row 1"]),
        ("UPDATE IGNORE k SET a = 10 WHERE id = 1", &["Warning|1264|Out of range value for column 'g' at row 1"]),
        ("INSERT INTO k (id, a) VALUES (1, 1) ON DUPLICATE KEY UPDATE a = 1000", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT IGNORE INTO k (id, a) VALUES (1, 1) ON DUPLICATE KEY UPDATE a = 1000", &["Warning|1264|Out of range value for column 'a' at row 1", "Warning|1264|Out of range value for column 'g' at row 1"]),
        ("REPLACE INTO k (id, a) VALUES (1, 1), (2, 1000)", &["ERROR 1264: Out of range value for column 'a' at row 2"]),
        ("UPDATE k, s SET k.a = 1000 WHERE k.id = 2 AND s.a = 5", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("CREATE TABLE m (id INT PRIMARY KEY, a DECIMAL(5,2))", &[]),
        ("INSERT INTO m VALUES (1, 1), (2, 2)", &[]),
        ("UPDATE IGNORE m, s SET m.a = 1000 WHERE s.a = 5", &["Warning|1264|Out of range value for column 'a' at row 1", "Warning|1264|Out of range value for column 'a' at row 2"]),
        ("SELECT a FROM m", &["999.99", "999.99"]),
        ("SELECT id, a, g FROM k", &["1|999.99|99.99", "2|6.00|60.00"]),
        ("CREATE TABLE tg (a DECIMAL(5,2))", &[]),
        ("CREATE TRIGGER tgi BEFORE INSERT ON tg FOR EACH ROW SET NEW.a = NEW.a * 100", &[]),
        ("INSERT INTO tg VALUES (1)", &[]),
        ("INSERT INTO tg VALUES (50)", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT IGNORE INTO tg VALUES (50)", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("SELECT a FROM tg", &["100.00"]),
    ])
    .await;
}

/// FLOAT, and FLOAT and DOUBLE with `(M,D)`.
#[tokio::test]
async fn a_float_or_double_has_its_declared_range() {
    check(&[
        (
            "CREATE TABLE f (a FLOAT, b FLOAT(5,2), c DOUBLE(5,2), d DOUBLE)",
            &[],
        ),
        (
            "INSERT INTO f (a) VALUES (1e39)",
            &["ERROR 1264: Out of range value for column 'a' at row 1"],
        ),
        (
            "INSERT INTO f (a) VALUES (1e38 * -10)",
            &["ERROR 1264: Out of range value for column 'a' at row 1"],
        ),
        (
            "INSERT INTO f (b) VALUES (1234.5)",
            &["ERROR 1264: Out of range value for column 'b' at row 1"],
        ),
        (
            "INSERT INTO f (c) VALUES (999.995)",
            &["ERROR 1264: Out of range value for column 'c' at row 1"],
        ),
        (
            "INSERT INTO f (d) VALUES ('1e400')",
            &["ERROR 1264: Out of range value for column 'd' at row 1"],
        ),
        (
            "INSERT INTO f (d) VALUES ('1x')",
            &["ERROR 1265: Data truncated for column 'd' at row 1"],
        ),
        (
            "INSERT INTO f (b, c) VALUES (12.345, 12.345), (12.355, 12.355), (0.125, -999.99)",
            &[],
        ),
        (
            "INSERT IGNORE INTO f (b, c) VALUES (1234.5, -1234.5), ('1e39', 'abc')",
            &[
                "Warning|1264|Out of range value for column 'b' at row 1",
                "Warning|1264|Out of range value for column 'c' at row 1",
                "Warning|1264|Out of range value for column 'b' at row 2",
                "Warning|1265|Data truncated for column 'c' at row 2",
            ],
        ),
        (
            "SELECT c FROM f WHERE c <> 0",
            &["12.35", "12.36", "-999.99", "-999.99"],
        ),
        (
            "INSERT IGNORE INTO f (a) VALUES (1e39)",
            &["Warning|1264|Out of range value for column 'a' at row 1"],
        ),
        (
            "SELECT COUNT(*) FROM f WHERE a > 3.4e38 AND a < 3.5e38",
            &["1"],
        ),
    ])
    .await;
}

/// A literal DEFAULT is held to the type when the column is declared.
#[tokio::test]
async fn a_default_outside_the_range_is_refused() {
    check(&[
        (
            "CREATE TABLE t (a DECIMAL(5,2) DEFAULT 1234.5)",
            &["ERROR 1067: Invalid default value for 'a'"],
        ),
        (
            "CREATE TABLE t (a DECIMAL(5,2) UNSIGNED DEFAULT -1)",
            &["ERROR 1067: Invalid default value for 'a'"],
        ),
        (
            "CREATE TABLE t (a DECIMAL(5,2) DEFAULT 'abc')",
            &["ERROR 1067: Invalid default value for 'a'"],
        ),
        (
            "CREATE TABLE t (f FLOAT DEFAULT 1e39)",
            &["ERROR 1067: Invalid default value for 'f'"],
        ),
        (
            "CREATE TABLE t (f DOUBLE(5,2) DEFAULT 1000)",
            &["ERROR 1067: Invalid default value for 'f'"],
        ),
        ("SET sql_mode = ''", &[]),
        (
            "CREATE TABLE t (a DECIMAL(5,2) DEFAULT 1234.5)",
            &["ERROR 1067: Invalid default value for 'a'"],
        ),
        ("SET sql_mode = DEFAULT", &[]),
        (
            "CREATE TABLE t (a DECIMAL(5,2) DEFAULT 1.239, b INT)",
            &["Note|1265|Data truncated for column 'a' at row 1"],
        ),
        ("INSERT INTO t (b) VALUES (1)", &[]),
        (
            "ALTER TABLE t ADD c DECIMAL(3,1) DEFAULT 100",
            &["ERROR 1067: Invalid default value for 'c'"],
        ),
        (
            "ALTER TABLE t ALTER a SET DEFAULT -1000",
            &["ERROR 1067: Invalid default value for 'a'"],
        ),
        ("ALTER TABLE t ADD c DECIMAL(3,1) DEFAULT 99.9", &[]),
        ("SELECT a, b, c FROM t", &["1.24|1|99.9"]),
        (
            "CREATE TABLE e (a DECIMAL(5,2) DEFAULT (1000 + 234.5), b INT)",
            &[],
        ),
        (
            "INSERT INTO e (b) VALUES (1)",
            &["ERROR 1264: Out of range value for column 'a' at row 1"],
        ),
        (
            "INSERT IGNORE INTO e (b) VALUES (1)",
            &["Warning|1264|Out of range value for column 'a' at row 1"],
        ),
        ("SELECT a FROM e", &["999.99"]),
    ])
    .await;
}

/// MODIFY checks the values there are.
#[tokio::test]
async fn an_altered_column_holds_the_values_to_its_new_type() {
    check(&[
        (
            "CREATE TABLE t (a DECIMAL(6,2), v VARCHAR(10), f DOUBLE)",
            &[],
        ),
        (
            "INSERT INTO t VALUES (1.25, '1.255', 1), (-1000, '2', 1e39)",
            &[],
        ),
        (
            "ALTER TABLE t MODIFY a DECIMAL(5,2)",
            &["ERROR 1264: Out of range value for column 'a' at row 2"],
        ),
        (
            "ALTER TABLE t MODIFY a DECIMAL(6,2) UNSIGNED",
            &["ERROR 1264: Out of range value for column 'a' at row 2"],
        ),
        (
            "ALTER TABLE t MODIFY f FLOAT",
            &["ERROR 1264: Out of range value for column 'f' at row 2"],
        ),
        ("ALTER TABLE t MODIFY f DOUBLE UNSIGNED", &[]),
        (
            "ALTER TABLE t MODIFY f DOUBLE(6,2)",
            &["ERROR 1264: Out of range value for column 'f' at row 2"],
        ),
        ("SELECT COUNT(*) FROM t WHERE f > 1e38", &["1"]),
        (
            "ALTER TABLE t ADD g DECIMAL(4,2) AS (a) STORED",
            &["ERROR 1264: Out of range value for column 'g' at row 2"],
        ),
        ("SELECT a FROM t", &["1.25", "-1000.00"]),
        ("SET sql_mode = ''", &[]),
        (
            "ALTER TABLE t MODIFY a DECIMAL(5,2) UNSIGNED",
            &["Warning|1264|Out of range value for column 'a' at row 2"],
        ),
        ("SET sql_mode = DEFAULT", &[]),
        ("SELECT a FROM t", &["1.25", "0.00"]),
        (
            "SHOW COLUMNS FROM t",
            &[
                "a|decimal(5,2) unsigned|YES||NULL|",
                "v|varchar(10)|YES||NULL|",
                "f|double unsigned|YES||NULL|",
            ],
        ),
    ])
    .await;
}

/// UNSIGNED and ZEROFILL of any numeric type: the declaration, wherever a
/// table is made from another, and the range.
#[tokio::test]
async fn unsigned_and_zerofill_are_kept() {
    check(&[
        ("CREATE TABLE u (a DECIMAL(5,2) UNSIGNED, b FLOAT UNSIGNED, c REAL UNSIGNED ZEROFILL, d NUMERIC(6,2) ZEROFILL, e FIXED(4) UNSIGNED, f DOUBLE PRECISION(8,2) UNSIGNED, g FLOAT(7,3) SIGNED, h INT(6) ZEROFILL, i TINYINT ZEROFILL, j BIGINT ZEROFILL, k FLOAT(30))", &[]),
        ("SHOW COLUMNS FROM u", &["a|decimal(5,2) unsigned|YES||NULL|", "b|float unsigned|YES||NULL|", "c|double unsigned zerofill|YES||NULL|", "d|decimal(6,2) unsigned zerofill|YES||NULL|", "e|decimal(4,0) unsigned|YES||NULL|", "f|double(8,2) unsigned|YES||NULL|", "g|float(7,3)|YES||NULL|", "h|int(6) unsigned zerofill|YES||NULL|", "i|tinyint(3) unsigned zerofill|YES||NULL|", "j|bigint(20) unsigned zerofill|YES||NULL|", "k|double|YES||NULL|"]),
        ("SELECT column_type, numeric_precision, numeric_scale FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'u' ORDER BY ordinal_position", &["decimal(5,2) unsigned|5|2", "float unsigned|12|NULL", "double unsigned zerofill|22|NULL", "decimal(6,2) unsigned zerofill|6|2", "decimal(4,0) unsigned|4|0", "double(8,2) unsigned|8|2", "float(7,3)|7|3", "int(6) unsigned zerofill|10|0", "tinyint(3) unsigned zerofill|3|0", "bigint(20) unsigned zerofill|20|0", "double|22|NULL"]),
        ("CREATE TABLE l LIKE u", &[]),
        ("SHOW COLUMNS FROM l", &["a|decimal(5,2) unsigned|YES||NULL|", "b|float unsigned|YES||NULL|", "c|double unsigned zerofill|YES||NULL|", "d|decimal(6,2) unsigned zerofill|YES||NULL|", "e|decimal(4,0) unsigned|YES||NULL|", "f|double(8,2) unsigned|YES||NULL|", "g|float(7,3)|YES||NULL|", "h|int(6) unsigned zerofill|YES||NULL|", "i|tinyint(3) unsigned zerofill|YES||NULL|", "j|bigint(20) unsigned zerofill|YES||NULL|", "k|double|YES||NULL|"]),
        ("CREATE TABLE c SELECT a, d, h FROM u", &[]),
        ("SHOW COLUMNS FROM c", &["a|decimal(5,2) unsigned|YES||NULL|", "d|decimal(6,2) unsigned zerofill|YES||NULL|", "h|int(6) unsigned zerofill|YES||NULL|"]),
        ("ALTER TABLE c ADD x DECIMAL(3,1) UNSIGNED ZEROFILL, MODIFY a DOUBLE UNSIGNED", &[]),
        ("SHOW COLUMNS FROM c", &["a|double unsigned|YES||NULL|", "d|decimal(6,2) unsigned zerofill|YES||NULL|", "h|int(6) unsigned zerofill|YES||NULL|", "x|decimal(3,1) unsigned zerofill|YES||NULL|"]),
        ("INSERT INTO u (a) VALUES (-0.001)", &["ERROR 1264: Out of range value for column 'a' at row 1"]),
        ("INSERT INTO u (b) VALUES (-1)", &["ERROR 1264: Out of range value for column 'b' at row 1"]),
        ("INSERT INTO u (d) VALUES ('-1')", &["ERROR 1264: Out of range value for column 'd' at row 1"]),
        ("INSERT INTO u (a, b) VALUES (-0.0, -0.0)", &[]),
        ("INSERT IGNORE INTO u (a, b) VALUES (-1, -1)", &["Warning|1264|Out of range value for column 'a' at row 1", "Warning|1264|Out of range value for column 'b' at row 1"]),
        ("INSERT INTO u (a) VALUES (1.5)", &[]),
        ("SELECT a, a - 2, -a FROM u WHERE a IS NOT NULL", &["0.00|-2.00|0.00", "0.00|-2.00|0.00", "1.50|-0.50|-1.50"]),
        ("SELECT COUNT(*) FROM u WHERE a > -1", &["3"]),
        ("/* c */ CREATE TABLE w (a DECIMAL (5 , 2) /* x */ UNSIGNED ZEROFILL COMMENT 'FLOAT UNSIGNED')", &[]),
        ("SHOW COLUMNS FROM w", &["a|decimal(5,2) unsigned zerofill|YES||NULL|"]),
        ("CREATE TABLE x (a FLOAT(54))", &["ERROR 1063"]),
        ("CREATE TABLE x (a FLOAT(5,6))", &["ERROR 1427"]),
        ("CREATE TABLE x (a FLOAT(300,2))", &["ERROR 1439"]),
        ("CREATE TABLE x (a DECIMAL(70,2) UNSIGNED)", &["ERROR 1426"]),
    ])
    .await;
}

/// Parameters, variables and results.
#[tokio::test]
async fn stored_functions_take_unsigned_numbers() {
    check(&[
        ("CREATE FUNCTION fu(x DECIMAL(5,2) UNSIGNED) RETURNS DECIMAL(6,2) UNSIGNED DETERMINISTIC BEGIN DECLARE v DOUBLE(8,2) UNSIGNED DEFAULT 10; RETURN v - x; END", &[]),
        ("SELECT fu(1.5)", &["8.50"]),
        ("SELECT fu(-1)", &["ERROR 1264: Out of range value for column 'x' at row 1"]),
        ("SELECT fu(11)", &["ERROR 1264: Out of range value for column 'fu(11)' at row 1"]),
        ("SELECT dtd_identifier FROM information_schema.routines WHERE routine_schema = DATABASE() AND routine_name = 'fu'", &["decimal(6,2) unsigned"]),
    ])
    .await;
}

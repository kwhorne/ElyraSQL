//! What a statement's names are checked for when it is prepared, by SQL
//! `PREPARE` here (`COM_STMT_PREPARE` runs the same check:
//! `crates/elyra-server/tests/wire.rs`), and the names of columns that hold a
//! parameter. Every expected value is what MySQL 8.4.3 gave for the same
//! statement by both protocols, with the database `elyra` for its own.

use super::{Engine, Identity, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        "CREATE TABLE pt (id INT PRIMARY KEY, a INT, v VARCHAR(10))",
        "CREATE TABLE ps2 (id INT, z INT)",
        "CREATE VIEW pv AS SELECT id, a FROM pt",
        "INSERT INTO pt VALUES (1, 2, 'x')",
        "SET @a = 5",
    ] {
        ok(&e, &s, sql).await;
    }
    (e, s)
}

/// The column names and rows of the last result set `sql` gives.
async fn answer(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<(String, Vec<String>)> {
    let mut out = (String::new(), Vec::new());
    for result in e.execute(sql, Privilege::Admin, s).await? {
        if let QueryResult::Rows(mut stream) = result {
            let names: Vec<_> = stream.schema.columns.iter().map(|c| &*c.name).collect();
            out = (names.join(" | "), Vec::new());
            loop {
                let batch = stream.next_batch(256).await?;
                if batch.is_empty() {
                    break;
                }
                out.1.extend(batch.into_iter().map(|row| {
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

async fn ok(e: &Engine, s: &Session, sql: &str) -> (String, Vec<String>) {
    answer(e, s, sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
}

fn prepare(sql: &str) -> String {
    format!("PREPARE s FROM '{}'", sql.replace('\'', "''"))
}

/// The code, SQLSTATE and text `sql` is refused with when prepared.
async fn refused(e: &Engine, s: &Session, sql: &str) -> (u16, String) {
    match answer(e, s, &prepare(sql)).await {
        Err(err) => {
            let state = match err.mysql_code() {
                1146 | 1109 | 1051 => b"42S02",
                1054 => b"42S22",
                1136 => b"21S01",
                1052 => b"23000",
                1049 | 1142 | 1305 | 1222 => b"42000",
                code => panic!("{sql}: {code} {err}"),
            };
            assert_eq!(err.sqlstate(), state, "{sql}: {err}");
            (err.mysql_code(), err.to_string())
        }
        Ok(_) => panic!("{sql}: prepared"),
    }
}

#[tokio::test]
async fn a_missing_table_is_refused_when_prepared() {
    let (e, s) = engine().await;
    for sql in [
        "SELECT * FROM nope",
        "SELECT nope FROM nope WHERE id = ?",
        "WITH c AS (SELECT id FROM nope) SELECT id FROM c",
        "SELECT 1 FROM pt a, nope",
        "SELECT id, nofunc(id) FROM nope",
        "INSERT INTO nope VALUES (1)",
        "INSERT INTO pt(id) SELECT id FROM nope",
        "REPLACE INTO nope VALUES (1)",
        "UPDATE nope SET a = 1",
        "DELETE FROM nope",
        "CREATE TABLE pc AS SELECT * FROM nope",
        "CREATE TABLE pc LIKE nope",
        "CREATE VIEW pv2 AS SELECT * FROM nope",
        "EXPLAIN SELECT * FROM nope",
    ] {
        assert_eq!(
            refused(&e, &s, sql).await,
            (1146, "Table 'elyra.nope' doesn't exist".into()),
            "{sql}"
        );
    }
    assert_eq!(
        refused(&e, &s, "SELECT * FROM nodb.pt").await,
        (1049, "Unknown database 'nodb'".into())
    );
}

#[tokio::test]
async fn an_unknown_column_is_refused_when_prepared() {
    let (e, s) = engine().await;
    for (sql, name, clause) in [
        ("SELECT nope FROM pt", "nope", "field list"),
        ("SELECT `Nope` FROM pt", "Nope", "field list"),
        ("SELECT pt.nope FROM pt", "pt.nope", "field list"),
        ("SELECT nope.id FROM pt", "nope.id", "field list"),
        ("SELECT nodb.pt.id FROM pt", "nodb.pt.id", "field list"),
        (
            "SELECT id FROM pt WHERE id = ? AND nope = ?",
            "nope",
            "where clause",
        ),
        ("SELECT id FROM pt ORDER BY nope", "nope", "order clause"),
        ("SELECT id FROM pt GROUP BY nope", "nope", "group statement"),
        ("SELECT id FROM pt HAVING nope > 1", "nope", "having clause"),
        (
            "SELECT a.id FROM pt a JOIN ps2 b ON a.id = b.nope",
            "b.nope",
            "on clause",
        ),
        (
            "SELECT id FROM pt a JOIN ps2 b USING (nope)",
            "nope",
            "from clause",
        ),
        (
            "SELECT (SELECT nope FROM ps2) FROM pt",
            "nope",
            "field list",
        ),
        (
            "SELECT id FROM pt WHERE EXISTS (SELECT 1 FROM ps2 WHERE ps2.id = pt.nope)",
            "pt.nope",
            "where clause",
        ),
        (
            "SELECT id FROM (SELECT id FROM pt) q WHERE a = 1",
            "a",
            "where clause",
        ),
        (
            "WITH c AS (SELECT id FROM pt) SELECT a FROM c",
            "a",
            "field list",
        ),
        ("SELECT v FROM pv", "v", "field list"),
        ("SELECT nope FROM pt INTO @x", "nope", "field list"),
        ("INSERT INTO pt(nope) VALUES (1)", "nope", "field list"),
        ("INSERT INTO pt(id) VALUES (nope)", "nope", "field list"),
        (
            "INSERT INTO pt(id) SELECT nope FROM ps2",
            "nope",
            "field list",
        ),
        (
            "INSERT INTO pt(id) VALUES (1) ON DUPLICATE KEY UPDATE nope = 1",
            "nope",
            "field list",
        ),
        (
            "INSERT INTO pt(id) VALUES (1) ON DUPLICATE KEY UPDATE a = nope",
            "nope",
            "field list",
        ),
        ("INSERT INTO pt SET nope = 1", "nope", "field list"),
        ("REPLACE INTO pt(nope) VALUES (1)", "nope", "field list"),
        ("UPDATE pt SET nope = 1", "nope", "field list"),
        ("UPDATE pt SET a = nope", "nope", "field list"),
        ("UPDATE pt SET a = 1 WHERE nope = 1", "nope", "where clause"),
        (
            "UPDATE pt SET a = 1 ORDER BY nope LIMIT 1",
            "nope",
            "order clause",
        ),
        ("DELETE FROM pt WHERE nope = 1", "nope", "where clause"),
        (
            "CREATE TABLE pc AS SELECT nope FROM pt",
            "nope",
            "field list",
        ),
        (
            "CREATE VIEW pv2 AS SELECT nope FROM pt",
            "nope",
            "field list",
        ),
        ("EXPLAIN SELECT nope FROM pt", "nope", "field list"),
    ] {
        assert_eq!(
            refused(&e, &s, sql).await,
            (1054, format!("Unknown column '{name}' in '{clause}'")),
            "{sql}"
        );
    }
}

#[tokio::test]
async fn other_names_and_counts_are_checked_when_prepared() {
    let (e, s) = engine().await;
    for (sql, code, message) in [
        (
            "SELECT id FROM pt JOIN ps2",
            1052,
            "Column 'id' in field list is ambiguous",
        ),
        ("SELECT pt.*, ps2.* FROM pt", 1051, "Unknown table 'ps2'"),
        (
            "DELETE zz FROM pt JOIN ps2",
            1109,
            "Unknown table 'zz' in MULTI DELETE",
        ),
        (
            "INSERT INTO pt VALUES (1)",
            1136,
            "Column count doesn't match value count at row 1",
        ),
        (
            "INSERT INTO pt(id, a) VALUES (1, 2), (3)",
            1136,
            "Column count doesn't match value count at row 2",
        ),
        (
            "SELECT nofunc(nope) FROM pt",
            1305,
            "FUNCTION elyra.nofunc does not exist",
        ),
    ] {
        assert_eq!(refused(&e, &s, sql).await, (code, message.into()), "{sql}");
    }
}

/// MySQL prepares these, though some fail when they run.
#[tokio::test]
async fn what_mysql_prepares_is_prepared() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE pc (id INT)",
        "CREATE TABLE pt (id INT)",
        "ALTER TABLE nope ADD x INT",
        "ALTER TABLE pt DROP nope",
        "DROP TABLE nope",
        "TRUNCATE TABLE nope",
        "CREATE INDEX i ON nope(a)",
        "RENAME TABLE nope TO n2",
        "DROP VIEW nope",
        "ANALYZE TABLE nope",
        "SHOW COLUMNS FROM nope",
        "SHOW CREATE TABLE nope",
        "SELECT id FROM pt HAVING id > ?",
        "SELECT id n FROM pt HAVING n > 1",
        "SELECT (SELECT a FROM ps2 LIMIT 1) FROM pt",
        "SELECT ?",
        "SELECT `?` FROM (SELECT ?) d",
        "SELECT id FROM pt INTO @x",
        "SELECT id FROM pt FOR UPDATE",
        "SELECT * FROM pt NATURAL JOIN ps2",
        "WITH RECURSIVE c AS (SELECT 1 n UNION ALL SELECT n + 1 FROM c WHERE n < ?) \
         SELECT n FROM c",
        "INSERT INTO pt VALUES (?, ?, ?)",
        "INSERT INTO pt VALUES ()",
        "INSERT INTO pt(id, a) VALUES (?, id + 1) ON DUPLICATE KEY UPDATE id = pt.id + a",
        "INSERT INTO pt SET id = ?, a = id + 1",
        "INSERT INTO pt(id, a) VALUES (?, DEFAULT) \
         ON DUPLICATE KEY UPDATE a = VALUES(a) + ?, v = DEFAULT",
        "INSERT INTO pt(id, a) VALUES (?, 7) AS n ON DUPLICATE KEY UPDATE a = n.a + ?",
        "INSERT INTO pt(id, a) SELECT id, z FROM ps2 ON DUPLICATE KEY UPDATE a = ps2.z + ?",
        "UPDATE pt SET a = DEFAULT WHERE id = ?",
        "UPDATE pt a JOIN ps2 b ON a.id = b.id SET a.a = b.z",
        "DELETE a FROM pt a JOIN ps2 b ON a.id = b.id",
        "SELECT table_name FROM information_schema.tables",
        // ElyraSQL's own.
        "CREATE MATERIALIZED VIEW mv AS SELECT id FROM pt",
    ] {
        ok(&e, &s, &prepare(sql)).await;
    }
}

/// The names are looked up again each time: a table made after a refused
/// `PREPARE` is found, as is one only this session has.
#[tokio::test]
async fn a_table_made_later_and_a_temporary_table_are_found() {
    let (e, s) = engine().await;
    let sql = prepare("SELECT n FROM later WHERE id = ?");
    assert!(answer(&e, &s, &sql).await.is_err());
    // A refused PREPARE leaves no statement.
    let error = answer(&e, &s, "EXECUTE s USING @a").await.unwrap_err();
    assert_eq!(error.mysql_code(), 1243);
    for table in ["TABLE later", "TEMPORARY TABLE later"] {
        ok(
            &e,
            &s,
            &format!("CREATE {table} (id INT PRIMARY KEY, n INT)"),
        )
        .await;
        ok(&e, &s, "INSERT INTO later VALUES (5, 6)").await;
        ok(&e, &s, &sql).await;
        assert_eq!(ok(&e, &s, "EXECUTE s USING @a").await.1, ["6"]);
        ok(&e, &s, "DROP TABLE later").await;
        let error = answer(&e, &s, "EXECUTE s USING @a").await.unwrap_err();
        assert_eq!(error.mysql_code(), 1146);
        assert!(answer(&e, &s, &sql).await.is_err());
    }
}

/// `SELECT ... INTO @v` could not be prepared: 1064.
#[tokio::test]
async fn select_into_a_variable_is_prepared() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        &prepare("SELECT id, ? INTO @p, @q FROM pt WHERE a = ?"),
    )
    .await;
    ok(&e, &s, "SET @two = 2").await;
    ok(&e, &s, "EXECUTE s USING @a, @two").await;
    assert_eq!(ok(&e, &s, "SELECT @p, @q").await.1, ["1 | 5"]);
}

/// A check at `PREPARE` raises no warning of its own.
#[tokio::test]
async fn preparing_leaves_no_warnings() {
    let (e, s) = engine().await;
    ok(&e, &s, &prepare("SELECT 1/0, CAST('x' AS SIGNED) FROM pt")).await;
    assert_eq!(ok(&e, &s, "SHOW WARNINGS").await.1, [""; 0]);
}

/// The account's privileges come before the names: a column's error would
/// tell it what a table it may not read has.
#[tokio::test]
async fn privileges_are_checked_when_prepared_and_before_names() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE USER p IDENTIFIED BY 'Passw0rd1'",
        "GRANT SELECT ON pt TO p",
        "GRANT INSERT ON ps2 TO p",
    ] {
        ok(&e, &s, sql).await;
    }
    let c = e.session();
    c.set_identity(Identity {
        user: "p".into(),
        host: "localhost".into(),
        connection_id: 7,
        configured: false,
        instance: crate::users::stored_instance(&c, "p").await.unwrap(),
    });
    let run = async |sql: &str| {
        e.execute_as(&prepare(sql), Privilege::Read, "p", &c)
            .await
            .map(|_| ())
            .map_err(|err| (err.mysql_code(), err.to_string()))
    };
    for (sql, command, table) in [
        ("SELECT * FROM ps2", "SELECT", "ps2"),
        ("SELECT id FROM ps2 WHERE nope = 1", "SELECT", "ps2"),
        ("SELECT id FROM pt JOIN ps2 USING (id)", "SELECT", "ps2"),
        ("SELECT (SELECT z FROM ps2)", "SELECT", "ps2"),
        ("EXPLAIN SELECT * FROM ps2", "SELECT", "ps2"),
        ("INSERT INTO pt VALUES (1, 2, 3)", "INSERT", "pt"),
        ("INSERT INTO ps2 SELECT id, z FROM ps2", "SELECT", "ps2"),
        ("UPDATE pt SET nope = 1", "UPDATE", "pt"),
        ("DELETE FROM ps2 WHERE nope = 1", "DELETE", "ps2"),
        ("REPLACE INTO ps2 VALUES (1, 2)", "DELETE", "ps2"),
        ("SELECT nope FROM pv", "SELECT", "pv"),
    ] {
        assert_eq!(
            run(sql).await,
            Err((
                1142,
                format!("{command} command denied to user 'p'@'localhost' for table '{table}'")
            )),
            "{sql}"
        );
    }
    for sql in [
        "SELECT * FROM pt",
        "INSERT INTO ps2 VALUES (1, 2)",
        "INSERT INTO ps2 SELECT id, a FROM pt",
        // Refused when it runs only, as in MySQL.
        "DROP TABLE pt",
        "TRUNCATE TABLE ps2",
        "ALTER TABLE pt ADD x INT",
    ] {
        assert_eq!(run(sql).await, Ok(()), "{sql}");
    }
    assert_eq!(
        run("SELECT nope FROM pt").await,
        Err((1054, "Unknown column 'nope' in 'field list'".into()))
    );
    // And what it may prepare it still may not run.
    run("DROP TABLE pt").await.unwrap();
    let error = e.execute_as("EXECUTE s", Privilege::Read, "p", &c).await;
    assert_eq!(error.err().map(|err| err.mysql_code()), Some(1142));
}

/// A column that holds a parameter was named by the value (`5`).
#[tokio::test]
async fn a_parameter_names_its_column_by_its_mark() {
    let (e, s) = engine().await;
    for (sql, names, row) in [
        ("SELECT ?", "?", "5"),
        ("SELECT (?)", "?", "5"),
        ("SELECT ? FROM pt", "?", "5"),
        ("SELECT id, ? FROM pt", "id | ?", "1 | 5"),
        ("SELECT ? AS k", "k", "5"),
        ("SELECT ? `v`", "v", "5"),
        ("SELECT '?', ?", "? | ?", "? | 5"),
        ("SELECT /* ? */ ?", "?", "5"),
        ("SELECT COUNT(?) FROM pt", "COUNT(?)", "1"),
        ("SELECT * FROM (SELECT ?) d", "?", "5"),
        ("SELECT `?` FROM (SELECT ?) d", "?", "5"),
        ("WITH c AS (SELECT ?) SELECT * FROM c", "?", "5"),
        ("SELECT DISTINCT ? FROM pt", "?", "5"),
        ("SELECT id, ? FROM pt ORDER BY 2", "id | ?", "1 | 5"),
    ] {
        ok(&e, &s, &prepare(sql)).await;
        // The value a second time, another the third.
        for _ in 0..2 {
            let got = ok(&e, &s, "EXECUTE s USING @a").await;
            assert_eq!(got, (names.into(), vec![row.into()]), "{sql}");
        }
        ok(&e, &s, "SET @n = NULL").await;
        assert_eq!(ok(&e, &s, "EXECUTE s USING @n").await.0, names, "{sql}");
    }
    // A name of its own again when the statement is no longer a prepared one.
    assert_eq!(ok(&e, &s, "SELECT 5").await.0, "5");
    ok(&e, &s, &prepare("CREATE TABLE cz AS SELECT ?, ? AS b")).await;
    ok(&e, &s, "EXECUTE s USING @a, @a").await;
    assert_eq!(
        ok(&e, &s, "SELECT * FROM cz").await,
        ("? | b".into(), vec!["5 | 5".into()])
    );
}

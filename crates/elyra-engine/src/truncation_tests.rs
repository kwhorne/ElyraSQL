//! A string longer than its column's declared length, and the lengths
//! `information_schema.columns` reports. Every expected value is one MySQL
//! 8.4.3 returned for the same statements.
//!
//! Outside strict mode (and with `IGNORE`) MySQL stores the leading part of
//! a string too long, with warning 1265; in strict mode it refuses it with
//! 1406, except that the part cut off a character string may be spaces,
//! which is cut in every mode. The values and errors are checked here, the
//! warnings in `warnings_tests`.

use super::{Engine, Privilege, QueryResult};

async fn engine() -> (Engine, crate::Session) {
    let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let session = engine.session();
    (engine, session)
}

async fn run(e: &Engine, s: &crate::Session, sql: &str) -> QueryResult {
    e.execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
        .remove(0)
}

/// The rows of `sql`, each as its values joined by spaces.
async fn rows(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
    let QueryResult::Rows(mut stream) = run(e, s, sql).await else {
        panic!("expected rows: {sql}");
    };
    let mut out = Vec::new();
    loop {
        let batch = stream.next_batch(256).await.unwrap();
        if batch.is_empty() {
            return out;
        }
        out.extend(batch.into_iter().map(|row| {
            row.iter()
                .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                .collect::<Vec<_>>()
                .join(" ")
        }));
    }
}

/// The error `sql` fails with: its MySQL code and message.
async fn err(e: &Engine, s: &crate::Session, sql: &str) -> (u16, String) {
    let error = e
        .execute(sql, Privilege::Admin, s)
        .await
        .err()
        .unwrap_or_else(|| panic!("expected an error: {sql}"));
    (error.mysql_code(), error.to_string())
}

/// Outside strict mode every string type keeps what fits: characters for
/// CHAR and VARCHAR, bytes for BINARY, VARBINARY, the BLOB family and
/// TINYTEXT -- at a character boundary.
#[tokio::test]
async fn outside_strict_mode_a_long_string_is_cut_to_its_column() {
    let (e, s) = engine().await;
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    run(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY, c CHAR(3), v VARCHAR(3), b BINARY(3), \
         vb VARBINARY(3), tt TINYTEXT, tb TINYBLOB, bl BLOB(100))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO t VALUES (1, 'abcdef', 'ééééé', 'abcdef', 'abcdef', REPEAT('x', 300), \
         REPEAT('y', 300), REPEAT('z', 300))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO t (id, tt, b, vb) VALUES (2, REPEAT('é', 200), 'ab   ', 'ab   ')",
    )
    .await;
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT id, c, v, HEX(b), HEX(vb), LENGTH(tt), CHAR_LENGTH(tt), LENGTH(tb), \
             LENGTH(bl) FROM t ORDER BY id"
        )
        .await,
        [
            "1 abc ééé 616263 616263 255 255 255 255",
            "2 NULL NULL 616220 616220 254 127 NULL NULL"
        ]
    );
}

/// Every write cuts it: each row of a multi-row INSERT, INSERT ... SELECT,
/// UPDATE, a multi-table UPDATE, `ON DUPLICATE KEY UPDATE`, REPLACE and
/// `CREATE TABLE ... SELECT`.
#[tokio::test]
async fn outside_strict_mode_every_write_cuts_it() {
    let (e, s) = engine().await;
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    run(&e, &s, "CREATE TABLE k (id INT PRIMARY KEY, v VARCHAR(3))").await;
    run(
        &e,
        &s,
        "INSERT INTO k VALUES (1, 'abcdef'), (2, 'ab'), (3, 'xyzw')",
    )
    .await;
    assert_eq!(
        rows(&e, &s, "SELECT * FROM k ORDER BY id").await,
        ["1 abc", "2 ab", "3 xyz"]
    );
    run(&e, &s, "UPDATE k SET v = 'qwerty' WHERE id = 2").await;
    run(
        &e,
        &s,
        "INSERT INTO k VALUES (3, 'b') ON DUPLICATE KEY UPDATE v = 'longer'",
    )
    .await;
    run(&e, &s, "REPLACE INTO k VALUES (4, 'replace')").await;
    run(
        &e,
        &s,
        "CREATE TABLE src (id INT PRIMARY KEY, v VARCHAR(20))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO src VALUES (5, 'selected'), (1, 'joined')",
    )
    .await;
    run(&e, &s, "INSERT INTO k SELECT id, v FROM src WHERE id = 5").await;
    run(
        &e,
        &s,
        "UPDATE k JOIN src ON k.id = src.id SET k.v = src.v WHERE k.id = 1",
    )
    .await;
    assert_eq!(
        rows(&e, &s, "SELECT * FROM k ORDER BY id").await,
        ["1 joi", "2 qwe", "3 lon", "4 rep", "5 sel"]
    );
    run(
        &e,
        &s,
        "CREATE TABLE c (v VARCHAR(3)) SELECT 'toolong' AS v",
    )
    .await;
    assert_eq!(rows(&e, &s, "SELECT v FROM c").await, ["too"]);
}

/// In strict mode a string too long is 1406, for TINYTEXT and the BLOB family
/// too, which were stored whole; `IGNORE` cuts it.
#[tokio::test]
async fn in_strict_mode_a_long_string_is_refused_and_ignore_cuts_it() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE t (v VARCHAR(3), tt TINYTEXT, tb TINYBLOB, vb VARBINARY(3))",
    )
    .await;
    for (sql, column) in [
        ("INSERT INTO t (v) VALUES ('abcdef')", "v"),
        ("INSERT INTO t (tt) VALUES (REPEAT('x', 300))", "tt"),
        ("INSERT INTO t (tb) VALUES (REPEAT('x', 300))", "tb"),
        // A binary string's trailing spaces are data.
        ("INSERT INTO t (vb) VALUES ('abc ')", "vb"),
    ] {
        assert_eq!(
            err(&e, &s, sql).await,
            (
                1406,
                format!("Data too long for column '{column}' at row 1")
            ),
            "{sql}"
        );
    }
    assert_eq!(
        err(&e, &s, "INSERT INTO t (v) VALUES ('ab'), ('abcd')").await,
        (1406, "Data too long for column 'v' at row 2".into())
    );
    run(
        &e,
        &s,
        "INSERT IGNORE INTO t VALUES ('abcdef', REPEAT('x', 300), REPEAT('y', 300), 'abcdef')",
    )
    .await;
    assert_eq!(
        rows(&e, &s, "SELECT v, LENGTH(tt), LENGTH(tb), vb FROM t").await,
        ["abc 255 255 abc"]
    );
}

/// What is cut off a character string may be spaces in strict mode too:
/// MySQL stores `'abc  '` in a `VARCHAR(3)` (with note 1265) and a
/// `CHAR(3)` (without one) as `'abc'`. They were 1406.
#[tokio::test]
async fn in_strict_mode_trailing_spaces_are_cut_from_a_character_string() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY, c CHAR(3), v VARCHAR(3), tt TINYTEXT)",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO t VALUES (1, 'abc   ', 'abc  ', CONCAT(REPEAT('x', 255), '   '))",
    )
    .await;
    run(&e, &s, "INSERT INTO t (id, v) VALUES (2, 'ab   ')").await;
    run(&e, &s, "UPDATE t SET v = 'zz     ' WHERE id = 1").await;
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT id, CONCAT('[', c, ']'), CONCAT('[', v, ']'), LENGTH(tt) FROM t ORDER BY id"
        )
        .await,
        ["1 [abc] [zz ] 255", "2 NULL [ab ] NULL"]
    );
    assert_eq!(
        err(&e, &s, "INSERT INTO t (id, c) VALUES (3, 'abc  d')").await,
        (1406, "Data too long for column 'c' at row 1".into())
    );
}

/// `MODIFY` to a shorter string type: refused in strict mode, cut outside
/// it, as MySQL does.
#[tokio::test]
async fn modify_to_a_shorter_type_cuts_outside_strict_mode() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE t (x TEXT)").await;
    run(&e, &s, "INSERT INTO t VALUES (REPEAT('x', 300))").await;
    assert_eq!(
        err(&e, &s, "ALTER TABLE t MODIFY x TINYTEXT").await,
        (1406, "Data too long for column 'x' at row 1".into())
    );
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    run(&e, &s, "ALTER TABLE t MODIFY x TINYTEXT").await;
    assert_eq!(rows(&e, &s, "SELECT LENGTH(x) FROM t").await, ["255"]);
}

/// `CHARACTER_OCTET_LENGTH`, after `CHARACTER_MAXIMUM_LENGTH` as in MySQL:
/// four bytes a utf8mb4 character, the byte limit of a binary string and of
/// the TEXT and BLOB families, NULL for any other type.
#[tokio::test]
async fn information_schema_columns_reports_the_octet_length() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE ic (c CHAR(3), v VARCHAR(10), b BINARY(4), vb VARBINARY(7), \
         tt TINYTEXT, t TEXT, mt MEDIUMTEXT, lt LONGTEXT, tb TINYBLOB, bl BLOB, \
         mb MEDIUMBLOB, lb LONGBLOB, b100 BLOB(100), e ENUM('a','bbb','cc'), \
         st SET('x','yy','zzzz'), e2 ENUM('é',''), j JSON, i INT, d DECIMAL(5,2), \
         dt DATETIME(3), dd DATE, c0 CHAR(0))",
    )
    .await;
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT COLUMN_NAME, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, CHARACTER_OCTET_LENGTH, \
             COLUMN_TYPE FROM information_schema.columns WHERE table_name = 'ic' \
             ORDER BY ORDINAL_POSITION"
        )
        .await,
        [
            "c char 3 12 char(3)",
            "v varchar 10 40 varchar(10)",
            "b binary 4 4 binary(4)",
            "vb varbinary 7 7 varbinary(7)",
            "tt tinytext 255 255 tinytext",
            "t text 65535 65535 text",
            "mt mediumtext 16777215 16777215 mediumtext",
            "lt longtext 4294967295 4294967295 longtext",
            "tb tinyblob 255 255 tinyblob",
            "bl blob 65535 65535 blob",
            "mb mediumblob 16777215 16777215 mediumblob",
            "lb longblob 4294967295 4294967295 longblob",
            "b100 tinyblob 255 255 tinyblob",
            "e enum 3 12 enum('a','bbb','cc')",
            "st set 9 36 set('x','yy','zzzz')",
            "e2 enum 1 4 enum('é','')",
            "j json NULL NULL json",
            "i int NULL NULL int",
            "d decimal NULL NULL decimal(5,2)",
            "dt datetime NULL NULL datetime(3)",
            "dd date NULL NULL date",
            "c0 char 0 0 char(0)",
        ]
    );
}

/// `SELECT *` from `information_schema.columns` has MySQL's 22 columns in
/// MySQL's order. It had 18, in another order, and the rows for
/// information_schema's own views were short of them: selecting those
/// panicked the connection.
#[tokio::test]
async fn information_schema_columns_has_mysqls_columns_in_mysqls_order() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY AUTO_INCREMENT, v VARCHAR(10) COLLATE utf8mb4_bin, \
         d DATETIME(6))",
    )
    .await;
    let QueryResult::Rows(stream) = run(
        &e,
        &s,
        "SELECT * FROM information_schema.columns WHERE table_name = 't'",
    )
    .await
    else {
        panic!("expected rows");
    };
    let names: Vec<&str> = stream
        .schema
        .columns
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "TABLE_CATALOG",
            "TABLE_SCHEMA",
            "TABLE_NAME",
            "COLUMN_NAME",
            "ORDINAL_POSITION",
            "COLUMN_DEFAULT",
            "IS_NULLABLE",
            "DATA_TYPE",
            "CHARACTER_MAXIMUM_LENGTH",
            "CHARACTER_OCTET_LENGTH",
            "NUMERIC_PRECISION",
            "NUMERIC_SCALE",
            "DATETIME_PRECISION",
            "CHARACTER_SET_NAME",
            "COLLATION_NAME",
            "COLUMN_TYPE",
            "COLUMN_KEY",
            "EXTRA",
            "PRIVILEGES",
            "COLUMN_COMMENT",
            "GENERATION_EXPRESSION",
            "SRS_ID",
        ]
    );
    assert_eq!(
        rows(
            &e,
            &s,
            "SELECT * FROM information_schema.columns WHERE table_name = 't' \
             ORDER BY ORDINAL_POSITION"
        )
        .await,
        [
            "def elyra t id 1 NULL NO int NULL NULL 10 0 NULL NULL NULL int PRI \
             auto_increment select,insert,update,references   NULL",
            "def elyra t v 2 NULL YES varchar 10 40 NULL NULL NULL utf8mb4 utf8mb4_bin \
             varchar(10)   select,insert,update,references   NULL",
            // An empty COLUMN_KEY and EXTRA: three spaces.
            "def elyra t d 3 NULL YES datetime NULL NULL NULL NULL 6 NULL NULL \
             datetime(6)   select,insert,update,references   NULL",
        ]
    );
    let own = rows(
        &e,
        &s,
        "SELECT * FROM information_schema.columns WHERE table_schema = 'information_schema'",
    )
    .await;
    assert!(!own.is_empty());
}

/// A spatial column is not held to a TEXT's 65,535 bytes: its WKT can be
/// longer (see `text_limit_tests`).
#[tokio::test]
async fn a_long_geometry_is_not_cut() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE g (id INT PRIMARY KEY, l LINESTRING)").await;
    let wkt = "CONCAT('LINESTRING(', REPEAT('10 10,', 12000), '1 1)')";
    run(&e, &s, &format!("INSERT INTO g VALUES (1, {wkt})")).await;
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    run(&e, &s, &format!("INSERT INTO g VALUES (2, {wkt})")).await;
    assert_eq!(
        rows(&e, &s, "SELECT id, LENGTH(l) FROM g ORDER BY id").await,
        ["1 72015", "2 72015"]
    );
}

/// Declare column `at` of `table` as `data_type` of `maximum`, leaving its
/// rows as they are: a table whose rows ElyraSQL stored before it enforced
/// the limit (a `TINYTEXT` before 1.13.34, a `VARCHAR` written outside
/// strict mode before it).
async fn declare_shorter(
    s: &crate::Session,
    table: &str,
    at: usize,
    data_type: &str,
    maximum: u64,
) {
    let mut declarations = crate::catalog::load_declarations(s, table)
        .await
        .unwrap()
        .unwrap();
    let declaration = &mut declarations.columns[at];
    declaration.data_type = data_type.into();
    declaration.column_type = if data_type == "tinytext" {
        "tinytext".into()
    } else {
        format!("{data_type}({maximum})")
    };
    declaration.character_maximum_length = Some(maximum);
    s.commit_write(
        vec![(
            crate::catalog::coldecl_key(table),
            declarations.encode().unwrap(),
        )],
        vec![],
    )
    .await
    .unwrap();
}

/// A write never changes a value the statement did not write: an UPDATE of
/// another column, or `ON DUPLICATE KEY UPDATE` of another column, leaves a
/// stored string longer than its column as it is, in either mode, where it
/// was cut outside strict mode and refused with 1406 in it.
#[tokio::test]
async fn a_long_value_the_statement_does_not_write_is_left_alone() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE old (id INT PRIMARY KEY, v VARCHAR(10), t TEXT, n INT)",
    )
    .await;
    let long = "a".repeat(300);
    run(
        &e,
        &s,
        &format!("INSERT INTO old VALUES (1, 'abcdef', '{long}', 0)"),
    )
    .await;
    declare_shorter(&s, "old", 1, "varchar", 3).await;
    declare_shorter(&s, "old", 2, "tinytext", 255).await;
    let whole = format!("abcdef {long}");
    for mode in ["STRICT_TRANS_TABLES", ""] {
        run(&e, &s, &format!("SET sql_mode = '{mode}'")).await;
        run(&e, &s, "UPDATE old SET n = n + 1").await;
        run(
            &e,
            &s,
            "INSERT INTO old VALUES (1, 'x', 'y', 0) ON DUPLICATE KEY UPDATE n = n + 1",
        )
        .await;
        run(&e, &s, "UPDATE old SET v = v, t = t").await;
        assert_eq!(
            rows(&e, &s, "SELECT v, t FROM old").await,
            std::slice::from_ref(&whole)
        );
    }
    assert_eq!(rows(&e, &s, "SELECT n FROM old").await, ["4"]);
    // What the statement writes is fitted to the column.
    run(&e, &s, "SET sql_mode = 'STRICT_TRANS_TABLES'").await;
    assert_eq!(err(&e, &s, "UPDATE old SET v = 'ghijkl'").await.0, 1406);
    run(&e, &s, "SET sql_mode = ''").await;
    run(&e, &s, "UPDATE old SET v = 'ghijkl'").await;
    assert_eq!(rows(&e, &s, "SELECT v FROM old").await, ["ghi"]);
}

/// `MODIFY` to a shorter string, or to a `BINARY(n)` that pads, keeps a
/// unique index unique: two values made one are 1062, and the table is left
/// as it was, as MySQL refuses the ALTER. They overwrote one index entry.
#[tokio::test]
async fn modify_that_makes_two_unique_values_one_is_1062() {
    let (e, s) = engine().await;
    run(&e, &s, "SET sql_mode = ''").await;
    run(
        &e,
        &s,
        "CREATE TABLE u (id INT PRIMARY KEY, e VARCHAR(10), UNIQUE KEY (e))",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO u VALUES (1, 'abcdef'), (2, 'abcxyz'), (3, NULL), (4, NULL)",
    )
    .await;
    assert_eq!(
        err(&e, &s, "ALTER TABLE u MODIFY e VARCHAR(3)").await,
        (1062, "Duplicate entry 'abc' for key 'u.e'".to_string())
    );
    assert_eq!(
        rows(&e, &s, "SELECT id, e FROM u ORDER BY id").await,
        ["1 abcdef", "2 abcxyz", "3 NULL", "4 NULL"]
    );
    assert_eq!(
        rows(&e, &s, "SELECT COLUMN_TYPE FROM information_schema.columns WHERE table_name = 'u' AND column_name = 'e'").await,
        ["varchar(10)"]
    );
    // Values that stay apart are cut, NULLs and all.
    run(&e, &s, "DELETE FROM u WHERE id = 2").await;
    run(&e, &s, "ALTER TABLE u MODIFY e VARCHAR(3)").await;
    assert_eq!(
        rows(&e, &s, "SELECT id FROM u WHERE e = 'abc'").await,
        ["1"]
    );

    run(
        &e,
        &s,
        "CREATE TABLE b (id INT PRIMARY KEY, x VARBINARY(3), UNIQUE KEY (x))",
    )
    .await;
    run(&e, &s, "INSERT INTO b VALUES (1, 'a'), (2, X'6100')").await;
    assert_eq!(
        err(&e, &s, "ALTER TABLE b MODIFY x BINARY(3)").await.0,
        1062
    );
    assert_eq!(
        rows(&e, &s, "SELECT id, HEX(x) FROM b ORDER BY id").await,
        ["1 61", "2 6100"]
    );
}

async fn create_statement(e: &Engine, s: &crate::Session, table: &str) -> String {
    let shown = rows(e, s, &format!("SHOW CREATE TABLE {table}")).await;
    shown[0]
        .strip_prefix(&format!("{table} "))
        .unwrap()
        .to_string()
}

/// `SHOW CREATE TABLE` writes an ENUM's and a SET's members as declared,
/// without the CHECK their membership is stored as, so a dump restores the
/// table as it was: it showed `ENUM('SMALL','LARGE')` and the CHECK, and
/// each restore changed the members and added a CHECK. A table from before
/// ENUM and SET were declared as such still shows its TEXT and its CHECK.
#[tokio::test]
async fn show_create_table_round_trips_enum_and_set() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE en (id INT PRIMARY KEY, sz ENUM('small','Large','it''s') NOT NULL DEFAULT 'small', st SET('a','b'), CHECK (id > 0))",
    )
    .await;
    let shown = create_statement(&e, &s, "en").await;
    assert!(
        shown.contains("`sz` ENUM('small','Large','it''s') NOT NULL DEFAULT 'small'"),
        "{shown}"
    );
    assert!(shown.contains("`st` SET('a','b')"), "{shown}");
    assert_eq!(shown.matches("CHECK").count(), 1, "{shown}");
    // Restored under another name, it is the same table.
    run(&e, &s, &shown.replacen("`en`", "`en2`", 1)).await;
    assert_eq!(
        create_statement(&e, &s, "en2").await,
        shown.replacen("`en`", "`en2`", 1)
    );
    assert_eq!(
        err(&e, &s, "INSERT INTO en2 VALUES (1, 'medium', NULL)")
            .await
            .0,
        1265
    );

    // As a table from before 1.13.34 has it.
    let mut declarations = crate::catalog::load_declarations(&s, "en")
        .await
        .unwrap()
        .unwrap();
    for at in [1, 2] {
        declarations.columns[at].data_type = "text".into();
        declarations.columns[at].column_type = "text".into();
    }
    s.commit_write(
        vec![(
            crate::catalog::coldecl_key("en"),
            // In that release's layout: the declarations alone.
            bincode::serialize(&declarations.columns).unwrap(),
        )],
        vec![],
    )
    .await
    .unwrap();
    let old = create_statement(&e, &s, "en").await;
    // A `text` of that release holds any length, so it is shown as the
    // `LONGTEXT` it behaves as (see `text_limit_tests`).
    assert!(old.contains("`sz` LONGTEXT NOT NULL"), "{old}");
    assert_eq!(old.matches("CHECK").count(), 3, "{old}");
    run(&e, &s, &old.replacen("`en`", "`en3`", 1)).await;
    assert_eq!(
        create_statement(&e, &s, "en3").await,
        old.replacen("`en`", "`en3`", 1)
    );
}

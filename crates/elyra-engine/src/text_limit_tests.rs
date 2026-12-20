//! A plain `TEXT` holds 65,535 bytes, `TEXT(n)` is the smallest TEXT type
//! that holds `n` characters, and spatial columns and `CREATE TABLE ...
//! SELECT` columns are declared as MySQL declares them. Every expected value
//! is one MySQL 8.4.3 returned for the same statements.
//!
//! A table from before these declarations declared a spatial column, an
//! ENUM/SET and some `CREATE TABLE ... SELECT` columns `text`, like a TEXT:
//! such a `text` keeps holding a value of any length.

use super::{Engine, Privilege, QueryResult};

async fn engine() -> (Engine, crate::Session) {
    let engine = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let session = engine.session();
    (engine, session)
}

/// The rows of `sql` (none for a statement without), each as its values
/// joined by spaces.
async fn run(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
    let result = e
        .execute(sql, Privilege::Admin, s)
        .await
        .unwrap_or_else(|err| panic!("{sql}\n  -> {err}"))
        .remove(0);
    let QueryResult::Rows(mut stream) = result else {
        return Vec::new();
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

/// What `SHOW WARNINGS` lists after `sql`.
async fn warnings(e: &Engine, s: &crate::Session, sql: &str) -> Vec<String> {
    run(e, s, sql).await;
    run(e, s, "SHOW WARNINGS").await
}

/// `Field Type` of each column of `table`.
async fn types(e: &Engine, s: &crate::Session, table: &str) -> Vec<String> {
    run(e, s, &format!("SHOW COLUMNS FROM {table}"))
        .await
        .into_iter()
        .map(|row| {
            row.split(' ')
                .take_while(|word| !matches!(*word, "YES" | "NO"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Declare the columns `at` of `table` `text`, and store the declarations
/// as a release from before the `text` limit stored them: a spatial column,
/// an ENUM and a TEXT were all `text` there.
async fn declare_as_before(s: &crate::Session, table: &str, at: &[usize]) {
    let mut declarations = crate::catalog::load_declarations(s, table)
        .await
        .unwrap()
        .unwrap();
    for &i in at {
        let declaration = &mut declarations.columns[i];
        declaration.data_type = "text".into();
        declaration.column_type = "text".into();
        declaration.character_maximum_length = Some(65_535);
    }
    // The older layout: the declarations alone, without their flags.
    s.commit_write(
        vec![(
            crate::catalog::coldecl_key(table),
            bincode::serialize(&declarations.columns).unwrap(),
        )],
        vec![],
    )
    .await
    .unwrap();
}

const TOO_LONG: &str = "Data too long for column 'a' at row 1";
const CUT: &str = "Warning 1265 Data truncated for column 'a' at row 1";
const SPACES_CUT: &str = "Note 1265 Data truncated for column 'a' at row 1";

/// In strict mode a TEXT over 65,535 bytes is 1406, but for spaces, which
/// are cut with a note; `IGNORE` cuts it at a character boundary.
#[tokio::test]
async fn in_strict_mode_a_text_over_65535_bytes_is_1406() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY, a TEXT)").await;
    let (code, message) = err(&e, &s, "INSERT INTO t VALUES (1, REPEAT('x', 65536))").await;
    assert_eq!((code, message.as_str()), (1406, TOO_LONG));
    run(&e, &s, "INSERT INTO t VALUES (2, REPEAT('x', 65535))").await;
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT INTO t VALUES (3, CONCAT(REPEAT('x', 65535), '   '))"
        )
        .await,
        [SPACES_CUT]
    );
    assert_eq!(
        err(&e, &s, "INSERT INTO t VALUES (4, REPEAT('é', 32768))")
            .await
            .0,
        1406
    );
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT IGNORE INTO t VALUES (5, REPEAT('é', 32768))"
        )
        .await,
        [CUT]
    );
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT IGNORE INTO t VALUES (6, CONCAT(REPEAT('x', 65534), 'é'))"
        )
        .await,
        [CUT]
    );
    assert_eq!(
        err(&e, &s, "UPDATE t SET a = REPEAT('y', 70000) WHERE id = 2")
            .await
            .0,
        1406
    );
    assert_eq!(
        warnings(
            &e,
            &s,
            "UPDATE IGNORE t SET a = REPEAT('y', 70000) WHERE id = 2"
        )
        .await,
        [CUT]
    );
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT id, LENGTH(a), CHAR_LENGTH(a), RIGHT(a, 2) FROM t ORDER BY id"
        )
        .await,
        [
            "2 65535 65535 yy",
            "3 65535 65535 xx",
            "5 65534 32767 éé",
            "6 65534 65534 xx",
        ]
    );
}

/// Outside strict mode a TEXT keeps its first 65,535 bytes, with warning
/// 1265, or note 1265 when what is cut is spaces.
#[tokio::test]
async fn outside_strict_mode_a_text_is_cut_to_65535_bytes() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE t (id INT PRIMARY KEY, a TEXT)").await;
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    assert_eq!(
        warnings(&e, &s, "INSERT INTO t VALUES (7, REPEAT('z', 65540))").await,
        [CUT]
    );
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT INTO t VALUES (8, CONCAT(REPEAT('z', 65535), '  '))"
        )
        .await,
        [SPACES_CUT]
    );
    assert_eq!(
        warnings(
            &e,
            &s,
            "INSERT INTO t VALUES (9, CONCAT(REPEAT('z', 65535), '  x'))"
        )
        .await,
        [CUT]
    );
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT id, LENGTH(a), RIGHT(a, 2) FROM t ORDER BY id"
        )
        .await,
        ["7 65535 zz", "8 65535 zz", "9 65535 zz"]
    );
}

/// `TEXT(n)` is the smallest TEXT type that holds `n` characters, four bytes
/// each in utf8mb4, or one in latin1: `TEXT(63)` is 252 bytes, a TINYTEXT.
#[tokio::test]
async fn text_of_a_length_is_the_smallest_type_that_holds_it() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE b (a TEXT(63), b TEXT(64), c TEXT(16383), d TEXT(16384), \
         e TEXT(4194303), f TEXT(4194304), g TEXT(255) CHARACTER SET latin1, \
         h TEXT(256) CHARACTER SET latin1, i TEXT(65535) CHARACTER SET latin1, \
         j TEXT(65536) CHARACTER SET latin1, k TEXT(0), \
         l TEXT(4294967295) CHARACTER SET latin1, m TEXT (20), n text(1073741824))",
    )
    .await;
    assert_eq!(
        types(&e, &s, "b").await,
        [
            "a tinytext",
            "b text",
            "c text",
            "d mediumtext",
            "e mediumtext",
            "f longtext",
            "g tinytext",
            "h text",
            "i text",
            "j mediumtext",
            "k tinytext",
            "l longtext",
            "m tinytext",
            "n longtext",
        ]
    );
    // It holds what that type holds.
    run(&e, &s, "CREATE TABLE t (a TEXT(100))").await;
    assert_eq!(
        err(&e, &s, "INSERT INTO t VALUES (REPEAT('x', 65536))")
            .await
            .0,
        1406
    );
    // A key part on a column named `text` is a prefix length, not a type.
    run(
        &e,
        &s,
        "CREATE TABLE k (`text` TEXT(10), KEY ki (`text`(5)), KEY kj (text(5)))",
    )
    .await;
    run(
        &e,
        &s,
        "ALTER TABLE k ADD COLUMN x TEXT(70000), MODIFY `text` TEXT(16384)",
    )
    .await;
    assert_eq!(
        types(&e, &s, "k").await,
        ["text mediumtext", "x mediumtext"]
    );
}

/// A spatial column is declared as MySQL declares it: its own type, without
/// a length or a character set. It was `text`. Its WKT is not held to a
/// TEXT's length.
#[tokio::test]
async fn a_spatial_column_has_its_own_type() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE g (id INT PRIMARY KEY, p POINT, gg GEOMETRY, pl POLYGON, ls LINESTRING, \
         mp MULTIPOINT, mls MULTILINESTRING, mpl MULTIPOLYGON, gc GEOMETRYCOLLECTION, \
         gc2 GEOMCOLLECTION, t TEXT)",
    )
    .await;
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT COLUMN_NAME, DATA_TYPE, COLUMN_TYPE, CHARACTER_MAXIMUM_LENGTH, \
             CHARACTER_OCTET_LENGTH, CHARACTER_SET_NAME, COLLATION_NAME \
             FROM information_schema.columns WHERE table_name = 'g' AND COLUMN_NAME <> 'id' \
             ORDER BY ORDINAL_POSITION"
        )
        .await,
        [
            "p point point NULL NULL NULL NULL",
            "gg geometry geometry NULL NULL NULL NULL",
            "pl polygon polygon NULL NULL NULL NULL",
            "ls linestring linestring NULL NULL NULL NULL",
            "mp multipoint multipoint NULL NULL NULL NULL",
            "mls multilinestring multilinestring NULL NULL NULL NULL",
            "mpl multipolygon multipolygon NULL NULL NULL NULL",
            "gc geomcollection geomcollection NULL NULL NULL NULL",
            "gc2 geomcollection geomcollection NULL NULL NULL NULL",
            "t text text 65535 65535 utf8mb4 utf8mb4_0900_ai_ci",
        ]
    );
    assert_eq!(
        types(&e, &s, "g").await[1..4],
        ["p point", "gg geometry", "pl polygon"]
    );
    let wkt = "CONCAT('LINESTRING(', REPEAT('10 10,', 12000), '1 1)')";
    run(&e, &s, &format!("INSERT INTO g (id, ls) VALUES (1, {wkt})")).await;
    assert_eq!(run(&e, &s, "SELECT LENGTH(ls) FROM g").await, ["72015"]);
}

/// A table whose declarations were stored before the TEXT limit: its `text`
/// columns -- a spatial column, an ENUM and a TEXT alike -- keep holding a
/// value of any length, also after an ALTER rewrites the declarations. A
/// TEXT added to it, or one it is modified to, has the limit.
#[tokio::test]
async fn a_text_declared_before_the_limit_holds_any_length() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE old (id INT PRIMARY KEY, ls LINESTRING, e ENUM('a','b'), t TEXT, \
         tt TINYTEXT)",
    )
    .await;
    declare_as_before(&s, "old", &[1, 2, 3]).await;
    assert_eq!(
        types(&e, &s, "old").await,
        ["id int", "ls text", "e text", "t text", "tt tinytext"]
    );
    let wkt = "CONCAT('LINESTRING(', REPEAT('10 10,', 12000), '1 1)')";
    run(
        &e,
        &s,
        &format!("INSERT INTO old (id, ls, t) VALUES (1, {wkt}, REPEAT('x', 70000))"),
    )
    .await;
    // The TINYTEXT still has its limit.
    assert_eq!(
        err(
            &e,
            &s,
            "INSERT INTO old (id, tt) VALUES (9, REPEAT('x', 256))"
        )
        .await
        .0,
        1406
    );
    run(&e, &s, "ALTER TABLE old ADD COLUMN nt TEXT").await;
    run(
        &e,
        &s,
        &format!("INSERT INTO old (id, ls, t) VALUES (2, {wkt}, REPEAT('x', 70000))"),
    )
    .await;
    assert_eq!(
        err(
            &e,
            &s,
            "INSERT INTO old (id, nt) VALUES (3, REPEAT('x', 65536))"
        )
        .await
        .0,
        1406
    );
    // Copied by `CREATE TABLE ... SELECT` and `LIKE`, it is still unlimited.
    run(&e, &s, "CREATE TABLE copied AS SELECT id, ls, t FROM old").await;
    run(&e, &s, "CREATE TABLE liked LIKE old").await;
    run(
        &e,
        &s,
        &format!("INSERT INTO copied VALUES (3, {wkt}, REPEAT('x', 70000))"),
    )
    .await;
    run(
        &e,
        &s,
        &format!("INSERT INTO liked (id, ls, t) VALUES (3, {wkt}, REPEAT('x', 70000))"),
    )
    .await;
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT id, LENGTH(ls), LENGTH(t) FROM old ORDER BY id"
        )
        .await,
        ["1 72015 70000", "2 72015 70000"]
    );
    assert_eq!(
        run(
            &e,
            &s,
            "SELECT LENGTH(ls), LENGTH(t) FROM copied ORDER BY id"
        )
        .await,
        ["72015 70000", "72015 70000", "72015 70000"]
    );
    assert_eq!(
        run(&e, &s, "SELECT LENGTH(ls), LENGTH(t) FROM liked").await,
        ["72015 70000"]
    );
    // Modified to a TEXT, a column has the limit from then on.
    run(&e, &s, "DELETE FROM old").await;
    run(&e, &s, "ALTER TABLE old MODIFY t TEXT").await;
    assert_eq!(
        err(
            &e,
            &s,
            "INSERT INTO old (id, t) VALUES (4, REPEAT('x', 65536))"
        )
        .await
        .0,
        1406
    );
}

/// `CREATE TABLE ... SELECT` declares a column it takes as it is from a
/// table as that column is declared, with its limit, as MySQL does. Every
/// column was `text`, `bigint`, `datetime`, `blob` or `decimal` before, with
/// no limit.
#[tokio::test]
async fn create_table_select_keeps_the_declarations_of_the_columns_it_copies() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE src (a VARCHAR(5), b LONGTEXT, c TEXT, d INT, e TINYTEXT, \
         f MEDIUMTEXT, p POINT, en ENUM('x','yy'), dt DATETIME(3), bl BLOB, dc DECIMAL(6,2), \
         ch CHAR(4), ti TINYINT, bo BOOL, ui INT UNSIGNED, y YEAR, tm TIME(2), j JSON, \
         vb VARBINARY(7), gc GEOMCOLLECTION)",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO src VALUES ('abc', 'long', 'txt', 1, 'tt', 'mm', 'POINT(1 2)', 'x', \
         '2024-01-02 03:04:05.678', 'b', 1.5, 'c', 3, 1, 7, 2024, '01:02:03.45', '{\"a\":1}', \
         'vb', NULL)",
    )
    .await;
    let mysql = [
        "a varchar(5)",
        "b longtext",
        "c text",
        "d int",
        "e tinytext",
        "f mediumtext",
        "p point",
        "en enum('x','yy')",
        "dt datetime(3)",
        "bl blob",
        "dc decimal(6,2)",
        "ch char(4)",
        "ti tinyint",
        "bo tinyint(1)",
        "ui int unsigned",
        "y year",
        "tm time(2)",
        "j json",
        "vb varbinary(7)",
        "gc geomcollection",
    ];
    run(&e, &s, "CREATE TABLE c4 AS SELECT * FROM src").await;
    assert_eq!(types(&e, &s, "c4").await, mysql);
    run(
        &e,
        &s,
        "CREATE TABLE c3 AS SELECT a, b, c, d, e, f, p, en, dt, bl, dc, ch, ti, bo, ui, y, tm, \
         j, vb, gc FROM src",
    )
    .await;
    assert_eq!(types(&e, &s, "c3").await, mysql);
    run(
        &e,
        &s,
        "CREATE TABLE c7 AS SELECT s.a, s.p AS pp, t.c FROM src s JOIN src t ON s.d = t.d",
    )
    .await;
    assert_eq!(
        types(&e, &s, "c7").await,
        ["a varchar(5)", "pp point", "c text"]
    );
    // The rows are copied as they are.
    assert_eq!(
        run(&e, &s, "SELECT * FROM c3").await,
        run(&e, &s, "SELECT * FROM src").await
    );
    // The copied declarations hold, as in MySQL.
    assert_eq!(
        err(&e, &s, "INSERT INTO c3 (a) VALUES ('abcdef')").await,
        (1406, TOO_LONG.into())
    );
    assert_eq!(
        err(&e, &s, "INSERT INTO c3 (c) VALUES (REPEAT('x', 65536))")
            .await
            .0,
        1406
    );
    assert_eq!(
        err(&e, &s, "INSERT INTO c3 (ti) VALUES (300)").await.0,
        1264
    );
    run(&e, &s, "INSERT INTO c3 (b) VALUES (REPEAT('x', 65536))").await;
}

/// The stored layout of a table's declarations: the declarations, then a
/// flags byte each. The older layout -- the declarations alone -- reads
/// with every `text` unlimited, and a release from before the flags reads
/// the newer layout.
#[test]
fn declarations_round_trip_and_read_in_the_older_layout() {
    use crate::catalog::{ColumnDeclaration, ColumnDeclarations};
    let text = |unlimited_text| ColumnDeclaration {
        data_type: "text".into(),
        column_type: "text".into(),
        character_maximum_length: Some(65_535),
        numeric_precision: None,
        numeric_scale: None,
        unlimited_text,
    };
    let declarations = ColumnDeclarations {
        columns: vec![text(false), text(true)],
    };
    let bytes = declarations.encode().unwrap();
    let read = ColumnDeclarations::decode(&bytes).unwrap();
    assert_eq!(
        read.columns
            .iter()
            .map(|c| c.unlimited_text)
            .collect::<Vec<_>>(),
        [false, true]
    );
    // As a release from before the flags reads them.
    let older: Vec<ColumnDeclaration> = bincode::deserialize(&bytes).unwrap();
    assert_eq!(older, declarations.columns);
    // As a release from before the flags wrote them.
    let older = bincode::serialize(&declarations.columns).unwrap();
    let read = ColumnDeclarations::decode(&older).unwrap();
    assert!(read.columns.iter().all(|c| c.unlimited_text));
    assert!(ColumnDeclarations::decode(b"\x01").is_none());
}

/// Remove the stored declarations of `table` (and its integer widths), as a
/// table has them from before declarations were stored, or from `CREATE
/// TABLE ... SELECT` before this release.
async fn without_declarations(s: &crate::Session, table: &str) {
    s.commit_write(
        vec![],
        vec![
            crate::catalog::coldecl_key(table),
            crate::catalog::colwidth_key(table),
        ],
    )
    .await
    .unwrap();
}

/// Rewrite the declaration of column `at` of `table`, leaving its rows as
/// they are: values an earlier release stored past what it now declares.
async fn redeclare(s: &crate::Session, table: &str, at: usize, data_type: &str, column_type: &str) {
    let mut declarations = crate::catalog::load_declarations(s, table)
        .await
        .unwrap()
        .unwrap();
    let declaration = &mut declarations.columns[at];
    declaration.data_type = data_type.into();
    declaration.column_type = column_type.into();
    declaration.character_maximum_length = (data_type == "tinytext").then_some(255);
    declaration.numeric_precision = (data_type == "tinyint").then_some(3);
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

/// A DATETIME of a table without declarations keeps its fraction through
/// `CREATE TABLE ... SELECT`: the copy is left without declarations too,
/// where a copied `datetime` would have rounded `05.678` to `06`.
#[tokio::test]
async fn create_table_select_keeps_the_fraction_of_an_undeclared_datetime() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE src (id INT, dt DATETIME(3))").await;
    run(
        &e,
        &s,
        "INSERT INTO src VALUES (1, '2024-01-02 03:04:05.678')",
    )
    .await;
    without_declarations(&s, "src").await;
    run(&e, &s, "CREATE TABLE copied AS SELECT * FROM src").await;
    run(&e, &s, "CREATE TABLE named AS SELECT id, dt FROM src").await;
    for table in ["copied", "named"] {
        let def = crate::catalog::load(&s, table).await.unwrap();
        assert_eq!(
            def.schema.columns[1].result_metadata.fractional_digits,
            None
        );
        assert_eq!(
            run(&e, &s, &format!("SELECT dt FROM {table}")).await,
            run(&e, &s, "SELECT dt FROM src").await
        );
    }
}

/// `CREATE TABLE ... SELECT` copies a row an earlier release stored past
/// its column's declaration as it is, in either mode, as it did: a 300-byte
/// TINYTEXT and a TINYINT of 1000. A new value is held to the copied
/// declaration, as in MySQL.
#[tokio::test]
async fn create_table_select_copies_a_stored_value_past_its_declaration() {
    let (e, s) = engine().await;
    run(&e, &s, "CREATE TABLE src (tt TEXT, ti INT, v VARCHAR(10))").await;
    run(
        &e,
        &s,
        "INSERT INTO src VALUES (REPEAT('x', 300), 1000, 'abcdefghij')",
    )
    .await;
    redeclare(&s, "src", 0, "tinytext", "tinytext").await;
    redeclare(&s, "src", 1, "tinyint", "tinyint").await;
    redeclare(&s, "src", 2, "varchar", "varchar(3)").await;
    let mut declarations = crate::catalog::load_declarations(&s, "src")
        .await
        .unwrap()
        .unwrap();
    declarations.columns[2].character_maximum_length = Some(3);
    s.commit_write(
        vec![(
            crate::catalog::coldecl_key("src"),
            declarations.encode().unwrap(),
        )],
        vec![],
    )
    .await
    .unwrap();
    run(&e, &s, "CREATE TABLE strict_copy AS SELECT * FROM src").await;
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    run(&e, &s, "CREATE TABLE lenient_copy AS SELECT * FROM src").await;
    for table in ["strict_copy", "lenient_copy"] {
        assert_eq!(
            run(&e, &s, &format!("SELECT LENGTH(tt), ti, v FROM {table}")).await,
            ["300 1000 abcdefghij"]
        );
        assert_eq!(
            types(&e, &s, table).await,
            ["tt tinytext", "ti tinyint", "v varchar(3)"]
        );
    }
    run(&e, &s, "SET SESSION sql_mode = DEFAULT").await;
    assert_eq!(
        err(
            &e,
            &s,
            "INSERT INTO strict_copy (tt) VALUES (REPEAT('x', 256))"
        )
        .await
        .0,
        1406
    );
    assert_eq!(
        err(&e, &s, "INSERT INTO strict_copy (ti) VALUES (1000)")
            .await
            .0,
        1264
    );
}

/// `SHOW CREATE TABLE` shows a `text` that holds any length -- a TEXT or a
/// spatial column of a table from before the TEXT limit, any text column of
/// a table without declarations -- as `LONGTEXT`, so a dump restores its
/// long rows. A TEXT created now is `TEXT`.
#[tokio::test]
async fn a_dump_of_an_unlimited_text_restores_its_long_rows() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE old (id INT PRIMARY KEY, ls LINESTRING, t TEXT, nt TEXT)",
    )
    .await;
    declare_as_before(&s, "old", &[1, 2]).await;
    run(&e, &s, "CREATE TABLE bare (id INT PRIMARY KEY, t LONGTEXT)").await;
    without_declarations(&s, "bare").await;
    let wkt = "CONCAT('LINESTRING(', REPEAT('10 10,', 12000), '1 1)')";
    run(
        &e,
        &s,
        &format!("INSERT INTO old VALUES (1, {wkt}, REPEAT('x', 70000), 'y')"),
    )
    .await;
    run(&e, &s, "INSERT INTO bare VALUES (1, REPEAT('x', 70000))").await;
    run(
        &e,
        &s,
        "CREATE TABLE fresh (id INT PRIMARY KEY, t TEXT, n INT)",
    )
    .await;
    run(&e, &s, "INSERT INTO fresh VALUES (1, 'x', 1)").await;
    for (table, columns) in [
        // Every `text` of such a table: it cannot tell which were TEXTs.
        (
            "old",
            vec!["`ls` LONGTEXT", "`t` LONGTEXT", "`nt` LONGTEXT"],
        ),
        ("bare", vec!["`t` LONGTEXT"]),
        ("fresh", vec!["`t` TEXT"]),
    ] {
        let QueryResult::Rows(mut stream) = e
            .execute(&format!("SHOW CREATE TABLE {table}"), Privilege::Admin, &s)
            .await
            .unwrap()
            .remove(0)
        else {
            panic!("expected rows");
        };
        let ddl = stream.next_batch(1).await.unwrap()[0][1]
            .to_wire_string()
            .unwrap();
        for column in columns {
            assert!(ddl.contains(&format!("{column},")), "{column}: {ddl}");
        }
        // Restored under another name, it takes its rows back.
        let restored = format!("{table}_restored");
        run(
            &e,
            &s,
            &ddl.replacen(&format!("`{table}`"), &format!("`{restored}`"), 1),
        )
        .await;
        run(
            &e,
            &s,
            &format!("INSERT INTO {restored} SELECT * FROM {table}"),
        )
        .await;
        assert_eq!(
            run(&e, &s, &format!("SELECT COUNT(*) FROM {restored}")).await,
            ["1"]
        );
    }
}

/// On a table without declarations, `MODIFY c TEXT` neither cuts nor
/// refuses a stored value over 65,535 bytes, and the column takes such a
/// value afterwards too: the table keeps no declaration to hold it to, as
/// before.
#[tokio::test]
async fn modify_to_text_without_declarations_leaves_long_values() {
    let (e, s) = engine().await;
    run(
        &e,
        &s,
        "CREATE TABLE bare (id INT PRIMARY KEY, a LONGTEXT, b LONGTEXT)",
    )
    .await;
    run(
        &e,
        &s,
        "INSERT INTO bare VALUES (1, REPEAT('x', 70000), REPEAT('y', 70000))",
    )
    .await;
    without_declarations(&s, "bare").await;
    run(&e, &s, "ALTER TABLE bare MODIFY a TEXT").await;
    run(&e, &s, "SET SESSION sql_mode = ''").await;
    run(&e, &s, "ALTER TABLE bare CHANGE b b TEXT").await;
    run(&e, &s, "ALTER TABLE bare ALTER COLUMN a SET DATA TYPE TEXT").await;
    run(&e, &s, "SET SESSION sql_mode = DEFAULT").await;
    run(
        &e,
        &s,
        "INSERT INTO bare VALUES (2, REPEAT('x', 70000), REPEAT('y', 70000))",
    )
    .await;
    assert_eq!(
        run(&e, &s, "SELECT LENGTH(a), LENGTH(b) FROM bare ORDER BY id").await,
        ["70000 70000", "70000 70000"]
    );
}

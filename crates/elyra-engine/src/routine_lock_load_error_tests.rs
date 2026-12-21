//! The errors and warnings of stored procedures, `LOCK TABLES` and `LOAD
//! DATA`, by MySQL's codes. Many of these used to be 1105 (or a syntax error,
//! or no error at all). Every expected code and text is one MySQL 8.4.3 gave
//! for the same statements, with the database `elyra` for its own. The one
//! exception is a strict `LOAD DATA` without `LOCAL` (1261, 1262, 29): the
//! reference server runs with `secure_file_priv` unset, which refuses that
//! statement (1290), so those follow MySQL's source -- its strict-mode
//! handler makes the two warnings errors, and the server reports a file it
//! cannot open as `EE_FILENOTFOUND`.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    (e, s)
}

/// The rows of every result set `sql` gives, or its error.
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
                        .join(" ")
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

/// The conditions `SHOW WARNINGS` lists, as `code message`.
async fn warnings(e: &Engine, s: &Session) -> Vec<String> {
    ok(e, s, "SHOW WARNINGS")
        .await
        .into_iter()
        .map(|row| {
            row.split_once(' ')
                .map_or(row.clone(), |(_, r)| r.to_string())
        })
        .collect()
}

/// Each statement fails with MySQL's code, SQLSTATE and text.
async fn fails(e: &Engine, s: &Session, cases: &[(&str, u16, &[u8; 5], &str)]) {
    for (sql, code, state, message) in cases {
        match run(e, s, sql).await {
            Err(err) => {
                assert_eq!(err.mysql_code(), *code, "{sql}: {err}");
                assert_eq!(err.sqlstate(), *state, "{sql}: {err}");
                assert_eq!(err.to_string(), *message, "{sql}");
            }
            Ok(rows) => panic!("{sql}: succeeded with {rows:?}, want {code}"),
        }
    }
}

// --- stored procedures -------------------------------------------------

#[tokio::test]
async fn create_drop_and_call_errors_have_mysqls_codes() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE PROCEDURE p1() BEGIN SELECT 1; END",
        "CREATE PROCEDURE p2(a INT, b INT) BEGIN SELECT a + b; END",
        "CREATE PROCEDURE p3(OUT x INT) BEGIN SET x = 5; END",
        "CREATE PROCEDURE p4(INOUT x INT) BEGIN SET x = x + 1; END",
    ] {
        ok(&e, &s, sql).await;
    }
    fails(
        &e,
        &s,
        &[
            // It used to replace the procedure.
            ("CREATE PROCEDURE p1() BEGIN SELECT 2; END", 1304, b"42000", "PROCEDURE p1 already exists"),
            // These bound what they had, or failed reading a missing parameter.
            ("CALL p2(1)", 1318, b"42000", "Incorrect number of arguments for PROCEDURE elyra.p2; expected 2, got 1"),
            ("CALL p2(1,2,3)", 1318, b"42000", "Incorrect number of arguments for PROCEDURE elyra.p2; expected 2, got 3"),
            ("CALL p2()", 1318, b"42000", "Incorrect number of arguments for PROCEDURE elyra.p2; expected 2, got 0"),
            ("CALL p2", 1318, b"42000", "Incorrect number of arguments for PROCEDURE elyra.p2; expected 2, got 0"),
            // These ran, and wrote the OUT value nowhere.
            ("CALL p3(1)", 1414, b"42000", "OUT or INOUT argument 1 for routine elyra.p3 is not a variable or NEW pseudo-variable in BEFORE trigger"),
            ("CALL p3(1+2)", 1414, b"42000", "OUT or INOUT argument 1 for routine elyra.p3 is not a variable or NEW pseudo-variable in BEFORE trigger"),
            ("CALL p4(1)", 1414, b"42000", "OUT or INOUT argument 1 for routine elyra.p4 is not a variable or NEW pseudo-variable in BEFORE trigger"),
            // Another database's routine does not exist (it was 1049).
            ("CALL nosuchdb.p()", 1305, b"42000", "PROCEDURE nosuchdb.p does not exist"),
            ("DROP PROCEDURE nosuchdb.p", 1305, b"42000", "PROCEDURE nosuchdb.p does not exist"),
            // These were syntax errors.
            ("ALTER PROCEDURE nosuch_p COMMENT 'x'", 1305, b"42000", "PROCEDURE elyra.nosuch_p does not exist"),
            ("ALTER FUNCTION nosuch_f COMMENT 'x'", 1305, b"42000", "FUNCTION elyra.nosuch_f does not exist"),
        ],
    )
    .await;
    // An argument that is one, `CONCAT('a', 'b')`, is not two.
    ok(&e, &s, "CALL p2(LENGTH(CONCAT('a', 'b')), 1)").await;
    ok(&e, &s, "CALL p3(@v)").await;
    assert_eq!(ok(&e, &s, "SELECT @v").await, ["5"]);

    // `IF EXISTS` of a missing routine is a note, as in MySQL.
    for (sql, note) in [
        (
            "DROP PROCEDURE IF EXISTS nosuch_p",
            "1305 PROCEDURE elyra.nosuch_p does not exist",
        ),
        (
            "DROP FUNCTION IF EXISTS nosuch_f",
            "1305 FUNCTION elyra.nosuch_f does not exist",
        ),
        (
            "DROP PROCEDURE IF EXISTS nosuchdb.p",
            "1305 PROCEDURE nosuchdb.p does not exist",
        ),
    ] {
        ok(&e, &s, sql).await;
        assert_eq!(warnings(&e, &s).await, [note], "{sql}");
    }
}

/// What ElyraSQL does not run is MySQL's not-supported error, 1235: these
/// were syntax errors (1064).
#[tokio::test]
async fn unsupported_routine_statements_are_1235() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE FUNCTION f1() RETURNS INT DETERMINISTIC RETURN 1",
        "SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'boom'",
        "RESIGNAL",
    ] {
        let err = run(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), 1235, "{sql}: {err}");
    }
    ok(
        &e,
        &s,
        "CREATE PROCEDURE ps() BEGIN SIGNAL SQLSTATE '45000'; END",
    )
    .await;
    assert_eq!(
        run(&e, &s, "CALL ps()").await.unwrap_err().mysql_code(),
        1235
    );
}

/// MySQL checks what a body declares and names when the procedure is
/// created. ElyraSQL created every one of these.
#[tokio::test]
async fn create_procedure_checks_the_body() {
    let (e, s) = engine().await;
    let p = |body: &str| format!("CREATE PROCEDURE p() {body}");
    let cases: Vec<(String, u16, &[u8; 5], &str)> = vec![
        (p("BEGIN RETURN 1; END"), 1313, b"42000", "RETURN is only allowed in a FUNCTION"),
        ("CREATE PROCEDURE p(a INT, A INT) BEGIN END".into(), 1330, b"42000", "Duplicate parameter: a"),
        (p("BEGIN DECLARE a INT; DECLARE A INT; END"), 1331, b"42000", "Duplicate variable: A"),
        (p("BEGIN DECLARE a, b, a INT; END"), 1331, b"42000", "Duplicate variable: a"),
        (p("BEGIN DECLARE c CONDITION FOR SQLSTATE '45000'; DECLARE c CONDITION FOR SQLSTATE '45001'; END"), 1332, b"42000", "Duplicate condition: c"),
        (p("BEGIN DECLARE c CURSOR FOR SELECT 1; DECLARE C CURSOR FOR SELECT 2; END"), 1333, b"42000", "Duplicate cursor: C"),
        (p("BEGIN DECLARE c CURSOR FOR SELECT 1; DECLARE a INT; END"), 1337, b"42000", "Variable or condition declaration after cursor or handler declaration"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR NOT FOUND BEGIN END; DECLARE a INT; END"), 1337, b"42000", "Variable or condition declaration after cursor or handler declaration"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR NOT FOUND BEGIN END; DECLARE c CURSOR FOR SELECT 1; END"), 1338, b"42000", "Cursor declaration after handler declaration"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN END; DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN END; END"), 1413, b"42000", "Duplicate handler declared in the same block"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR 1062, 1062 BEGIN END; END"), 1413, b"42000", "Duplicate handler declared in the same block"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR NOT FOUND BEGIN END; DECLARE CONTINUE HANDLER FOR SQLSTATE '02000' BEGIN END; END"), 1413, b"42000", "Duplicate handler declared in the same block"),
        (p("BEGIN DECLARE c CONDITION FOR 1062; DECLARE CONTINUE HANDLER FOR c BEGIN END; DECLARE CONTINUE HANDLER FOR 1062 BEGIN END; END"), 1413, b"42000", "Duplicate handler declared in the same block"),
        (p("BEGIN OPEN nocur; END"), 1324, b"42000", "Undefined CURSOR: nocur"),
        (p("BEGIN DECLARE a INT; FETCH nocur INTO a; END"), 1324, b"42000", "Undefined CURSOR: nocur"),
        (p("BEGIN CLOSE nocur; END"), 1324, b"42000", "Undefined CURSOR: nocur"),
        (p("BEGIN LEAVE nolabel; END"), 1308, b"42000", "LEAVE with no matching label: nolabel"),
        (p("BEGIN ITERATE nolabel; END"), 1308, b"42000", "ITERATE with no matching label: nolabel"),
        (p("l1: BEGIN ITERATE l1; END"), 1308, b"42000", "ITERATE with no matching label: l1"),
        (p("BEGIN RETURN 1; LEAVE nolabel; END"), 1313, b"42000", "RETURN is only allowed in a FUNCTION"),
        (p("BEGIN l1: LOOP l1: WHILE 1 DO LEAVE l1; END WHILE; END LOOP; END"), 1309, b"42000", "Redefining label l1"),
        (p("l1: BEGIN l1: LOOP LEAVE l1; END LOOP; END"), 1309, b"42000", "Redefining label l1"),
        (p("BEGIN l1: LOOP LEAVE l1; END LOOP l2; END"), 1310, b"42000", "End-label l2 without match"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR nocond BEGIN END; END"), 1319, b"42000", "Undefined CONDITION: nocond"),
        (p("BEGIN SIGNAL nocond; END"), 1319, b"42000", "Undefined CONDITION: nocond"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR SQLSTATE '00000' BEGIN END; END"), 1407, b"42000", "Bad SQLSTATE: '00000'"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR SQLSTATE '0200' BEGIN END; END"), 1407, b"42000", "Bad SQLSTATE: '0200'"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR SQLSTATE 'ab!de' BEGIN END; END"), 1407, b"42000", "Bad SQLSTATE: 'ab!de'"),
        (p("BEGIN DECLARE c CONDITION FOR SQLSTATE '00000'; END"), 1407, b"42000", "Bad SQLSTATE: '00000'"),
        (p("BEGIN DECLARE CONTINUE HANDLER FOR 0 BEGIN END; END"), 1525, b"HY000", "Incorrect CONDITION value: '0'"),
        (p("BEGIN SELECT 1 INTO undeclared_v; END"), 1327, b"42000", "Undeclared variable: undeclared_v"),
        (p("BEGIN DECLARE a INT; SELECT 1, 2 INTO a, b; END"), 1327, b"42000", "Undeclared variable: b"),
        (p("BEGIN DECLARE c CURSOR FOR SELECT 1; OPEN c; FETCH c INTO undeclared_v; END"), 1327, b"42000", "Undeclared variable: undeclared_v"),
        (p("BEGIN LOCK TABLES t READ; END"), 1314, b"0A000", "LOCK is not allowed in stored procedures"),
        (p("BEGIN LOCK TABLE t READ; END"), 1314, b"0A000", "LOCK is not allowed in stored procedures"),
        (p("BEGIN UNLOCK TABLES; END"), 1314, b"0A000", "UNLOCK is not allowed in stored procedures"),
        (p("BEGIN USE mysql; END"), 1314, b"0A000", "USE is not allowed in stored procedures"),
        (p("BEGIN LOAD DATA INFILE 'x' INTO TABLE t; END"), 1314, b"0A000", "LOAD DATA is not allowed in stored procedures"),
        (p("BEGIN CREATE PROCEDURE q() BEGIN END; END"), 1303, b"2F003", "Can't create a PROCEDURE from within another stored routine"),
        (p("BEGIN CREATE DEFINER=root@localhost PROCEDURE q() BEGIN END; END"), 1303, b"2F003", "Can't create a PROCEDURE from within another stored routine"),
        (p("BEGIN CREATE FUNCTION f() RETURNS INT RETURN 1; END"), 1303, b"2F003", "Can't create a FUNCTION from within another stored routine"),
        (p("BEGIN CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW SET @x = 1; END"), 1303, b"2F003", "Can't create a TRIGGER from within another stored routine"),
        (p("BEGIN DROP PROCEDURE q; END"), 1357, b"HY000", "Can't drop or alter a PROCEDURE from within another stored routine"),
        (p("BEGIN DROP PROCEDURE IF EXISTS q; END"), 1357, b"HY000", "Can't drop or alter a PROCEDURE from within another stored routine"),
        (p("BEGIN DROP FUNCTION f; END"), 1357, b"HY000", "Can't drop or alter a FUNCTION from within another stored routine"),
        (p("BEGIN ALTER PROCEDURE q COMMENT 'x'; END"), 1357, b"HY000", "Can't drop or alter a PROCEDURE from within another stored routine"),
    ];
    for (sql, code, state, message) in &cases {
        fails(&e, &s, &[(sql.as_str(), *code, *state, message)]).await;
    }
    // A declaration after a statement is a syntax error, as in MySQL.
    let err = run(&e, &s, &p("BEGIN SELECT 1; DECLARE a INT; END"))
        .await
        .unwrap_err();
    assert_eq!(err.mysql_code(), 1064, "{err}");
    // None was created.
    assert!(ok(&e, &s, "SHOW PROCEDURE STATUS").await.is_empty());

    // What MySQL takes, it still takes.
    for body in [
        "BEGIN DECLARE a INT; BEGIN DECLARE a INT; END; END",
        "BEGIN DECLARE c CURSOR FOR SELECT 1; BEGIN DECLARE c CURSOR FOR SELECT 2; END; END",
        "BEGIN DECLARE c CURSOR FOR SELECT 1; OPEN c; BEGIN DECLARE a INT; FETCH c INTO a; END; END",
        "l1: BEGIN SET @r = 1; LEAVE l1; END",
        "BEGIN l1: LOOP LEAVE l1; END LOOP; l1: LOOP LEAVE l1; END LOOP l1; END",
        "BEGIN DECLARE CONTINUE HANDLER FOR 1062 BEGIN END; DECLARE EXIT HANDLER FOR SQLSTATE '23000' BEGIN END; END",
        "BEGIN DECLARE CONTINUE HANDLER FOR SQLSTATE VALUE '23000' BEGIN END; DECLARE CONTINUE HANDLER FOR NOT FOUND BEGIN END; SELECT 1; END",
        "BEGIN SELECT 1 INTO @u; END",
        "BEGIN DECLARE c CURSOR FOR SELECT 1; OPEN C; CLOSE C; END",
        "BEGIN TRUNCATE TABLE x; CREATE TABLE y (a INT); DROP TRIGGER tr; FLUSH TABLES WITH READ LOCK; END",
    ] {
        ok(&e, &s, &p(body)).await;
        ok(&e, &s, "DROP PROCEDURE p").await;
    }
    for sql in [
        "CREATE PROCEDURE p(a INT) BEGIN DECLARE a INT; SELECT a; END",
        "CREATE PROCEDURE p(OUT o INT) BEGIN SELECT 1 INTO o; END",
    ] {
        ok(&e, &s, sql).await;
        ok(&e, &s, "DROP PROCEDURE p").await;
    }
}

#[tokio::test]
async fn cursor_errors_at_call_have_mysqls_codes() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE e0 (a INT)",
        "CREATE PROCEDURE p14() BEGIN DECLARE c CURSOR FOR SELECT 1; OPEN c; OPEN c; END",
        "CREATE PROCEDURE p15() BEGIN DECLARE a INT; DECLARE c CURSOR FOR SELECT 1; FETCH c INTO a; END",
        "CREATE PROCEDURE p16() BEGIN DECLARE c CURSOR FOR SELECT 1; CLOSE c; END",
        "CREATE PROCEDURE p17() BEGIN DECLARE a INT; DECLARE c CURSOR FOR SELECT 1, 2; OPEN c; FETCH c INTO a; END",
        "CREATE PROCEDURE p18() BEGIN DECLARE a INT; DECLARE c CURSOR FOR SELECT a FROM e0; OPEN c; FETCH c INTO a; SELECT 'after'; END",
        // A handler takes a cursor's error, as any other.
        "CREATE PROCEDURE p19() BEGIN DECLARE a INT; DECLARE c CURSOR FOR SELECT 1; \
         DECLARE EXIT HANDLER FOR 1326 SET @p19 = 'handled'; FETCH c INTO a; END",
    ] {
        ok(&e, &s, sql).await;
    }
    fails(
        &e,
        &s,
        &[
            // Opening it again used to start it over.
            ("CALL p14()", 1325, b"24000", "Cursor is already open"),
            // This was 1105.
            ("CALL p15()", 1326, b"24000", "Cursor is not open"),
            // These ran without an error.
            ("CALL p16()", 1326, b"24000", "Cursor is not open"),
            (
                "CALL p17()",
                1328,
                b"HY000",
                "Incorrect number of FETCH variables",
            ),
            (
                "CALL p18()",
                1329,
                b"02000",
                "No data - zero rows fetched, selected, or processed",
            ),
        ],
    )
    .await;
    ok(&e, &s, "CALL p19()").await;
    assert_eq!(ok(&e, &s, "SELECT @p19").await, ["handled"]);

    // A cursor loop with a NOT FOUND handler, and `DECLARE a, b`.
    ok(&e, &s, "INSERT INTO e0 VALUES (5)").await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE sum0() BEGIN DECLARE x, y INT DEFAULT 4; DECLARE done INT DEFAULT 0; \
         DECLARE v INT; DECLARE c CURSOR FOR SELECT a FROM e0; \
         DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1; OPEN c; \
         l: LOOP FETCH c INTO v; IF done THEN LEAVE l; END IF; SET x = x + v; END LOOP; \
         CLOSE c; SET @sum0 = x + y; END",
    )
    .await;
    ok(&e, &s, "CALL sum0()").await;
    assert_eq!(ok(&e, &s, "SELECT @sum0").await, ["13"]);
}

/// A handler takes the conditions it names, and while it runs it is not
/// active. It used to take any error, and to be its own handler: an action
/// that failed called itself until the stack overflowed and the server
/// aborted.
#[tokio::test]
async fn handlers_take_only_their_conditions() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE hz (id INT PRIMARY KEY)",
        "CREATE PROCEDURE h1() BEGIN DECLARE EXIT HANDLER FOR 1062 SET @h = 'wrong'; SELECT * FROM nosuch_h1; END",
        "CREATE PROCEDURE h2() BEGIN DECLARE CONTINUE HANDLER FOR SQLWARNING SET @h = 'wrong'; SELECT * FROM nosuch_h1; END",
        "CREATE PROCEDURE h3() BEGIN DECLARE EXIT HANDLER FOR SQLSTATE '23000' SET @h = 'wrong'; SELECT * FROM nosuch_h1; END",
        "CREATE PROCEDURE h4() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION SELECT * FROM nosuch_h2; SELECT * FROM nosuch_h1; END",
        "CREATE PROCEDURE h5() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION RESIGNAL; SELECT * FROM nosuch_h1; END",
        "CREATE PROCEDURE h6() BEGIN DECLARE c CONDITION FOR 1146; DECLARE EXIT HANDLER FOR c SET @h = 'caught'; SELECT * FROM nosuch_h1; END",
        "CREATE PROCEDURE h7() BEGIN DECLARE EXIT HANDLER FOR SQLSTATE '23000' SET @h = 'dup'; INSERT INTO hz VALUES (1), (1); END",
    ] {
        ok(&e, &s, sql).await;
    }
    ok(&e, &s, "SET @h = NULL").await;
    for call in ["CALL h1()", "CALL h2()", "CALL h3()"] {
        fails(
            &e,
            &s,
            &[(
                call,
                1146,
                b"42S02",
                "catalog error: no such table: nosuch_h1",
            )],
        )
        .await;
    }
    assert_eq!(ok(&e, &s, "SELECT @h").await, ["NULL"]);
    fails(
        &e,
        &s,
        &[(
            "CALL h4()",
            1146,
            b"42S02",
            "catalog error: no such table: nosuch_h2",
        )],
    )
    .await;
    // RESIGNAL is not supported; it is an error, not a crash.
    assert_eq!(
        run(&e, &s, "CALL h5()").await.unwrap_err().mysql_code(),
        1235
    );
    ok(&e, &s, "CALL h6()").await;
    assert_eq!(ok(&e, &s, "SELECT @h").await, ["caught"]);
    ok(&e, &s, "CALL h7()").await;
    assert_eq!(ok(&e, &s, "SELECT @h").await, ["dup"]);
}

/// A procedure may run inside itself `@@max_sp_recursion_depth` times, by
/// default none. Recursion used to go on until the stack overflowed, which
/// aborted the server.
#[tokio::test]
async fn recursion_is_bounded_by_max_sp_recursion_depth() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE PROCEDURE r() BEGIN CALL r(); END").await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE hx(n INT) BEGIN IF n > 0 THEN CALL hx(n - 1); END IF; \
         SET @depth = IFNULL(@depth, 0) + 1; END",
    )
    .await;
    assert_eq!(ok(&e, &s, "SELECT @@max_sp_recursion_depth").await, ["0"]);
    fails(&e, &s, &[("CALL r()", 1456, b"HY000", "Recursive limit 0 (as set by the max_sp_recursion_depth variable) was exceeded for routine r")]).await;
    ok(&e, &s, "SET max_sp_recursion_depth = 2").await;
    assert_eq!(ok(&e, &s, "SELECT @@max_sp_recursion_depth").await, ["2"]);
    fails(&e, &s, &[("CALL r()", 1456, b"HY000", "Recursive limit 2 (as set by the max_sp_recursion_depth variable) was exceeded for routine r")]).await;
    ok(&e, &s, "CALL hx(2)").await;
    assert_eq!(ok(&e, &s, "SELECT @depth").await, ["3"]);
    fails(&e, &s, &[("CALL hx(3)", 1456, b"HY000", "Recursive limit 2 (as set by the max_sp_recursion_depth variable) was exceeded for routine hx")]).await;
    // Another procedure's call is no recursion.
    ok(&e, &s, "SET max_sp_recursion_depth = 0").await;
    ok(&e, &s, "CREATE PROCEDURE outer_p() BEGIN CALL hx(0); END").await;
    ok(&e, &s, "CALL outer_p()").await;
}

// --- LOCK TABLES -------------------------------------------------------

async fn lock_engine() -> (Engine, Session) {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE lt1 (id INT PRIMARY KEY, v INT)",
        "CREATE TABLE lt2 (id INT PRIMARY KEY, v INT)",
        "CREATE INDEX iv ON lt2(v)",
        "INSERT INTO lt1 VALUES (1, 1)",
        "INSERT INTO lt2 VALUES (1, 1)",
    ] {
        ok(&e, &s, sql).await;
    }
    (e, s)
}

/// Under `LOCK TABLES` a schema statement needs its table locked `WRITE`.
/// These all ran, and dropped or changed tables under the locks.
#[tokio::test]
async fn ddl_under_lock_tables_needs_a_write_lock() {
    let (e, s) = lock_engine().await;
    ok(&e, &s, "LOCK TABLES lt1 READ").await;
    let read = "was locked with a READ lock and can't be updated";
    let unlocked = "was not locked with LOCK TABLES";
    let cases: Vec<(String, u16)> = vec![
        (format!("TRUNCATE TABLE lt1|Table 'lt1' {read}"), 1099),
        (format!("TRUNCATE TABLE lt2|Table 'lt2' {unlocked}"), 1100),
        (format!("DROP TABLE lt1|Table 'lt1' {read}"), 1099),
        (format!("DROP TABLE lt2|Table 'lt2' {unlocked}"), 1100),
        (format!("DROP TABLE IF EXISTS nosuch|Table 'nosuch' {unlocked}"), 1100),
        (format!("ALTER TABLE lt1 ADD COLUMN w INT|Table 'lt1' {read}"), 1099),
        (format!("ALTER TABLE lt2 ADD COLUMN w INT|Table 'lt2' {unlocked}"), 1100),
        (format!("CREATE INDEX i1 ON lt1(v)|Table 'lt1' {read}"), 1099),
        (format!("DROP INDEX iv ON lt2|Table 'lt2' {unlocked}"), 1100),
        (format!("RENAME TABLE lt1 TO lt9|Table 'lt1' {read}"), 1099),
        (format!("CREATE TABLE lt4 (id INT)|Table 'lt4' {unlocked}"), 1100),
        (format!("CREATE TABLE lt6 LIKE lt1|Table 'lt6' {unlocked}"), 1100),
        ("CREATE VIEW lv1 AS SELECT * FROM lt1|Can't execute the given command because you have active locked tables or an active transaction".into(), 1192),
        // A READ lock is no lock to write through.
        (format!("SELECT * FROM lt1 FOR UPDATE|Table 'lt1' {read}"), 1099),
    ];
    for (case, code) in &cases {
        let (sql, message) = case.split_once('|').unwrap();
        fails(&e, &s, &[(sql, *code, b"HY000", message)]).await;
    }
    ok(&e, &s, "SELECT * FROM lt1 FOR SHARE").await;
    // `IF NOT EXISTS` of a locked table has nothing to create.
    ok(&e, &s, "CREATE TABLE IF NOT EXISTS lt1 (id INT)").await;
    assert_eq!(ok(&e, &s, "SELECT COUNT(*) FROM lt1").await, ["1"]);

    // Under a WRITE lock they run.
    ok(&e, &s, "LOCK TABLES lt1 WRITE").await;
    for sql in [
        "CREATE INDEX i1 ON lt1(v)",
        "DROP INDEX i1 ON lt1",
        "ALTER TABLE lt1 ADD COLUMN w INT",
        "TRUNCATE TABLE lt1",
        "DROP TABLE lt1",
    ] {
        ok(&e, &s, sql).await;
    }
    ok(&e, &s, "UNLOCK TABLES").await;
}

/// A temporary table is not locked, nor needs to be: writing one under
/// `LOCK TABLES` used to be 1100.
#[tokio::test]
async fn temporary_tables_need_no_lock() {
    let (e, s) = lock_engine().await;
    ok(&e, &s, "LOCK TABLES lt1 WRITE").await;
    for sql in [
        "CREATE TEMPORARY TABLE tt (id INT)",
        "INSERT INTO tt SELECT id FROM lt1",
        "INSERT INTO lt1 SELECT id + 10, id FROM tt",
        "UPDATE tt SET id = 2",
        "SELECT * FROM tt",
        "DROP TEMPORARY TABLE tt",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "SELECT COUNT(*) FROM lt1").await, ["2"]);
}

#[tokio::test]
async fn lock_tables_with_transactions_global_locks_and_aliases() {
    let (e, s) = lock_engine().await;
    // START TRANSACTION and BEGIN release the session's table locks.
    for begin in ["BEGIN", "START TRANSACTION", "START TRANSACTION READ ONLY"] {
        ok(&e, &s, "LOCK TABLES lt2 READ").await;
        ok(&e, &s, begin).await;
        assert_eq!(
            ok(&e, &s, "SELECT COUNT(*) FROM lt1").await,
            ["1"],
            "{begin}"
        );
        ok(&e, &s, "COMMIT").await;
    }
    // Under FLUSH TABLES WITH READ LOCK, nothing is locked for writing; a
    // READ lock keeps the global lock, and its tables are checked.
    ok(&e, &s, "FLUSH TABLES WITH READ LOCK").await;
    ok(&e, &s, "LOCK TABLES lt2 READ").await;
    let conflict = "Can't execute the query because you have a conflicting read lock";
    fails(
        &e,
        &s,
        &[
            ("LOCK TABLES lt2 WRITE", 1223, b"HY000", conflict),
            // The table locks are checked first, as in MySQL.
            (
                "INSERT INTO lt2 VALUES (5, 5)",
                1099,
                b"HY000",
                "Table 'lt2' was locked with a READ lock and can't be updated",
            ),
            ("CREATE TABLE lt5 (id INT)", 1223, b"HY000", conflict),
        ],
    )
    .await;
    ok(&e, &s, "UNLOCK TABLES").await;
    // One table under two aliases, as MySQL allows; one name twice is 1066.
    ok(&e, &s, "LOCK TABLES lt1 READ, lt1 AS x WRITE").await;
    fails(
        &e,
        &s,
        &[(
            "LOCK TABLES lt1 a READ, lt2 a READ",
            1066,
            b"42000",
            "Not unique table/alias: 'a'",
        )],
    )
    .await;
    ok(&e, &s, "UNLOCK TABLES").await;
    // A procedure's statements use only the locked tables (MySQL's 1100).
    ok(
        &e,
        &s,
        "CREATE PROCEDURE lp() BEGIN SELECT COUNT(*) FROM lt2; END",
    )
    .await;
    ok(&e, &s, "LOCK TABLES lt1 READ").await;
    fails(
        &e,
        &s,
        &[(
            "CALL lp()",
            1100,
            b"HY000",
            "Table 'lt2' was not locked with LOCK TABLES",
        )],
    )
    .await;
    ok(&e, &s, "LOCK TABLES lt2 READ").await;
    ok(&e, &s, "CALL lp()").await;
    ok(&e, &s, "UNLOCK TABLES").await;
}

// --- LOAD DATA ---------------------------------------------------------

fn file(name: &str, content: &str) -> String {
    let path =
        std::env::temp_dir().join(format!("elyra-load-errors-{}-{name}", std::process::id()));
    std::fs::write(&path, content).unwrap();
    path.to_string_lossy().into_owned()
}

async fn load_engine() -> (Engine, Session) {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE TABLE ld1 (id INT PRIMARY KEY, name VARCHAR(5))",
    )
    .await;
    (e, s)
}

/// A file that cannot be read was 1105. The server reports one it cannot
/// open as 29, the mysql client one it reads for `LOCAL` as 2 -- the same
/// text -- and a file that cannot be read, a directory, as 2.
#[tokio::test]
async fn a_load_file_that_cannot_be_read_has_mysqls_code() {
    let (e, s) = load_engine().await;
    let missing = std::env::temp_dir()
        .join(format!(
            "elyra-load-errors-{}-nosuch.csv",
            std::process::id()
        ))
        .to_string_lossy()
        .into_owned();
    let not_found = format!("File '{missing}' not found (OS errno 2 - No such file or directory)");
    let dir = std::env::temp_dir().to_string_lossy().into_owned();
    let unreadable = format!("Error reading file '{dir}' (OS errno 21 - Is a directory)");
    fails(
        &e,
        &s,
        &[
            (
                &format!("LOAD DATA INFILE '{missing}' INTO TABLE ld1"),
                29,
                b"HY000",
                &not_found,
            ),
            (
                &format!("LOAD DATA LOCAL INFILE '{missing}' INTO TABLE ld1"),
                2,
                b"HY000",
                &not_found,
            ),
            (
                &format!("LOAD DATA LOCAL INFILE '{dir}' INTO TABLE ld1"),
                2,
                b"HY000",
                &unreadable,
            ),
        ],
    )
    .await;
}

/// A row with too few fields leaves the rest of its columns to their
/// defaults, with warning 1261 for each field missing; one with too many
/// drops the rest, with 1262. Either failed the whole load with 1105.
#[tokio::test]
async fn short_and_long_rows_are_warnings() {
    let (e, s) = load_engine().await;
    let short = file("short.csv", "1\n2,b\n");
    let long = file("long.csv", "1,a,x\n2,b,y,z\n");
    let short_warning = "1261 Row 1 doesn't contain data for all columns";
    for verb in ["LOCAL INFILE", "INFILE"] {
        // Not strict: warnings, with or without LOCAL.
        ok(&e, &s, "SET SESSION sql_mode = ''").await;
        ok(&e, &s, "DELETE FROM ld1").await;
        ok(
            &e,
            &s,
            &format!("LOAD DATA {verb} '{short}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
        )
        .await;
        assert_eq!(warnings(&e, &s).await, [short_warning], "{verb}");
        assert_eq!(
            ok(&e, &s, "SELECT * FROM ld1").await,
            ["1 NULL", "2 b"],
            "{verb}"
        );
        ok(&e, &s, "DELETE FROM ld1").await;
        ok(
            &e,
            &s,
            &format!("LOAD DATA {verb} '{long}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
        )
        .await;
        assert_eq!(
            warnings(&e, &s).await,
            [
                "1262 Row 1 was truncated; it contained more data than there were input columns",
                "1262 Row 2 was truncated; it contained more data than there were input columns",
            ],
            "{verb}"
        );
        assert_eq!(
            ok(&e, &s, "SELECT * FROM ld1").await,
            ["1 a", "2 b"],
            "{verb}"
        );
    }
    // Strict, LOCAL and IGNORE make them warnings too.
    ok(&e, &s, "SET SESSION sql_mode = DEFAULT").await;
    for load in [
        format!("LOAD DATA LOCAL INFILE '{short}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
        format!("LOAD DATA INFILE '{short}' IGNORE INTO TABLE ld1 FIELDS TERMINATED BY ','"),
    ] {
        ok(&e, &s, "DELETE FROM ld1").await;
        ok(&e, &s, &load).await;
        assert_eq!(warnings(&e, &s).await, [short_warning], "{load}");
    }
    // Strict, without either, the first such row is the error.
    ok(&e, &s, "DELETE FROM ld1").await;
    fails(
        &e,
        &s,
        &[
            (
                &format!("LOAD DATA INFILE '{short}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
                1261,
                b"01000",
                "Row 1 doesn't contain data for all columns",
            ),
            (
                &format!("LOAD DATA INFILE '{long}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
                1262,
                b"01000",
                "Row 1 was truncated; it contained more data than there were input columns",
            ),
        ],
    )
    .await;
    assert!(ok(&e, &s, "SELECT * FROM ld1").await.is_empty());
}

/// `LOCAL` makes errors in the data warnings, as `IGNORE` does; `REPLACE`
/// replaces the row a key collides with. Both were ignored, and a duplicate
/// failed the load (1062). `IGNORE` before `INTO TABLE` was read as `IGNORE n
/// LINES`, which made a file's header a row.
#[tokio::test]
async fn local_ignore_and_replace_handle_duplicates_as_in_mysql() {
    let (e, s) = load_engine().await;
    let dup = file("dup.csv", "1,a\n1,b\n");
    let header = file("header.csv", "id,name\n1,a\n2,b\n");
    let long_value = file("toolong.csv", "1,abcdefghijkl\n");
    for load in [
        format!("LOAD DATA LOCAL INFILE '{dup}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
        format!("LOAD DATA INFILE '{dup}' IGNORE INTO TABLE ld1 FIELDS TERMINATED BY ','"),
    ] {
        ok(&e, &s, "DELETE FROM ld1").await;
        ok(&e, &s, &load).await;
        assert_eq!(
            warnings(&e, &s).await,
            ["1062 Duplicate entry '1' for key 'ld1.PRIMARY'"]
        );
        assert_eq!(ok(&e, &s, "SELECT * FROM ld1").await, ["1 a"]);
    }
    ok(&e, &s, "DELETE FROM ld1").await;
    ok(
        &e,
        &s,
        &format!("LOAD DATA LOCAL INFILE '{dup}' REPLACE INTO TABLE ld1 FIELDS TERMINATED BY ','"),
    )
    .await;
    assert_eq!(ok(&e, &s, "SELECT * FROM ld1").await, ["1 b"]);
    fails(
        &e,
        &s,
        &[(
            &format!("LOAD DATA INFILE '{dup}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
            1062,
            b"23000",
            "Duplicate entry '1' for key 'ld1.PRIMARY'",
        )],
    )
    .await;

    ok(&e, &s, "DELETE FROM ld1").await;
    ok(&e, &s, &format!("LOAD DATA LOCAL INFILE '{header}' IGNORE INTO TABLE ld1 FIELDS TERMINATED BY ',' IGNORE 1 LINES")).await;
    assert_eq!(ok(&e, &s, "SELECT * FROM ld1").await, ["1 a", "2 b"]);

    ok(&e, &s, "DELETE FROM ld1").await;
    ok(
        &e,
        &s,
        &format!("LOAD DATA LOCAL INFILE '{long_value}' INTO TABLE ld1 FIELDS TERMINATED BY ','"),
    )
    .await;
    assert_eq!(
        warnings(&e, &s).await,
        ["1265 Data truncated for column 'name' at row 1"]
    );
    assert_eq!(ok(&e, &s, "SELECT * FROM ld1").await, ["1 abcde"]);
}

/// An `INSERT` with another number of values than columns: MySQL's 1136. It
/// was 1105.
#[tokio::test]
async fn insert_value_count_is_1136() {
    let (e, s) = load_engine().await;
    fails(
        &e,
        &s,
        &[
            (
                "INSERT INTO ld1 VALUES (1)",
                1136,
                b"21S01",
                "Column count doesn't match value count at row 1",
            ),
            (
                "INSERT INTO ld1 VALUES (1, 'a'), (2, 'b', 3)",
                1136,
                b"21S01",
                "Column count doesn't match value count at row 2",
            ),
        ],
    )
    .await;
}

// --- found in review ----------------------------------------------------

/// While a handler runs, the handlers of its own block are not active; an
/// outer block's are. An EXIT handler ends the block it is declared in, not
/// the procedure. All handlers used to be off while one ran (n1 failed with
/// 1062), and EXIT ended the procedure (n3 lost `after`).
#[tokio::test]
async fn a_running_handler_disables_only_its_own_block() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(5))",
        "INSERT INTO t VALUES (1, 'a')",
        "CREATE PROCEDURE n1() BEGIN \
           DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'outer caught'; \
           BEGIN \
             DECLARE x INT; \
             DECLARE CONTINUE HANDLER FOR NOT FOUND INSERT INTO t VALUES (1, 'dup'); \
             SELECT id INTO x FROM t WHERE id = 99; \
             SELECT 'inner after'; \
           END; \
           SELECT 'after'; \
         END",
        "CREATE PROCEDURE n2() BEGIN \
           DECLARE x INT; \
           DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SELECT 'same-block caught'; \
           DECLARE CONTINUE HANDLER FOR NOT FOUND INSERT INTO t VALUES (1, 'dup'); \
           SELECT id INTO x FROM t WHERE id = 99; \
           SELECT 'after'; \
         END",
        "CREATE PROCEDURE n3() BEGIN \
           DECLARE done INT DEFAULT 0; \
           DECLARE a INT; \
           DECLARE c CURSOR FOR SELECT id FROM t; \
           DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1; \
           BEGIN \
             DECLARE EXIT HANDLER FOR SQLEXCEPTION \
             BEGIN \
               SELECT id INTO a FROM t WHERE id = 99; \
               SELECT 'handler done', done; \
             END; \
             INSERT INTO t VALUES (1, 'dup'); \
           END; \
           SELECT 'after', done; \
         END",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(
        ok(&e, &s, "CALL n1()").await,
        ["outer caught", "inner after", "after"]
    );
    fails(
        &e,
        &s,
        &[(
            "CALL n2()",
            1062,
            b"23000",
            "Duplicate entry '1' for key 't.PRIMARY'",
        )],
    )
    .await;
    assert_eq!(ok(&e, &s, "CALL n3()").await, ["handler done 1", "after 1"]);
}

/// A label, its colon and BEGIN may have whitespace and comments between
/// them, BEGIN in a name is no BEGIN, and `/*! ... */` is code: these were
/// 1308 or 1064 at CREATE, or ran the wrong body.
#[tokio::test]
async fn the_body_label_is_read_as_mysql_reads_it() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE PROCEDURE lbl2(IN x INT) proc : BEGIN IF x IS NULL THEN SELECT 'null'; LEAVE proc; END IF; SELECT 'notnull'; END",
        "CREATE PROCEDURE lbl3(IN x INT) proc:\nBEGIN IF x IS NULL THEN SELECT 'null'; LEAVE proc; END IF; SELECT 'notnull'; END",
        "CREATE PROCEDURE p_lbl_cmt()\nmain: -- the body\nBEGIN\n  LEAVE main;\nEND",
        "CREATE PROCEDURE p_tab()\nmain:\tBEGIN\n  LEAVE main;\nEND",
        "CREATE PROCEDURE b2() `main`: BEGIN SELECT 'b2'; LEAVE main; END",
        "CREATE PROCEDURE b3() COMMENT 'hello: there' main: BEGIN SELECT 'b3'; LEAVE main; END",
        "CREATE PROCEDURE begin_x() BEGIN SELECT 'bx'; END",
        "CREATE PROCEDURE px(IN begin_date DATE) BEGIN SELECT begin_date; END",
        "CREATE PROCEDURE lbl4() BEGIN blk: BEGIN SELECT 'in blk'; LEAVE blk; SELECT 'not reached'; END blk; SELECT 'after blk'; END",
        // As mysqldump writes it; MySQL runs the text of `/*! */`.
        "/*!50003 CREATE*/ /*!50020 DEFINER=`root`@`localhost`*/ /*!50003 PROCEDURE `d3`() BEGIN SELECT 'd3'; END */;",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "CALL lbl2(NULL)").await, ["null"]);
    assert_eq!(ok(&e, &s, "CALL lbl3(1)").await, ["notnull"]);
    assert!(ok(&e, &s, "CALL p_lbl_cmt()").await.is_empty());
    assert!(ok(&e, &s, "CALL p_tab()").await.is_empty());
    assert_eq!(ok(&e, &s, "CALL b2()").await, ["b2"]);
    assert_eq!(ok(&e, &s, "CALL b3()").await, ["b3"]);
    assert_eq!(ok(&e, &s, "CALL begin_x()").await, ["bx"]);
    assert_eq!(ok(&e, &s, "CALL px('2020-01-01')").await, ["2020-01-01"]);
    assert_eq!(ok(&e, &s, "CALL lbl4()").await, ["in blk", "after blk"]);
    assert_eq!(ok(&e, &s, "CALL d3()").await, ["d3"]);
}

/// `EXECUTE ... USING @a, @b` of a prepared `CALL` binds the variables, so
/// an OUT parameter is written back, as in MySQL. It used to bind their
/// values: the OUT value was lost (and, with the argument checks, 1414).
#[tokio::test]
async fn execute_of_a_prepared_call_writes_out_parameters_back() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE log (i INT)",
        "CREATE PROCEDURE po(IN a INT, OUT b INT) BEGIN INSERT INTO log VALUES (a); SET b = a * 10; END",
        "PREPARE s FROM 'CALL po(?, ?)'",
        "SET @a = 3, @b = NULL",
        "EXECUTE s USING @a, @b",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "SELECT @b").await, ["30"]);
    ok(&e, &s, "PREPARE s2 FROM 'CALL po(?, @out)'").await;
    ok(&e, &s, "EXECUTE s2 USING @a").await;
    assert_eq!(ok(&e, &s, "SELECT @out").await, ["30"]);
    assert_eq!(ok(&e, &s, "SELECT * FROM log").await, ["3", "3"]);
}

/// `CREATE PROCEDURE IF NOT EXISTS` creates the procedure, and of one that
/// exists is note 1304. It used to create a procedure named `IF`.
#[tokio::test]
async fn create_procedure_if_not_exists() {
    let (e, s) = engine().await;
    ok(
        &e,
        &s,
        "CREATE PROCEDURE IF NOT EXISTS d2() BEGIN SELECT 'd2'; END",
    )
    .await;
    assert!(warnings(&e, &s).await.is_empty());
    ok(
        &e,
        &s,
        "CREATE PROCEDURE IF NOT EXISTS d2() BEGIN SELECT 'd2b'; END",
    )
    .await;
    assert_eq!(warnings(&e, &s).await, ["1304 PROCEDURE d2 already exists"]);
    assert_eq!(ok(&e, &s, "CALL d2()").await, ["d2"]);
    assert_eq!(
        run(&e, &s, "CALL `IF`()").await.unwrap_err().mysql_code(),
        1305
    );
    ok(&e, &s, "DROP PROCEDURE IF EXISTS d2").await;
    assert!(warnings(&e, &s).await.is_empty());
    ok(&e, &s, "DROP PROCEDURE IF EXISTS d2").await;
    assert_eq!(
        warnings(&e, &s).await,
        ["1305 PROCEDURE elyra.d2 does not exist"]
    );
}

/// `LOCK TABLES ... READ` under `FLUSH TABLES WITH READ LOCK` takes its
/// table locks, which statements are checked against, and keeps the global
/// lock until `UNLOCK TABLES`.
#[tokio::test]
async fn lock_tables_read_under_a_global_read_lock_holds_its_tables() {
    let (e, s) = engine().await;
    ok(&e, &s, "CREATE TABLE lt1 (id INT PRIMARY KEY)").await;
    ok(&e, &s, "CREATE TABLE lt2 (id INT PRIMARY KEY)").await;
    ok(&e, &s, "FLUSH TABLES WITH READ LOCK").await;
    ok(&e, &s, "LOCK TABLES lt1 READ").await;
    fails(
        &e,
        &s,
        &[
            (
                "INSERT INTO lt1 VALUES (1)",
                1099,
                b"HY000",
                "Table 'lt1' was locked with a READ lock and can't be updated",
            ),
            (
                "SELECT * FROM lt2",
                1100,
                b"HY000",
                "Table 'lt2' was not locked with LOCK TABLES",
            ),
            (
                "LOCK TABLES lt2 WRITE",
                1223,
                b"HY000",
                "Can't execute the query because you have a conflicting read lock",
            ),
            (
                "DROP TABLE lt1",
                1099,
                b"HY000",
                "Table 'lt1' was locked with a READ lock and can't be updated",
            ),
            (
                "CREATE TABLE lt5 (id INT)",
                1223,
                b"HY000",
                "Can't execute the query because you have a conflicting read lock",
            ),
        ],
    )
    .await;
    // A transaction's start releases the table locks, not the global one.
    ok(&e, &s, "START TRANSACTION").await;
    assert!(ok(&e, &s, "SELECT * FROM lt2").await.is_empty());
    fails(
        &e,
        &s,
        &[(
            "INSERT INTO lt2 VALUES (1)",
            1223,
            b"HY000",
            "Can't execute the query because you have a conflicting read lock",
        )],
    )
    .await;
    ok(&e, &s, "COMMIT").await;
    ok(&e, &s, "LOCK TABLES lt1 READ").await;
    // Another session cannot write meanwhile: the global lock is held.
    assert!(s.under_global_read_lock());
    ok(&e, &s, "UNLOCK TABLES").await;
    assert!(!s.under_global_read_lock());
    ok(&e, &s, "INSERT INTO lt1 VALUES (2)").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM lt1").await, ["2"]);
}

/// `SET GLOBAL max_sp_recursion_depth` sets the value new sessions start
/// from; `DEFAULT` is the global value; a value out of 0..255 is clamped
/// with warning 1292. These were 1064 and 1105.
#[tokio::test]
async fn max_sp_recursion_depth_global_default_and_range() {
    let (e, s) = engine().await;
    ok(&e, &s, "SET max_sp_recursion_depth = 300").await;
    assert_eq!(
        warnings(&e, &s).await,
        ["1292 Truncated incorrect max_sp_recursion_depth value: '300'"]
    );
    assert_eq!(ok(&e, &s, "SELECT @@max_sp_recursion_depth").await, ["255"]);
    ok(&e, &s, "SET max_sp_recursion_depth = -1").await;
    assert_eq!(
        warnings(&e, &s).await,
        ["1292 Truncated incorrect max_sp_recursion_depth value: '-1'"]
    );
    assert_eq!(ok(&e, &s, "SELECT @@max_sp_recursion_depth").await, ["0"]);
    ok(&e, &s, "SET max_sp_recursion_depth = 7").await;
    ok(&e, &s, "SET max_sp_recursion_depth = DEFAULT").await;
    assert_eq!(ok(&e, &s, "SELECT @@max_sp_recursion_depth").await, ["0"]);

    ok(&e, &s, "SET GLOBAL max_sp_recursion_depth = 3").await;
    assert_eq!(
        ok(
            &e,
            &s,
            "SELECT @@max_sp_recursion_depth, @@global.max_sp_recursion_depth"
        )
        .await,
        ["0 3"]
    );
    ok(&e, &s, "SET max_sp_recursion_depth = DEFAULT").await;
    assert_eq!(ok(&e, &s, "SELECT @@max_sp_recursion_depth").await, ["3"]);
    let other = e.session();
    assert_eq!(
        ok(&e, &other, "SELECT @@session.max_sp_recursion_depth").await,
        ["3"]
    );
    ok(&e, &s, "SET @@global.max_sp_recursion_depth = DEFAULT").await;
    assert_eq!(
        ok(&e, &s, "SELECT @@global.max_sp_recursion_depth").await,
        ["0"]
    );
}

/// A CASE expression's WHEN, THEN, ELSE and END in a procedure are the
/// expression's: they cut the statement into pieces (1064 at CALL), and
/// the END ended a nested block (1327 at CREATE). The CASE statement is
/// still 1235.
#[tokio::test]
async fn case_expressions_in_a_procedure_are_expressions() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY, v VARCHAR(5))",
        "INSERT INTO t VALUES (1, 'a'), (2, 'b')",
        "CREATE PROCEDURE c1() BEGIN DECLARE r VARCHAR(5); \
         SELECT CASE WHEN id = 1 THEN 'one' ELSE 'other' END INTO r FROM t WHERE id = 1; \
         SELECT r; END",
        "CREATE PROCEDURE c2() BEGIN DECLARE r VARCHAR(5); \
         SET r = CASE WHEN 1 = 1 THEN 'yes' ELSE 'no' END; SELECT r; END",
        "CREATE PROCEDURE c5() BEGIN BEGIN DECLARE y INT DEFAULT 0; \
         UPDATE t SET v = CASE WHEN id = 1 THEN 'z' ELSE v END; \
         SELECT COUNT(*) INTO y FROM t WHERE v = 'z'; SELECT y; END; END",
        "CREATE PROCEDURE c8(IN x INT) BEGIN \
         IF x > 0 THEN SELECT CASE x WHEN 1 THEN 'one' ELSE CASE WHEN x > 5 THEN 'big' END END; \
         ELSE SELECT 'none'; END IF; END",
        "CREATE PROCEDURE cs(IN x INT) BEGIN CASE x WHEN 1 THEN SELECT 'one'; ELSE SELECT 'other'; END CASE; END",
        "CREATE PROCEDURE caseexpr2(IN x INT) BEGIN \
         IF CASE WHEN x > 0 THEN 1 ELSE 0 END = 1 THEN SELECT 'pos'; \
         ELSEIF CASE x WHEN 0 THEN 1 END = 1 THEN SELECT 'zero'; ELSE SELECT 'neg'; END IF; \
         WHILE CASE WHEN x < 3 THEN 1 ELSE 0 END DO SET x = x + 1; END WHILE; SELECT x; END",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "CALL c1()").await, ["one"]);
    assert_eq!(ok(&e, &s, "CALL c2()").await, ["yes"]);
    assert_eq!(ok(&e, &s, "CALL c5()").await, ["1"]);
    assert_eq!(ok(&e, &s, "CALL c8(1)").await, ["one"]);
    assert_eq!(ok(&e, &s, "CALL c8(7)").await, ["big"]);
    assert_eq!(ok(&e, &s, "CALL c8(0)").await, ["none"]);
    assert_eq!(ok(&e, &s, "CALL caseexpr2(1)").await, ["pos", "3"]);
    assert_eq!(ok(&e, &s, "CALL caseexpr2(0)").await, ["zero", "3"]);
    assert_eq!(ok(&e, &s, "CALL caseexpr2(-1)").await, ["neg", "3"]);
    assert_eq!(
        run(&e, &s, "CALL cs(1)").await.unwrap_err().mysql_code(),
        1235
    );
}

/// A handler's action sees the variables of the scope it was declared in:
/// a SET of `done` by an outer block's handler, raised in an inner block
/// that declares its own `done`, sets the outer one, as in MySQL (inner 0,
/// outer 1). It set the inner one, and the block's end put the outer one
/// back, losing it (inner 1, outer 0).
#[tokio::test]
async fn a_handler_sets_the_variables_of_its_own_scope() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE t (id INT PRIMARY KEY)",
        "INSERT INTO t VALUES (1)",
        "CREATE PROCEDURE sh() BEGIN \
           DECLARE done INT DEFAULT 0; \
           DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET done = 1; \
           BEGIN \
             DECLARE done INT DEFAULT 0; \
             INSERT INTO t VALUES (1); \
             SELECT 'inner', done; \
           END; \
           SELECT 'outer', done; \
         END",
        "CREATE PROCEDURE sh2() BEGIN \
           DECLARE x INT DEFAULT 1; \
           DECLARE n INT DEFAULT 0; \
           DECLARE CONTINUE HANDLER FOR SQLEXCEPTION SET x = x + 10, n = n + 1; \
           BEGIN \
             DECLARE x INT DEFAULT 5; \
             BEGIN \
               DECLARE y INT DEFAULT 7; \
               INSERT INTO t VALUES (1); \
               SELECT 'deep', x, y; \
             END; \
             INSERT INTO t VALUES (1); \
             SELECT 'inner', x; \
           END; \
           SELECT 'outer', x, n; \
         END",
    ] {
        ok(&e, &s, sql).await;
    }
    assert_eq!(ok(&e, &s, "CALL sh()").await, ["inner 0", "outer 1"]);
    assert_eq!(
        ok(&e, &s, "CALL sh2()").await,
        ["deep 5 7", "inner 5", "outer 21 2"]
    );
}

/// `CREATE TRIGGER IF NOT EXISTS` of a trigger that exists keeps it, with
/// note 4099; without IF NOT EXISTS it is 1359. Both replaced the trigger.
/// `DROP TRIGGER` of a missing one is 1360 (it was 1105), and with IF
/// EXISTS note 1360 (it was nothing).
#[tokio::test]
async fn create_trigger_of_an_existing_name() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE s (i INT)",
        "CREATE TABLE d (i INT, w VARCHAR(10))",
        "CREATE TRIGGER IF NOT EXISTS tg AFTER INSERT ON s FOR EACH ROW INSERT INTO d VALUES (NEW.i, 'first')",
    ] {
        ok(&e, &s, sql).await;
    }
    assert!(warnings(&e, &s).await.is_empty());
    ok(
        &e,
        &s,
        "CREATE TRIGGER IF NOT EXISTS tg AFTER INSERT ON s FOR EACH ROW INSERT INTO d VALUES (NEW.i, 'second')",
    )
    .await;
    assert_eq!(
        warnings(&e, &s).await,
        ["4099 Trigger 'tg' already exists on the table 'elyra'.'s'."]
    );
    fails(
        &e,
        &s,
        &[
            (
                "CREATE TRIGGER tg AFTER INSERT ON s FOR EACH ROW INSERT INTO d VALUES (NEW.i, 'third')",
                1359,
                b"HY000",
                "Trigger already exists",
            ),
            ("DROP TRIGGER nosuch", 1360, b"HY000", "Trigger does not exist"),
        ],
    )
    .await;
    ok(&e, &s, "INSERT INTO s VALUES (1)").await;
    assert_eq!(ok(&e, &s, "SELECT * FROM d").await, ["1 first"]);
    ok(&e, &s, "DROP TRIGGER IF EXISTS nosuch").await;
    assert_eq!(warnings(&e, &s).await, ["1360 Trigger does not exist"]);
}

/// `INSERT IGNORE`'s info and warnings for a row it leaves out for a
/// foreign key (a duplicate, warning 1452) or a CHECK (neither a record nor
/// a duplicate), as MySQL counts them. The bulk path counted no duplicates,
/// and the foreign key's row went without a warning.
#[tokio::test]
async fn insert_ignore_counts_the_rows_it_leaves_out() {
    let (e, s) = engine().await;
    for sql in [
        "CREATE TABLE p (id INT PRIMARY KEY)",
        "INSERT INTO p VALUES (1), (2)",
        "CREATE TABLE c (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES p(id))",
        "CREATE TABLE ck (id INT PRIMARY KEY, i INT CHECK (i > 0))",
    ] {
        ok(&e, &s, sql).await;
    }
    let info = |results: Vec<QueryResult>| match &results[0] {
        QueryResult::Insert { info, .. } => info.clone(),
        _ => panic!("an INSERT's result"),
    };
    let results = e
        .execute(
            "INSERT IGNORE INTO c VALUES (1, 1), (2, 99), (3, 2)",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
    assert_eq!(info(results), "Records: 3  Duplicates: 1  Warnings: 1");
    let warned = warnings(&e, &s).await;
    assert_eq!(warned.len(), 1);
    assert!(
        warned[0].starts_with("1452 Cannot add or update a child row"),
        "{warned:?}"
    );
    let results = e
        .execute(
            "INSERT IGNORE INTO ck VALUES (1, 1), (2, -1), (3, 3)",
            Privilege::Admin,
            &s,
        )
        .await
        .unwrap();
    assert_eq!(info(results), "Records: 2  Duplicates: 0  Warnings: 1");
    assert_eq!(ok(&e, &s, "SELECT id FROM c").await, ["1", "3"]);
    assert_eq!(ok(&e, &s, "SELECT id FROM ck").await, ["1", "3"]);
}

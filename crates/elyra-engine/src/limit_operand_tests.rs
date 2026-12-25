//! `LIMIT` operands as MySQL's grammar takes them: an unsigned integer
//! literal, a `?` of a prepared statement or a routine's variable, and the
//! values `EXECUTE` and `CALL` give those. Every expected value is one MySQL
//! 8.4.3 returned for the same statement, with `@v = 2`.

use super::{Engine, Privilege, QueryResult, Session};

const SETUP: &[&str] = &[
    "CREATE TABLE t (id INT PRIMARY KEY, a VARCHAR(5), b INT, k INT)",
    "INSERT INTO t VALUES (1,'x',10,3),(2,'x',20,5),(3,'y',5,1),(4,'y',7,2),(5,'z',100,4)",
    "CREATE TABLE u (id INT PRIMARY KEY, x INT, k INT)",
    "INSERT INTO u VALUES (1,5,1),(2,15,2),(3,30,3),(4,50,4),(5,200,5)",
    "SET @v = 2",
];

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        e.execute_text(sql, Privilege::Admin, "", &s).await.unwrap();
    }
    (e, s)
}

/// The rows of the first result set `sql` gives (a `CALL` ends with an OK).
async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let results = e.execute_text(sql, Privilege::Admin, "", s).await?;
    let mut out = Vec::new();
    for result in results {
        if let QueryResult::Rows(mut stream) = result {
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
    }
    Ok(out)
}

type Want = Result<&'static [&'static str], (u16, &'static str)>;

async fn check(e: &Engine, s: &Session, cases: &[(&str, Want)]) {
    for (sql, want) in cases {
        // Twice: the second time through the plan cache, where it has one.
        for _ in 0..2 {
            match (run(e, s, sql).await, want) {
                (Ok(got), Ok(rows)) => assert_eq!(got, *rows, "{sql}"),
                (Err(err), Err((code, message))) => {
                    assert_eq!(err.mysql_code(), *code, "{sql}: {err}");
                    assert!(err.to_string().ends_with(message), "{sql}: {err}");
                }
                (got, _) => panic!("{sql}: {got:?}, want {want:?}"),
            }
        }
    }
}

/// A user or system variable, an expression or a literal that is not an
/// unsigned integer is a syntax error near it; a name outside a routine is
/// an undeclared variable.
#[tokio::test]
async fn a_limit_takes_an_unsigned_integer_literal() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[
        ("SELECT id FROM t ORDER BY id LIMIT @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 1, @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT @v, 1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v, 1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT @v OFFSET 1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v OFFSET 1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 1 OFFSET @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 1+1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '+1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 1 + 1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '+ 1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT (2)", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '(2)' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT -1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '-1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 2.0", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '2.0' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT '2'", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near ''2'' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 1e0", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '1e0' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 0x02", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '0x02' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 18446744073709551616", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '18446744073709551616' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT NULL", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'NULL' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT b'10'", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'b'10'' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT TRUE", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'TRUE' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 2 OFFSET -1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '-1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT @@max_sp_recursion_depth", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@@max_sp_recursion_depth' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 2 OFFSET 1+1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '+1' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 1,1+1", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '+1' at line 1"))),
        ("SELECT id FROM t ORDER BY id\n  LIMIT\n  @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 3"))),
        ("SELECT id FROM t ORDER BY id LIMIT n", Err((1327, "Undeclared variable: n"))),
        ("SELECT id FROM t ORDER BY id LIMIT `n`", Err((1327, "Undeclared variable: n"))),
        ("SELECT id FROM t ORDER BY id LIMIT 2e", Err((1327, "Undeclared variable: 2e"))),
        ("DELETE FROM t ORDER BY id LIMIT @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("UPDATE t SET b = b ORDER BY id LIMIT @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("SELECT id FROM t UNION SELECT id FROM u ORDER BY id LIMIT @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("SELECT * FROM (SELECT id FROM t ORDER BY id LIMIT @v) d", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v) d' at line 1"))),
        ("SELECT id FROM t WHERE id IN (SELECT id FROM u LIMIT @v)", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v)' at line 1"))),
        ("SHOW WARNINGS LIMIT @v", Err((1064, "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '@v' at line 1"))),
        ("SELECT id FROM t ORDER BY id LIMIT 18446744073709551615", Ok(&["1", "2", "3", "4", "5"])),
        ("SELECT id FROM t ORDER BY id LIMIT /* c */ 2", Ok(&["1", "2"])),
        ("SELECT id FROM t ORDER BY id LIMIT 0002", Ok(&["1", "2"])),
        ("SELECT id FROM t ORDER BY id LIMIT 2 FOR UPDATE", Ok(&["1", "2"])),
        ("SELECT id FROM t ORDER BY id LIMIT 3 OFFSET 1", Ok(&["2", "3", "4"])),
        ("(SELECT id FROM t ORDER BY id LIMIT 2) UNION (SELECT id FROM u ORDER BY id LIMIT 1)", Ok(&["1", "2"])),
        ("SELECT id, 'LIMIT @v' FROM t ORDER BY id LIMIT 1", Ok(&["1 LIMIT @v"])),
        ("SELECT id FROM t ORDER BY id LIMIT 1 -- LIMIT @v", Ok(&["1"])),
        ],
    )
    .await;
}

const SYNTAX: &str = "You have an error in your SQL syntax; check the manual that corresponds \
                      to your MySQL server version for the right syntax to use near ";

/// `LIMIT ?` is prepared; `EXECUTE` takes an integer for it: a string, a
/// decimal or a float is 1210, a negative number 1690, NULL is 0.
#[tokio::test]
async fn a_prepared_limit_takes_an_integer() {
    let (e, s) = engine().await;
    for sql in [
        "PREPARE p FROM 'SELECT id FROM t ORDER BY id LIMIT ?+1'",
        "PREPARE p FROM 'SELECT id FROM t ORDER BY id LIMIT (?)'",
        "PREPARE p FROM 'SELECT id FROM t ORDER BY id LIMIT @v'",
    ] {
        let err = run(&e, &s, sql).await.unwrap_err();
        assert_eq!(err.mysql_code(), 1064, "{sql}: {err}");
        assert!(err.to_string().contains(SYNTAX), "{sql}: {err}");
    }
    for sql in [
        "SET @nul = NULL",
        "SET @two = 2",
        "SET @one = 1",
        "SET @f2 = 2e0",
        "SET @d2 = 2.0",
        "SET @neg = -1",
        "SET @s2 = '2'",
        "SET @big = 18446744073709551615",
        "PREPARE p FROM 'SELECT id FROM t ORDER BY id LIMIT ?, ?'",
        "PREPARE p2 FROM 'SELECT id FROM t ORDER BY id LIMIT ? OFFSET ?'",
        "PREPARE p3 FROM 'SELECT id FROM t WHERE id > ? ORDER BY id LIMIT ?'",
    ] {
        run(&e, &s, sql).await.unwrap();
    }
    const ARGS: &str = "Incorrect arguments to EXECUTE";
    const RANGE: &str = "unsigned integer value is out of range in 'EXECUTE'";
    check(
        &e,
        &s,
        &[
            ("EXECUTE p USING @nul, @two", Ok(&["1", "2"])),
            ("EXECUTE p USING @one, @nul", Ok(&[])),
            ("EXECUTE p USING @one, @two", Ok(&["2", "3"])),
            ("EXECUTE p USING @one, @f2", Err((1210, ARGS))),
            ("EXECUTE p USING @one, @d2", Err((1210, ARGS))),
            ("EXECUTE p USING @neg, @two", Err((1690, RANGE))),
            ("EXECUTE p USING @s2, @two", Err((1210, ARGS))),
            ("EXECUTE p2 USING @two, @one", Ok(&["2", "3"])),
            ("EXECUTE p2 USING @two, @nul", Ok(&["1", "2"])),
            ("EXECUTE p3 USING @s2, @two", Ok(&["3", "4"])),
            ("EXECUTE p3 USING @one, @big", Ok(&["2", "3", "4", "5"])),
            ("EXECUTE p3 USING @one, @neg", Err((1690, RANGE))),
        ],
    )
    .await;
}

/// A routine's parameters and local variables are `LIMIT` operands; NULL is
/// 0 and a negative number the unsigned one of its bits. `LIMIT @v` in a
/// routine is refused when it is created.
#[tokio::test]
async fn a_routine_limit_takes_its_variables() {
    let (e, s) = engine().await;
    let err = run(
        &e,
        &s,
        "CREATE PROCEDURE qwp3() BEGIN SELECT id FROM t ORDER BY id LIMIT @v; END",
    )
    .await
    .unwrap_err();
    assert_eq!(err.mysql_code(), 1064, "{err}");
    assert!(
        err.to_string().ends_with("near '@v; END' at line 1"),
        "{err}"
    );
    for sql in [
        "CREATE PROCEDURE qwp7(n INT) BEGIN SELECT id FROM t ORDER BY id LIMIT n OFFSET 1; END",
        "CREATE PROCEDURE qwp8(n INT) BEGIN DECLARE k INT DEFAULT 1; \
         SELECT id FROM t ORDER BY id LIMIT k, n; END",
        "CREATE PROCEDURE qwp9(n INT, m INT) BEGIN SELECT id FROM t ORDER BY id LIMIT n, m; END",
    ] {
        run(&e, &s, sql).await.unwrap();
    }
    check(
        &e,
        &s,
        &[
            ("CALL qwp7(2)", Ok(&["2", "3"])),
            ("CALL qwp8(2)", Ok(&["2", "3"])),
            ("CALL qwp7(NULL)", Ok(&[])),
            ("CALL qwp9(1, NULL)", Ok(&[])),
            ("CALL qwp9(NULL, 2)", Ok(&["1", "2"])),
            ("CALL qwp9(-1, 2)", Ok(&[])),
            ("CALL qwp9(1, -1)", Ok(&["2", "3", "4", "5"])),
        ],
    )
    .await;
}

/// A `?` in a version comment that runs is a parameter like any other, so
/// the `LIMIT ?` after it is the second (`'abc'` is the select list's); a
/// `LIMIT ?` inside one is checked too.
#[tokio::test]
async fn a_version_comment_counts_its_placeholders() {
    let (e, s) = engine().await;
    for sql in [
        "SET @a = 'abc'",
        "SET @n = 2",
        "SET @s = '2'",
        "PREPARE s FROM 'SELECT /*! ? AS x, */ id FROM t ORDER BY id LIMIT ?'",
        "PREPARE s2 FROM 'SELECT id FROM t ORDER BY id /*! LIMIT ? */'",
    ] {
        run(&e, &s, sql).await.unwrap();
    }
    check(
        &e,
        &s,
        &[
            ("EXECUTE s USING @a, @n", Ok(&["abc 1", "abc 2"])),
            ("EXECUTE s2 USING @n", Ok(&["1", "2"])),
            (
                "EXECUTE s2 USING @s",
                Err((1210, "Incorrect arguments to EXECUTE")),
            ),
        ],
    )
    .await;
}

/// A text of several statements is checked a statement at a time: a
/// routine's variable is an operand in its body only.
#[tokio::test]
async fn several_statements_are_checked_one_by_one() {
    let (e, s) = engine().await;
    check(
        &e,
        &s,
        &[(
            "SELECT 1; SELECT id FROM t ORDER BY id LIMIT @v",
            Err((1064, "near '@v' at line 1")),
        )],
    )
    .await;
    // The procedure ends at its body's END, and is created before the next
    // statement fails, as in MySQL.
    let err = run(
        &e,
        &s,
        "CREATE PROCEDURE q(n INT) BEGIN SELECT id FROM t ORDER BY id LIMIT n; END; \
         SELECT id FROM t LIMIT n",
    )
    .await
    .unwrap_err();
    assert_eq!(err.mysql_code(), 1327, "{err}");
    assert_eq!(run(&e, &s, "CALL q(1)").await.unwrap().len(), 1);
    // `Engine::execute`, the embedded API's entry, checks a client's text
    // as `execute_text` does: a `DELETE ... LIMIT -1` deletes nothing.
    for sql in ["DELETE FROM t LIMIT -1", "DELETE FROM t LIMIT NULL"] {
        let Err(err) = e.execute(sql, Privilege::Admin, &s).await else {
            panic!("{sql}: ran");
        };
        assert_eq!(err.mysql_code(), 1064, "{sql}: {err}");
    }
    assert_eq!(run(&e, &s, "SELECT COUNT(*) FROM t").await.unwrap(), ["5"]);
}

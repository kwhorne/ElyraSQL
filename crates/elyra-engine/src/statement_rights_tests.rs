//! The statement forms that read and write tables ask for the privileges
//! their plain siblings do. Which account is refused what was measured on
//! MySQL 8.4.3; the words of a refusal are ElyraSQL's.

use super::{Engine, Privilege, Session};

const SETUP: &[&str] = &[
    "CREATE TABLE s1 (id INT PRIMARY KEY, a INT, secret INT, KEY ka (a))",
    "CREATE TABLE s2 (id INT, b INT, secret INT)",
    "CREATE TABLE s4 (id INT, a INT, d INT)",
    "CREATE TABLE s5 (id INT, j JSON)",
    "INSERT INTO s5 VALUES (1, '[1]')",
    "INSERT INTO s1 VALUES (1, 1, 111), (2, 2, 222)",
    "INSERT INTO s2 VALUES (1, 1, 111), (2, 2, 222)",
    "INSERT INTO s4 VALUES (1, 1, 1)",
    "CREATE USER none IDENTIFIED BY 'Rights-Test-41x'",
    "CREATE USER 'reads' IDENTIFIED BY 'Rights-Test-41x'",
    "CREATE USER cols IDENTIFIED BY 'Rights-Test-41x'",
    "CREATE USER writes IDENTIFIED BY 'Rights-Test-41x'",
    "GRANT SELECT ON elyra.s1 TO 'reads'",
    "GRANT SELECT ON elyra.s2 TO 'reads'",
    "GRANT SELECT ON elyra.s5 TO 'reads'",
    "GRANT SELECT (id) ON elyra.s5 TO cols",
    "GRANT SELECT (id, a) ON elyra.s1 TO cols",
    "GRANT SELECT, UPDATE ON elyra.s4 TO cols",
    "GRANT SELECT ON elyra.s1 TO writes",
    "GRANT SELECT, UPDATE, DELETE ON elyra.s2 TO writes",
    "GRANT SELECT, DELETE ON elyra.s4 TO writes",
];

async fn may(e: &Engine, s: &Session, user: &str, sql: &str) -> bool {
    match e.execute_as(sql, Privilege::Read, user, s).await {
        Ok(_) => true,
        Err(error) => {
            let text = error.to_string();
            assert!(
                text.contains("denied"),
                "{user}: {sql}\n  -> not a refusal: {text}"
            );
            false
        }
    }
}

/// `(statement, the accounts that may run it)`.
async fn check(cases: &[(&str, &[&str])]) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in SETUP {
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"));
    }
    for (sql, allowed) in cases {
        for user in ["none", "reads", "cols", "writes"] {
            let s = e.session();
            assert_eq!(
                may(&e, &s, user, sql).await,
                allowed.contains(&user),
                "{user}: {sql}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn queries() {
    check(&[
        ("TABLE s1", &["reads", "writes"]),
        ("TABLE s1 ORDER BY id LIMIT 1", &["reads", "writes"]),
        ("SELECT * FROM (TABLE s1) d", &["reads", "writes"]),
        ("SELECT 1, 1, 1 UNION TABLE s1", &["reads", "writes"]),
        ("VALUES ROW(1, 2)", &["none", "reads", "cols", "writes"]),
        (
            "VALUES ROW((SELECT secret FROM s1 LIMIT 1))",
            &["reads", "writes"],
        ),
        (
            "SELECT id FROM s1 USE INDEX (ka) WHERE a = 1",
            &["reads", "cols", "writes"],
        ),
        (
            "SELECT id FROM s1 FORCE INDEX (ka) WHERE secret = 111",
            &["reads", "writes"],
        ),
        (
            "SELECT SQL_CALC_FOUND_ROWS secret FROM s1 LIMIT 1",
            &["reads", "writes"],
        ),
    ])
    .await;
}

/// The document is read from the table before it.
#[tokio::test(flavor = "multi_thread")]
async fn json_table_documents() {
    check(&[
        (
            "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (x INT PATH '$')) t",
            &["none", "reads", "cols", "writes"],
        ),
        ("SELECT id FROM s5", &["reads", "cols"]),
        (
            "SELECT x FROM s5, JSON_TABLE(s5.j, '$[*]' COLUMNS (x INT PATH '$')) t",
            &["reads"],
        ),
        (
            "SELECT x FROM s5 JOIN JSON_TABLE(j, '$[*]' COLUMNS (x INT PATH '$')) t",
            &["reads"],
        ),
        (
            "SELECT id FROM s5 WHERE EXISTS \
             (SELECT 1 FROM JSON_TABLE(s5.j, '$[*]' COLUMNS (x INT PATH '$')) t WHERE x = 1)",
            &["reads"],
        ),
        (
            "SELECT id, (SELECT MAX(x) FROM JSON_TABLE(j, '$[*]' COLUMNS (x INT PATH '$')) t) \
             FROM s5",
            &["reads"],
        ),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_over_joins() {
    check(&[
        ("UPDATE s1 JOIN s2 USING (id) SET s2.b = 5", &["writes"]),
        // Of the one table that has it.
        ("UPDATE s1 JOIN s2 USING (id) SET b = 5", &["writes"]),
        ("UPDATE s1 JOIN s2 USING (id) SET a = 5", &[]),
        ("UPDATE s1 JOIN s2 USING (id) SET s1.a = 5, s2.b = 6", &[]),
        // What a table is called is not whose privileges are asked for.
        ("UPDATE s1 s2 JOIN s2 s1 USING (id) SET s2.a = 7", &[]),
        ("UPDATE s1 JOIN s4 USING (id) SET s4.d = s1.secret", &[]),
        (
            "DELETE s2 FROM s1 JOIN s2 USING (id) WHERE s2.id = 77",
            &["writes"],
        ),
        ("DELETE s1 FROM s1 JOIN s2 USING (id) WHERE s2.id = 77", &[]),
        ("DELETE FROM s4 USING s1 s4 JOIN s2 x WHERE s4.id = 77", &[]),
        (
            "DELETE FROM s4 USING s1 JOIN s4 WHERE s4.id = 77",
            &["writes"],
        ),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_with_a_cte() {
    check(&[
        (
            "WITH q AS (SELECT id k FROM s1) UPDATE s2 SET b = 5 WHERE id IN (SELECT k FROM q)",
            &["writes"],
        ),
        (
            "WITH q AS (SELECT secret k FROM s1) UPDATE s4 SET d = (SELECT MAX(k) FROM q)",
            &[],
        ),
        (
            "WITH q AS (SELECT secret k FROM s1) UPDATE s4 JOIN q ON q.k = s4.id SET d = 6",
            &[],
        ),
        (
            "WITH q AS (SELECT id k FROM s2) DELETE s1 FROM s1 JOIN q ON q.k = s1.id + 70",
            &[],
        ),
        (
            "WITH q AS (SELECT id k FROM s2) DELETE FROM s4 USING s1 s4 JOIN q ON q.k = s4.id",
            &[],
        ),
        (
            "WITH q AS (SELECT 77 k) DELETE FROM s4 WHERE id IN (SELECT k FROM q)",
            &["writes"],
        ),
    ])
    .await;
}

//! A value put into a statement's text (`@v`, a parameter of a statement that
//! runs from its text, a routine's variable) is marked for the parse, so that
//! it is never read as a select-list position. The mark is the parse's: an
//! error about the text shows the value as it is. And the positions the
//! executor binds over a `*` keep the query's own errors.

use super::{Engine, Privilege, QueryResult, Session};

async fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in [
        // Measured on MySQL with ONLY_FULL_GROUP_BY off: these group by a
        // constant or read columns the groups do not determine (1055 with it).
        "SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'",
        "CREATE TABLE g (id INT PRIMARY KEY, c VARCHAR(5), n INT)",
        "INSERT INTO g VALUES (1,'a',1),(2,'b',2),(3,'a',3)",
    ] {
        e.execute(sql, Privilege::Admin, &s).await.unwrap();
    }
    (e, s)
}

async fn first_rows(results: Vec<QueryResult>) -> elyra_core::Result<Vec<String>> {
    let Some(mut stream) = results.into_iter().find_map(|result| match result {
        QueryResult::Rows(stream) => Some(stream),
        _ => None,
    }) else {
        panic!("no rows");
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

async fn error_of(e: &Engine, s: &Session, sql: &str) -> elyra_core::Error {
    match e.execute(sql, Privilege::Admin, s).await {
        Ok(results) => match first_rows(results).await {
            Ok(rows) => panic!("{sql}: rows {rows:?}, not an error"),
            Err(err) => err,
        },
        Err(err) => err,
    }
}

#[tokio::test]
async fn an_error_about_the_text_shows_no_mark() {
    let (e, s) = engine().await;
    for sql in ["SET @v = 5", "PREPARE s FROM 'SELECT ? ?'"] {
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    for sql in ["SELECT @v @v", "EXECUTE s USING @v, @v"] {
        let err = error_of(&e, &s, sql).await;
        let message = err.to_string();
        assert_eq!(err.mysql_code(), 1064, "{sql}: {message}");
        assert!(!message.contains(crate::params::PASTED), "{sql}: {message}");
        assert!(message.contains('5'), "{sql}: {message}");
    }
    // A routine's variable, put into the text of a statement in its body.
    e.execute(
        "CREATE PROCEDURE q() BEGIN DECLARE x INT DEFAULT 7; SELECT c FROM g WHERE id = x x; END",
        Privilege::Admin,
        &s,
    )
    .await
    .unwrap_or_else(|err| panic!("CREATE PROCEDURE q: {err}"));
    let err = error_of(&e, &s, "CALL q()").await;
    assert!(
        !err.to_string().contains(crate::params::PASTED),
        "CALL q(): {err}"
    );
}

#[tokio::test]
async fn a_position_over_a_star_keeps_the_query_s_errors() {
    let (e, s) = engine().await;
    for (sql, code) in [
        ("SELECT *, COUNT(*) FROM nosuch GROUP BY 1", 1146),
        ("SELECT * FROM nosuch ORDER BY 1", 1146),
        (
            "SELECT *, COUNT(*) FROM g JOIN nosuch ON 1 GROUP BY 1",
            1146,
        ),
        (
            "SELECT *, COUNT(*) FROM g WHERE nosuchcol = 1 GROUP BY 1",
            1054,
        ),
        (
            "SELECT * FROM (SELECT *, COUNT(*) FROM nosuch GROUP BY 1) d",
            1146,
        ),
    ] {
        let err = error_of(&e, &s, sql).await;
        assert_eq!(err.mysql_code(), code, "{sql}: {err}");
    }
    // Over a CTE, measured against MySQL 8.4.3.
    for (sql, want) in [
        (
            "WITH x AS (SELECT 1 a, 2 b) SELECT *, COUNT(*) FROM x GROUP BY 2",
            vec!["1 2 1"],
        ),
        (
            "WITH x AS (SELECT c, n FROM g) SELECT *, COUNT(*) FROM x GROUP BY 1 ORDER BY 1",
            vec!["a 1 2", "b 2 1"],
        ),
        (
            "WITH x AS (SELECT 1 a, 2 b) SELECT * FROM (SELECT *, COUNT(*) FROM x GROUP BY 2) d",
            vec!["1 2 1"],
        ),
        (
            "WITH RECURSIVE r AS (SELECT 1 n UNION ALL SELECT n + 1 FROM r WHERE n < 3) \
             SELECT *, COUNT(*) FROM r GROUP BY 1 ORDER BY 1",
            vec!["1 1", "2 1", "3 1"],
        ),
    ] {
        let got = first_rows(e.execute(sql, Privilege::Admin, &s).await.unwrap())
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
        assert_eq!(got, want, "{sql}");
    }
}

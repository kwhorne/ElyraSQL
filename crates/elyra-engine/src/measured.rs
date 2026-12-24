//! For tests whose expected results are what MySQL 8.4.3 returned for the
//! same statements, one after the other in one session.

use super::{Engine, Privilege, QueryResult, Session};

/// What `sql` gives: its rows as `a,b c,d`, or `!code message`.
pub(crate) async fn answer(e: &Engine, s: &Session, sql: &str) -> String {
    let read = async {
        let Some(QueryResult::Rows(mut stream)) = e.execute(sql, Privilege::Admin, s).await?.pop()
        else {
            return Ok(String::new());
        };
        let mut out = Vec::new();
        loop {
            let batch = stream.next_batch(1024).await?;
            if batch.is_empty() {
                return Ok(out.join(" "));
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(",")
            }));
        }
    };
    let result: elyra_core::Result<String> = read.await;
    result.unwrap_or_else(|error| format!("!{} {}", error.mysql_code(), error))
}

/// Run `setup` in a new database, and compare each statement of `cases` with
/// its answer.
pub(crate) async fn check(setup: &[&str], cases: &[(&str, &str)]) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    for sql in setup {
        e.execute(sql, Privilege::Admin, &s)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }
    let mut wrong = Vec::new();
    for (sql, want) in cases {
        let got = answer(&e, &s, sql).await;
        if got != *want {
            wrong.push(format!("{sql}\n  MySQL    {want}\n  ElyraSQL {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

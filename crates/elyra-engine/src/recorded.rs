//! Statements beside what MySQL 8.4.3 answered them, for the tests.

use super::{Engine, Privilege, QueryResult, Session};

/// What a statement did, as the recordings write it: a result's rows (`1,a
/// 2,NULL`), `ok` and the rows affected, or the number of the error.
pub(crate) async fn answer(e: &Engine, s: &Session, sql: &str) -> String {
    let results = match e.execute(sql, Privilege::Admin, s).await {
        Ok(results) => results,
        Err(error) => return format!("error {}", error.mysql_code()),
    };
    match results.into_iter().next() {
        Some(QueryResult::Rows(mut stream)) => {
            let mut out = Vec::new();
            loop {
                let batch = match stream.next_batch(1024).await {
                    Ok(batch) => batch,
                    Err(error) => return format!("error {}", error.mysql_code()),
                };
                if batch.is_empty() {
                    return out.join(" ");
                }
                out.extend(batch.into_iter().map(|row| {
                    row.iter()
                        .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                        .collect::<Vec<_>>()
                        .join(",")
                }));
            }
        }
        Some(result) => format!("ok {}", result.affected_rows().unwrap_or(0)),
        None => "ok 0".into(),
    }
}

/// Run each statement in one session of a new engine, and fail with every
/// answer that is not the one beside it.
pub(crate) async fn check(recorded: &[(&str, &str)]) {
    // The prepared statements are counted for the whole process.
    let prepares = recorded.iter().any(|(sql, _)| sql.starts_with("PREPARE"));
    let _turn = match prepares {
        true => Some(crate::sqlprepare::tests::TURN.lock().await),
        false => None,
    };
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    let mut wrong = Vec::new();
    for (sql, want) in recorded {
        let got = answer(&e, &s, sql).await;
        if got != *want {
            wrong.push(format!("{sql}\n  want {want}\n  got  {got}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

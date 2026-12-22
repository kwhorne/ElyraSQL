//! `SET GLOBAL`: a value is for the sessions that begin afterwards. Codes and
//! scopes were measured on MySQL 8.4.3; what is refused with 1235 MySQL does.

use super::{Engine, Privilege, QueryResult, Session};

async fn run(e: &Engine, s: &Session, sql: &str) -> Result<String, u16> {
    let results = e
        .execute(sql, Privilege::Admin, s)
        .await
        .map_err(|error| error.mysql_code())?;
    let mut out = Vec::new();
    for result in results {
        if let QueryResult::Rows(mut rows) = result {
            for row in rows.next_batch(100).await.unwrap() {
                let row = row
                    .iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()));
                out.push(row.collect::<Vec<_>>().join(","));
            }
        }
    }
    Ok(out.join(" "))
}

async fn check(e: &Engine, s: &Session, steps: &[(&str, Result<&str, u16>)]) {
    for (sql, want) in steps {
        let got = run(e, s, sql).await;
        assert_eq!(got.as_deref().map_err(|code| *code), *want, "{sql}");
    }
}

fn engine() -> Engine {
    Engine::new(elyra_storage::Db::in_memory().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_global_value_is_for_later_sessions() {
    let e = engine();
    let s = e.session();
    check(
        &e,
        &s,
        &[
            (
                "SET GLOBAL group_concat_max_len = 5000, @@GLOBAL.sql_mode = ''",
                Ok(""),
            ),
            (
                "SELECT @@group_concat_max_len, @@GLOBAL.group_concat_max_len",
                Ok("1024,5000"),
            ),
            ("SELECT @@sql_mode = '', @@GLOBAL.sql_mode = ''", Ok("0,1")),
            (
                "SET GLOBAL foreign_key_checks = OFF, autocommit = 0, sql_notes = 0",
                Ok(""),
            ),
            (
                "SET GLOBAL TRANSACTION ISOLATION LEVEL READ COMMITTED",
                Ok(""),
            ),
            (
                "SET GLOBAL time_zone = '+02:00', max_error_count = 5",
                Ok(""),
            ),
            ("SET GLOBAL sort_buffer_size = 1", Ok("")),
            (
                "SHOW GLOBAL VARIABLES LIKE 'autocommit'",
                Ok("autocommit,OFF"),
            ),
            ("SHOW VARIABLES LIKE 'autocommit'", Ok("autocommit,ON")),
        ],
    )
    .await;
    let all = "SELECT @@autocommit, @@foreign_key_checks, @@sql_notes, @@sql_mode, \
               @@transaction_isolation, @@time_zone, @@max_error_count, \
               @@group_concat_max_len, @@sort_buffer_size";
    let later = e.session();
    check(
        &e,
        &later,
        &[
            (all, Ok("0,0,0,,READ-COMMITTED,+02:00,5,5000,32768")),
            // The session's own default is the global value.
            (
                "SET group_concat_max_len = 7, sort_buffer_size = 40000",
                Ok(""),
            ),
            (
                "SET group_concat_max_len = DEFAULT, sort_buffer_size = DEFAULT",
                Ok(""),
            ),
            (all, Ok("0,0,0,,READ-COMMITTED,+02:00,5,5000,32768")),
            (
                "SET GLOBAL autocommit = DEFAULT, foreign_key_checks = DEFAULT",
                Ok(""),
            ),
            (
                "SELECT @@GLOBAL.autocommit, @@GLOBAL.foreign_key_checks",
                Ok("1,1"),
            ),
        ],
    )
    .await;
    // The server's own work does not go by them.
    let own = e.own_session();
    assert_eq!(own.group_concat_max_len(), 1024);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_does_nothing_here_is_refused() {
    let e = engine();
    let s = e.session();
    check(
        &e,
        &s,
        &[
            ("SET PERSIST group_concat_max_len = 5000", Err(1235)),
            ("SET PERSIST_ONLY group_concat_max_len = 5000", Err(1235)),
            (
                "SET GLOBAL group_concat_max_len = 9, PERSIST sql_notes = 0",
                Err(1235),
            ),
            (
                "SET GLOBAL group_concat_max_len = 9, sql_mode = 'nosuch'",
                Err(1231),
            ),
            ("SELECT @@GLOBAL.group_concat_max_len", Ok("1024")),
            ("SET GLOBAL innodb_flush_log_at_trx_commit = 0", Err(1235)),
            ("SET GLOBAL sync_binlog = 0", Err(1235)),
            ("SET GLOBAL read_only = 1", Err(1235)),
            ("SET GLOBAL max_connections = 200", Err(1235)),
            ("SET sql_safe_updates = 1", Err(1235)),
            ("SET sql_select_limit = 10", Err(1235)),
            ("SET max_execution_time = 1000", Err(1235)),
            // No connection is closed for being idle: longer is what it does.
            ("SET wait_timeout = 10", Err(1235)),
            ("SET wait_timeout = 2147483, sql_auto_is_null = 0", Ok("")),
            ("SELECT @@wait_timeout", Ok("2147483")),
            (
                "SET sql_safe_updates = 0, sql_select_limit = DEFAULT",
                Ok(""),
            ),
            ("RESET PERSIST", Ok("")),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_administrator_sets_them() {
    let e = engine();
    let admin = e.session();
    run(&e, &admin, "CREATE USER w IDENTIFIED BY 'Rights-Test-41x'")
        .await
        .unwrap();
    let s = e.session();
    for (sql, code) in [
        ("SET GLOBAL sort_buffer_size = 40000", 1227),
        ("SET @@GLOBAL.sql_mode = ''", 1227),
        ("SET sql_notes = 0, GLOBAL sql_mode = ''", 1227),
        ("SET PERSIST sql_mode = ''", 1227),
        ("SET GLOBAL TRANSACTION READ ONLY", 1227),
        ("RESET PERSIST", 1227),
        ("SET GLOBAL nosuch = 1", 1193),
        ("SET GLOBAL port = 1", 1238),
        ("SET GLOBAL timestamp = 1", 1228),
    ] {
        let error = e
            .execute_as(sql, Privilege::Read, "w", &s)
            .await
            .err()
            .unwrap_or_else(|| panic!("{sql} was let through"));
        assert_eq!(error.mysql_code(), code, "{sql}: {error}");
    }
    let shown = run(&e, &s, "SELECT @@sql_notes, @@GLOBAL.sort_buffer_size").await;
    assert_eq!(shown.as_deref(), Ok("1,262144"));
}

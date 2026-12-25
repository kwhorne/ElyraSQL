//! A binary-protocol parameter is put into the statement's text marked, so
//! that the parse reads it as a value where a number would be a select-list
//! position (`GROUP BY ?`). The mark is the parse's: the audit log, the
//! slow-query log and the process list show the statement with the plain
//! value, as MySQL does.

use std::sync::Arc;

use elyra_engine::Engine;
use elyra_server::{serve_on, Auth, ServerConfig};
use elyra_storage::Db;
use mysql_async::prelude::*;

#[tokio::test]
async fn the_audit_log_shows_a_parameter_as_written() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a test port");
    let port = listener.local_addr().unwrap().port();
    let dir = std::env::temp_dir();
    let id = std::process::id();
    let data_path = dir.join(format!("elyrasql-pasted-{id}.edb"));
    let audit_path = dir.join(format!("elyrasql-pasted-{id}.audit"));
    let _ = std::fs::remove_file(&data_path);
    let _ = std::fs::remove_file(&audit_path);
    let db = Db::open(&data_path).expect("open db");
    let config = ServerConfig {
        listen: format!("127.0.0.1:{port}"),
        auth: Arc::new(Auth::open().with_db(db.clone())),
        tls: None,
        slow_query_ms: 0,
        metrics_listen: None,
        audit_log: Some(audit_path.clone()),
        replication_listen: None,
        read_only: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let engine = Engine::new(db);
    let handle = tokio::spawn(async move { serve_on(listener, config, engine).await });

    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(port)
        .user(Some("root"))
        .prefer_socket(false);
    let mut c = mysql_async::Conn::new(opts).await.expect("connect");
    c.query_drop("CREATE TABLE g (c VARCHAR(5), n INT)")
        .await
        .unwrap();
    c.query_drop("INSERT INTO g VALUES ('a', 1), ('b', 2), ('a', 3)")
        .await
        .unwrap();
    // A parameter where a position goes is a value: one group, which
    // ONLY_FULL_GROUP_BY refuses (1055), as MySQL does.
    c.query_drop("SET sql_mode = 'STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION'")
        .await
        .unwrap();
    let groups: Vec<(String, i64)> = c
        .exec("SELECT c, COUNT(*) FROM g GROUP BY ?", (2,))
        .await
        .unwrap();
    assert_eq!(groups.len(), 1, "{groups:?}");
    let sum: i64 = c.exec_first("SELECT ? + 1", (41,)).await.unwrap().unwrap();
    assert_eq!(sum, 42);
    drop(c);

    let log = std::fs::read_to_string(&audit_path).expect("the audit log");
    handle.abort();
    let _ = std::fs::remove_file(&data_path);
    let _ = std::fs::remove_file(&audit_path);
    assert!(
        log.contains("SELECT c, COUNT(*) FROM g GROUP BY 2"),
        "{log}"
    );
    assert!(log.contains("SELECT 41 + 1"), "{log}");
    assert!(!log.contains(elyra_engine::params::PASTED), "{log}");
}
